//! Streamer mode (`singletons/StreamerMode.cpp`): whether it is on, and
//! on Windows a thread that looks for streaming software (OBS, XSplit,
//! ...) when `/streamerMode/enabled` is "Automatic".
//!
//! [`is_active`] is what the C++ `getStreamerMode()->isEnabled()` is;
//! [`hides`] is `isEnabled() && getSettings()->streamerModeX`. What decides
//! lives in `chatterino_core::streamer_mode`.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{OnceLock, mpsc};

use chatterino_core::streamer_mode::{self as model, CheckSchedule, Mode};
use chatterino_settings::enums::StreamerModeSetting;
use chatterino_settings::{Setting, Settings, keys};

/// What the last check found (`enabled_` while detecting).
static DETECTED: AtomicBool = AtomicBool::new(false);
/// The timer's skip counter.
static SCHEDULE: CheckSchedule = CheckSchedule::new();
/// The setting the detection thread was last told about, as `mode_id`.
static SENT_MODE: AtomicU8 = AtomicU8::new(u8::MAX);
/// Tells the detection thread the setting changed (`settingChanged`).
static WAKE: OnceLock<mpsc::Sender<Mode>> = OnceLock::new();

fn mode_of(setting: StreamerModeSetting) -> Mode {
    match setting {
        StreamerModeSetting::Disabled => Mode::Disabled,
        StreamerModeSetting::Enabled => Mode::Enabled,
        StreamerModeSetting::DetectStreamingSoftware => Mode::DetectStreamingSoftware,
    }
}

fn setting_of(mode: Mode) -> StreamerModeSetting {
    match mode {
        Mode::Disabled => StreamerModeSetting::Disabled,
        Mode::Enabled => StreamerModeSetting::Enabled,
        Mode::DetectStreamingSoftware => StreamerModeSetting::DetectStreamingSoftware,
    }
}

fn mode_id(mode: Mode) -> u8 {
    match mode {
        Mode::Disabled => 0,
        Mode::Enabled => 1,
        Mode::DetectStreamingSoftware => 2,
    }
}

/// `IStreamerMode::isEnabled`.
pub fn is_active(settings: &Settings) -> bool {
    let mode = mode_of(settings.get(&keys::ENABLE_STREAMER_MODE));
    SCHEDULE.mark_queried();
    if SENT_MODE.swap(mode_id(mode), Ordering::Relaxed) != mode_id(mode)
        && let Some(wake) = WAKE.get()
    {
        // The thread is gone only when the app is closing.
        let _ = wake.send(mode);
    }
    model::is_active(mode, DETECTED.load(Ordering::Relaxed))
}

/// Streamer mode is on and the streamer mode option `key` is set.
pub fn hides(settings: &Settings, key: &Setting<bool>) -> bool {
    settings.get(key) && is_active(settings)
}

/// The `setStreamerMode` hotkey.
pub fn apply_hotkey(settings: &mut Settings, argument: Option<&str>) {
    match model::hotkey_mode(argument, is_active(settings)) {
        Ok(mode) => settings.set_for_good(&keys::ENABLE_STREAMER_MODE, setting_of(mode)),
        Err(err) => tracing::warn!("{err}"),
    }
}

/// `StreamerMode::start`: starts looking for streaming software on
/// Windows. `ctx` is asked to repaint when what was found changes.
pub fn start(ctx: &crate::Repaint) {
    if !cfg!(windows) || WAKE.get().is_some() {
        return;
    }
    let (tx, rx) = mpsc::channel();
    if WAKE.set(tx).is_err() {
        return;
    }
    // Send the setting again on the next `is_active`.
    SENT_MODE.store(u8::MAX, Ordering::Relaxed);
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("StreamerMode".to_owned())
        .spawn(move || run(&rx, &ctx));
    if let Err(err) = spawned {
        tracing::warn!("could not start the streamer mode thread: {err}");
    }
}

/// The thread: a 20 second timer while detecting, stopped otherwise.
fn run(rx: &mpsc::Receiver<Mode>, ctx: &crate::Repaint) {
    // `setEnabled`: wakes the UI when the state changes.
    let set_enabled = |enabled: bool| {
        if DETECTED.swap(enabled, Ordering::Relaxed) != enabled {
            ctx.request_repaint();
        }
    };
    // A failed or timed out listing keeps what was found last.
    let check = || {
        if let Some(found) = broadcaster_software_active() {
            set_enabled(found);
        }
    };
    let mut mode = Mode::Disabled;
    loop {
        let next = if mode == Mode::DetectStreamingSoftware {
            rx.recv_timeout(model::CHECK_INTERVAL)
        } else {
            rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        match next {
            Ok(new) => {
                if new != mode {
                    mode = new;
                    // `settingChanged`.
                    match mode {
                        Mode::Disabled => set_enabled(false),
                        Mode::Enabled => set_enabled(true),
                        Mode::DetectStreamingSoftware => check(),
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if SCHEDULE.tick() {
                    check();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// `isBroadcasterSoftwareActive`: whether a process of streaming
/// software runs, or `None` when the processes couldn't be listed. The
/// processes are listed by `tasklist` (like `pgrep` on Linux in C++),
/// since this crate has no unsafe code for the Win32 API.
#[cfg(windows)]
fn broadcaster_software_active() -> Option<bool> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// `CREATE_NO_WINDOW`: no console window flashes up.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    /// C++ gives `pgrep` a second; `tasklist` is slower.
    const TIMEOUT: Duration = Duration::from_secs(5);

    let child = Command::new("tasklist")
        .args(["/NH", "/FO", "CSV"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(err) => {
            tracing::warn!("streamer mode: could not run tasklist: {err}");
            return None;
        }
    };
    // Read on another thread so a full pipe can't block `tasklist`.
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stdout, &mut out);
        out
    });
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(status)) => {
                tracing::warn!("streamer mode: tasklist failed: {status}");
                return None;
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                tracing::warn!("streamer mode: tasklist timed out");
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = reader.join().ok()?;
    Some(model::tasklist_has_broadcaster(&String::from_utf8_lossy(
        &out,
    )))
}

/// Streaming software is only looked for on Windows.
#[cfg(not(windows))]
fn broadcaster_software_active() -> Option<bool> {
    Some(false)
}
