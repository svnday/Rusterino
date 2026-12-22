//! Shared chat: messages from the other channels of a shared chat session
//! get their channel's picture as a badge (`MessageBuilder::
//! parseSharedChatInfo`, `makeSharedChatBadge`, `appendSharedChatBadges`),
//! and the split header lists who the channel is live with
//! (`TwitchChannel::sharedChatSessionParticipants_`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chatterino_providers::badges::{BadgeSource, ExternalBadge};
use chatterino_providers::{Image, ImageSet};
use chatterino_twitch::{Badge, ChatMessage};

/// Twitch's shared chat icon, for a channel whose picture we don't know.
pub const BADGE_IMAGE: &str = "resource:twitch/sharedChat.png";

/// `probeSharedChatSession`: at most one look every 30 seconds.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(30);

static ALWAYS_SHOW_BADGE: AtomicBool = AtomicBool::new(true);

/// `sharedChatAlwaysShowBadge`: during a session, the channel's own
/// messages get its badge too.
pub fn set_always_show_badge(on: bool) {
    ALWAYS_SHOW_BADGE.store(on, Ordering::Relaxed);
}

/// A channel in the session (`HelixMinimalUser`, plus its picture).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Participant {
    pub id: String,
    pub login: String,
    pub display_name: String,
    /// `profile_image_url` (300x300).
    pub avatar: String,
}

/// A channel's shared chat session.
#[derive(Debug, Default, Clone)]
pub struct SharedChat {
    /// The other channels in the session; empty when there is none.
    pub participants: Vec<Participant>,
    /// Every channel of the session we know, ours included, by ID.
    known: HashMap<String, Participant>,
    /// Badges made so far, by source room ID.
    badges: HashMap<String, Arc<ExternalBadge>>,
    /// A shared message arrived: look for the session
    /// (`probeSharedChatSession`).
    pub probe_wanted: bool,
    /// When the session was last looked at.
    pub last_probe: Option<Instant>,
}

impl SharedChat {
    /// `refreshSharedChatSessionState`: the session's channels arrived.
    /// `own_id` is this channel's room ID.
    pub fn set_session(&mut self, own_id: &str, users: Vec<Participant>) {
        self.participants = users.iter().filter(|u| u.id != own_id).cloned().collect();
        for user in users {
            // A picture may have arrived for a badge made without one.
            if self.known.get(&user.id) != Some(&user) {
                self.badges.remove(&user.id);
            }
            self.known.insert(user.id.clone(), user);
        }
    }

    /// The session ended.
    pub fn clear_session(&mut self) {
        self.participants.clear();
    }

    /// `makeSharedChatBadge` for messages sent in `source_id`.
    pub fn badge(&mut self, source_id: &str) -> Arc<ExternalBadge> {
        if let Some(badge) = self.badges.get(source_id) {
            return badge.clone();
        }
        let user = self.known.get(source_id);
        let badge = Arc::new(make_badge(
            source_id,
            user.map_or("", |u| u.display_name.as_str()),
            user.map(|u| u.avatar.as_str()).filter(|a| !a.is_empty()),
        ));
        self.badges.insert(source_id.to_owned(), badge.clone());
        badge
    }
}

/// `makeSharedChatBadge`: the channel's picture, 18 pixels tall, or the
/// shared chat icon.
pub fn make_badge(source_id: &str, source_name: &str, avatar: Option<&str>) -> ExternalBadge {
    let images = match avatar.and_then(|url| url.split_once("300x300")) {
        Some((begin, end)) => ImageSet {
            images: [
                Some(Image {
                    url: format!("{begin}28x28{end}"),
                    scale: 18.0 / 28.0,
                }),
                Some(Image {
                    url: format!("{begin}70x70{end}"),
                    scale: 18.0 / 70.0,
                }),
                Some(Image {
                    url: format!("{begin}150x150{end}"),
                    scale: 18.0 / 150.0,
                }),
            ],
            size: [18.0, 18.0],
            fit: false,
        },
        None => ImageSet {
            images: [
                Some(Image {
                    url: BADGE_IMAGE.to_owned(),
                    scale: 0.25,
                }),
                None,
                None,
            ],
            size: [18.0, 18.0],
            fit: false,
        },
    };
    let tooltip = if source_name.is_empty() {
        "Shared Message".to_owned()
    } else {
        format!("Shared Message from {source_name}")
    };
    ExternalBadge {
        source: BadgeSource::SharedChat,
        name: String::new(),
        id: format!("shared-chat:{source_id}"),
        images,
        static_images: None,
        tooltip,
        background: None,
    }
}

/// `parseSharedChatInfo`: sent in another channel of the session.
pub fn is_shared(m: &ChatMessage) -> bool {
    m.source_room_id
        .as_deref()
        .is_some_and(|source| m.room_id.as_deref() != Some(source))
}

/// `parseSharedChatBadges`: the moderator and VIP badges the sender has in
/// the source channel.
pub fn source_badges(m: &ChatMessage) -> Vec<Badge> {
    m.source_badges
        .iter()
        .filter(|b| matches!(b.name.as_str(), "moderator" | "vip" | "lead_moderator"))
        .cloned()
        .collect()
}

/// `appendTwitchBadges` for a shared message, or for any message during a
/// session with `sharedChatAlwaysShowBadge`: the source channel's badge,
/// and the sender's moderator and VIP badges there first (each only once).
/// Returns whether the message got the badge.
pub fn add_badges(shared: &mut SharedChat, m: &ChatMessage, msg: &mut crate::Message) -> bool {
    let is_shared = is_shared(m);
    if !is_shared && !(ALWAYS_SHOW_BADGE.load(Ordering::Relaxed) && !shared.participants.is_empty())
    {
        return false;
    }
    let badge = m
        .source_room_id
        .as_deref()
        .or(m.room_id.as_deref())
        .map_or_else(|| Arc::new(make_badge("", "", None)), |id| shared.badge(id));
    let mut external: Vec<_> = std::iter::once(badge)
        .chain(msg.rare.external_badges.iter().cloned())
        .collect();
    external.dedup_by(|a, b| Arc::ptr_eq(a, b));
    msg.set_external_badges(external);
    let from_source = source_badges(m);
    if !from_source.is_empty() {
        let badges: Vec<Badge> = from_source
            .iter()
            .cloned()
            .chain(
                msg.badges
                    .iter()
                    .filter(|b| !from_source.contains(b))
                    .cloned(),
            )
            .collect();
        msg.badges = badges.into();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(tags: &str) -> ChatMessage {
        let line = format!("@{tags} :a!a@a PRIVMSG #pajlada :hi");
        match chatterino_twitch::TwitchEvent::from_irc(
            chatterino_twitch::irc::IrcMessage::parse(&line).unwrap(),
        ) {
            chatterino_twitch::TwitchEvent::Message(m) => m,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shared_messages_get_the_source_channel_badge() {
        let m = chat(
            "room-id=1;source-room-id=2;badges=subscriber/12,vip/1;source-badges=moderator/1,bits/100",
        );
        assert!(is_shared(&m));
        let mut shared = SharedChat::default();
        let mut msg = crate::Message::from_chat(
            &m,
            &crate::EmoteSets::default(),
            &crate::EmoteSets::default(),
        );
        assert!(add_badges(&mut shared, &m, &mut msg));
        let badge = &msg.rare.external_badges[0];
        assert_eq!(badge.source, BadgeSource::SharedChat);
        assert_eq!(badge.tooltip, "Shared Message");
        assert_eq!(badge.images.images[0].as_ref().unwrap().url, BADGE_IMAGE);
        let names: Vec<_> = msg.badges.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["moderator", "subscriber", "vip"]);

        // Once the session is known, the badge shows the channel.
        shared.set_session(
            "1",
            vec![Participant {
                id: "2".into(),
                login: "other".into(),
                display_name: "Other".into(),
                avatar: "https://x/abc-profile_image-300x300.png".into(),
            }],
        );
        let badge = shared.badge("2");
        assert_eq!(badge.tooltip, "Shared Message from Other");
        assert_eq!(
            badge.images.images[0].as_ref().unwrap().url,
            "https://x/abc-profile_image-28x28.png"
        );
        assert_eq!(shared.participants.len(), 1);
    }

    #[test]
    fn own_messages_get_a_badge_only_during_a_session() {
        let m = chat("room-id=1;source-room-id=1");
        assert!(!is_shared(&m));
        let mut shared = SharedChat::default();
        let mut msg = crate::Message::from_chat(
            &m,
            &crate::EmoteSets::default(),
            &crate::EmoteSets::default(),
        );
        assert!(!add_badges(&mut shared, &m, &mut msg));
        shared.set_session(
            "1",
            vec![Participant {
                id: "2".into(),
                login: "b".into(),
                display_name: "b".into(),
                avatar: String::new(),
            }],
        );
        assert!(add_badges(&mut shared, &m, &mut msg));
        assert_eq!(msg.rare.external_badges.len(), 1);
    }
}
