//! The UI-free part of the pinned message banner
//! (`PinnedMessageWidget`): when a split's banner shows and what it says.
//! Both renderers draw it from here.

use std::time::{Duration, Instant};

use chatterino_core::logging::format_qt_time;
use chatterino_core::pinned::{NameMode, PinnedBanner, format_countdown, formatted_user};
use chatterino_helix::PinnedChatMessage;
use chatterino_settings::{Settings, keys};
use chrono::{DateTime, Local, Utc};

use crate::Session;

/// "Unpin After" durations in the banner's mod menu.
pub const UNPIN_AFTER: [(&str, Option<i64>); 6] = [
    ("1 minute", Some(60)),
    ("5 minutes", Some(300)),
    ("10 minutes", Some(600)),
    ("20 minutes", Some(1200)),
    ("30 minutes", Some(1800)),
    ("End of stream", None),
];

/// What the banner's mod menu asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinMenuPick {
    Unpin,
    UnpinAfter(Option<i64>),
    Hide,
}

/// The banner's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BannerText {
    /// After "Pinned by ".
    pub pinned_by: String,
    pub message: String,
    /// "Sent by <user>", with the time when timestamps show.
    pub footer: String,
    /// "⏱ m:ss" while the pin has an end.
    pub countdown: Option<String>,
}

pub fn parse_time(t: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(t)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// Tells pins apart for [`PinnedBanner::update`]: a new message, a new end
/// time or another moderator refreshes the banner.
pub fn pin_key(pin: &PinnedChatMessage) -> String {
    format!(
        "{}\n{}\n{}",
        pin.message_id,
        pin.ends_at.as_deref().unwrap_or_default(),
        pin.pinned_by_user_id
    )
}

/// `UsernameDisplayMode`.
pub fn name_mode(settings: &Settings) -> NameMode {
    match settings.get(&keys::USERNAME_DISPLAY_MODE).to_int() {
        1 => NameMode::Username,
        2 => NameMode::LocalizedName,
        _ => NameMode::UsernameAndLocalizedName,
    }
}

/// `updateFooter` and `tickProgress`.
pub fn banner_text(pin: &PinnedChatMessage, settings: &Settings) -> BannerText {
    let mode = name_mode(settings);
    let mut footer = format!(
        "Sent by {}",
        formatted_user(&pin.sender_user_login, &pin.sender_user_name, mode)
    );
    if settings.get(&keys::SHOW_TIMESTAMPS)
        && let Some(start) = parse_time(&pin.starts_at)
    {
        footer.push_str(" \u{00B7} ");
        footer.push_str(&format_qt_time(
            start.with_timezone(&Local),
            &settings.get(&keys::TIMESTAMP_FORMAT),
        ));
    }
    BannerText {
        pinned_by: formatted_user(&pin.pinned_by_user_login, &pin.pinned_by_user_name, mode),
        message: pin.message.text.clone(),
        footer,
        countdown: time_left(pin).map(|left| format!("\u{23F1} {}", format_countdown(left))),
    }
}

/// How long the pin has left; `None` without an end or once it ran out.
pub fn time_left(pin: &PinnedChatMessage) -> Option<Duration> {
    pin.ends_at
        .as_deref()
        .and_then(parse_time)
        .and_then(|end| (end - Utc::now()).to_std().ok())
}

impl Session {
    /// Brings a split's banner up to date with its channel's pin
    /// (`PinnedMessageWidget::refresh` and the timers) and asks to draw
    /// again when it next changes; returns whether it shows.
    pub fn update_pinned_banner(&mut self, banner: &mut PinnedBanner, channel: &str) -> bool {
        let now = Instant::now();
        // `tickProgress`: the pin ran out. Wake up for it even while the
        // banner is hidden, so the header button goes away.
        if let Some(end) = self
            .services
            .pinned(channel)
            .and_then(|p| p.ends_at.as_deref())
            .and_then(parse_time)
        {
            match (end - Utc::now()).to_std() {
                Ok(left) => self.repaint.request_repaint_after(left),
                Err(_) => self.services.clear_pinned(channel),
            }
        }
        let key = self.services.pinned(channel).map(pin_key);
        let always = self.settings.get(&keys::ALWAYS_SHOW_PINNED_MESSAGE);
        let visible = banner.update(key.as_deref(), always, now);
        if let Some(at) = banner.next_change() {
            self.repaint
                .request_repaint_after(at.saturating_duration_since(now));
        }
        // The countdown ticks every second while it shows.
        if visible && let Some(left) = self.services.pinned(channel).and_then(time_left) {
            self.repaint
                .request_repaint_after(Duration::from_millis(u64::from(
                    left.subsec_millis().max(1),
                )));
        }
        visible
    }
}

/// The height of about five lines of chat.
const CHAT_MIN_HEIGHT: f32 = 100.0;

/// What the banners under a split's header (pinned message, poll and
/// prediction) leave the chat of the `height` they share with it: a few
/// lines, in a very low split half. Banners that need more than the rest
/// scroll.
pub fn chat_height_under_banners(height: f32, zoom: f32) -> f32 {
    (CHAT_MIN_HEIGHT * zoom).min(height / 2.0).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banners_leave_the_chat_some_room() {
        assert_eq!(chat_height_under_banners(600.0, 1.0), 100.0);
        assert_eq!(chat_height_under_banners(600.0, 1.5), 150.0);
        assert_eq!(chat_height_under_banners(80.0, 1.0), 40.0);
        assert_eq!(chat_height_under_banners(-5.0, 1.0), 0.0);
    }

    #[test]
    fn pin_key_tells_pins_apart() {
        let a = PinnedChatMessage {
            message_id: "1".into(),
            pinned_by_user_id: "2".into(),
            ..PinnedChatMessage::default()
        };
        let mut b = a.clone();
        assert_eq!(pin_key(&a), pin_key(&b));
        b.ends_at = Some("2026-12-18T00:00:00Z".into());
        assert_ne!(pin_key(&a), pin_key(&b));
    }

    #[test]
    fn no_countdown_without_end() {
        let pin = PinnedChatMessage::default();
        assert_eq!(time_left(&pin), None);
        let ended = PinnedChatMessage {
            ends_at: Some("2000-01-01T00:00:00Z".into()),
            ..PinnedChatMessage::default()
        };
        assert_eq!(time_left(&ended), None);
    }
}
