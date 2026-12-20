//! The performance log for the GPUI renderer, like egui's (`perf.rs` in
//! the app crate), so the two can be compared side by side.
//!
//! With the "Performance log" setting on (a new file in
//! `Misc/performance-logs` each start) or `CHATTERINO_PERF_LOG` set to a
//! file name, a line is written every few seconds: how often windows were
//! drawn, how long building them took, chat events, and what the image
//! store holds, after the time/CPU/memory columns and header that
//! `chatterino_session::perf_log` writes for both renderers. The keys match
//! egui's log where they mean the same thing; `renderer=gpui` tells the
//! logs apart.

use std::time::{Duration, Instant};

use chatterino_session::perf_log::{LogFile, PERF_LOG_ENV};
use chatterino_settings::{Settings, keys};

use super::ChatWindow;

/// How often a line is written.
const INTERVAL: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Counts {
    /// Windows drawn (each OS window counts).
    frames: u32,
    /// Ticks: background work woke the UI.
    ticks: u32,
    /// Time spent building windows' elements.
    draw_time: Duration,
    slowest: Duration,
    events: usize,
}

pub(super) struct PerfLog {
    file: Option<LogFile>,
    /// Set by [`PERF_LOG`]; the setting then changes nothing.
    from_env: bool,
    setting: bool,
    since: Instant,
    counts: Counts,
}

/// The rest of a line, which only the window knows.
struct Snapshot {
    channels: usize,
    messages: usize,
    focused: bool,
    /// Ready, loading, failed and the ready ones' encoded bytes.
    images: [usize; 4],
    windows: usize,
}

impl PerfLog {
    pub(super) fn from_env(settings: &Settings) -> Self {
        let file = std::env::var_os(PERF_LOG_ENV)
            .filter(|p| !p.is_empty())
            .and_then(|_| LogFile::open("gpui", true, settings));
        Self {
            from_env: file.is_some(),
            file,
            setting: false,
            since: Instant::now(),
            counts: Counts::default(),
        }
    }

    fn set_enabled(&mut self, on: bool, settings: &Settings) {
        if self.from_env || on == self.setting {
            return;
        }
        self.setting = on;
        self.file = if on {
            LogFile::open("gpui", false, settings)
        } else {
            None
        };
        self.since = Instant::now();
        self.counts = Counts::default();
    }

    /// The app is closing: the file gets its end line.
    pub(super) fn close(&mut self) {
        self.file = None;
    }

    fn enabled(&self) -> bool {
        self.file.is_some()
    }

    /// A window is about to be built; pass the result to [`Self::drawn`].
    pub(super) fn draw_start(&self) -> Option<Instant> {
        self.enabled().then(Instant::now)
    }

    pub(super) fn drawn(&mut self, started: Option<Instant>) {
        let Some(started) = started else { return };
        let took = started.elapsed();
        self.counts.frames += 1;
        self.counts.draw_time += took;
        self.counts.slowest = self.counts.slowest.max(took);
    }

    fn write(&mut self, snap: &Snapshot) {
        let elapsed = self.since.elapsed();
        let Some(file) = &mut self.file else { return };
        let counts = std::mem::take(&mut self.counts);
        self.since = Instant::now();
        let line = format_line(elapsed, &counts, snap);
        if file.write_line(&line).is_err() {
            self.file = None;
        }
    }
}

fn format_line(elapsed: Duration, counts: &Counts, snap: &Snapshot) -> String {
    let secs = elapsed.as_secs_f64().max(0.001);
    let mb = |bytes: usize| bytes as f64 / (1024.0 * 1024.0);
    let avg_ms = if counts.frames == 0 {
        0.0
    } else {
        counts.draw_time.as_secs_f64() * 1000.0 / f64::from(counts.frames)
    };
    let [ready, loading, failed, image_bytes] = snap.images;
    format!(
        "renderer=gpui fps={:.1} ticks/s={:.1} \
         draw_ms avg={avg_ms:.2} max={:.2} events/s={:.1} focused={} windows={} channels={} messages={} \
         images ready={ready} loading={loading} failed={failed} image_mb={:.1}{}",
        f64::from(counts.frames) / secs,
        f64::from(counts.ticks) / secs,
        counts.slowest.as_secs_f64() * 1000.0,
        counts.events as f64 / secs,
        snap.focused,
        snap.windows,
        snap.channels,
        snap.messages,
        mb(image_bytes),
        super::wheel::take_stats(),
    )
}

impl ChatWindow {
    /// Once per tick: follows the setting, counts, and writes a line when
    /// one is due.
    pub(super) fn perf_tick(&mut self, events: usize, cx: &gpui::App) {
        let on = self.session.settings.get(&keys::PERFORMANCE_LOG);
        self.perf.set_enabled(on, &self.session.settings);
        if !self.perf.enabled() {
            return;
        }
        self.perf.counts.ticks += 1;
        self.perf.counts.events += events;
        if self.perf.since.elapsed() < INTERVAL {
            return;
        }
        let channels = &self.session.state.channels;
        let snap = Snapshot {
            channels: channels.len(),
            messages: channels.iter().map(|c| c.messages.len()).sum(),
            focused: cx.active_window().is_some(),
            images: self.images.stats(),
            windows: self.session.layout.windows.len(),
        };
        self.perf.write(&snap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_has_rates_and_memory() {
        let counts = Counts {
            frames: 50,
            ticks: 25,
            events: 100,
            draw_time: Duration::from_millis(100),
            slowest: Duration::from_millis(7),
        };
        let snap = Snapshot {
            channels: 4,
            messages: 1000,
            focused: true,
            images: [2, 1, 0, 3 * 1024 * 1024],
            windows: 1,
        };
        let line = format_line(Duration::from_secs(5), &counts, &snap);
        assert!(
            line.starts_with("renderer=gpui fps=10.0 ticks/s=5.0"),
            "{line}"
        );
        assert!(
            line.contains("draw_ms avg=2.00 max=7.00 events/s=20.0"),
            "{line}"
        );
        assert!(line.contains("channels=4 messages=1000"), "{line}");
        assert!(line.ends_with("image_mb=3.0"), "{line}");
    }
}
