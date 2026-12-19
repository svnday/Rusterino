//! Animated emotes and badges drawn by us instead of GPUI's `img`, which
//! only animates while its window is the active one. Chatterino animates
//! in every window unless "animations only when focused" is on
//! (`animationsWhenFocused`), and plays every copy of an emote in step
//! (one clock for all, like `Image::frames` advancing on a shared timer).
//!
//! Each animated image asks for a redraw when its next frame is due,
//! instead of every display frame.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, Corners, IntoElement, Styled, Window, canvas};

/// Schedules a redraw after the given time.
pub type Schedule = Rc<dyn Fn(Duration, &mut App)>;

struct State {
    schedule: Schedule,
    /// `animateEmotes`.
    enabled: bool,
    /// `animationsWhenFocused`.
    when_focused: bool,
    /// The shared clock.
    epoch: Instant,
    /// When the redraw already asked for comes.
    pending: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Called once, with how to redraw the chat windows later.
pub fn init(schedule: Schedule) {
    STATE.with_borrow_mut(|state| {
        *state = Some(State {
            schedule,
            enabled: true,
            when_focused: false,
            epoch: Instant::now(),
            pending: None,
        });
    });
}

/// The settings: `animateEmotes` and `animationsWhenFocused`.
pub fn set_playing(enabled: bool, when_focused: bool) {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            state.enabled = enabled;
            state.when_focused = when_focused;
        }
    });
}

/// The redraw asked for has happened.
pub fn fired() {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state
            && state.pending.is_some_and(|at| at <= Instant::now())
        {
            state.pending = None;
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
pub fn frame_now(delays: &[Duration], window: &Window, cx: &mut App) -> usize {
    if delays.len() < 2 {
        return 0;
    }
    let request = STATE.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        let playing = state.enabled && (!state.when_focused || window.is_window_active());
        if !playing {
            return Some((0, None));
        }
        let (frame, wait) = frame_at(delays, state.epoch.elapsed());
        let due = Instant::now() + wait;
        let schedule = match state.pending {
            // One redraw serves every image due by then.
            Some(at) if at <= due => None,
            _ => {
                state.pending = Some(due);
                Some(state.schedule.clone())
            }
        };
        Some((frame, schedule.map(|s| (s, wait))))
    });
    match request {
        Some((frame, schedule)) => {
            if let Some((schedule, wait)) = schedule {
                schedule(wait, cx);
            }
            frame
        }
        None => 0,
    }
}

/// `image`, filling its parent, animated by the shared clock.
pub fn image(image: Arc<gpui::Image>) -> impl IntoElement {
    canvas(
        move |_, window, cx| image.use_render_image(window, cx),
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
