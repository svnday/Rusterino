//! Animated emotes and badges drawn by us instead of GPUI's `img`, which
//! only animates while its window is the active one. Chatterino animates
//! in every window unless "animations only when focused" is on
//! (`animationsWhenFocused`), and plays every copy of an emote in step
//! (one clock for all, like `Image::frames` advancing on a shared timer).
//!
//! Redraws are timed by the window's own frames (vsync), not by timers:
//! on each frame the window shows, we look whether a drawn animation has
//! a new frame by then, and redraw only if so and no more than 30 times
//! a second (egui's `MIN_WAKE`, Chatterino's `GIFTimer`). Timers asked
//! for each next frame lost about a third of the frames: a redraw that
//! came late pushed the next one back, and Windows timers are coarse.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, Corners, IntoElement, Styled, Window, canvas};

/// Redraws the views (by `EntityId::as_u64`) that drew a frame that has
/// a newer one now.
pub type Redraw = Rc<dyn Fn(&mut App, &[u64])>;

/// No more redraws than this for animations.
const MIN_REDRAW: Duration = Duration::from_millis(30);

/// With "full frame rate" on: just enough to skip a second redraw within
/// one frame of a 120 Hz monitor. Frames are never shorter than 20 ms
/// (`frame_delay`), so every frame of an animation gets drawn.
const MIN_REDRAW_FULL: Duration = Duration::from_millis(7);

/// A frame that changes this soon counts as changed: the window shows
/// what is drawn a little later.
const AHEAD: Duration = Duration::from_millis(4);

/// Frames with nothing to animate before the frame watch stops.
const IDLE_FRAMES: u32 = 60;

struct State {
    redraw: Redraw,
    /// `animateEmotes`.
    enabled: bool,
    /// `animationsWhenFocused`.
    when_focused: bool,
    /// `emotesFullFrameRate`: no 30 fps cap.
    full_rate: bool,
    /// The shared clock.
    epoch: Instant,
    /// When the first animation each view drew shows its next frame.
    /// A view that is drawn again from the last frame (cached) keeps
    /// its entry until then.
    changes: HashMap<u64, Instant>,
    last_redraw: Instant,
    /// A window's frames are being watched: when it last saw one.
    watching: Option<Instant>,
    /// Frames in a row with nothing to animate.
    idle: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Called once, with how to redraw the chat windows.
pub fn init(redraw: Redraw) {
    STATE.with_borrow_mut(|state| {
        *state = Some(State {
            redraw,
            enabled: true,
            when_focused: false,
            full_rate: false,
            epoch: Instant::now(),
            changes: HashMap::new(),
            last_redraw: Instant::now(),
            watching: None,
            idle: 0,
        });
    });
}

/// The settings: `animateEmotes`, `animationsWhenFocused` and
/// `emotesFullFrameRate`.
pub fn set_playing(enabled: bool, when_focused: bool, full_rate: bool) {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            state.enabled = enabled;
            state.when_focused = when_focused;
            state.full_rate = full_rate;
        }
    });
}

/// What to do on a window frame.
#[derive(Debug, PartialEq, Eq)]
enum OnFrame {
    Redraw(Vec<u64>),
    Watch,
    Stop,
}

/// A window frame came: redraw when a drawn animation has a new frame
/// by now, keep watching while one will, stop after a while with none.
fn on_frame(state: &mut State, now: Instant) -> OnFrame {
    state.watching = Some(now);
    let due: Vec<u64> = state
        .changes
        .iter()
        .filter(|(_, at)| **at <= now + AHEAD)
        .map(|(view, _)| *view)
        .collect();
    let min_redraw = if state.full_rate {
        MIN_REDRAW_FULL
    } else {
        MIN_REDRAW
    };
    if !due.is_empty() && now >= state.last_redraw + min_redraw {
        // Drawing them again says when their next frames are.
        for view in &due {
            state.changes.remove(view);
        }
        state.last_redraw = now;
        state.idle = 0;
        OnFrame::Redraw(due)
    } else if !state.changes.is_empty() {
        OnFrame::Watch
    } else {
        state.idle += 1;
        if state.idle >= IDLE_FRAMES {
            state.watching = None;
            state.idle = 0;
            OnFrame::Stop
        } else {
            OnFrame::Watch
        }
    }
}

/// Watches `window`'s frames until there is nothing to animate.
fn watch_frames(window: &Window) {
    window.on_next_frame(|window, cx| {
        let step = STATE.with_borrow_mut(|state| {
            let state = state.as_mut()?;
            Some((on_frame(state, Instant::now()), state.redraw.clone()))
        });
        match step {
            Some((OnFrame::Redraw(views), redraw)) => {
                redraw(cx, &views);
                watch_frames(window);
            }
            Some((OnFrame::Watch, _)) => watch_frames(window),
            Some((OnFrame::Stop, _)) | None => {}
        }
    });
}

/// Which frame shows now, and how long until the next one.
fn frame_at(delays: &[Duration], elapsed: Duration) -> (usize, Duration) {
    let total: Duration = delays.iter().sum();
    if total.is_zero() {
        return (0, Duration::from_millis(100));
    }
    let mut t = Duration::from_nanos((elapsed.as_nanos() % total.as_nanos()) as u64);
    for (i, delay) in delays.iter().enumerate() {
        if t < *delay {
            return (i, *delay - t);
        }
        t -= *delay;
    }
    (0, delays[0])
}

/// Like browsers, Chatterino plays frames of 10 ms or less at 100 ms,
/// and none faster than 20 ms (`readFrames` in `Image.cpp`).
pub(crate) fn frame_delay(delay: image::Delay) -> Duration {
    let (numer, denom) = delay.numer_denom_ms();
    let ms = u64::from(numer) / u64::from(denom.max(1));
    Duration::from_millis(if ms <= 10 { 100 } else { ms.max(20) })
}

/// The frame to draw in `window` now; asks for a redraw when the next
/// one is due.
fn current_frame(data: &gpui::RenderImage, window: &Window, cx: &mut App) -> usize {
    let count = data.frame_count();
    if count < 2 {
        return 0;
    }
    let delays: Vec<Duration> = (0..count).map(|i| frame_delay(data.delay(i))).collect();
    frame_now(&delays, window, cx)
}

/// The frame of an animation with these frame `delays` to draw in
/// `window` now, by the shared clock; asks for a redraw when the next
/// one is due.
pub fn frame_now(delays: &[Duration], window: &Window, _cx: &mut App) -> usize {
    if delays.len() < 2 {
        return 0;
    }
    let (frame, watch) = STATE.with_borrow_mut(|state| {
        let Some(state) = state.as_mut() else {
            return (0, false);
        };
        let playing = state.enabled && (!state.when_focused || window.is_window_active());
        if !playing {
            return (0, false);
        }
        let (frame, wait) = frame_at(delays, state.epoch.elapsed());
        let now = Instant::now();
        let change = now + wait;
        // The view being drawn: a chat list, or the window itself.
        let view = window.current_view().as_u64();
        let entry = state.changes.entry(view).or_insert(change);
        *entry = (*entry).min(change);
        state.idle = 0;
        // Watch this window's frames unless another window's are being
        // watched (and still come: a minimized window gets none).
        let watched = state
            .watching
            .is_some_and(|seen| now.duration_since(seen) < Duration::from_millis(250));
        if !watched {
            state.watching = Some(now);
        }
        (frame, !watched)
    });
    if watch {
        watch_frames(window);
    }
    frame
}

/// `image`, filling its parent, animated by the shared clock.
pub fn image(image: Arc<gpui::Image>) -> impl IntoElement {
    canvas(
        move |_, window, cx| {
            let data = image.clone().use_render_image(window, cx)?;
            // Counted toward the image budget (images.rs).
            crate::images::note_decoded(&image, &data);
            Some(data)
        },
        |bounds, data, window, cx| {
            let Some(data) = data else { return };
            let frame = current_frame(&data, window, cx);
            let _ = window.paint_image(bounds, bounds, Corners::default(), data, frame, false);
        },
    )
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_follow_the_clock() {
        let delays = [Duration::from_millis(100), Duration::from_millis(50)];
        assert_eq!(
            frame_at(&delays, Duration::ZERO),
            (0, Duration::from_millis(100))
        );
        assert_eq!(
            frame_at(&delays, Duration::from_millis(120)),
            (1, Duration::from_millis(30))
        );
        // Loops.
        assert_eq!(
            frame_at(&delays, Duration::from_millis(160)),
            (0, Duration::from_millis(90))
        );
    }

    #[test]
    fn frames_redraw_at_most_30_times_a_second() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut state = State {
            redraw: Rc::new(|_, _| {}),
            enabled: true,
            when_focused: false,
            full_rate: false,
            epoch: t0,
            changes: HashMap::from([(1, t0 + ms(10))]),
            last_redraw: t0,
            watching: None,
            idle: 0,
        };
        // Not due yet.
        assert_eq!(on_frame(&mut state, t0 + ms(5)), OnFrame::Watch);
        // Due, but too soon after the last redraw.
        assert_eq!(on_frame(&mut state, t0 + ms(20)), OnFrame::Watch);
        assert_eq!(on_frame(&mut state, t0 + ms(33)), OnFrame::Redraw(vec![1]));
        // Nothing drawn since: stops after a while.
        let stops = (0..IDLE_FRAMES).map(|i| on_frame(&mut state, t0 + ms(40 + u64::from(i))));
        assert_eq!(stops.last(), Some(OnFrame::Stop));
    }

    #[test]
    fn full_frame_rate_redraws_every_due_frame() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut state = State {
            redraw: Rc::new(|_, _| {}),
            enabled: true,
            when_focused: false,
            full_rate: true,
            epoch: t0,
            changes: HashMap::from([(1, t0 + ms(20))]),
            last_redraw: t0,
            watching: None,
            idle: 0,
        };
        // A 20 ms frame is drawn on the first window frame after it is due
        // (a 60 Hz frame at 17 ms counts: it shows a little later), not
        // held back to 30 ms.
        assert_eq!(on_frame(&mut state, t0 + ms(17)), OnFrame::Redraw(vec![1]));
    }

    #[test]
    fn tiny_delays_are_slowed_like_chatterino() {
        assert_eq!(
            frame_delay(image::Delay::from_numer_denom_ms(10, 1)),
            Duration::from_millis(100)
        );
        assert_eq!(
            frame_delay(image::Delay::from_numer_denom_ms(40, 1)),
            Duration::from_millis(40)
        );
        assert_eq!(
            frame_delay(image::Delay::from_numer_denom_ms(15, 1)),
            Duration::from_millis(20)
        );
    }
}
