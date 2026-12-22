//! Zoom (`uiScale`, Ctrl + / Ctrl - / Ctrl 0 and the "zoom" hotkey):
//! scales the chat's text and images, the tabs, the title bar and what is
//! above each chat (its header, pinned message and polls). Like egui,
//! keyboard zoom lasts for this run, and a changed "UI scale" setting
//! replaces it.

use gpui::{Context, KeyDownEvent, Pixels, px};

use super::ChatWindow;

const MIN_ZOOM: f32 = 0.2;
const MAX_ZOOM: f32 = 10.0;
const STEP: f32 = 0.1;

/// A length at zoom 1 to pixels at `zoom`.
pub(super) fn zoomed(zoom: f32) -> impl Fn(f32) -> Pixels + Copy {
    move |length| px(length * zoom)
}

#[derive(Default)]
pub(super) struct Zoom {
    /// The zoom in use.
    factor: Option<f32>,
    /// The `uiScale` setting it was last set from.
    setting: Option<f32>,
}

impl ChatWindow {
    /// The zoom to draw with: the setting's, unless the keyboard changed
    /// it since the setting last changed.
    pub(super) fn zoom_factor(&mut self) -> f32 {
        let setting = chatterino_settings::clamped_ui_scale(&self.session.settings);
        if self.zoom.setting != Some(setting) {
            self.zoom.setting = Some(setting);
            self.zoom.factor = Some(setting);
        }
        self.zoom.factor.unwrap_or(1.0)
    }

    /// `in`, `out` or `reset` (the "zoom" hotkey's argument).
    pub(super) fn zoom_hotkey(&mut self, arg: Option<&str>, cx: &mut Context<Self>) {
        match arg {
            Some("in") => self.zoom_by(Some(STEP), cx),
            Some("out") => self.zoom_by(Some(-STEP), cx),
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
            "=" | "+" => self.zoom_by(Some(STEP), cx),
            "-" => self.zoom_by(Some(-STEP), cx),
            "0" => self.zoom_by(None, cx),
            _ => return false,
        }
        true
    }

    /// Changes the zoom by `change`, or back to 1 with `None`.
    fn zoom_by(&mut self, change: Option<f32>, cx: &mut Context<Self>) {
        let current = self.zoom_factor();
        let next = match change {
            Some(change) => ((current + change) * 10.0).round() / 10.0,
            None => 1.0,
        };
        self.zoom.factor = Some(next.clamp(MIN_ZOOM, MAX_ZOOM));
        self.load_appearance(cx);
        for view in self.splits.values() {
            view.list.remeasure();
        }
        cx.notify();
    }
}
