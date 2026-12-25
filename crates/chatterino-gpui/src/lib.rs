//! The experimental GPUI renderer.
//!
//! Chosen with "Renderer" in the settings (restart to apply). It draws
//! the main window's tabs, their splits and the chat from the same
//! [`chatterino_session::Session`] the egui app uses. What isn't ported
//! yet (settings, most popups) needs the egui renderer;
//! "Switch to egui" in the GPUI settings restarts into it.

mod animation;
mod edit;
mod images;
mod input;
mod message;
mod pressed_key;
mod wake;
mod window;

use gpui::{App, AppContext as _};
use tokio::runtime::Handle;

/// The environment variable that overrides the "Renderer" setting:
/// `egui` or `gpui`.
pub const RENDERER_ENV: &str = "CHATTERINO_RENDERER";

/// Every window's title.
const WINDOW_TITLE: &str = "Rusterino (GPUI)";

/// Runs the app with the GPUI renderer until its window closes.
/// `on_started` is called once the window is open. Returns `false`
/// without having shown anything when GPUI can't start here.
pub fn run(
    runtime: Handle,
    extra_channels: Vec<String>,
    on_started: impl FnOnce() + 'static,
) -> bool {
    let Some(platform) = platform() else {
        tracing::error!("the GPUI renderer isn't available on this system");
        return false;
    };
    gpui::Application::with_platform(platform).run(move |cx: &mut App| {
        input::bind_keys(cx);
        // Imported fonts before any text is laid out.
        window::load_imported_fonts(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        // The app (and with it the saved layout) first: the main window
        // opens where the layout says it was.
        let app = cx.new(|cx| window::ChatWindow::new(runtime, &extra_channels, cx));
        let options = app.read(cx).main_window_options(cx);
        let opened = cx.open_window(options, move |window, cx| {
            app.update(cx, |app, cx| app.main_window_opened(window, cx));
            app
        });
        cx.activate(true);
        cx.spawn(async move |cx| match opened.await {
            Ok(_) => on_started(),
            Err(err) => {
                tracing::error!("could not open the GPUI window: {err:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    true
}

/// GPUI's backend for this system.
fn platform() -> Option<std::rc::Rc<dyn gpui::Platform>> {
    #[cfg(windows)]
    {
        match gpui_platform_windows::WindowsPlatform::new(false) {
            Ok(platform) => Some(std::rc::Rc::new(platform)),
            Err(err) => {
                tracing::error!("could not start GPUI: {err:#}");
                None
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        Some(gpui_platform_linux::current_platform(false))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}
