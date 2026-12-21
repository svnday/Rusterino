//! Highlight sounds, live toasts and the flashing taskbar button.

use gpui::Context;

use super::ChatWindow;

impl ChatWindow {
    /// `actuallyTriggerHighlights` and `notifyTwitchChannelLive`'s
    /// effects for what arrived since the last tick.
    pub(super) fn send_alerts(&mut self, cx: &mut Context<Self>) {
        // Any of the app's windows (`QApplication::focusWidget`).
        let focused = cx.active_window().is_some();
        let highlight = self.session.trigger_highlights(focused);
        let live = self.session.send_live_notifications();
        if highlight || live {
            self.send_alert(cx);
        }
    }

    /// `WindowManager::sendAlert`: flashes the window's taskbar button
    /// (until it has the focus with "Long alerts").
    fn send_alert(&self, cx: &mut Context<Self>) {
        let long = self
            .session
            .settings
            .get(&chatterino_settings::keys::LONG_ALERTS);
        if let Some(handle) = self.window_handle {
            let flashed = handle.update(cx, |_, window, _| flash(window, long));
            if let Err(err) = flashed {
                tracing::debug!("could not flash the window: {err:#}");
            }
        }
    }
}

#[cfg(windows)]
fn flash(window: &mut gpui::Window, long: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(win) = handle.as_raw()
    {
        chatterino_browser::flash_window(win.hwnd.get(), long);
    }
}

#[cfg(not(windows))]
fn flash(window: &mut gpui::Window, _long: bool) {
    window.request_attention();
}
