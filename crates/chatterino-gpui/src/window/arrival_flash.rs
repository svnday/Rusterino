//! Mentions and highlights that arrive live pulse once: a brighter copy
//! of their highlight color sits behind the row and fades out over
//! [`FLASH`], leaving the normal highlight. GPUI only (the upgrade plan's
//! "mentions flash softly"); none with Reduce motion.

use std::ops::Range;
use std::time::{Duration, Instant};

use chatterino_core::Channel;
use chatterino_core::layout::SplitId;
use chatterino_core::message_view::MessageIndex;
use gpui::{AnyElement, Rgba, div, prelude::*};

use super::ChatWindow;
use crate::message::theme_color;

/// How long a pulse takes to fade.
const FLASH: Duration = Duration::from_millis(900);

/// At most this many rows pulse at once per split (a burst of mentions
/// in a fast chat only pulses the newest).
const MAX_FLASHES: usize = 24;

/// A split's rows that are pulsing: message seq, when it came, color.
#[derive(Default)]
pub(super) struct Arrivals {
    flashes: Vec<(u64, Instant, Rgba)>,
}

impl Arrivals {
    /// Messages `range` of `index` just arrived: the highlighted live
    /// ones start pulsing.
    pub(super) fn note(&mut self, index: &MessageIndex, channel: &Channel, range: Range<usize>) {
        let now = Instant::now();
        for i in range {
            let Some(msg) = index.message(channel, i) else {
                continue;
            };
            if !msg.highlighted || msg.history {
                continue;
            }
            if let Some(c) = msg.rare.highlight_color {
                self.flashes.push((
                    index.seq(i),
                    now,
                    flash_color(theme_color([c.r, c.g, c.b, c.a])),
                ));
            }
        }
        if self.flashes.len() > MAX_FLASHES {
            let extra = self.flashes.len() - MAX_FLASHES;
            self.flashes.drain(..extra);
        }
    }

    fn prune(&mut self, now: Instant) {
        self.flashes
            .retain(|(_, at, _)| now.duration_since(*at) < FLASH);
    }

    /// How strong `seq`'s pulse is now, 1 at arrival to 0.
    fn strength(&self, seq: u64, now: Instant) -> Option<(f32, Rgba)> {
        let (_, at, color) = self.flashes.iter().find(|(s, _, _)| *s == seq)?;
        let t = now.duration_since(*at).as_secs_f32() / FLASH.as_secs_f32();
        (t < 1.0).then(|| ((1.0 - t).powi(2), *color))
    }
}

/// The highlight color lifted toward white and made fairly solid.
fn flash_color(c: Rgba) -> Rgba {
    let lift = |v: f32| v + (1.0 - v) * 0.2;
    Rgba {
        r: lift(c.r),
        g: lift(c.g),
        b: lift(c.b),
        a: 0.55,
    }
}

impl ChatWindow {
    /// Asks for the next frame while a row pulses, so the fade runs at
    /// the monitor's refresh rate; drops finished pulses.
    pub(super) fn flash_frames(&mut self) -> bool {
        let now = Instant::now();
        let mut any = false;
        for view in self.splits.values_mut() {
            view.arrivals.prune(now);
            any |= !view.arrivals.flashes.is_empty();
        }
        if any && super::polish::reduce_motion(&self.session.settings) {
            for view in self.splits.values_mut() {
                view.arrivals.flashes.clear();
            }
            return false;
        }
        any
    }

    /// `row` of `split`'s message `seq`, with its pulse behind it while
    /// one runs.
    pub(super) fn flash_row(&self, split: SplitId, seq: u64, row: AnyElement) -> AnyElement {
        let Some((strength, color)) = self
            .splits
            .get(&split)
            .and_then(|view| view.arrivals.strength(seq, Instant::now()))
        else {
            return row;
        };
        div()
            .relative()
            .child(div().absolute().inset_0().bg(Rgba {
                a: color.a * strength,
                ..color
            }))
            .child(row)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulses_fade_out() {
        let t0 = Instant::now();
        let color = flash_color(Rgba {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            a: 0.4,
        });
        let mut arrivals = Arrivals {
            flashes: vec![(7, t0, color)],
        };
        let (start, _) = arrivals.strength(7, t0).unwrap();
        assert!((start - 1.0).abs() < 1e-6);
        let (mid, _) = arrivals.strength(7, t0 + FLASH / 2).unwrap();
        assert!(mid > 0.0 && mid < 0.5);
        assert!(arrivals.strength(7, t0 + FLASH).is_none());
        assert!(arrivals.strength(8, t0).is_none());
        arrivals.prune(t0 + FLASH);
        assert!(arrivals.flashes.is_empty());
    }
}
