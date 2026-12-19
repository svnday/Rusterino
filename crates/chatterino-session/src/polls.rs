//! The UI-free part of the poll and prediction banners: the channel's
//! current poll and prediction from Twitch PubSub, and what a banner says.
//! Both renderers draw them from here.
//!
//! Ported from Moltorino's `TwitchChannel::handlePollUpdate`,
//! `handlePredictionUpdate`, `PollBanner` and `PredictionBanner`, read-only:
//! there is no voting or betting, just an "Open on Twitch" button.

use std::time::{Duration, Instant};

use chatterino_core::pinned::format_countdown;
use chatterino_core::theme::Rgba;
use chatterino_settings::keys;
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::Session;

/// How long an ended poll or resolved prediction keeps showing its result.
pub const LINGER: Duration = Duration::from_secs(60);

/// Twitch's prediction outcome colors.
pub const BLUE: Rgba = [0x38, 0x7a, 0xff, 0xff];
pub const PINK: Rgba = [0xf5, 0x00, 0x9b, 0xff];

#[derive(Debug, Clone, PartialEq)]
pub struct PollChoice {
    pub title: String,
    pub votes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Poll {
    pub id: String,
    pub title: String,
    /// `ACTIVE`, `COMPLETED`, `TERMINATED`, ...
    pub status: String,
    pub choices: Vec<PollChoice>,
    pub total_votes: u64,
    pub ends_at: Option<DateTime<Utc>>,
    /// When the poll ended, as we saw it; it hides [`LINGER`] later.
    pub ended: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub id: String,
    pub title: String,
    pub points: u64,
    pub users: u64,
    pub color: Rgba,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prediction {
    pub id: String,
    pub title: String,
    /// `ACTIVE`, `LOCKED`, `RESOLVE_PENDING`, `RESOLVED`, ...
    pub status: String,
    pub outcomes: Vec<Outcome>,
    /// When predictions close while `ACTIVE`.
    pub locks_at: Option<DateTime<Utc>>,
    pub winning_outcome_id: Option<String>,
    /// When it was resolved, as we saw it; it hides [`LINGER`] later.
    pub ended: Option<Instant>,
}

/// What a PubSub message did to a channel's poll or prediction.
#[derive(Debug, Clone, PartialEq)]
pub enum Change<T> {
    Set(T),
    Remove,
    Ignore,
}

fn str_at<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
}

fn u64_at(v: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| {
        let v = v.get(*k)?;
        v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
    })
}

fn time_at(v: &Value, keys: &[&str]) -> Option<DateTime<Utc>> {
    str_at(v, keys)
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&Utc))
}

/// `handlePollUpdate`. `current` is the channel's poll so far: a
/// `POLL_END` without details ends it.
pub fn parse_poll(kind: &str, data: &Value, current: Option<&Poll>, now: Instant) -> Change<Poll> {
    if kind == "POLL_ARCHIVE" {
        return Change::Remove;
    }
    let poll = data.get("poll").filter(|p| p.is_object()).unwrap_or(data);
    let ending = matches!(kind, "POLL_COMPLETE" | "POLL_TERMINATE" | "POLL_END");
    let id = str_at(poll, &["poll_id", "id"]).unwrap_or_default();
    let title = str_at(poll, &["title"]).unwrap_or_default();
    let choices: Vec<PollChoice> = poll
        .get("choices")
        .and_then(Value::as_array)
        .map(|choices| {
            choices
                .iter()
                .map(|c| PollChoice {
                    title: str_at(c, &["title"]).unwrap_or_default().to_owned(),
                    votes: c
                        .get("votes")
                        .and_then(|v| u64_at(v, &["total"]).or_else(|| v.as_u64()))
                        .unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    if id.is_empty() || title.is_empty() || choices.is_empty() {
        return match current {
            Some(current) if ending => {
                let mut poll = current.clone();
                poll.status = "COMPLETED".into();
                poll.ended.get_or_insert(now);
                Change::Set(poll)
            }
            _ => Change::Ignore,
        };
    }
    let status = str_at(poll, &["status"])
        .unwrap_or(if ending { "COMPLETED" } else { "ACTIVE" })
        .to_owned();
    let active = status == "ACTIVE" && !ending;
    let ends_at = if active {
        u64_at(poll, &["remaining_duration_milliseconds"])
            .and_then(|ms| chrono::Duration::try_milliseconds(ms as i64))
            .map(|left| Utc::now() + left)
            .or_else(|| {
                let start = time_at(poll, &["started_at", "created_at"])?;
                let secs = u64_at(poll, &["duration_seconds"])?;
                Some(start + chrono::Duration::seconds(secs as i64))
            })
            .or_else(|| time_at(poll, &["ends_at"]))
    } else {
        None
    };
    let total_votes = poll
        .get("votes")
        .and_then(|v| u64_at(v, &["total"]))
        .unwrap_or_else(|| choices.iter().map(|c| c.votes).sum());
    let ended = (!active).then(|| {
        current
            .filter(|c| c.id == id)
            .and_then(|c| c.ended)
            .unwrap_or(now)
    });
    Change::Set(Poll {
        id: id.to_owned(),
        title: title.to_owned(),
        status,
        choices,
        total_votes,
        ends_at,
        ended,
    })
}

/// `handlePredictionUpdate`.
pub fn parse_prediction(
    kind: &str,
    data: &Value,
    current: Option<&Prediction>,
    now: Instant,
) -> Change<Prediction> {
    let event = data.get("event").filter(|e| e.is_object()).unwrap_or(data);
    let status = str_at(event, &["status"]).unwrap_or(match kind {
        "event-locked" => "LOCKED",
        "event-resolved" => "RESOLVED",
        "event-canceled" => "CANCELED",
        _ => "ACTIVE",
    });
    if kind == "event-canceled" || status.starts_with("CANCEL") {
        return Change::Remove;
    }
    let id = str_at(event, &["id"]).unwrap_or_default();
    let outcomes = event
        .get("outcomes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if id.is_empty() || outcomes.is_empty() {
        return Change::Ignore;
    }
    let count = outcomes.len();
    let outcomes = outcomes
        .iter()
        .enumerate()
        .map(|(i, o)| Outcome {
            id: str_at(o, &["id"]).unwrap_or_default().to_owned(),
            title: str_at(o, &["title"]).unwrap_or_default().to_owned(),
            points: u64_at(o, &["total_points"]).unwrap_or(0),
            users: u64_at(o, &["total_users"]).unwrap_or(0),
            color: match str_at(o, &["color"]) {
                Some("PINK") => PINK,
                Some(_) => BLUE,
                None if count == 2 && i == 1 => PINK,
                None => BLUE,
            },
        })
        .collect();
    let locks_at = (status == "ACTIVE")
        .then(|| {
            let created = time_at(event, &["created_at"])?;
            let window = u64_at(event, &["prediction_window_seconds"])?;
            Some(created + chrono::Duration::seconds(window as i64))
        })
        .flatten();
    let resolved = status == "RESOLVED";
    let ended = resolved.then(|| {
        current
            .filter(|c| c.id == id)
            .and_then(|c| c.ended)
            .unwrap_or(now)
    });
    Change::Set(Prediction {
        id: id.to_owned(),
        title: str_at(event, &["title"]).unwrap_or_default().to_owned(),
        status: status.to_owned(),
        outcomes,
        locks_at,
        winning_outcome_id: str_at(event, &["winning_outcome_id"]).map(str::to_owned),
        ended,
    })
}

/// `1234` -> `1.2K`, like Twitch.
pub fn compact(n: u64) -> String {
    let f = n as f64;
    if n >= 1_000_000 {
        format!("{:.1}M", f / 1_000_000.0).replace(".0M", "M")
    } else if n >= 1_000 {
        format!("{:.1}K", f / 1_000.0).replace(".0K", "K")
    } else {
        n.to_string()
    }
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", compact(n), if n == 1 { one } else { many })
}

/// One choice or outcome in a banner.
#[derive(Debug, Clone, PartialEq)]
pub struct BannerRow {
    pub label: String,
    /// "42% · 120 votes".
    pub detail: String,
    /// Its share, 0 to 1.
    pub fraction: f32,
    /// The bar's color; `None` for the theme's accent.
    pub color: Option<Rgba>,
    /// The poll's leader once it ended, or the prediction's winner.
    pub winner: bool,
}

/// What a poll or prediction banner says.
#[derive(Debug, Clone, PartialEq)]
pub struct PollBanner {
    /// Tells banners apart for hiding them: `poll:<id>` or
    /// `prediction:<id>`.
    pub key: String,
    /// "Poll" or "Prediction".
    pub heading: &'static str,
    /// "⏱ 01:23", "Locked", "Ended", ...
    pub status: String,
    pub title: String,
    pub rows: Vec<BannerRow>,
    /// "1.2K votes", "52K points · 120 predictors".
    pub footer: String,
    /// The channel's page, for "Open on Twitch".
    pub url: String,
}

fn left(at: Option<DateTime<Utc>>) -> Option<Duration> {
    at.and_then(|end| (end - Utc::now()).to_std().ok())
}

pub fn poll_banner(poll: &Poll, channel: &str) -> PollBanner {
    let total = poll
        .total_votes
        .max(poll.choices.iter().map(|c| c.votes).sum());
    let best = poll.choices.iter().map(|c| c.votes).max().unwrap_or(0);
    let status = if poll.ended.is_some() {
        if poll.status == "TERMINATED" {
            "Ended early".to_owned()
        } else {
            "Ended".to_owned()
        }
    } else {
        left(poll.ends_at).map_or_else(
            || "Live".to_owned(),
            |l| format!("\u{23F1} {}", format_countdown(l)),
        )
    };
    PollBanner {
        key: format!("poll:{}", poll.id),
        heading: "Poll",
        status,
        title: poll.title.clone(),
        rows: poll
            .choices
            .iter()
            .map(|c| {
                let fraction = if total == 0 {
                    0.0
                } else {
                    c.votes as f32 / total as f32
                };
                BannerRow {
                    label: c.title.clone(),
                    detail: format!(
                        "{}% \u{00B7} {}",
                        (fraction * 100.0).round(),
                        plural(c.votes, "vote", "votes")
                    ),
                    fraction,
                    color: None,
                    winner: poll.ended.is_some() && best > 0 && c.votes == best,
                }
            })
            .collect(),
        footer: plural(total, "vote", "votes"),
        url: format!("https://www.twitch.tv/{channel}"),
    }
}

pub fn prediction_banner(prediction: &Prediction, channel: &str) -> PollBanner {
    let points: u64 = prediction.outcomes.iter().map(|o| o.points).sum();
    let users: u64 = prediction.outcomes.iter().map(|o| o.users).sum();
    let status = match prediction.status.as_str() {
        "RESOLVED" => "Result".to_owned(),
        "RESOLVE_PENDING" => "Waiting for result".to_owned(),
        "LOCKED" => "Locked".to_owned(),
        _ => left(prediction.locks_at).map_or_else(
            || "Open".to_owned(),
            |l| format!("\u{23F1} {}", format_countdown(l)),
        ),
    };
    PollBanner {
        key: format!("prediction:{}", prediction.id),
        heading: "Prediction",
        status,
        title: prediction.title.clone(),
        rows: prediction
            .outcomes
            .iter()
            .map(|o| {
                let fraction = if points == 0 {
                    0.0
                } else {
                    o.points as f32 / points as f32
                };
                let ratio = if o.points == 0 {
                    String::new()
                } else {
                    format!(" \u{00B7} 1:{:.2}", points as f64 / o.points as f64)
                };
                BannerRow {
                    label: o.title.clone(),
                    detail: format!(
                        "{}% \u{00B7} {} pts{ratio} \u{00B7} {}",
                        (fraction * 100.0).round(),
                        compact(o.points),
                        plural(o.users, "user", "users")
                    ),
                    fraction,
                    color: Some(o.color),
                    winner: prediction.winning_outcome_id.as_deref() == Some(o.id.as_str()),
                }
            })
            .collect(),
        footer: format!(
            "{} \u{00B7} {}",
            plural(points, "point", "points"),
            plural(users, "predictor", "predictors")
        ),
        url: format!("https://www.twitch.tv/{channel}"),
    }
}

impl Session {
    /// The channel's poll and prediction banners, newest state, and asks to
    /// draw again when their countdown ticks or they go away. Empty when
    /// the setting is off.
    pub fn poll_banners(&mut self, channel: &str) -> Vec<PollBanner> {
        let now = Instant::now();
        self.services.expire_polls(channel, now);
        if !self.settings.get(&keys::SHOW_POLL_BANNERS) {
            return Vec::new();
        }
        let mut banners = Vec::new();
        let mut wake = None::<Duration>;
        let mut wake_at = |d: Duration| {
            wake = Some(wake.map_or(d, |w| w.min(d)));
        };
        if let Some(p) = self.services.prediction(channel) {
            match p.ended {
                Some(at) => wake_at((at + LINGER).saturating_duration_since(now)),
                None => {
                    if let Some(l) = left(p.locks_at) {
                        wake_at(Duration::from_millis(u64::from(l.subsec_millis().max(1))));
                    }
                }
            }
            banners.push(prediction_banner(p, channel));
        }
        if let Some(p) = self.services.current_poll(channel) {
            match p.ended {
                Some(at) => wake_at((at + LINGER).saturating_duration_since(now)),
                None => {
                    if let Some(l) = left(p.ends_at) {
                        wake_at(Duration::from_millis(u64::from(l.subsec_millis().max(1))));
                    }
                }
            }
            banners.push(poll_banner(p, channel));
        }
        if let Some(wake) = wake {
            self.repaint.request_repaint_after(wake);
        }
        banners
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn poll_json(status: &str) -> Value {
        json!({"poll": {
            "poll_id": "p1",
            "title": "Best emote?",
            "status": status,
            "started_at": "2026-12-19T22:00:00Z",
            "duration_seconds": 120,
            "remaining_duration_milliseconds": 61_000,
            "choices": [
                {"choice_id": "a", "title": "KEKW", "votes": {"total": 30}},
                {"choice_id": "b", "title": "OMEGALUL", "votes": {"total": 10}},
            ],
            "votes": {"total": 40},
        }})
    }

    #[test]
    fn parses_polls() {
        let now = Instant::now();
        let Change::Set(poll) = parse_poll("POLL_UPDATE", &poll_json("ACTIVE"), None, now) else {
            panic!("no poll");
        };
        assert_eq!(poll.choices.len(), 2);
        assert_eq!(poll.total_votes, 40);
        assert!(poll.ended.is_none());
        let banner = poll_banner(&poll, "forsen");
        assert_eq!(banner.rows[0].detail, "75% \u{00B7} 30 votes");
        assert!(banner.status.starts_with('\u{23F1}'));
        assert!(!banner.rows[0].winner);
        assert_eq!(banner.url, "https://www.twitch.tv/forsen");

        let Change::Set(done) =
            parse_poll("POLL_COMPLETE", &poll_json("COMPLETED"), Some(&poll), now)
        else {
            panic!("no poll");
        };
        assert_eq!(done.ended, Some(now));
        let banner = poll_banner(&done, "forsen");
        assert_eq!(banner.status, "Ended");
        assert!(banner.rows[0].winner && !banner.rows[1].winner);

        // A bare POLL_END ends the current poll.
        let Change::Set(ended) = parse_poll("POLL_END", &json!({}), Some(&poll), now) else {
            panic!("no poll");
        };
        assert!(ended.ended.is_some());
        assert_eq!(
            parse_poll("POLL_END", &json!({}), None, now),
            Change::Ignore
        );
        assert_eq!(
            parse_poll("POLL_ARCHIVE", &json!({}), None, now),
            Change::Remove
        );
    }

    #[test]
    fn parses_predictions() {
        let now = Instant::now();
        let data = json!({"event": {
            "id": "e1",
            "title": "Will he win?",
            "status": "LOCKED",
            "created_at": "2026-12-19T22:00:00Z",
            "prediction_window_seconds": 60,
            "outcomes": [
                {"id": "o1", "title": "Yes", "color": "BLUE", "total_points": 3000, "total_users": 3},
                {"id": "o2", "title": "No", "color": "PINK", "total_points": 1000, "total_users": 1},
            ],
        }});
        let Change::Set(p) = parse_prediction("event-locked", &data, None, now) else {
            panic!("no prediction");
        };
        let banner = prediction_banner(&p, "forsen");
        assert_eq!(banner.status, "Locked");
        assert_eq!(banner.rows[1].color, Some(PINK));
        assert_eq!(
            banner.rows[0].detail,
            "75% \u{00B7} 3K pts \u{00B7} 1:1.33 \u{00B7} 3 users"
        );
        assert_eq!(banner.footer, "4K points \u{00B7} 4 predictors");

        let mut resolved = data.clone();
        resolved["event"]["status"] = json!("RESOLVED");
        resolved["event"]["winning_outcome_id"] = json!("o2");
        let Change::Set(r) = parse_prediction("event-resolved", &resolved, Some(&p), now) else {
            panic!("no prediction");
        };
        assert!(r.ended.is_some());
        let banner = prediction_banner(&r, "forsen");
        assert!(banner.rows[1].winner && !banner.rows[0].winner);
        assert_eq!(
            parse_prediction("event-canceled", &data, Some(&p), now),
            Change::Remove
        );
    }

    #[test]
    fn compacts_numbers() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1_000), "1K");
        assert_eq!(compact(1_250), "1.2K");
        assert_eq!(compact(2_500_000), "2.5M");
    }
}
