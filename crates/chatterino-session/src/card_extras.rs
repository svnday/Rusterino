//! Moltorino's user card extras, without a UI: the "aka" name history
//! popup (with its cache on disk) and the "Logs view" of the user's
//! logged messages in the channel. Both come from logs.zonian.dev and
//! are only asked for when the user clicks their buttons.
//!
//! Ported from Moltorino's `TwitchNameHistory.cpp`, `TwitchUserLogs.cpp`
//! and `UserLogsView.cpp`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chatterino_providers::zonian::{LogPage, NAME_HISTORY_LIMIT, NameRecord, Period};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};

/// One row of the "aka" popup: a login and when it was used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameHistoryEntry {
    pub login: String,
    /// When it was first seen, e.g. `Jun 22, 2026`, or `Unknown`.
    pub from: String,
    /// When it was last seen, or `Present` for the current login.
    pub to: String,
}

/// The "aka" button's state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum NameHistory {
    /// Not asked for yet.
    #[default]
    Idle,
    Loading,
    Loaded(Vec<NameHistoryEntry>),
    Failed,
}

impl NameHistory {
    /// The button's text: `...` while loading.
    pub fn button_label(&self) -> &'static str {
        if matches!(self, Self::Loading) {
            "..."
        } else {
            "aka"
        }
    }

    /// `updateNameHistoryButton`'s tooltip.
    pub fn tooltip(&self, have_user_id: bool) -> &'static str {
        match self {
            _ if !have_user_id => "Name history loads after Twitch profile data.",
            Self::Loading => "Fetching name history...",
            Self::Loaded(entries) if entries.is_empty() => "No name history found",
            _ => "Show name history",
        }
    }

    /// What the popup says instead of rows, if anything.
    pub fn status(&self) -> Option<&'static str> {
        match self {
            Self::Idle | Self::Loading => Some("Fetching name history..."),
            Self::Failed => Some("Could not load name history"),
            Self::Loaded(entries) if entries.is_empty() => Some("No name history found"),
            Self::Loaded(_) => None,
        }
    }

    /// The popup's footer when the list was cut off.
    pub fn limit_note(&self) -> Option<String> {
        match self {
            Self::Loaded(entries) if entries.len() >= NAME_HISTORY_LIMIT => {
                Some(format!("Showing latest {NAME_HISTORY_LIMIT} names"))
            }
            _ => None,
        }
    }
}

fn parse_time(iso: &str) -> Option<DateTime<Utc>> {
    let iso = iso.trim();
    if iso.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|t| t.with_timezone(&Utc))
        .or_else(|| {
            NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|t| t.and_utc())
        })
}

/// `formatNameHistoryDateOrUnknown`: `Jun 22, 2026` in local time.
fn format_date(iso: &str) -> String {
    parse_time(iso).map_or_else(
        || "Unknown".to_owned(),
        |t| t.with_timezone(&Local).format("%b %-d, %Y").to_string(),
    )
}

/// `parseNameHistory`: newest first. The login seen last is the current
/// one and runs to `Present`; the oldest login's start is `Unknown`, as
/// the service can't know when it was created.
pub fn name_history_entries(
    records: &[NameRecord],
    requested_login: &str,
) -> Vec<NameHistoryEntry> {
    let current = records
        .iter()
        .filter_map(|r| parse_time(&r.last_seen).map(|t| (t, &r.login)))
        .max_by_key(|(t, _)| *t)
        .map_or_else(|| requested_login.trim().to_lowercase(), |(_, l)| l.clone());
    let mut entries = Vec::new();
    let mut added_current = false;
    for (i, record) in records.iter().enumerate().rev() {
        let from = format_date(&record.first_seen);
        if record.login.eq_ignore_ascii_case(&current) && !added_current {
            added_current = true;
            entries.push(NameHistoryEntry {
                login: record.login.clone(),
                from,
                to: "Present".to_owned(),
            });
        } else {
            entries.push(NameHistoryEntry {
                login: record.login.clone(),
                from: if i == 0 { "Unknown".to_owned() } else { from },
                to: format_date(&record.last_seen),
            });
        }
        if entries.len() >= NAME_HISTORY_LIMIT {
            break;
        }
    }
    entries
}

/// `NAME_HISTORY_CACHE_TTL_DAYS`.
const CACHE_TTL_SECS: i64 = 21 * 24 * 60 * 60;
/// `NAME_HISTORY_MAX_CACHED_USERS`.
const CACHE_MAX_USERS: usize = 256;
const CACHE_VERSION: u32 = 1;
const CACHE_FILE: &str = "twitch-name-history.json";
const CACHE_MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedHistory {
    current_login: String,
    /// Unix seconds.
    fetched_at: i64,
    entries: Vec<NameHistoryEntry>,
}

#[derive(Default, Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    histories: HashMap<String, CachedHistory>,
}

/// Name histories already fetched, by user ID, kept for 21 days in
/// `Cache/twitch-name-history.json`.
#[derive(Clone)]
pub struct NameHistoryCache {
    inner: Arc<Mutex<Option<CacheFile>>>,
    path: Option<PathBuf>,
}

impl Default for NameHistoryCache {
    fn default() -> Self {
        Self::at(
            chatterino_core::paths::Paths::new(None)
                .ok()
                .map(|p| p.cache.join(CACHE_FILE)),
        )
    }
}

impl NameHistoryCache {
    /// A cache kept in `path`, or only in memory.
    pub fn at(path: Option<PathBuf>) -> Self {
        Self {
            inner: Arc::default(),
            path,
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut CacheFile) -> R) -> R {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let file = inner.get_or_insert_with(|| self.load());
        f(file)
    }

    fn load(&self) -> CacheFile {
        let Some(path) = &self.path else {
            return CacheFile::default();
        };
        let fits = std::fs::metadata(path).is_ok_and(|m| m.len() <= CACHE_MAX_BYTES);
        let file = fits
            .then(|| std::fs::read(path).ok())
            .flatten()
            .and_then(|data| serde_json::from_slice::<CacheFile>(&data).ok())
            .filter(|f| f.version == CACHE_VERSION);
        let mut file = file.unwrap_or_default();
        let now = Utc::now().timestamp();
        file.histories.retain(|_, h| fresh(h, now));
        file
    }

    /// `getCachedTwitchNameHistory`: a fresh history whose current login
    /// is still `login` (a rename since makes it stale).
    pub fn get(&self, user_id: &str, login: &str) -> Option<Vec<NameHistoryEntry>> {
        let now = Utc::now().timestamp();
        self.with(|file| {
            file.histories
                .get(user_id.trim())
                .filter(|h| fresh(h, now) && h.current_login.eq_ignore_ascii_case(login.trim()))
                .map(|h| h.entries.clone())
        })
    }

    /// `cacheNameHistory`: remembers it and rewrites the file.
    pub fn insert(&self, user_id: &str, login: &str, entries: &[NameHistoryEntry]) {
        let now = Utc::now().timestamp();
        let data = self.with(|file| {
            file.version = CACHE_VERSION;
            file.histories.retain(|_, h| fresh(h, now));
            file.histories.insert(
                user_id.trim().to_owned(),
                CachedHistory {
                    current_login: login.trim().to_lowercase(),
                    fetched_at: now,
                    entries: entries.to_vec(),
                },
            );
            // The oldest go first.
            while file.histories.len() > CACHE_MAX_USERS {
                let oldest = file
                    .histories
                    .iter()
                    .min_by_key(|(_, h)| h.fetched_at)
                    .map(|(id, _)| id.clone());
                match oldest {
                    Some(id) => file.histories.remove(&id),
                    None => break,
                };
            }
            serde_json::to_vec(file).ok()
        });
        if let (Some(path), Some(data)) = (&self.path, data) {
            let tmp = path.with_extension("json.tmp");
            let written = std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, path));
            if let Err(err) = written {
                tracing::warn!("could not save name history cache: {err}");
            }
        }
    }
}

fn fresh(history: &CachedHistory, now: i64) -> bool {
    // Not from the future either (a clock that was wrong).
    history.fetched_at <= now + 5 * 60 && now - history.fetched_at <= CACHE_TTL_SECS
}

/// A request's state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Load<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(t) => Some(t),
            _ => None,
        }
    }
}

/// A search over all of the user's logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSearch {
    pub query: String,
    pub offset: usize,
    pub page: Load<LogPage>,
}

/// The card's "Logs view" (`UserLogsView`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserLogs {
    /// Shown instead of the recent messages.
    pub shown: bool,
    /// Newest first.
    pub periods: Load<Vec<Period>>,
    /// Index into the periods.
    pub selected: usize,
    /// The selected period's messages, oldest first.
    pub page: Load<LogPage>,
    /// Set by "Search all history"; the filter box is its query.
    pub search: Option<LogSearch>,
    /// The filter box: narrows the period's messages as you type.
    pub filter: String,
    /// Bumped whenever a page arrives, for the lines' cache.
    pub generation: u64,
    /// [`Self::lines`] as last worked out, and for what.
    cache: Option<(LinesKey, Arc<Vec<LogLine>>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LinesKey {
    generation: u64,
    filter: String,
    search: Option<(String, usize)>,
    selected: usize,
}

/// One line of the logs view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Local time, e.g. `2026-06-22 14:34`.
    pub time: String,
    /// UTC date, for the web link (`messageUrl`).
    pub utc_date: String,
    pub text: String,
}

/// `[2026-06-22 12:34:56]` (UTC) in local time.
fn local_time(utc: &str) -> String {
    NaiveDateTime::parse_from_str(utc, "%Y-%m-%d %H:%M:%S").map_or_else(
        |_| utc.to_owned(),
        |t| {
            Local
                .from_utc_datetime(&t)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        },
    )
}

impl UserLogs {
    pub fn selected_period(&self) -> Option<Period> {
        self.periods.ready()?.get(self.selected).copied()
    }

    /// Whether "Older" and "Newer" can move.
    pub fn can_go_older(&self) -> bool {
        self.search.is_none()
            && self
                .periods
                .ready()
                .is_some_and(|p| self.selected + 1 < p.len())
    }

    pub fn can_go_newer(&self) -> bool {
        self.search.is_none() && self.selected > 0 && self.periods.ready().is_some()
    }

    /// The lines to show, oldest at the top: the period's, narrowed by
    /// the filter, or the search's results. Worked out again only when
    /// something changed.
    pub fn lines(&mut self) -> Arc<Vec<LogLine>> {
        let key = LinesKey {
            generation: self.generation,
            filter: self.filter.trim().to_lowercase(),
            search: self.search.as_ref().map(|s| (s.query.clone(), s.offset)),
            selected: self.selected,
        };
        if let Some((cached, lines)) = &self.cache
            && *cached == key
        {
            return lines.clone();
        }
        let lines = Arc::new(self.compute_lines());
        self.cache = Some((key, lines.clone()));
        lines
    }

    fn compute_lines(&self) -> Vec<LogLine> {
        let (page, filter) = match &self.search {
            Some(search) => (search.page.ready(), ""),
            None => (self.page.ready(), self.filter.trim()),
        };
        let Some(page) = page else {
            return Vec::new();
        };
        let filter = filter.to_lowercase();
        let mut lines: Vec<LogLine> = page
            .messages
            .iter()
            .filter(|m| filter.is_empty() || m.text.to_lowercase().contains(&filter))
            .map(|m| LogLine {
                time: local_time(&m.timestamp),
                utc_date: m.timestamp.get(..10).unwrap_or_default().to_owned(),
                text: m.text.clone(),
            })
            .collect();
        if self.search.is_some() {
            // Search results come newest first.
            lines.reverse();
        }
        lines
    }

    /// `updateStatus`: what the view says above its list.
    pub fn status(&mut self) -> String {
        if let Some(search) = &self.search {
            return match &search.page {
                Load::Idle | Load::Loading => {
                    format!("Searching all logs for \"{}\"...", search.query)
                }
                Load::Failed(err) => err.clone(),
                Load::Ready(page) if page.messages.is_empty() => {
                    format!("No messages match \"{}\".", search.query)
                }
                Load::Ready(page) => format!(
                    "{} {} matching \"{}\"{}",
                    page.messages.len(),
                    if page.messages.len() == 1 {
                        "message"
                    } else {
                        "messages"
                    },
                    search.query,
                    if page.has_more {
                        " (showing newest)"
                    } else {
                        ""
                    }
                ),
            };
        }
        let shown = if matches!(self.page, Load::Ready(_)) && !self.filter.trim().is_empty() {
            self.lines().len()
        } else {
            0
        };
        match (&self.periods, &self.page) {
            (Load::Idle | Load::Loading, _) => "Finding available logs...".to_owned(),
            (Load::Failed(err), _) | (_, Load::Failed(err)) => err.clone(),
            (Load::Ready(p), _) if p.is_empty() => "No logs found for this user here.".to_owned(),
            (_, Load::Idle | Load::Loading) => "Loading logs...".to_owned(),
            (_, Load::Ready(page)) if page.messages.is_empty() => {
                "No messages in this period.".to_owned()
            }
            (_, Load::Ready(page)) => {
                if self.filter.trim().is_empty() {
                    format!("{} messages", page.messages.len())
                } else {
                    format!("{shown} of {} messages", page.messages.len())
                }
            }
        }
    }

    /// Whether a request failed, for the Retry button.
    pub fn failed(&self) -> bool {
        matches!(self.periods, Load::Failed(_))
            || matches!(self.page, Load::Failed(_))
            || self
                .search
                .as_ref()
                .is_some_and(|s| matches!(s.page, Load::Failed(_)))
    }
}

/// A failed logs request's message.
pub fn logs_error(err: &chatterino_providers::FetchError) -> String {
    match err {
        chatterino_providers::FetchError::NotFound => {
            "No logs found for this user here.".to_owned()
        }
        chatterino_providers::FetchError::Json(_) => {
            "The log service returned invalid data.".to_owned()
        }
        chatterino_providers::FetchError::Http(e) if e.is_timeout() => {
            "The log service took too long to answer.".to_owned()
        }
        chatterino_providers::FetchError::Http(_) => "Could not reach the log service.".to_owned(),
    }
}

/// `messageUrl`: the day on lurkology.com.
pub fn lurkology_day_url(channel: &str, utc_date: &str) -> String {
    format!(
        "https://lurkology.com/logs?c={}&d={utc_date}",
        channel.trim().to_lowercase()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_providers::zonian::LogMessage;

    fn record(login: &str, first: &str, last: &str) -> NameRecord {
        NameRecord {
            login: login.into(),
            first_seen: first.into(),
            last_seen: last.into(),
        }
    }

    #[test]
    fn names_newest_first_with_present_and_unknown() {
        let entries = name_history_entries(
            &[
                record("skyyislive", "2019-01-01T00:00:00Z", "2020-11-14T12:00:00Z"),
                record("skyhatesu", "2020-11-14T12:00:00Z", "2021-07-05T12:00:00Z"),
                record(
                    "abocado_o",
                    "2026-06-22T12:00:00.123456Z",
                    "2026-12-19T12:00:00Z",
                ),
            ],
            "abocado_o",
        );
        let logins: Vec<_> = entries.iter().map(|e| e.login.as_str()).collect();
        assert_eq!(logins, ["abocado_o", "skyhatesu", "skyyislive"]);
        assert_eq!(entries[0].to, "Present");
        assert_eq!(entries[2].from, "Unknown");
        assert_ne!(entries[1].from, "Unknown");
        assert!(name_history_entries(&[], "x").is_empty());
    }

    #[test]
    fn name_history_labels() {
        assert_eq!(NameHistory::Loading.button_label(), "...");
        assert_eq!(NameHistory::Idle.button_label(), "aka");
        assert_eq!(
            NameHistory::Loaded(vec![]).tooltip(true),
            "No name history found"
        );
        assert_eq!(
            NameHistory::Idle.tooltip(false),
            "Name history loads after Twitch profile data."
        );
        assert_eq!(
            NameHistory::Loaded(vec![]).status(),
            Some("No name history found")
        );
    }

    #[test]
    fn cache_round_trips_and_checks_login() {
        let dir = std::env::temp_dir().join(format!("namehist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CACHE_FILE);
        let entries = vec![NameHistoryEntry {
            login: "a".into(),
            from: "Unknown".into(),
            to: "Present".into(),
        }];
        NameHistoryCache::at(Some(path.clone())).insert("1", "A", &entries);
        let cache = NameHistoryCache::at(Some(path));
        assert_eq!(cache.get("1", "a"), Some(entries));
        assert_eq!(cache.get("1", "renamed"), None);
        assert_eq!(cache.get("2", "a"), None);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn logs_filter_and_status() {
        let page = LogPage {
            messages: vec![
                LogMessage {
                    timestamp: "2026-06-22 12:00:00".into(),
                    text: "Hello chat".into(),
                },
                LogMessage {
                    timestamp: "2026-06-22 12:01:00".into(),
                    text: "ahh".into(),
                },
            ],
            has_more: false,
        };
        let mut logs = UserLogs {
            periods: Load::Ready(vec![
                Period {
                    year: 2026,
                    month: 6,
                    day: None,
                },
                Period {
                    year: 2026,
                    month: 5,
                    day: None,
                },
            ]),
            page: Load::Ready(page.clone()),
            ..Default::default()
        };
        assert_eq!(logs.status(), "2 messages");
        assert!(logs.can_go_older());
        assert!(!logs.can_go_newer());
        logs.filter = "HELLO".into();
        assert_eq!(logs.lines().len(), 1);
        assert_eq!(logs.lines()[0].utc_date, "2026-06-22");
        assert_eq!(logs.status(), "1 of 2 messages");
        logs.search = Some(LogSearch {
            query: "ahh".into(),
            offset: 0,
            page: Load::Ready(LogPage {
                messages: page.messages.iter().rev().cloned().collect(),
                has_more: true,
            }),
        });
        // Oldest at the top, whatever the filter says.
        assert_eq!(logs.lines()[0].text, "Hello chat");
        assert_eq!(
            logs.status(),
            "2 messages matching \"ahh\" (showing newest)"
        );
        assert!(!logs.can_go_older());
    }
}
