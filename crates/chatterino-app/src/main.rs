//! Chatterino, rebuilt in Rust with egui.
//!
//! ```sh
//! cargo run -p chatterino-app
//! ```
//!
//! Channel names given as arguments are opened as tabs. Log in from the
//! account button in the top right; the token is kept in the OS keychain.
//! `TWITCH_LOGIN`/`TWITCH_TOKEN`, if set, override the saved account.
//! `CHATTERINO_IRC_URL` points the app at another server, such as the
//! offline fake from `cargo run -p chatterino-twitch --example fake_twitch`.
//! `CHATTERINO_LOG_TO_FILE=<path>` also writes the log to that file, which
//! is the only way to see it from a release build on Windows (no console).
//! `CHATTERINO_RENDERER=egui` or `gpui` overrides the "Renderer" setting.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod chat_view;
mod chatter_list;
mod clipboard_keys;
mod crash;
mod emote_popup;
mod followed_channels;
mod fonts;
mod image_uploader;
mod images;
mod perf;
mod popup_viewport;
mod quick_switcher;
mod reply_thread_popup;
mod search_popup;
mod selection;
mod settings_dialog;
mod split_input;
mod streamlink;
mod updates;
mod user_card;
mod user_notes;
mod window_hotkeys;

use std::cell::Cell;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

// The session modules shared with the GPUI renderer keep their old paths.
use chatterino_settings::enums::Renderer;
use chatterino_settings::{Settings, keys};

use chatterino_session::{accounts, emotes, link_info, sound, streamer_mode, toasts};

/// `FileLogger`: the file named by `CHATTERINO_LOG_TO_FILE`
/// (`env::LOG_TO_FILE`), truncated at start.
const LOG_TO_FILE: &str = "CHATTERINO_LOG_TO_FILE";

fn init_logging() {
    use tracing_subscriber::prelude::*;
    let filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "chatterino_twitch=warn,chatterino=warn,rusterino=warn".into())
    };
    let file = std::env::var_os(LOG_TO_FILE)
        .filter(|p| !p.is_empty())
        .and_then(|path| match std::fs::File::create(&path) {
            Ok(file) => Some(file),
            Err(err) => {
                eprintln!(
                    "Unable to open log file {}. Error reported by the system was: {err}",
                    std::path::Path::new(&path).display()
                );
                None
            }
        });
    let file_layer = file.map(|file| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .with_filter(filter())
    });
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(filter()))
        .with(file_layer)
        .init();
}

fn main() -> eframe::Result {
    // Started by a browser for the Chatterino extension: pass its messages
    // to the running app and quit. Before logging, which would write to
    // stdout, the browser's end of the pipe.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if chatterino_browser::host::is_host_invocation(&args) {
        chatterino_browser::host::run();
    }
    init_logging();
    // The About page (both renderers) shows the build and contributors.
    settings_dialog::about::register_build_info();
    let paths = chatterino_core::paths::Paths::new(None).ok();
    if let Some(paths) = &paths {
        crash::install(paths.crashdumps.clone());
        let crashes = paths.crashdumps.clone();
        // `clearCrashes`, a minute after start.
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(60));
            crash::clear_old_reports(&crashes);
        });
    }

    // Networking runs on a tokio runtime in the background; egui owns the
    // main thread.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .thread_name("chatterino-net")
        .build()
        .expect("failed to start the network runtime");
    let handle = runtime.handle().clone();
    let mut extra_channels: Vec<String> = std::env::args().skip(1).collect();
    let crash_recovery = extra_channels
        .iter()
        .any(|a| a == crash::CRASH_RECOVERY_ARG);
    extra_channels.retain(|a| a != crash::CRASH_RECOVERY_ARG);
    chatterino_session::updates::set_build(updates::current_build());
    chatterino_session::perf_log::set_build_line(perf::build_line());

    if renderer(crash_recovery) == Renderer::Gpui {
        // Left behind if GPUI dies before its window opens, so the next
        // start uses egui.
        let starting = Rc::new(Cell::new(gpui_marker().and_then(GpuiStarting::new)));
        let clear = move || {
            if let Some(starting) = starting.take() {
                starting.done();
            }
        };
        if chatterino_gpui::run(handle.clone(), extra_channels.clone(), clear.clone()) {
            chatterino_session::updates::relaunch();
            return Ok(());
        }
        clear();
        tracing::warn!("falling back to the egui renderer");
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Rusterino")
            .with_inner_size([420.0, 640.0])
            .with_min_inner_size([240.0, 200.0])
            .with_app_id("chatterino")
            .with_icon(window_icon())
            // Windows: our own title bar (`BaseWindow`'s custom frame).
            .with_decorations(!app::custom_frame())
            // Lets the overlay window be see-through; every other window
            // paints an opaque background.
            .with_transparent(true),
        // `clipboard_keys::ClipboardKeys` handles Ctrl+X/C/V instead.
        clipboard_shortcuts: false,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Chatterino",
        options,
        Box::new(move |cc| {
            let mut app = app::ChatterinoApp::new(cc, handle, &extra_channels);
            if crash_recovery && let Some(paths) = &paths {
                app.crash_dialog = Some(crash::LastRunCrashDialog::new(&paths.crashdumps));
            }
            Ok(Box::new(app))
        }),
    );
    chatterino_session::updates::relaunch();
    result
}

/// Which UI to start: `CHATTERINO_RENDERER` if set, else the "Renderer"
/// setting. It is egui after a crash restart, and for one run after GPUI
/// failed to open its window, so a GPUI problem can't keep the app from
/// starting.
fn renderer(crash_recovery: bool) -> Renderer {
    if crash_recovery {
        return Renderer::Egui;
    }
    match std::env::var(chatterino_gpui::RENDERER_ENV).as_deref() {
        Ok(name) if name.eq_ignore_ascii_case("gpui") => return Renderer::Gpui,
        Ok(name) if name.eq_ignore_ascii_case("egui") => return Renderer::Egui,
        _ => {}
    }
    let wanted = chatterino_session::settings_dir()
        .map(|dir| Settings::load(&dir).0.get(&keys::RENDERER))
        .unwrap_or(Renderer::Gpui);
    // GPUI never got to open its window last time: egui, this once.
    if wanted == Renderer::Gpui
        && let Some(marker) = gpui_marker()
        && GpuiStarting::take_failed(&marker)
    {
        tracing::warn!("the GPUI renderer did not start last time; using egui for this run");
        return Renderer::Egui;
    }
    wanted
}

/// The file that says the GPUI renderer is starting (see `main`).
fn gpui_marker() -> Option<PathBuf> {
    chatterino_session::settings_dir().map(|dir| dir.join("gpui-starting"))
}

/// The marker while this process holds it. It is locked, and a lock ends
/// with its process: that tells a start that failed from one that another
/// copy of the app is still busy with.
struct GpuiStarting {
    marker: PathBuf,
    _locked: File,
}

impl GpuiStarting {
    /// A start that takes longer than this has got stuck.
    const STUCK: Duration = Duration::from_secs(30);

    /// `None` while another copy is starting: then the marker is that one's.
    fn new(marker: PathBuf) -> Option<Self> {
        let _ = std::fs::create_dir_all(marker.parent()?);
        let mut options = File::options();
        let file = options.create(true).truncate(false).write(true);
        let file = file.open(&marker).ok()?;
        if is_locked(&file) {
            return None;
        }
        let _ = file.set_modified(SystemTime::now());
        Some(Self {
            marker,
            _locked: file,
        })
    }

    /// The window is open, or GPUI can't run here.
    fn done(self) {
        // While it is locked, or another copy could take it for a start
        // that failed.
        let _ = std::fs::remove_file(&self.marker);
    }

    /// Whether a start left the marker behind. The marker is removed then:
    /// it counts once.
    fn take_failed(marker: &Path) -> bool {
        let Ok(file) = File::open(marker) else {
            return false;
        };
        if is_locked(&file) {
            let since = file.metadata().and_then(|m| m.modified()).ok();
            let took = since.and_then(|since| since.elapsed().ok());
            if took.is_none_or(|took| took < Self::STUCK) {
                return false;
            }
        }
        // The other copy may have just removed it itself.
        std::fs::remove_file(marker).is_ok()
    }
}

/// Whether someone else has locked `file`. If not, it is locked now.
fn is_locked(file: &File) -> bool {
    #[expect(clippy::incompatible_msrv, reason = "the app is built with stable")]
    let locked = file.try_lock();
    matches!(locked, Err(TryLockError::WouldBlock))
}

/// The egui renderer's setup. On Windows a window can only be see-through
/// (the overlay) with a DirectX 12 swapchain made from a DirectComposition
/// visual, so prefer a DirectX 12 adapter and use that swapchain; without
/// one the overlay gets an opaque background.
fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    let mut config = eframe::egui_wgpu::WgpuConfiguration::default();
    // A chat window has little to draw: tell the GPU backend to keep its
    // memory pools small instead of sized for speed.
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut config.wgpu_setup {
        let describe = create.device_descriptor.clone();
        create.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut descriptor = describe(adapter);
            descriptor.memory_hints = eframe::wgpu::MemoryHints::MemoryUsage;
            descriptor
        });
    }
    #[cfg(windows)]
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut config.wgpu_setup {
        use eframe::wgpu;
        create
            .instance_descriptor
            .backend_options
            .dx12
            .presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
        let power = create.power_preference;
        create.native_adapter_selector = Some(std::sync::Arc::new(
            move |adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| {
                let rank = |a: &wgpu::Adapter| {
                    let info = a.get_info();
                    let gpu = match (info.device_type, power) {
                        (wgpu::DeviceType::DiscreteGpu, wgpu::PowerPreference::HighPerformance)
                        | (wgpu::DeviceType::IntegratedGpu, wgpu::PowerPreference::LowPower) => 0,
                        (wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu, _) => 1,
                        (wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other, _) => 2,
                        (wgpu::DeviceType::Cpu, _) => 3,
                    };
                    // Never software rendering when a GPU works.
                    (
                        info.device_type == wgpu::DeviceType::Cpu,
                        info.backend != wgpu::Backend::Dx12,
                        gpu,
                    )
                };
                adapters
                    .iter()
                    .filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)))
                    .min_by_key(|a| rank(a))
                    .cloned()
                    .ok_or_else(|| "No graphics adapter can draw to the window".to_owned())
            },
        ));
    }
    config
}

/// The window and taskbar icon, `resources/icon.png`, decoded once.
pub(crate) fn window_icon() -> std::sync::Arc<eframe::egui::IconData> {
    static ICON: std::sync::OnceLock<std::sync::Arc<eframe::egui::IconData>> =
        std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let png = include_bytes!("../../../resources/icon.png");
        let icon = image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .map(|i| i.into_rgba8())
            .map(|i| eframe::egui::IconData {
                width: i.width(),
                height: i.height(),
                rgba: i.into_raw(),
            })
            .unwrap_or_default();
        std::sync::Arc::new(icon)
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_start_that_ended_early_has_failed() {
        let dir = std::env::temp_dir().join(format!("gpui-starting-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let marker = dir.join("Settings").join("gpui-starting");
        assert!(!GpuiStarting::take_failed(&marker), "a first start");

        let first = GpuiStarting::new(marker.clone()).unwrap();
        assert!(!GpuiStarting::take_failed(&marker), "it is under way");
        // A second copy, whose window opens first, leaves the marker alone.
        assert!(GpuiStarting::new(marker.clone()).is_none());
        assert!(marker.exists());
        first.done();
        assert!(!marker.exists() && !GpuiStarting::take_failed(&marker));

        // The process ended before its window opened: egui, once.
        drop(GpuiStarting::new(marker.clone()));
        assert!(GpuiStarting::take_failed(&marker));
        assert!(!GpuiStarting::take_failed(&marker));

        // It never ended, but it isn't getting anywhere either.
        let _stuck = GpuiStarting::new(marker.clone()).unwrap();
        let long_ago = SystemTime::now() - 2 * GpuiStarting::STUCK;
        let file = File::options().write(true).open(&marker).unwrap();
        file.set_modified(long_ago).unwrap();
        assert!(GpuiStarting::take_failed(&marker));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
