//! The split header's title and tooltip text.
//!
//! Ported from `formatTitle`, `formatTooltip`, `formatOfflineTooltip` and
//! `SplitHeader::updateChannelText` in `widgets/splits/SplitHeader.cpp`.
//! The widget itself lives in the app; these are pure functions.

use crate::Channel;
use crate::live::StreamStatus;

/// The split header settings that affect the title
/// (`/appearance/splitheader/*`); all off by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeaderSettings {
    /// `headerUptime`
    pub uptime: bool,
    /// `headerViewerCount`
    pub viewer_count: bool,
    /// `headerGame`
    pub game: bool,
    /// `headerStreamTitle`
    pub stream_title: bool,
    /// Streamer mode is on and `/streamerMode/hideViewerCountAndDuration`
    /// is set: the tooltip says `<Streamer Mode>` instead.
    pub hide_viewer_count_and_duration: bool,
    /// `usernameDisplayMode`, for the shared chat channels.
    pub name_mode: crate::pinned::NameMode,
}

/// `localizeNumbers` with an English locale: `12345` → `12,345`.
pub fn localize_number(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `QString::simplified`: trims and collapses whitespace runs to one space.
fn simplified(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The split header's `formatTitle`: what follows the channel name while
/// it is live, e.g. ` (live) - 2h 5m - 1,234 - Just Chatting - title`.
/// During a shared chat session it says who with: ` (live with a, b)`.
pub fn format_title(
    status: &StreamStatus,
    settings: HeaderSettings,
    shared: &[crate::shared_chat::Participant],
) -> String {
    let mut title = String::new();
    if status.rerun {
        title.push_str(" (rerun)");
    } else if status.stream_type.is_empty() {
        // The C++ prints the (empty) type here.
        title.push_str(" ()");
    } else if shared.is_empty() {
        title.push_str(" (live)");
    } else {
        let names: Vec<String> = shared
            .iter()
            .map(|p| crate::pinned::formatted_user(&p.login, &p.display_name, settings.name_mode))
            .collect();
        title.push_str(&format!(" (live with {})", names.join(", ")));
    }
    // Without the start time, the viewers aren't known either.
    let known = !status.uptime.is_empty();
    if settings.uptime && known {
        title.push_str(" - ");
        title.push_str(&status.uptime);
    }
    if settings.viewer_count && known {
        title.push_str(" - ");
        title.push_str(&localize_number(status.viewer_count));
    }
    if settings.game && !status.game.is_empty() {
        title.push_str(" - ");
        title.push_str(&status.game);
    }
    if settings.stream_title && !status.title.is_empty() {
        title.push_str(" - ");
        title.push_str(&simplified(&status.title));
    }
    title
}

/// The split header's `formatTooltip` as plain lines (no thumbnail yet):
/// title, game, then "Live for 2h 5m with 1,234 viewers" (`<Streamer Mode>`
/// when `hide_stats`).
pub fn format_tooltip(status: &StreamStatus, hide_stats: bool) -> String {
    let mut lines = Vec::new();
    if !status.title.is_empty() {
        lines.push(status.title.clone());
        lines.push(String::new());
    }
    if !status.game.is_empty() {
        lines.push(status.game.clone());
    }
    if hide_stats {
        lines.push("<Streamer Mode>".to_owned());
    } else if status.uptime.is_empty() {
        lines.push("Live".to_owned());
    } else {
        lines.push(format!(
            "{} for {} with {} viewers",
            if status.rerun { "Vod-casting" } else { "Live" },
            status.uptime,
            localize_number(status.viewer_count)
        ));
    }
    lines.join("\n")
}

/// `formatOfflineTooltip`: "Offline" and the last title.
pub fn format_offline_tooltip(status: &StreamStatus) -> String {
    format!("Offline\n{}", status.title)
}

/// The whole header title (`SplitHeader::updateChannelText`) and its
/// tooltip.
pub fn header_text(channel: &Channel, settings: HeaderSettings) -> (String, String) {
    let mut title = channel.localized_name();
    let status = &channel.live.status;
    let tooltip = if status.live {
        title.push_str(&format_title(
            status,
            settings,
            &channel.shared_chat.participants,
        ));
        format_tooltip(status, settings.hide_viewer_count_and_duration)
    } else {
        format_offline_tooltip(status)
    };
    if title.is_empty() {
        title = "<empty>".to_owned();
    }
    (title, tooltip)
}

/// `SplitHeader::updateChannelText`: the live preview for
/// `thumbnailSizeStream` (1 small, 2 medium, 3 large, otherwise none). The
/// URL changes every 5 minutes so the picture stays fresh
/// (`THUMBNAIL_MAX_AGE_MS`).
pub fn stream_thumbnail_url(login: &str, size: i32, now_secs: u64) -> Option<String> {
    let dims = match size {
        1 => "80x45",
        2 => "160x90",
        3 => "360x203",
        _ => return None,
    };
    Some(format!(
        "https://static-cdn.jtvnw.net/previews-ttv/live_user_{}-{dims}.jpg?t={}",
        login.to_lowercase(),
        now_secs / 300
    ))
}

#[cfg(test)]
mod tests {

    #[test]
    fn stream_thumbnails_follow_the_size_setting() {
        assert_eq!(super::stream_thumbnail_url("Forsen", 0, 0), None);
        assert_eq!(
            super::stream_thumbnail_url("Forsen", 2, 600).as_deref(),
            Some("https://static-cdn.jtvnw.net/previews-ttv/live_user_forsen-160x90.jpg?t=2")
        );
        assert!(super::stream_thumbnail_url("a", 3, 0).is_some_and(|u| u.contains("-360x203.jpg")));
    }

    use super::*;
    use crate::live::tests::{now, stream};

    #[test]
    fn formats_the_header_title_like_cpp() {
        let mut channel = Channel::new("pajlada");
        let (title, tooltip) = header_text(&channel, HeaderSettings::default());
        assert_eq!(title, "pajlada");
        assert_eq!(tooltip, "Offline\n");

        channel.update_stream_status(Some(&stream("  a   b ", &[])), now());
        let (title, _) = header_text(&channel, HeaderSettings::default());
        assert_eq!(title, "Pajlada (live)");
        let all = HeaderSettings {
            uptime: true,
            viewer_count: true,
            game: true,
            stream_title: true,
            hide_viewer_count_and_duration: false,
            name_mode: crate::pinned::NameMode::default(),
        };
        let (title, tooltip) = header_text(&channel, all);
        assert_eq!(
            title,
            "Pajlada (live) - 2h 5m - 12,345 - Just Chatting - a b"
        );
        assert_eq!(
            tooltip,
            "  a   b \n\nJust Chatting\nLive for 2h 5m with 12,345 viewers"
        );
        // SplitHeader formatTooltip in streamer mode; the title keeps them.
        let hidden = HeaderSettings {
            hide_viewer_count_and_duration: true,
            ..all
        };
        let (title, tooltip) = header_text(&channel, hidden);
        assert_eq!(
            title,
            "Pajlada (live) - 2h 5m - 12,345 - Just Chatting - a b"
        );
        assert_eq!(tooltip, "  a   b \n\nJust Chatting\n<Streamer Mode>");
    }

    #[test]
    fn localizes_numbers() {
        assert_eq!(localize_number(0), "0");
        assert_eq!(localize_number(999), "999");
        assert_eq!(localize_number(1_000), "1,000");
        assert_eq!(localize_number(1_234_567), "1,234,567");
    }
}
