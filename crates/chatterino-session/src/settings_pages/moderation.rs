//! The Moderation page's model: Logs, Moderation buttons, User Timeout
//! Buttons.
//!
//! Ported from `widgets/settingspages/ModerationPage.cpp`, with the list
//! formats of `controllers/logging/ChannelLog.hpp` (`/logging/channels`)
//! and `controllers/moderationactions/ModerationAction.hpp`
//! (`/moderation/actions`).

use std::path::Path;

use chatterino_settings::{Settings, keys};
use serde::{Deserialize, Serialize};

use super::table::{Column, ColumnKind, Row};

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum PageTab {
    #[default]
    Logs,
    ModerationButtons,
    TimeoutButtons,
}

/// `ChannelLog`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelLog {
    #[serde(default)]
    pub channel_name: String,
}

impl Row for ChannelLog {
    fn text(&self, _column: usize) -> String {
        self.channel_name.clone()
    }
    fn set_text(&mut self, _column: usize, value: String) {
        // `ChannelLog` stores names lowercased.
        self.channel_name = value.to_lowercase();
    }
}

/// `ModerationAction`: a command pattern and an optional icon URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModerationAction {
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub icon: String,
}

impl Row for ModerationAction {
    fn text(&self, column: usize) -> String {
        match column {
            0 => self.pattern.clone(),
            // `setFilePathItem`: the file name.
            _ => icon_file_name(&self.icon),
        }
    }
    fn set_text(&mut self, column: usize, value: String) {
        if column == 0 {
            self.pattern = value;
        }
    }
}

pub fn icon_file_name(url: &str) -> String {
    url.rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// `QUrl::fromLocalFile(path).toString()`.
pub fn file_url(path: &Path) -> String {
    let p = path.display().to_string().replace('\\', "/");
    if p.starts_with('/') {
        format!("file://{p}")
    } else {
        format!("file:///{p}")
    }
}

/// `shortenString`: cut after `max` characters and add "...".
pub fn shorten_string(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        format!("{}...", text.chars().take(max).collect::<String>())
    } else {
        text.to_owned()
    }
}

/// `formatSize`.
pub fn format_size(size: u64) -> String {
    const UNITS: [&str; 6] = ["Bytes", "KB", "MB", "GB", "TB", "PB"];
    let mut out = size as f64;
    let mut i = 0;
    while i < UNITS.len() - 1 && out >= 1024.0 {
        out /= 1024.0;
        i += 1;
    }
    format!("{out:.2} {}", UNITS[i])
}

pub fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// The log timestamp formats offered (`createComboBox` items).
pub const LOG_TIMESTAMP_FORMATS: [&str; 13] = [
    "Disable",
    "h:mm",
    "hh:mm",
    "h:mm a",
    "hh:mm a",
    "h:mm:ss",
    "hh:mm:ss",
    "h:mm:ss a",
    "hh:mm:ss a",
    "h:mm:ss.zzz",
    "h:mm:ss.zzz a",
    "hh:mm:ss.zzz",
    "hh:mm:ss.zzz a",
];

pub const UNITS: [&str; 5] = ["s", "m", "h", "d", "w"];

pub use crate::logs_dir;

/// `filterItemsRec`: tab names and checkbox texts.
pub fn filter(query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let q = query.to_lowercase();
    [
        "Logs",
        "Moderation buttons",
        "User Timeout Buttons",
        "Enable logging",
        "Use Twitch's timestamps",
        "Only log channels listed below",
        "Store live stream logs as separate files",
    ]
    .iter()
    .any(|t| t.to_lowercase().contains(&q))
}

/// The C++ resets the box to 14 days or 2 weeks when more is typed.
pub fn clamp_duration(unit: &str, duration: i32) -> Option<i32> {
    match unit {
        "d" if duration > 14 => Some(14),
        "w" if duration > 2 => Some(2),
        _ => None,
    }
}

/// The "Moderation buttons" tab's texts above the table (rich text).
pub const ACTIONS_NOTES: [&str; 4] = [
    "Moderation mode is enabled by clicking the sword button in a channel that you moderate.",
    "Moderation buttons can be bound to chat commands such as \"/ban {user.name}\", \"/timeout {user.name} 1000\", \"/w someusername !report {user.name} was bad in channel {channel.name}\" or any other custom text commands.",
    "For deleting messages use /delete {msg.id}.",
    "More information can be found <a href=\"https://wiki.chatterino.com/Moderation/#moderation-mode\">here</a>.",
];

/// The "User Timeout Buttons" tab's texts at the top.
pub const TIMEOUTS_NOTE: &str = "Customize the timeout buttons in the user popup (accessible through clicking a username).\nUse seconds (s), minutes (m), hours (h), days (d) or weeks (w).";
pub const TIMEOUTS_MAX: &str = "(maximum timeout duration = 2 w)";

/// The tooltip of "Use Twitch's timestamps".
pub const TWITCH_TIMESTAMPS_TIP: &str = "Try to use Twitch's timestamp (the time when the message was received by Twitch's chat server), rather than your computer's local timestamp.\nNote that using this setting can result in out-of-order timestamps in the log files, and that if Twitch's timestamp was unavailable for a message, it will fall back to your computer's local timestamp.";

/// The text under "Enable logging": where the logs are.
pub fn logs_location(dir: &Path) -> String {
    format!(
        "Logs are saved at <a href=\"{}\">{}.</a> They are saved as plain text files per channel, containing the messages with timestamps.",
        file_url(dir),
        shorten_string(&dir.display().to_string(), 50)
    )
}

/// `fetchLogDirectorySize`'s line.
pub fn logs_size(dir: &Path) -> String {
    format!(
        "Your logs currently take up {} of space",
        format_size(dir_size(dir))
    )
}

/// The rows the tables' Add appends.
pub fn new_channel_log() -> ChannelLog {
    ChannelLog {
        channel_name: "channel".to_owned(),
    }
}

pub fn new_action() -> ModerationAction {
    ModerationAction {
        pattern: "/timeout {user.name} 300".to_owned(),
        icon: String::new(),
    }
}

pub fn load_logs(settings: &Settings) -> Vec<ChannelLog> {
    settings.get_serde(keys::LOGGED_CHANNELS)
}

pub fn store_logs(settings: &mut Settings, rows: &[ChannelLog]) {
    settings.set_serde(keys::LOGGED_CHANNELS, &rows);
}

pub fn load_actions(settings: &Settings) -> Vec<ModerationAction> {
    settings.get_serde(keys::MODERATION_ACTIONS)
}

pub fn store_actions(settings: &mut Settings, rows: &[ModerationAction]) {
    settings.set_serde(keys::MODERATION_ACTIONS, &rows);
}

pub const LOGS_COLUMNS: [Column; 1] = [Column::new("Channels", ColumnKind::Text, true)];
pub const ACTIONS_COLUMNS: [Column; 2] = [
    Column::new("Action", ColumnKind::Text, true),
    Column::new("Icon", ColumnKind::ReadOnly, false),
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sizes_and_clamps() {
        assert_eq!(format_size(0), "0.00 Bytes");
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_size(5 * 1024 * 1024), "5.00 MB");
        assert_eq!(clamp_duration("d", 20), Some(14));
        assert_eq!(clamp_duration("w", 3), Some(2));
        assert_eq!(clamp_duration("m", 99), None);
        assert!(filter("store live"));
        assert!(!filter("zzz"));
    }

    #[test]
    fn lists_use_cpp_format() {
        let mut s = Settings::in_memory();
        s.set_raw(
            keys::MODERATION_ACTIONS,
            json!([{"pattern": "/ban {user.name}", "icon": "file:///C:/icons/ban.png"}]),
        );
        let actions: Vec<ModerationAction> = s.get_serde(keys::MODERATION_ACTIONS);
        assert_eq!(actions[0].text(1), "ban.png");
        s.set_raw(keys::LOGGED_CHANNELS, json!([{"channelName": "forsen"}]));
        let logs: Vec<ChannelLog> = s.get_serde(keys::LOGGED_CHANNELS);
        assert_eq!(logs[0].channel_name, "forsen");
        assert_eq!(file_url(Path::new("/home/a.png")), "file:///home/a.png");
    }
}
