//! Live status: whether a channel is streaming, and its title, game,
//! viewers and uptime.
//!
//! Ported from `TwitchChannel::updateStreamStatus`, `setLive`,
//! `onLiveStatusChanged`, `updateStreamTitle` and `updateDisplayName`
//! (`providers/twitch/TwitchChannel.cpp`), and `MessageBuilder::makeLiveMessage`
//! and `makeOfflineSystemMessage`. The header text is in `split_header`.

use chatterino_helix::Stream;
use chrono::{DateTime, Utc};

use crate::{Channel, Message};

/// `TwitchChannel::StreamStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamStatus {
    pub live: bool,
    pub rerun: bool,
    pub viewer_count: u64,
    /// The stream title, or the last one while offline.
    pub title: String,
    pub game: String,
    pub game_id: String,
    /// e.g. `2h 5m`, computed when the status was fetched.
    pub uptime: String,
    pub uptime_seconds: i64,
    /// `live`, or `rerun` when the stream is tagged "Rerun".
    pub stream_type: String,
    pub stream_id: String,
}

/// What [`Channel::update_stream_status_with`] changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusUpdate {
    /// The header should redraw.
    pub changed: bool,
    /// `Some(true)` when the channel just went live, `Some(false)` when
    /// it just went offline.
    pub went_live: Option<bool>,
}

/// A channel's live state and the display name Twitch reports for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveState {
    pub status: StreamStatus,
    /// `nameOptions.actualDisplayName`, e.g. `Pajlada` or `한국어`.
    pub display_name: String,
    /// The last live emote update line, for merging quick changes.
    pub last_update: crate::live_emotes::LastLiveUpdate,
}

static SHOW_TITLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `showTitleInLiveMessage` (off by default): "x is live: title" instead
/// of "x is live!".
pub fn show_title_in_live_message() -> bool {
    SHOW_TITLE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_show_title_in_live_message(on: bool) {
    SHOW_TITLE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// `MessageBuilder::makeLiveMessage`'s text.
pub fn live_message_text(name: &str, title: &str) -> String {
    if show_title_in_live_message() {
        format!("{name} is live: {title}")
    } else {
        format!("{name} is live!")
    }
}

impl Channel {
    /// `TwitchChannel::updateStreamStatus`: `stream` is `Some` while live.
    /// Adds the "is live" / "is now offline" line when the state changes.
    /// Returns whether anything changed (the header should redraw).
    pub fn update_stream_status(&mut self, stream: Option<&Stream>, now: DateTime<Utc>) -> bool {
        self.update_stream_status_with(stream, now).changed
    }

    /// [`Self::update_stream_status`], also telling whether the channel
    /// went live or offline (`onLiveStatusChanged`), for notifications.
    pub fn update_stream_status_with(
        &mut self,
        stream: Option<&Stream>,
        now: DateTime<Utc>,
    ) -> StatusUpdate {
        let mut went_live = None;
        let changed = match stream {
            Some(stream) => {
                if !stream.user_name.is_empty() {
                    self.update_display_name(&stream.user_name);
                }
                let status = &mut self.live.status;
                status.stream_id.clone_from(&stream.id);
                status.viewer_count = stream.viewer_count;
                status.game_id.clone_from(&stream.game_id);
                status.game.clone_from(&stream.game_name);
                status.title.clone_from(&stream.title);
                // QDateTime::secsTo; an unparsable time counts as 0.
                let diff = DateTime::parse_from_rfc3339(&stream.started_at)
                    .map_or(0, |since| (now - since.with_timezone(&Utc)).num_seconds());
                status.uptime = if stream.started_at.is_empty() {
                    // Another site that doesn't say.
                    String::new()
                } else {
                    format!("{}h {}m", diff / 3600, diff % 3600 / 60)
                };
                status.uptime_seconds = diff;
                status.rerun = false;
                status.stream_type.clone_from(&stream.kind);
                if stream.tags.iter().any(|t| t.eq_ignore_ascii_case("Rerun")) {
                    status.rerun = true;
                    status.stream_type = "rerun".to_owned();
                }
                if self.set_live(true) {
                    self.on_live_status_changed(true);
                    went_live = Some(true);
                }
                true
            }
            None => {
                if self.set_live(false) {
                    self.on_live_status_changed(false);
                    went_live = Some(false);
                    true
                } else {
                    false
                }
            }
        };
        StatusUpdate { changed, went_live }
    }

    /// `TwitchChannel::setLive`: returns whether the state changed.
    fn set_live(&mut self, live: bool) -> bool {
        let status = &mut self.live.status;
        if status.live == live {
            return false;
        }
        status.live = live;
        if !live {
            // A rerun is just a fancy livestream.
            status.rerun = false;
        }
        true
    }

    /// `TwitchChannel::onLiveStatusChanged`: the channel's live/offline line.
    fn on_live_status_changed(&mut self, live: bool) {
        let name = match self.platform() {
            crate::platform::Platform::Twitch => {
                formatted_name(&self.name, &self.live.display_name)
            }
            _ => self.localized_name(),
        };
        let text = if !live {
            format!("{name} is now offline.")
        } else {
            live_message_text(&name, &self.live.status.title)
        };
        let mut message = Message::system(&text);
        message.id = self.room_state.room_id.as_deref().map(Into::into);
        self.push(message);
    }

    /// `TwitchChannel::updateStreamTitle`; returns whether it changed.
    pub fn update_stream_title(&mut self, title: &str) -> bool {
        if self.live.status.title == title {
            return false;
        }
        self.live.status.title = title.to_owned();
        true
    }

    /// `TwitchChannel::updateDisplayName`; returns whether it changed.
    pub fn update_display_name(&mut self, display_name: &str) -> bool {
        if self.live.display_name == display_name {
            return false;
        }
        self.live.display_name = display_name.to_owned();
        true
    }

    /// `getLocalizedName`: the login, or `login(한국어)` when the display
    /// name is more than a case change of it.
    pub fn localized_name(&self) -> String {
        let display = &self.live.display_name;
        if self.platform() != crate::platform::Platform::Twitch {
            // Another site's handle or ID says less than the name shown there.
            return if display.is_empty() {
                crate::platform::short_name(&self.name).to_owned()
            } else {
                display.clone()
            };
        }
        if display.is_empty() || display.eq_ignore_ascii_case(&self.name) {
            if display.is_empty() {
                self.name.clone()
            } else {
                display.clone()
            }
        } else {
            format!("{}({display})", self.name)
        }
    }
}

/// `HelixMinimalUser::formatted` with the default `UsernameAndLocalizedName`
/// mode: `Pajlada`, or `login (한국어)` for a localized name.
pub fn formatted_name(login: &str, display_name: &str) -> String {
    if display_name.is_empty() {
        return login.to_owned();
    }
    if display_name.eq_ignore_ascii_case(login) {
        display_name.to_owned()
    } else {
        format!("{login} ({display_name})")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::split_header::{HeaderSettings, format_title};

    pub(crate) fn stream(title: &str, tags: &[&str]) -> Stream {
        Stream {
            id: "42".into(),
            user_name: "Pajlada".into(),
            game_name: "Just Chatting".into(),
            kind: "live".into(),
            title: title.into(),
            viewer_count: 12_345,
            started_at: "2026-12-11T01:00:00Z".into(),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            ..Stream::default()
        }
    }

    pub(crate) fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-11T03:05:30Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn going_live_and_offline_adds_messages_once() {
        let mut channel = Channel::new("pajlada");
        // Offline at first: nothing changes, no message.
        assert!(!channel.update_stream_status(None, now()));
        assert!(channel.messages.is_empty());

        assert!(channel.update_stream_status(Some(&stream("hi", &[])), now()));
        let status = &channel.live.status;
        assert!(status.live && !status.rerun);
        assert_eq!(status.uptime, "2h 5m");
        assert_eq!(status.uptime_seconds, 2 * 3600 + 5 * 60 + 30);
        assert_eq!(channel.messages.len(), 1);
        assert_eq!(channel.messages[0].text, "Pajlada is live!".into());

        // Still live: the status refreshes, no second message.
        channel.update_stream_status(Some(&stream("new title", &[])), now());
        assert_eq!(channel.messages.len(), 1);
        assert_eq!(channel.live.status.title, "new title");

        assert!(channel.update_stream_status(None, now()));
        assert_eq!(channel.messages[1].text, "Pajlada is now offline.".into());
        assert!(!channel.live.status.live);
        assert_eq!(channel.live.status.title, "new title", "last title is kept");
    }

    #[test]
    fn rerun_tag_marks_a_rerun() {
        let mut channel = Channel::new("pajlada");
        channel.update_stream_status(Some(&stream("t", &["English", "rerun"])), now());
        assert!(channel.live.status.rerun);
        assert_eq!(channel.live.status.stream_type, "rerun");
        assert_eq!(
            format_title(&channel.live.status, HeaderSettings::default(), &[]),
            " (rerun)"
        );
    }

    #[test]
    fn localized_names() {
        let mut channel = Channel::new("kr");
        channel.update_display_name("한국어");
        assert_eq!(channel.localized_name(), "kr(한국어)");
        assert_eq!(formatted_name("kr", "한국어"), "kr (한국어)");
        channel.update_stream_status(Some(&stream("t", &[])), now());
        // The stream's user_name replaces it (not a case change of "kr").
        assert_eq!(channel.localized_name(), "kr(Pajlada)");
    }
}
