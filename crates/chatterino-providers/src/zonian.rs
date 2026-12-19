//! logs.zonian.dev, a public Twitch chat log service: a user's past
//! logins (name history) and their logged messages in a channel.
//!
//! Ported from Moltorino's `providers/twitch/TwitchNameHistory.cpp` and
//! `providers/twitch/TwitchUserLogs.cpp`. Dates are kept as the service
//! sends them; formatting them is the caller's job.

use serde_json::Value;

use crate::{FetchError, get_text};

pub const API_BASE: &str = "https://logs.zonian.dev";
/// `TWITCH_NAME_HISTORY_LIMIT`: the most names a card lists.
pub const NAME_HISTORY_LIMIT: usize = 50;
/// `LOG_PAGE_SIZE`: the most messages asked for per period.
pub const LOG_PAGE_SIZE: usize = 20_000;
/// `SEARCH_PAGE_SIZE`: the most search results asked for at once.
pub const SEARCH_PAGE_SIZE: usize = 2_000;

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// One login a user had, and when the service saw it first and last
/// (ISO 8601, possibly empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameRecord {
    pub login: String,
    pub first_seen: String,
    pub last_seen: String,
}

/// `parseNameHistory`'s input: the service's array of
/// `{user_login, first_timestamp, last_timestamp}`, oldest first.
pub fn parse_name_history(root: &Value) -> Result<Vec<NameRecord>, FetchError> {
    let Some(items) = root.as_array() else {
        return Err(FetchError::NotFound);
    };
    let field = |item: &Value, name: &str| {
        item.get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    Ok(items
        .iter()
        .filter_map(|item| {
            let login = field(item, "user_login").to_lowercase();
            (!login.is_empty()).then(|| NameRecord {
                login,
                first_seen: field(item, "first_timestamp"),
                last_seen: field(item, "last_timestamp"),
            })
        })
        .collect())
}

/// `fetchTwitchNameHistoryByUserId`: `GET /namehistory/{user id}`.
pub async fn get_name_history(
    client: &reqwest::Client,
    user_id: &str,
) -> Result<Vec<NameRecord>, FetchError> {
    let url = url(&["namehistory", user_id.trim()], &[])?;
    let text = get_text(client, url.as_str(), |r| {
        r.timeout(TIMEOUT).header("Accept", "application/json")
    })
    .await?;
    parse_name_history(&serde_json::from_str(&text)?)
}

/// A month, or a day, that has logs (`twitch_user_logs::Period`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Period {
    pub year: i32,
    pub month: u32,
    pub day: Option<u32>,
}

impl Period {
    /// `Period::key`: `2026-06` or `2026-06-22`.
    pub fn key(&self) -> String {
        match self.day {
            Some(day) => format!("{:04}-{:02}-{day:02}", self.year, self.month),
            None => format!("{:04}-{:02}", self.year, self.month),
        }
    }

    /// `Period::label`: `June 2026`, or `June 22, 2026` for a day.
    pub fn label(&self) -> String {
        const MONTHS: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        let month = MONTHS[(self.month as usize).clamp(1, 12) - 1];
        match self.day {
            Some(day) => format!("{month} {day}, {}", self.year),
            None => format!("{month} {}", self.year),
        }
    }
}

fn json_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `parseAvailablePeriods`: `{"availableLogs": [{year, month, day?}]}`,
/// newest first, without duplicates or invalid dates.
pub fn parse_periods(root: &Value) -> Result<Vec<Period>, FetchError> {
    let Some(items) = root.get("availableLogs").and_then(Value::as_array) else {
        return Err(FetchError::NotFound);
    };
    let mut periods: Vec<Period> = items
        .iter()
        .filter_map(|item| {
            let year = json_int(item.get("year"))?;
            let month = json_int(item.get("month"))?;
            if !(2000..=2200).contains(&year) || !(1..=12).contains(&month) {
                return None;
            }
            let (year, month) = (year as i32, month as u32);
            let day = match item.get("day") {
                None | Some(Value::Null) => None,
                value => {
                    let day = json_int(value)?;
                    if day < 1 || day > i64::from(days_in_month(year, month)) {
                        return None;
                    }
                    Some(day as u32)
                }
            };
            Some(Period { year, month, day })
        })
        .collect();
    periods.sort_by(|a, b| b.cmp(a));
    periods.dedup();
    Ok(periods)
}

/// One logged message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogMessage {
    /// UTC, `YYYY-MM-DD HH:MM:SS`.
    pub timestamp: String,
    pub text: String,
}

/// A period's, or a search's, messages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogPage {
    pub messages: Vec<LogMessage>,
    /// A search found more than [`SEARCH_PAGE_SIZE`] results.
    pub has_more: bool,
}

/// `parseTextPage`: lines like `[2026-06-22 12:34:56] #channel user: text`.
/// Lines in another shape are skipped; a page of only those is an error.
pub fn parse_text_page(text: &str) -> Result<LogPage, FetchError> {
    let mut page = LogPage::default();
    let mut saw_line = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        saw_line = true;
        if let Some(message) = parse_line(line) {
            page.messages.push(message);
        }
    }
    if saw_line && page.messages.is_empty() {
        return Err(FetchError::NotFound);
    }
    Ok(page)
}

fn parse_line(line: &str) -> Option<LogMessage> {
    let rest = line.strip_prefix('[')?;
    let timestamp = rest.get(..19)?;
    let rest = rest.get(19..)?.strip_prefix("] #")?;
    let valid = timestamp.char_indices().all(|(i, c)| match i {
        4 | 7 => c == '-',
        10 => c == ' ',
        13 | 16 => c == ':',
        _ => c.is_ascii_digit(),
    });
    if !valid {
        return None;
    }
    let (_channel, rest) = rest.split_once(' ')?;
    let (_user, text) = rest.split_once(": ")?;
    if text.is_empty() {
        return None;
    }
    Some(LogMessage {
        timestamp: timestamp.to_owned(),
        text: text.replace(['\r', '\n'], " "),
    })
}

fn login(s: &str) -> String {
    s.trim().to_lowercase()
}

fn url(path_segments: &[&str], query: &[(&str, String)]) -> Result<reqwest::Url, FetchError> {
    let mut url = reqwest::Url::parse(API_BASE).map_err(|_| FetchError::NotFound)?;
    url.path_segments_mut()
        .map_err(|_| FetchError::NotFound)?
        .extend(path_segments);
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    Ok(url)
}

/// `availablePeriodsUrl`: `/list?channel=&user=`.
pub fn periods_url(channel: &str, user: &str) -> Result<reqwest::Url, FetchError> {
    url(
        &["list"],
        &[("channel", login(channel)), ("user", login(user))],
    )
}

/// `periodUrl`: `/channel/{c}/user/{u}/{year}/{month}[/{day}]`.
pub fn period_url(channel: &str, user: &str, period: Period) -> Result<reqwest::Url, FetchError> {
    let (year, month) = (period.year.to_string(), period.month.to_string());
    let day = period.day.map(|d| d.to_string());
    let (channel, user) = (login(channel), login(user));
    let mut segments = vec!["channel", &channel, "user", &user, &year, &month];
    if let Some(day) = &day {
        segments.push(day);
    }
    url(
        &segments,
        &[
            ("limit", LOG_PAGE_SIZE.to_string()),
            ("offset", "0".to_owned()),
        ],
    )
}

/// `searchUrl`: `/channel/{c}/user/{u}/search?q=&reverse=true`, one more
/// than a page so we know whether there are more.
pub fn search_url(
    channel: &str,
    user: &str,
    query: &str,
    offset: usize,
) -> Result<reqwest::Url, FetchError> {
    let (channel, user) = (login(channel), login(user));
    url(
        &["channel", &channel, "user", &user, "search"],
        &[
            ("q", query.trim().to_owned()),
            ("reverse", "true".to_owned()),
            ("limit", (SEARCH_PAGE_SIZE + 1).to_string()),
            ("offset", offset.to_string()),
        ],
    )
}

async fn fetch(client: &reqwest::Client, url: reqwest::Url) -> Result<String, FetchError> {
    get_text(client, url.as_str(), |r| r.timeout(TIMEOUT)).await
}

/// `loadAvailablePeriods`.
pub async fn get_periods(
    client: &reqwest::Client,
    channel: &str,
    user: &str,
) -> Result<Vec<Period>, FetchError> {
    let text = fetch(client, periods_url(channel, user)?).await?;
    parse_periods(&serde_json::from_str(&text)?)
}

/// `loadPeriod`: oldest first.
pub async fn get_period(
    client: &reqwest::Client,
    channel: &str,
    user: &str,
    period: Period,
) -> Result<LogPage, FetchError> {
    let text = fetch(client, period_url(channel, user, period)?).await?;
    parse_text_page(&text)
}

/// `search`: every period at once, newest first.
pub async fn search(
    client: &reqwest::Client,
    channel: &str,
    user: &str,
    query: &str,
    offset: usize,
) -> Result<LogPage, FetchError> {
    let text = fetch(client, search_url(channel, user, query, offset)?).await?;
    let mut page = parse_text_page(&text)?;
    page.has_more = page.messages.len() > SEARCH_PAGE_SIZE;
    page.messages.truncate(SEARCH_PAGE_SIZE);
    // Newest first; the service's order is kept within a second.
    page.messages.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_name_history() {
        let names = parse_name_history(&json!([
            {"user_login": "SkyyIsLive", "first_timestamp": null, "last_timestamp": "2020-11-14T10:00:00Z"},
            {"user_login": "", "first_timestamp": "x"},
            {"user_login": "abocado_o", "first_timestamp": "2026-06-22T01:02:03.123456Z", "last_timestamp": "2026-12-19T00:00:00Z"}
        ]))
        .unwrap();
        assert_eq!(names.len(), 2);
        assert_eq!(names[0].login, "skyyislive");
        assert_eq!(names[0].first_seen, "");
        assert_eq!(names[1].last_seen, "2026-12-19T00:00:00Z");
        assert!(parse_name_history(&json!({"error": "x"})).is_err());
    }

    #[test]
    fn parses_periods_newest_first() {
        let periods = parse_periods(&json!({"availableLogs": [
            {"year": "2025", "month": "11"},
            {"year": 2026, "month": 6},
            {"year": 2026, "month": 6},
            {"year": 2026, "month": 2, "day": 30},
            {"year": 2026, "month": 13},
            {"year": 2026, "month": 6, "day": 22}
        ]}))
        .unwrap();
        assert_eq!(
            periods,
            [
                Period {
                    year: 2026,
                    month: 6,
                    day: Some(22)
                },
                Period {
                    year: 2026,
                    month: 6,
                    day: None
                },
                Period {
                    year: 2025,
                    month: 11,
                    day: None
                },
            ]
        );
        assert_eq!(periods[0].key(), "2026-06-22");
        assert_eq!(periods[1].label(), "June 2026");
        assert_eq!(periods[0].label(), "June 22, 2026");
    }

    #[test]
    fn parses_text_logs() {
        let page = parse_text_page(
            "[2026-06-22 12:34:56] #forsen abocado_o: hello: there\r\n\
             [2026-06-22 12:35:00] #forsen abocado_o has been timed out\n\
             \n\
             [2026-06-22 12:36:01] #forsen abocado_o: ahh chat\n",
        )
        .unwrap();
        assert_eq!(
            page.messages,
            [
                LogMessage {
                    timestamp: "2026-06-22 12:34:56".into(),
                    text: "hello: there".into()
                },
                LogMessage {
                    timestamp: "2026-06-22 12:36:01".into(),
                    text: "ahh chat".into()
                },
            ]
        );
        assert!(parse_text_page("").unwrap().messages.is_empty());
        assert!(parse_text_page("<html>oops</html>").is_err());
    }

    #[test]
    fn builds_urls() {
        assert_eq!(
            periods_url("Forsen", " User ").unwrap().as_str(),
            "https://logs.zonian.dev/list?channel=forsen&user=user"
        );
        assert_eq!(
            period_url(
                "forsen",
                "user",
                Period {
                    year: 2026,
                    month: 6,
                    day: None
                }
            )
            .unwrap()
            .as_str(),
            "https://logs.zonian.dev/channel/forsen/user/user/2026/6?limit=20000&offset=0"
        );
        assert_eq!(
            search_url("forsen", "user", " a b ", 2001)
                .unwrap()
                .as_str(),
            "https://logs.zonian.dev/channel/forsen/user/user/search?q=a+b&reverse=true&limit=2001&offset=2001"
        );
    }
}
