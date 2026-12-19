//! Pausing a split's chat (`ChannelView::pause`, `updatePauses`): while
//! the pointer moves over it (`pauseOnHoverDuration`), while the "Pause
//! while holding a key" modifier is held, and briefly on a press with
//! "Double click to open links". While paused the split keeps showing
//! what it had and new messages wait. Same rules as egui.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use chatterino_core::layout::SplitId;
use chatterino_core::pause::{self, PauseReason, Pauses};
use chatterino_settings::keys;
use gpui::{Context, Modifiers};

use super::ChatWindow;

/// The clock pauses are timed on, in seconds.
fn now() -> f64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64()
}

/// Whether a split is paused now, with the pause modifier `held` or
/// not.
pub(super) fn paused(pauses: &mut Pauses, held: bool) -> bool {
    if held {
        pauses.pause(PauseReason::KeyboardModifier, None);
    } else {
        pauses.unpause(PauseReason::KeyboardModifier);
    }
    pauses.update(now())
}

impl ChatWindow {
    /// The pointer moved over `split`'s chat.
    pub(super) fn chat_hovered(&mut self, split: SplitId, cx: &mut Context<Self>) {
        let duration = self.session.settings.get(&keys::PAUSE_ON_HOVER_DURATION);
        if let Some(view) = self.splits.get_mut(&split) {
            view.pauses.hover(duration, now());
        }
        self.wake_at_pause_end(split, cx);
    }

    /// The pointer left `split`'s chat.
    pub(super) fn chat_left(&mut self, split: SplitId, cx: &mut Context<Self>) {
        if let Some(view) = self.splits.get_mut(&split) {
            view.pauses.unpause(PauseReason::Mouse);
        }
        self.sync_views(cx);
        cx.notify();
    }

    /// `mousePressEvent`: with "Double click to open links" a press
    /// pauses the chat briefly.
    pub(super) fn chat_pressed(&mut self, split: SplitId, cx: &mut Context<Self>) {
        if !chatterino_session::link_info::options().double_click_only {
            return;
        }
        if let Some(view) = self.splits.get_mut(&split) {
            view.pauses.pause(
                PauseReason::DoubleClick,
                Some(now() + pause::DOUBLE_CLICK_PAUSE),
            );
        }
        self.wake_at_pause_end(split, cx);
    }

    /// The modifier keys changed in a window.
    pub(super) fn pause_modifiers_changed(&mut self, modifiers: Modifiers, cx: &mut Context<Self>) {
        let held = crate::message::only_modifier_held(
            self.session.settings.get(&keys::PAUSE_CHAT_MODIFIER),
            modifiers,
        );
        if held != self.pause_modifier_held {
            self.pause_modifier_held = held;
            self.sync_views(cx);
            cx.notify();
        }
    }

    /// Catches up when the pause ends.
    fn wake_at_pause_end(&mut self, split: SplitId, cx: &mut Context<Self>) {
        let Some(end) = self.splits.get(&split).and_then(|v| v.pauses.next_end()) else {
            return;
        };
        let after = Duration::from_secs_f64((end - now()).max(0.0) + 0.01);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |this, cx| {
                this.sync_views(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
