//! Tab bar motion (GPUI only, the upgrade plan's "tabs slide into place;
//! the selected tab's line moves instead of jumping"):
//!
//! - When tabs open, close or move, the ones that changed place slide
//!   there over [`SLIDE`]. A resize or a new window width moves them at
//!   once: only a change in which tabs are shown, or their order, slides.
//! - When another tab is selected, its line glides over from the last
//!   selected tab (Classic tab shape; the modern shapes mark the tab
//!   itself and jump).
//!
//! Only drawing moves: clicks and drags use the real places. Reduce
//! motion turns it all off.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chatterino_core::layout::Rect;

/// How long a slide takes.
const SLIDE: Duration = Duration::from_millis(160);

/// One window's tab bar as last drawn.
#[derive(Default)]
struct Bar {
    /// Tab (or group item) uids in strip order.
    order: Vec<u64>,
    /// Where each was drawn last, and its slide: from where, since when.
    places: HashMap<u64, Place>,
    /// The selected tab's line: where it is, and its glide.
    line: Option<Place>,
    selected: Option<u64>,
}

#[derive(Clone, Copy)]
struct Place {
    to: Rect,
    from: Option<(Rect, Instant)>,
}

impl Place {
    fn at(&self, now: Instant) -> Rect {
        match self.from {
            Some((from, start)) => {
                let t = now.duration_since(start).as_secs_f32() / SLIDE.as_secs_f32();
                if t >= 1.0 {
                    self.to
                } else {
                    lerp(from, self.to, 1.0 - (1.0 - t).powi(3))
                }
            }
            None => self.to,
        }
    }

    fn moving(&self, now: Instant) -> bool {
        self.from
            .is_some_and(|(_, start)| now.duration_since(start) < SLIDE)
    }
}

fn lerp(a: Rect, b: Rect, t: f32) -> Rect {
    let mix = |x: f32, y: f32| x + (y - x) * t;
    Rect {
        x: mix(a.x, b.x),
        y: mix(a.y, b.y),
        w: mix(a.w, b.w),
        h: mix(a.h, b.h),
    }
}

/// Every window's tab bar motion.
#[derive(Default)]
pub(super) struct TabMotion {
    bars: HashMap<u64, Bar>,
}

impl TabMotion {
    /// A window's tabs are about to be drawn at `tabs` (uid, place, is
    /// selected): returns where to draw each one now.
    pub(super) fn places(
        &mut self,
        window: u64,
        tabs: &[(u64, Rect, bool)],
        animate: bool,
    ) -> Vec<Rect> {
        let now = Instant::now();
        let bar = self.bars.entry(window).or_default();
        let order: Vec<u64> = tabs.iter().map(|(uid, _, _)| *uid).collect();
        let reordered = !bar.order.is_empty() && bar.order != order;
        let mut places = HashMap::with_capacity(tabs.len());
        let mut out = Vec::with_capacity(tabs.len());
        for &(uid, rect, _) in tabs {
            let place = match bar.places.get(&uid) {
                // Still sliding to the same place.
                Some(old) if old.to == rect => *old,
                Some(old) if animate && reordered => Place {
                    to: rect,
                    from: Some((old.at(now), now)),
                },
                _ => Place {
                    to: rect,
                    from: None,
                },
            };
            let place = if animate {
                place
            } else {
                Place {
                    from: None,
                    ..place
                }
            };
            out.push(place.at(now));
            places.insert(uid, place);
        }
        // The selected tab's line glides from the last selected one.
        let selected = tabs.iter().find(|(_, _, s)| *s).map(|(uid, _, _)| *uid);
        let target = selected.and_then(|uid| places.get(&uid)).map(|p| p.to);
        bar.line = match (bar.line, target) {
            (_, None) => None,
            (Some(line), Some(to)) if animate && selected != bar.selected => Some(Place {
                to,
                from: Some((line.at(now), now)),
            }),
            (Some(line), Some(to)) if line.to == to => Some(line),
            (_, Some(to)) => Some(Place { to, from: None }),
        };
        bar.selected = selected;
        bar.order = order;
        bar.places = places;
        out
    }

    /// Where the selected tab's line is drawn while it glides; `None`
    /// once it sits on its tab (which then draws its own).
    pub(super) fn gliding_line(&self, window: u64) -> Option<Rect> {
        let line = self.bars.get(&window)?.line?;
        let now = Instant::now();
        line.moving(now).then(|| line.at(now))
    }

    /// Something is sliding: the window wants a frame per refresh.
    pub(super) fn running(&self) -> bool {
        let now = Instant::now();
        self.bars.values().any(|bar| {
            bar.line.is_some_and(|l| l.moving(now)) || bar.places.values().any(|p| p.moving(now))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f32) -> Rect {
        Rect {
            x,
            y: 0.0,
            w: 50.0,
            h: 20.0,
        }
    }

    #[test]
    fn only_reordering_slides() {
        let mut m = TabMotion::default();
        m.places(1, &[(1, r(0.0), true), (2, r(50.0), false)], true);
        // A resize: same order, new places, no slide.
        let now = m.places(1, &[(1, r(0.0), true), (2, r(60.0), false)], true);
        assert_eq!(now[1], r(60.0));
        assert!(!m.running());
        // Swapped: both slide from where they were.
        let now = m.places(1, &[(2, r(0.0), false), (1, r(60.0), true)], true);
        assert!(now[0].x > 1.0, "{:?}", now[0]);
        assert!(m.running());
    }

    #[test]
    fn selection_line_glides() {
        let mut m = TabMotion::default();
        m.places(1, &[(1, r(0.0), true), (2, r(50.0), false)], true);
        assert!(m.gliding_line(1).is_none());
        m.places(1, &[(1, r(0.0), false), (2, r(50.0), true)], true);
        let line = m.gliding_line(1).unwrap();
        assert!(line.x < 50.0);
        // Without motion it jumps.
        m.places(1, &[(1, r(0.0), true), (2, r(50.0), false)], false);
        assert!(m.gliding_line(1).is_none());
    }
}
