//! Zoom (the `uiScale` setting; Ctrl + / Ctrl - / Ctrl 0, the "zoom"
//! hotkey and Ctrl+wheel change it): scales the chat's text and images,
//! the tabs, the title bar and what is above each chat (its header,
//! pinned message and polls).

use chatterino_settings::{ZOOM_STEP, clamped_ui_scale, wheel_zoom_step, zoom_ui};
use gpui::{
    Context, DispatchPhase, IntoElement, KeyDownEvent, Pixels, ScrollEvent, Styled, canvas, px,
};

use super::ChatWindow;

/// A length at zoom 1 to pixels at `zoom`.
pub(super) fn zoomed(zoom: f32) -> impl Fn(f32) -> Pixels + Copy {
    move |length| px(length * zoom)
}

/// How a wheel event changes a scale, held Ctrl aside.
pub(super) fn wheel_step(event: &ScrollEvent) -> Option<f32> {
    let delta = event.delta.pixel_delta(px(1.0));
    wheel_zoom_step(delta.x.as_f32(), delta.y.as_f32())
}

impl ChatWindow {
    /// `in`, `out` or `reset` (the "zoom" hotkey's argument).
    pub(super) fn zoom_hotkey(&mut self, arg: Option<&str>, cx: &mut Context<Self>) {
        match arg {
            Some("in") => self.zoom_by(Some(ZOOM_STEP), cx),
            Some("out") => self.zoom_by(Some(-ZOOM_STEP), cx),
            Some("reset") => self.zoom_by(None, cx),
            _ => {}
        }
    }

    /// Ctrl and `=`/`+`, `-` or `0`.
    pub(super) fn zoom_keys(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let m = &event.keystroke.modifiers;
        if !m.control || m.alt || m.platform {
            return false;
        }
        match event.keystroke.key.as_str() {
            "=" | "+" => self.zoom_by(Some(ZOOM_STEP), cx),
            "-" => self.zoom_by(Some(-ZOOM_STEP), cx),
            "0" => self.zoom_by(None, cx),
            _ => return false,
        }
        true
    }

    /// `BaseWindow::wheelEvent`: Ctrl+wheel anywhere in the window zooms,
    /// except over the tabs of the window `tabs`, which it switches. An
    /// element for the window's root, before what is in the window: the
    /// lists would scroll, whatever keys are held.
    pub(super) fn zoom_wheel(
        tabs: Option<u64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !event.modifiers.control {
                        return;
                    }
                    let Some(this) = this.upgrade() else { return };
                    if tabs.is_some_and(|uid| this.read(cx).over_tab_strip(uid, event.position)) {
                        return;
                    }
                    cx.stop_propagation();
                    if let Some(step) = wheel_step(event) {
                        this.update(cx, |this, _| this.change_zoom(Some(step)));
                        // Applying the settings is slow, and a touchpad
                        // sends several events a frame: once for all.
                        let this = this.downgrade();
                        window.on_next_frame(move |_, cx| {
                            this.update(cx, |this, cx| {
                                if this.settings_changed() {
                                    this.tick(cx);
                                }
                            })
                            .ok();
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// Zooms by `change`, or back to 1 with `None`, and shows it.
    fn zoom_by(&mut self, change: Option<f32>, cx: &mut Context<Self>) {
        self.change_zoom(change);
        self.tick(cx);
    }

    /// Changes the setting. Like every setting a hotkey changes, it is
    /// written when the app closes.
    fn change_zoom(&mut self, change: Option<f32>) {
        let settings = &mut self.session.settings;
        let scale = change.map_or(1.0, |change| clamped_ui_scale(settings) + change);
        zoom_ui(settings, scale);
    }
}
