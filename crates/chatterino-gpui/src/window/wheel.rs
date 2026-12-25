//! Wheel scrolling over a split's chat. A notch of a mouse wheel does
//! not jump: the list eases toward where the wheel pointed, one step per
//! frame, so it moves at the monitor's refresh rate (`smoothWheel`).
//! Touchpads already send small pixel steps and are applied as they come.
//! `mouseScrollMultiplier` scales both. Animation runs only while the
//! list is still moving; at rest nothing is scheduled.
//!
//! With smooth scrolling off or "Reduce motion" on, the wheel jumps.
//!
//! The Page Up / Page Down hotkeys (`scrollPage`) glide the same way.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use chatterino_core::layout::SplitId;
use chatterino_settings::keys;
use gpui::{
    App, DispatchPhase, EntityId, HitboxBehavior, ListOffset, ListState, Pixels, ScrollDelta,
    Window, canvas, point, prelude::*, px,
};

use super::ChatWindow;

/// Time for the list to cover about two thirds of what is left.
const TAU: f32 = 0.055;
/// Longest step; a stalled frame must not teleport the list.
const MAX_DT: f32 = 0.05;
/// A line of the wheel, as GPUI's own handling counts it.
const LINE: f32 = 20.0;

/// What the performance log reports about wheel animation, so a slow
/// feel can be told apart: frames not arriving at the monitor's rate
/// (`dt` far above the refresh interval) from frames being cheap but the
/// motion looking uneven.
#[derive(Clone, Copy, Default)]
pub(super) struct Stats {
    frames: u32,
    sum_dt: f32,
    max_dt: f32,
    over_10ms: u32,
    over_20ms: u32,
    sum_step: f32,
}

thread_local! {
    static STATS: Cell<Stats> = const { Cell::new(Stats { frames: 0, sum_dt: 0.0, max_dt: 0.0, over_10ms: 0, over_20ms: 0, sum_step: 0.0 }) };
}

/// Takes the numbers gathered since the last call, as log text (empty
/// when nothing scrolled).
pub(super) fn take_stats() -> String {
    let s = STATS.with(Cell::take);
    if s.frames == 0 {
        return String::new();
    }
    let n = s.frames as f32;
    format!(
        " wheel frames={} dt_ms avg={:.2} max={:.1} over10={} over20={} step_us avg={:.0}",
        s.frames,
        s.sum_dt * 1000.0 / n,
        s.max_dt * 1000.0,
        s.over_10ms,
        s.over_20ms,
        s.sum_step * 1_000_000.0 / n
    )
}

/// A split's wheel state.
#[derive(Default)]
pub(super) struct Wheel {
    state: Rc<RefCell<WheelState>>,
}

#[derive(Default)]
struct WheelState {
    /// Where the list is heading (distance from the top), if moving.
    target: Option<f32>,
    /// Where this animation last put the list.
    pos: f32,
    /// The same as a row and the distance into it.
    at: ListOffset,
    last: Option<Instant>,
    /// A frame is already scheduled.
    running: bool,
    /// Steps taken since the run started.
    frames_in_run: u32,
}

impl WheelState {
    /// The list is at `pos`, which is `at`, before a run or a step.
    fn put(&mut self, pos: f32, at: ListOffset) {
        self.pos = pos;
        self.at = at;
    }

    /// Whether the list is still where the last step put it, now that it
    /// is at `pos`. Rows above it can have got their real height since
    /// (after zooming, for one): then the rows in view are the same, only
    /// further from the top, and so is the target.
    fn follows(&mut self, pos: f32, at: ListOffset) -> bool {
        let moved = pos - self.pos;
        if at == self.at {
            self.pos = pos;
            self.target = self.target.map(|target| target + moved);
        }
        (pos - self.pos).abs() <= 2.0
    }
}

/// The first step of a run has no previous frame to measure against.
fn began_gap_valid(s: &WheelState, _dt: f32) -> bool {
    s.frames_in_run > 0
}

fn top(list: &ListState) -> f32 {
    let max = list.max_offset_for_scrollbar().y;
    f32::from(
        (-list.scroll_px_offset_for_scrollbar().y)
            .min(max)
            .max(px(0.0)),
    )
}

fn set_top(list: &ListState, top: f32) {
    list.set_offset_from_scrollbar(point(px(0.0), -px(top)));
}

/// How far the "scrollPage" hotkey goes (`ChannelView::scrollUpdateRequested`):
/// a page minus a line.
pub(super) fn page(list: &ListState, up: bool) -> f32 {
    let page = f32::from(list.viewport_bounds().size.height) - 20.0;
    if up { -page } else { page }
}

/// A page of a list with no [`Wheel`].
pub(super) fn scroll_page(list: &ListState, up: bool) {
    let max = f32::from(list.max_offset_for_scrollbar().y);
    set_top(list, (top(list) + page(list, up)).clamp(0.0, max.max(0.0)));
}

/// One frame of the animation; schedules the next while moving.
fn step(
    state: Rc<RefCell<WheelState>>,
    list: ListState,
    view: EntityId,
    window: &mut Window,
    cx: &mut App,
) {
    let began = Instant::now();
    let finished = {
        let mut s = state.borrow_mut();
        if s.target.is_none() {
            s.running = false;
            return;
        }
        let now = Instant::now();
        let dt = s
            .last
            .map_or(1.0 / 60.0, |t| (now - t).as_secs_f32())
            .min(MAX_DT);
        s.last = Some(now);
        let valid = began_gap_valid(&s, dt);
        s.frames_in_run += 1;
        if valid {
            STATS.with(|c| {
                let mut st = c.get();
                st.frames += 1;
                st.sum_dt += dt;
                st.max_dt = st.max_dt.max(dt);
                st.over_10ms += u32::from(dt > 0.010);
                st.over_20ms += u32::from(dt > 0.020);
                c.set(st);
            });
        }
        // Moved by something else (scrollbar drag, hotkey, new
        // messages while following): let go.
        let follows = s.follows(top(&list), list.logical_scroll_top());
        let Some(target) = s.target.filter(|_| follows) else {
            s.target = None;
            s.running = false;
            s.last = None;
            return;
        };
        let max = f32::from(list.max_offset_for_scrollbar().y);
        let target = target.clamp(0.0, max);
        let next = if (target - s.pos).abs() < 0.5 {
            target
        } else {
            s.pos + (target - s.pos) * (1.0 - (-dt / TAU).exp())
        };
        // Whole pixels: the crawl at the end of the easing would
        // otherwise move by fractions that draw as uneven steps.
        let next = if (target - next).abs() < 1.0 {
            target
        } else {
            next.round()
        };
        set_top(&list, next);
        s.put(next, list.logical_scroll_top());
        let done = (target - next).abs() < 0.05;
        if done {
            s.target = None;
            s.running = false;
            s.last = None;
        }
        done
    };
    STATS.with(|c| {
        let mut st = c.get();
        st.sum_step += began.elapsed().as_secs_f32();
        c.set(st);
    });
    cx.notify(view);
    if !finished {
        window.on_next_frame(move |window, cx| step(state, list, view, window, cx));
    }
}

impl ChatWindow {
    /// The wheel over `split`'s chat: smooth scrolling and the speed-up.
    /// None when the list's own handling is enough.
    pub(super) fn wheel_scroll(&self, split: SplitId) -> Option<gpui::AnyElement> {
        let settings = &self.session.settings;
        let multiplier = settings.get(&keys::MOUSE_SCROLL_MULTIPLIER);
        let multiplier = if multiplier > 0.0 { multiplier } else { 1.0 };
        let smooth = settings.get(&keys::SMOOTH_WHEEL) && !super::polish::reduce_motion(settings);
        if !smooth && (multiplier - 1.0).abs() < 0.01 {
            return None;
        }
        let view = self.splits.get(&split)?;
        let id = self.chats.get(&split)?.entity_id();
        Some(wheel(
            view.list.clone(),
            view.wheel.state.clone(),
            id,
            multiplier,
            smooth,
        ))
    }
}

impl ChatWindow {
    /// Moves `split`'s chat by `delta` pixels (down when positive): it
    /// glides like the wheel when smooth scrolling is on, else jumps.
    /// Reaching the bottom follows new messages again, as the scrollbar
    /// does.
    pub(super) fn glide_split(&self, split: SplitId, delta: f32) {
        let Some(view) = self.splits.get(&split) else {
            return;
        };
        let list = &view.list;
        let max = f32::from(list.max_offset_for_scrollbar().y);
        let settings = &self.session.settings;
        let smooth = settings.get(&keys::SMOOTH_WHEEL) && !super::polish::reduce_motion(settings);
        let mut s = view.wheel.state.borrow_mut();
        if !smooth {
            let from = if s.target.is_some() { s.pos } else { top(list) };
            s.target = None;
            set_top(list, (from + delta).clamp(0.0, max));
            return;
        }
        if s.target.is_none() {
            s.put(top(list), list.logical_scroll_top());
            s.last = None;
            s.frames_in_run = 0;
        }
        // Presses in a row add up, like wheel notches.
        let base = s.target.unwrap_or(s.pos);
        s.target = Some((base + delta).clamp(0.0, max));
    }
}

fn wheel(
    list: ListState,
    state: Rc<RefCell<WheelState>>,
    view: EntityId,
    multiplier: f32,
    smooth: bool,
) -> gpui::AnyElement {
    canvas(
        // Takes its place under whatever is drawn over the chat after it
        // (menus, lists, the emote picker), which scrolls itself.
        {
            let list = list.clone();
            move |_, window, _| window.insert_hitbox(list.viewport_bounds(), HitboxBehavior::Normal)
        },
        move |_, hitbox, window, _| {
            // A glide a hotkey asked for (`glide_split`) starts here,
            // where a window is at hand.
            let start = {
                let mut s = state.borrow_mut();
                let start = s.target.is_some() && !s.running;
                s.running |= start;
                start
            };
            if start {
                let (list, state) = (list.clone(), state.clone());
                window.on_next_frame(move |window, cx| step(state, list, view, window, cx));
            }
            let (list, state) = (list.clone(), state.clone());
            window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture
                    || event.modifiers.control
                    || !hitbox.should_handle_scroll(window)
                {
                    return;
                }
                let touchpad = matches!(event.delta, ScrollDelta::Pixels(_));
                let delta: Pixels = event.delta.pixel_delta(px(LINE)).y;
                let delta = f32::from(delta) * multiplier;
                if delta == 0.0 {
                    return;
                }
                let max = f32::from(list.max_offset_for_scrollbar().y);
                cx.stop_propagation();
                let mut s = state.borrow_mut();
                if !smooth || touchpad {
                    // Jump (a gesture already animates itself).
                    let from = if s.target.is_some() {
                        s.pos
                    } else {
                        top(&list)
                    };
                    s.target = None;
                    let next = (from - delta).clamp(0.0, max);
                    set_top(&list, next);
                    drop(s);
                    cx.notify(view);
                    return;
                }
                if s.target.is_none() {
                    s.put(top(&list), list.logical_scroll_top());
                    s.last = None;
                    s.frames_in_run = 0;
                }
                // Several notches in a row add up.
                let base = s.target.unwrap_or(s.pos);
                s.target = Some((base - delta).clamp(0.0, max));
                if !s.running {
                    s.running = true;
                    drop(s);
                    let (list, state) = (list.clone(), state.clone());
                    window.on_next_frame(move |window, cx| step(state, list, view, window, cx));
                }
            });
        },
    )
    .absolute()
    .size_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_goes_on_when_rows_above_get_their_real_height() {
        let row = |item_ix, offset: f32| ListOffset {
            item_ix,
            offset_in_item: px(offset),
        };
        let mut s = WheelState::default();
        s.put(500.0, row(20, 5.0));
        s.target = Some(440.0);
        // Nothing changed.
        assert!(s.follows(500.0, row(20, 5.0)));
        assert_eq!((s.pos, s.target), (500.0, Some(440.0)));
        // The rows above are 90 px taller than guessed.
        assert!(s.follows(590.0, row(20, 5.0)));
        assert_eq!((s.pos, s.target), (590.0, Some(530.0)));
        // Someone dragged the scrollbar.
        assert!(!s.follows(300.0, row(12, 0.0)));
    }
}
