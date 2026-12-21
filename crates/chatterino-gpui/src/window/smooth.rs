//! New messages slide in from the bottom (`enableSmoothScrolling` and
//! `enableSmoothScrollingNewMessages`, `scrollToBottom(animated)`): while
//! a split follows its newest messages, the list is drawn lower by what
//! just came and moves up over 150 ms. Same timing as egui.
//!
//! What came is guessed as one line per message when it arrives, and
//! corrected once the list has measured it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use chatterino_core::layout::SplitId;
use chatterino_settings::keys;
use gpui::{Context, Pixels, canvas, prelude::*, px};

use super::ChatWindow;

/// `scrollToBottom`'s animation length.
const SLIDE: Duration = Duration::from_millis(150);

/// A split's slide.
#[derive(Default)]
pub(super) struct Slide {
    state: Rc<RefCell<SlideState>>,
}

#[derive(Default)]
struct SlideState {
    /// How far down the list starts, and when.
    from: f32,
    start: Option<Instant>,
    /// The guess at what came, until the list measured it.
    guessed: Option<f32>,
    /// The list's scroll range when last drawn.
    last_max: f32,
}

impl SlideState {
    fn shift(&self) -> f32 {
        let Some(start) = self.start else {
            return 0.0;
        };
        let t = start.elapsed().as_secs_f32() / SLIDE.as_secs_f32();
        if t >= 1.0 {
            return 0.0;
        }
        // `out_cubic`.
        self.from * (1.0 - t).powi(3)
    }
}

impl Slide {
    /// Stops sliding: the list is drawn where it is.
    pub(super) fn stop(&self) {
        self.state.borrow_mut().start = None;
    }
}

impl ChatWindow {
    /// Starts sliding the splits that just got messages at the bottom;
    /// `appended` is what each got while following them.
    pub(super) fn start_slides(&mut self, cx: &mut Context<Self>) {
        let s = &self.session.settings;
        if !(s.get(&keys::ENABLE_SMOOTH_SCROLLING)
            && s.get(&keys::ENABLE_SMOOTH_SCROLLING_NEW_MESSAGES))
        {
            for view in self.splits.values_mut() {
                view.appended = 0;
            }
            return;
        }
        // One line and the row's padding.
        let line = f32::from(self.style.line_height()) + 2.0 * self.style.density.row_padding();
        let mut started = false;
        for view in self.splits.values_mut() {
            let appended = std::mem::take(&mut view.appended);
            if appended == 0 {
                continue;
            }
            let mut state = view.slide.state.borrow_mut();
            let guess = appended as f32 * line;
            // In a fast chat messages come faster than the slide ends, and
            // the shift would pile up: the newest rows would stay partly
            // below the view. Never lag more than a line and a half.
            state.from = (state.shift() + guess).min(line * 1.5);
            state.guessed = Some(guess);
            state.start = Some(Instant::now());
            started = true;
        }
        // The frames come from `animate_frames`, one per display refresh.
        if started {
            cx.notify();
        }
    }

    /// Asks for the next frame while a slide runs, so it moves at the
    /// monitor's refresh rate (a timer would cap it near 60 Hz).
    pub(super) fn slide_frames(&self) -> bool {
        self.splits
            .values()
            .any(|view| view.slide.state.borrow().shift() > 0.0)
    }

    /// How far down a split's list is drawn now.
    pub(super) fn slide_offset(&self, split: SplitId) -> Pixels {
        let Some(view) = self.splits.get(&split) else {
            return px(0.0);
        };
        let mut state = view.slide.state.borrow_mut();
        // Scrolled away: the slide stops.
        if !view.list.is_following_tail() {
            state.start = None;
        }
        px(state.shift())
    }

    /// Drawn after a split's list: corrects the guess once the list has
    /// measured what came.
    pub(super) fn slide_watch(&self, split: SplitId) -> Option<gpui::AnyElement> {
        let view = self.splits.get(&split)?;
        let list = view.list.clone();
        let state = view.slide.state.clone();
        Some(
            canvas(
                move |_, _, _| {
                    let max = f32::from(list.max_offset_for_scrollbar().y);
                    let mut state = state.borrow_mut();
                    let grew = max - state.last_max;
                    state.last_max = max;
                    if let Some(guess) = state.guessed.take()
                        && grew > 0.5
                    {
                        state.from = (state.from - guess + grew).max(0.0);
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0()
            .into_any_element(),
        )
    }
}
