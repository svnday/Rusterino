//! "Hide connection messages" (Moltorino `hideConnectionMessagesAfter`):
//! the "connected", "reconnected" and "disconnected" lines disappear from
//! the chat a few seconds after they arrive.
//!
//! Hiding is a view filter, so the lines stay in the channel (and in the
//! logs). The chat state only keeps when connection lines arrived, to tell
//! the views when one of them has to go.

use std::collections::VecDeque;
use std::time::Duration;

use chrono::{DateTime, Local};

use crate::Message;

impl Message {
    /// `Message::isConnectionMessage`: "connected", "reconnected" and
    /// "disconnected" (`ConnectedMessage`, `DisconnectedMessage`).
    pub fn is_connection(&self) -> bool {
        self.kind == crate::MessageKind::System
            && (self.disconnected_marker
                || matches!(&*self.text, "connected" | "reconnected" | "disconnected"))
    }
}

/// When connection lines that haven't been hidden yet arrived.
#[derive(Debug, Default)]
pub struct ConnectionTimes {
    times: VecDeque<DateTime<Local>>,
    /// Goes up whenever a line is due to be hidden.
    epoch: u64,
}

/// The setting, at one moment: whether a view hides a connection line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionHiding {
    /// Seconds after which lines go, `None` for never (a negative setting).
    pub after: Option<u32>,
    /// [`ConnectionTimes`]' epoch: the answers change when it does.
    pub epoch: u64,
    now_ms: i64,
}

impl ConnectionHiding {
    /// What a filter's generation includes: it changes when [`Self::hides`]
    /// may answer differently for a message that was shown before.
    pub fn generation_key(&self) -> (Option<u32>, u64) {
        (self.after, self.epoch)
    }

    pub fn active(&self) -> bool {
        self.after.is_some()
    }

    pub fn hides(&self, m: &Message) -> bool {
        let Some(after) = self.after else {
            return false;
        };
        m.is_connection() && self.now_ms - m.time.timestamp_millis() >= i64::from(after) * 1000
    }
}

impl ConnectionTimes {
    /// A connection line arrived.
    pub fn record(&mut self) {
        self.times.push_back(Local::now());
    }

    /// Moves on to `now` with the setting `after_secs` (negative: never).
    /// Returns how long until the next line is due, if one is waiting.
    pub fn update(&mut self, after_secs: i32, now: DateTime<Local>) -> Option<Duration> {
        let Ok(after) = u32::try_from(after_secs) else {
            self.times.clear();
            return None;
        };
        let after = chrono::Duration::seconds(i64::from(after));
        let mut due = false;
        while self.times.front().is_some_and(|t| now - *t >= after) {
            self.times.pop_front();
            due = true;
        }
        if due {
            self.epoch += 1;
        }
        let next = *self.times.front()?;
        Some((next + after - now).to_std().unwrap_or(Duration::ZERO))
    }

    /// What views filter with now.
    pub fn hiding(&self, after_secs: i32, now: DateTime<Local>) -> ConnectionHiding {
        ConnectionHiding {
            after: u32::try_from(after_secs).ok(),
            epoch: self.epoch,
            now_ms: now.timestamp_millis(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_go_after_the_delay() {
        let mut times = ConnectionTimes::default();
        times.record();
        let start = Local::now();
        let next = times.update(10, start).unwrap();
        assert!(next <= Duration::from_secs(10));
        let before = times.hiding(10, start).epoch;
        let later = start + chrono::Duration::seconds(11);
        assert_eq!(times.update(10, later), None);
        assert_eq!(times.hiding(10, later).epoch, before + 1);

        let mut m = Message::system("connected");
        // Not a millisecond after `start`, as it can be on a slow computer.
        m.time = start;
        assert!(times.hiding(10, later).hides(&m));
        assert!(!times.hiding(10, start).hides(&m));
        assert!(times.hiding(0, start).hides(&m), "right away");
        assert!(!times.hiding(-1, later).hides(&m), "never");
        assert!(
            !times
                .hiding(0, later)
                .hides(&Message::system("Login failed"))
        );
    }

    #[test]
    fn a_negative_setting_forgets_waiting_lines() {
        let mut times = ConnectionTimes::default();
        times.record();
        assert_eq!(times.update(-1, Local::now()), None);
        assert!(times.times.is_empty());
    }
}
