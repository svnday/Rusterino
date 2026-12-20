//! Wheel scrolling over a split's chat. A notch of a mouse wheel does
//! not jump: the list eases toward where the wheel pointed, one step per
//! frame, so it moves at the monitor's refresh rate (`smoothWheel`).
//! Touchpads already send small pixel steps and are applied as they come.
//! `mouseScrollMultiplier` scales both. Animation runs only while the
//! list is still moving; at rest nothing is scheduled.
//!
//! With smooth scrolling off or "Reduce motion" on, the wheel jumps.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use chatterino_core::layout::SplitId;
use chatterino_settings::keys;
use gpui::{
    App, DispatchPhase, EntityId, ListState, Pixels, ScrollDelta, Window, canvas, point,
    prelude::*, px,
};

use super::ChatWindow;

/// Time for the list to cover about two thirds of what is left.
const TAU: f32 = 0.055;
/// Longest step; a stalled frame must not teleport the list.
const MAX_DT: f32 = 0.05;
/// A line of the wheel, as GPUI's own handling counts it.
const LINE: f32 = 20.0;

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
    last: Option<Instant>,
    /// A frame is already scheduled.
    running: bool,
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

/// One frame of the animation; schedules the next while moving.
fn step(
    state: Rc<RefCell<WheelState>>,
    list: ListState,
    view: EntityId,
    window: &mut Window,
    cx: &mut App,
) {
    let finished = {
        let mut s = state.borrow_mut();
        let Some(target) = s.target else {
            s.running = false;
            return;
        };
        let now = Instant::now();
        let dt = s
            .last
            .map_or(1.0 / 60.0, |t| (now - t).as_secs_f32())
            .min(MAX_DT);
        s.last = Some(now);
        let current = top(&list);
        // Moved by something else (scrollbar drag, hotkey, new
        // messages while following): let go.
        if (current - s.pos).abs() > 2.0 {
            s.target = None;
            s.running = false;
            s.last = None;
            return;
        }
        let max = f32::from(list.max_offset_for_scrollbar().y);
        let target = target.clamp(0.0, max);
        let next = if (target - s.pos).abs() < 0.5 {
            target
        } else {
            s.pos + (target - s.pos) * (1.0 - (-dt / TAU).exp())
        };
        s.pos = next;
        set_top(&list, next);
        let done = (target - next).abs() < 0.05;
        if done {
            s.target = None;
            s.running = false;
            s.last = None;
        }
        done
    };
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
        let smooth = settings.get(&keys::SMOOTH_WHEEL) && !settings.get(&keys::REDUCE_MOTION);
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

fn wheel(
    list: ListState,
    state: Rc<RefCell<WheelState>>,
    view: EntityId,
    multiplier: f32,
    smooth: bool,
) -> gpui::AnyElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let (list, state) = (list.clone(), state.clone());
            window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture
                    || event.modifiers.control
                    || !list.viewport_bounds().contains(&event.position)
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
                    s.pos = top(&list);
                    s.last = None;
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
