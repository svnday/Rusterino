//! The input box's live parts: the background flash when our own message
//! arrives (`pulseTextInputOnSelfMessage`, `triggerSelfMessageReceived`)
//! and slow mode's countdown (`showSendWaitTimer`, `ui_.sendWaitStatus`).
//! Same rules as egui's `SplitInput`.

use std::cell::Cell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use chatterino_core::layout::SplitId;
use chatterino_settings::keys;
use gpui::{Context, Div, Rgba, SharedString, div, prelude::*, px};

use super::{ChatWindow, split_channel_name};
use crate::message::theme_color;

/// How long the pulse takes (`backgroundColorAnimation`).
const PULSE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct InputLive {
    /// Each split's channel and its own-message count when last looked.
    seen: HashMap<SplitId, (String, u64)>,
    /// When each split's pulse started.
    pulses: HashMap<SplitId, Instant>,
    /// A redraw is coming for the countdown.
    wait_wake: Cell<bool>,
}

/// `highlightEasingFunction`: 1 is the normal background, 0 the pulse
/// color. It drops to the pulse color quickly, then fades back.
fn pulse_easing(progress: f32) -> f32 {
    if progress <= 0.1 {
        1.0 - (10.0 * progress).powi(3)
    } else {
        1.0 + ((20.0 / 9.0) * (0.5 * progress - 0.5)).powi(3)
    }
}

fn mix(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: from.r + (to.r - from.r) * t,
        g: from.g + (to.g - from.g) * t,
        b: from.b + (to.b - from.b) * t,
        a: from.a + (to.a - from.a) * t,
    }
}

impl ChatWindow {
    /// `Split`'s `messageAddedToChannel`: starts a split's pulse when
    /// our own message arrived in its channel.
    pub(super) fn watch_input_pulses(&mut self, cx: &mut Context<Self>) {
        let on = self
            .session
            .settings
            .get(&keys::PULSE_TEXT_INPUT_ON_SELF_MESSAGE);
        let splits: Vec<(SplitId, String)> = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| window.tabs.iter())
            .flat_map(|tab| tab.splits.splits())
            .filter_map(|split| Some((split.id, split_channel_name(split)?)))
            .collect();
        let mut started = false;
        let mut seen = HashMap::new();
        for (id, name) in splits {
            let Some(count) = self.session.state.channel(&name).map(|c| c.own_messages) else {
                continue;
            };
            if on
                && let Some((was_name, was)) = self.input_live.seen.get(&id)
                && *was_name == name
                && count > *was
            {
                self.input_live.pulses.insert(id, Instant::now());
                started = true;
            }
            seen.insert(id, (name, count));
        }
        self.input_live.seen = seen;
        if started {
            // Redraw through the pulse.
            cx.spawn(async move |this, cx| {
                let end = Instant::now() + PULSE;
                while Instant::now() < end {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
                let _ = this.update(cx, |this, cx| {
                    let now = Instant::now();
                    this.input_live
                        .pulses
                        .retain(|_, start| now.duration_since(*start) < PULSE);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// The input box's background, mid-pulse.
    pub(super) fn input_background(&self, split: SplitId) -> Rgba {
        let input = &self.theme.splits.input;
        let normal = theme_color(input.background);
        let Some(start) = self.input_live.pulses.get(&split) else {
            return normal;
        };
        let t = start.elapsed().as_secs_f32() / PULSE.as_secs_f32();
        if t >= 1.0 {
            return normal;
        }
        mix(theme_color(input.background_pulse), normal, pulse_easing(t))
    }

    /// `ui_.sendWaitStatus`: slow mode's countdown, redrawn each second
    /// while it shows.
    pub(super) fn send_wait(&self, channel: &str, cx: &mut Context<Self>) -> Option<Div> {
        if !self.session.settings.get(&keys::SHOW_SEND_WAIT_TIMER) {
            return None;
        }
        let text = self
            .session
            .state
            .channel(channel)?
            .send_wait_text(Instant::now())?;
        if !self.input_live.wait_wake.replace(true) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |this, cx| {
                    this.input_live.wait_wake.set(false);
                    cx.notify();
                });
            })
            .detach();
        }
        let tip = vec![(None, SharedString::from("Time until you can chat again"))];
        Some(
            div().flex_none().pl(px(6.0)).child(
                div()
                    .id(SharedString::from(format!("send-wait-{channel}")))
                    .text_size(px(11.0))
                    .text_color(theme_color(self.theme.messages.text_colors.system))
                    .tooltip(crate::message::tooltip(tip))
                    .child(SharedString::from(text)),
            ),
        )
    }
}
