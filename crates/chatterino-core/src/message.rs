use std::ops::Deref;
use std::sync::{Arc, LazyLock};

use chatterino_providers::badges::{BadgeSource, ExternalBadge};
use chatterino_twitch::{Badge, ChatMessage, EmoteRange};
use chrono::{DateTime, Local, TimeZone, Utc};

use crate::highlights::{MessageTraits, Rgba};
use crate::pinned::{NameMode, formatted_user};
use crate::platform::Platform;
use crate::words::{self, EmoteSets, Word};
use crate::{MessageId, color, intern};

/// An RGB color the UI can draw directly.
pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// A message a user wrote.
    Chat,
    /// A line from Twitch or from Chatterino itself (timeouts, notices, sub text).
    System,
}

/// What a notice header introduces (`AnnouncementHeader`,
/// `SubscriptionHeader`, `WatchStreakHeader`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderKind {
    Announcement,
    Subscription,
    WatchStreak,
    /// Technorino's "Abnormal nonce: <nonce>" line.
    AbnormalNonce,
    /// "Redeemed <reward> <cost>" (`appendChannelPointRewardMessage`).
    ChannelPointReward,
}

/// The lines above a message with a notice, e.g. "Bob subscribed for 3
/// months" over the sub message. Hidden by the "show header" settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub kind: HeaderKind,
    pub words: Vec<Word>,
    /// The redeemed reward of a [`HeaderKind::ChannelPointReward`]
    /// header (`Message::reward`).
    pub reward: Option<Box<crate::channel_points::RewardInfo>>,
}

/// Who sent a message. One record is shared by every message with the
/// same login, name and user ID ([`intern::sender`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Sender {
    pub login: Option<Arc<str>>,
    pub display_name: Arc<str>,
    /// The sender's user ID.
    pub user_id: Option<Arc<str>>,
}

/// The parts of a [`Message`] few messages have, kept out of line so the
/// rest don't pay for them.
#[derive(Debug, Clone, PartialEq)]
pub struct Rare {
    /// Chatterino, FFZ, BTTV and 7TV badges the sender wore when the
    /// message arrived (`appendChatterinoBadges` and friends), and the
    /// channel's custom FFZ moderator or VIP badge if they have that
    /// Twitch badge.
    pub external_badges: Box<[Arc<ExternalBadge>]>,
    /// The background a matching highlight asked for (`highlightColor`),
    /// blended over the normal background.
    pub highlight_color: Option<Rgba>,
    /// For a received whisper, who it was sent to (`sender -> me:`).
    pub whisper_to: Option<Box<str>>,
    /// `Message::timeoutUser`: who a timeout is for (`msg:<id>` for a
    /// deletion), so repeated timeouts stack.
    pub timeout_user: Option<Box<str>>,
    /// `Message::count`: how many times a timeout or clear was stacked.
    pub count: u32,
    /// `Message::bits`: bits cheered.
    pub bits: i32,
    /// The channel point reward redeemed with this message (`reward->id`).
    pub reward_id: Option<Box<str>>,
    /// The notice header (sub, announcement, watch streak) above the
    /// message, if it has one.
    pub header: Option<Header>,
}

impl Default for Rare {
    fn default() -> Self {
        Self {
            external_badges: Box::default(),
            highlight_color: None,
            whisper_to: None,
            timeout_user: None,
            count: 1,
            bits: 0,
            reward_id: None,
            header: None,
        }
    }
}

/// A message's [`Rare`] parts, allocated only once one of them is set.
/// Reads as a `Rare` (the defaults when nothing was set); change it through
/// [`Message::rare_mut`] or the `set_*` methods, which don't allocate to
/// store a default.
#[derive(Debug, Clone, Default)]
pub struct RareParts(Option<Box<Rare>>);

impl RareParts {
    fn get_mut(&mut self) -> &mut Rare {
        self.0.get_or_insert_with(Box::default)
    }
}

impl Deref for RareParts {
    type Target = Rare;

    fn deref(&self) -> &Rare {
        static DEFAULT: LazyLock<Rare> = LazyLock::new(Rare::default);
        self.0.as_deref().unwrap_or(&DEFAULT)
    }
}

impl PartialEq for RareParts {
    /// By value: unset and set-to-the-defaults are equal.
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

/// A message ready to display.
///
/// Stored compactly, since channels keep thousands: the sender, channels
/// and badge lists are shared between messages ([`crate::intern`]), a UUID
/// id is 16 bytes, plain words are ranges of `text`, and rare parts are
/// boxed ([`Rare`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub kind: MessageKind,
    pub id: Option<MessageId>,
    pub time: DateTime<Local>,
    /// Login, display name and user ID. Shared: replace it
    /// ([`Self::set_sender`], [`Self::set_display_name`]) to change one.
    pub sender: Arc<Sender>,
    /// The name color, already adjusted to be readable on a dark background.
    pub name_color: Rgb,
    pub badges: Arc<[Badge]>,
    pub emotes: Box<[EmoteRange]>,
    pub text: Box<str>,
    /// `text` split into words and emotes.
    pub words: Vec<Word>,
    /// Badge info (e.g. `subscriber/14`, months subscribed) for tooltips.
    pub badge_info: Arc<[Badge]>,
    /// Position in its channel; set when the message is added.
    pub seq: u64,
    pub is_action: bool,
    /// The "Replying to @user: ..." context of a reply.
    pub reply: Option<Box<crate::threads::Reply>>,
    /// `MessageFlag::Highlighted`: one or more highlights matched.
    pub highlighted: bool,
    /// `MessageFlag::ShowInMentions`: copied to the `/mentions` channel.
    pub show_in_mentions: bool,
    /// `MessageFlag::DoNotTriggerNotification`: doesn't highlight its tab.
    /// Set for Chatterino's own system lines.
    pub no_notification: bool,
    /// The key ([`crate::platform`]) of the chat it was sent in, shown as
    /// `#channel` in `/mentions`. In a merged split this is where the
    /// message came from, not the split.
    pub channel: Arc<str>,
    /// Greyed out after a timeout, ban or deletion.
    pub disabled: bool,
    pub deleted: bool,
    /// The "disconnected" line, replaced by "reconnected" on reconnect.
    pub disconnected_marker: bool,
    /// `MessageFlag::Similar`: like a recent message (unique chat); hidden
    /// with `hideSimilar`.
    pub similar: bool,
    /// Loaded from the recent-messages API (`MessageFlag::RecentMessage`);
    /// drawn faded like disabled messages (`fadeMessageHistory`).
    pub history: bool,
    /// `MessageFlag::Timeout`: "x has been timed out ..." lines.
    pub timeout: bool,
    /// `MessageFlag::ClearChat`: "Chat has been cleared by a moderator."
    pub clear_chat: bool,
    /// `MessageFlag::ModerationAction`: timeouts, bans, deletions, clears.
    pub moderation_action: bool,
    /// `MessageFlag::PubSub`: a moderation line from EventSub (with the
    /// moderator's name), which replaces the IRC line for the same timeout.
    pub pubsub: bool,
    /// `MessageFlag::Untimeout`: an unban or untimeout, which stops
    /// timeouts before it from stacking with later ones.
    pub untimeout: bool,
    /// The color the sender picked (`usernameColor`), `None` when unset.
    pub author_color: Option<Rgb>,
    /// External badges, whisper target, timeout stacking, bits, reward,
    /// highlight color and notice header: see [`Rare`].
    pub rare: RareParts,
    /// Message flags from tags (`Subscription`, `FirstMessage`, ...), as
    /// given to the highlight checks; read by filters.
    pub traits: MessageTraits,
    /// The client that sent it, from its `client-nonce` (Technorino).
    pub client: crate::client_detection::Client,
}

impl Message {
    /// The site this message is from. A user's ID, name or badges mean
    /// something only there; see [`Platform::user_key`].
    pub fn platform(&self) -> Platform {
        Platform::of(&self.channel)
    }

    /// Who wrote this, the way timeout lines name users
    /// ([`Rare::timeout_user`]): by login on Twitch, by ID on other sites,
    /// where names need not be unique.
    pub fn timeout_key(&self) -> Option<&str> {
        match self.platform() {
            Platform::Twitch => self.sender.login.as_deref(),
            _ => self.user_id(),
        }
    }

    /// The sender as user cards and commands take them where a name isn't
    /// enough, on sites other than Twitch: `id:<user id>`.
    pub fn sender_id_name(&self) -> Option<String> {
        let id = self.user_id().filter(|id| !id.is_empty())?;
        (self.platform() != Platform::Twitch).then(|| format!("id:{id}"))
    }

    /// The sender's name as a mention of them has it (`appendUsername`):
    /// the display name, or the login where the display name is another one.
    /// Logins are Twitch's: other sites have only the one name.
    pub fn name_to_mention(&self) -> &str {
        match self.sender_login() {
            Some(login)
                if self.platform() == Platform::Twitch
                    && !self.display_name().eq_ignore_ascii_case(login) =>
            {
                login
            }
            _ => self.display_name(),
        }
    }

    /// Whose user card a click on the sender's name opens.
    pub fn card_user(&self) -> String {
        self.sender_id_name()
            .unwrap_or_else(|| self.name_to_mention().to_owned())
    }

    /// The sender's name as it is shown.
    pub fn shown_name(&self, mode: NameMode) -> String {
        match self.sender_login() {
            Some(login) if self.platform() == Platform::Twitch => {
                formatted_user(login, self.display_name(), mode)
            }
            _ => self.display_name().to_owned(),
        }
    }

    /// The badges drawn with Twitch's images. On another site `badges`
    /// only says who someone is there (`moderator`), for highlights and
    /// filters; the images are in [`Rare::external_badges`].
    pub fn twitch_badges(&self) -> &[Badge] {
        match self.platform() {
            Platform::Twitch => &self.badges,
            _ => &[],
        }
    }

    /// A channel point redemption without user input
    /// (`makeChannelPointRewardMessage`): only its reward header. Stored
    /// as a system line, but Qt Chatterino doesn't flag it `System`.
    pub fn is_redemption_line(&self) -> bool {
        self.kind == MessageKind::System
            && self.words.is_empty()
            && self
                .rare
                .header
                .as_ref()
                .is_some_and(|h| h.kind == HeaderKind::ChannelPointReward)
    }

    pub fn from_chat(
        m: &ChatMessage,
        channel_emotes: &EmoteSets,
        global_emotes: &EmoteSets,
    ) -> Self {
        Self::from_chat_with(m, &[], channel_emotes, global_emotes, None, None)
    }

    /// [`Self::from_chat`] with the sender's 7TV personal emotes and
    /// `@name` mentions colored, and cheermotes.
    pub fn from_chat_with(
        m: &ChatMessage,
        personal_emotes: &[std::sync::Arc<chatterino_providers::EmoteMap>],
        channel_emotes: &EmoteSets,
        global_emotes: &EmoteSets,
        mentions: Option<&words::MentionCtx<'_>>,
        cheers: Option<&crate::cheers::CheerCtx<'_>>,
    ) -> Self {
        let time = m
            .timestamp_ms
            .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
            .map_or_else(Local::now, |t| t.with_timezone(&Local));
        let base = m.color.map(|c| [c.r, c.g, c.b]);
        let mut rare = RareParts::default();
        if let Some(bits) = m.bits.filter(|&b| b != 0) {
            rare.get_mut().bits = i32::try_from(bits).unwrap_or(i32::MAX);
        }
        if let Some(reward) = crate::channel_points::chat_reward_id(m) {
            rare.get_mut().reward_id = Some(reward.into());
        }
        Self {
            kind: MessageKind::Chat,
            id: m.id.as_deref().map(MessageId::new),
            time,
            sender: intern::sender(
                Some(&m.sender_login),
                &m.display_name,
                m.sender_id.as_deref(),
            ),
            // MessageBuilder::parseUsernameColor; the theme adjusts it as
            // text is drawn.
            name_color: color::normalize(
                base.or_else(|| {
                    m.sender_id
                        .as_deref()
                        .filter(|_| color::colorize_nicknames())
                        .map(color::random_color)
                })
                .unwrap_or(color::DEFAULT_NAME_COLOR),
                color::light_theme(),
            ),
            badges: intern::badges(&m.badges),
            emotes: m.emotes.clone().into(),
            words: {
                let mut words = words::split_with(
                    &m.text,
                    &m.emotes,
                    personal_emotes,
                    channel_emotes,
                    global_emotes,
                    mentions,
                    cheers,
                );
                words.shrink_to_fit();
                words
            },
            text: m.text.as_str().into(),
            badge_info: intern::badges(&m.badge_info),
            seq: 0,
            is_action: m.is_action,
            reply: crate::threads::Reply::from_tags(m, false).map(Box::new),
            highlighted: false,
            show_in_mentions: false,
            no_notification: false,
            channel: intern::str(&m.channel),
            disabled: false,
            deleted: false,
            disconnected_marker: false,
            similar: false,
            history: false,
            timeout: false,
            clear_chat: false,
            moderation_action: false,
            pubsub: false,
            untimeout: false,
            author_color: base,
            rare,
            client: m
                .client_nonce
                .as_deref()
                .map(crate::client_detection::detect)
                .unwrap_or_default(),
            traits: MessageTraits::default(),
        }
    }

    /// `Message::externalBadges`: what filters see as
    /// `author.external_badges`, e.g. `7tv:NNYS 2024`.
    pub fn external_badge_names(&self) -> Vec<String> {
        self.rare
            .external_badges
            .iter()
            .filter(|b| {
                !matches!(
                    b.source,
                    BadgeSource::FfzModerator | BadgeSource::FfzVip | BadgeSource::SharedChat
                )
            })
            .map(|b| b.name.clone())
            .collect()
    }

    pub fn sender_login(&self) -> Option<&str> {
        self.sender.login.as_deref()
    }

    pub fn display_name(&self) -> &str {
        &self.sender.display_name
    }

    /// The sender's user ID.
    pub fn user_id(&self) -> Option<&str> {
        self.sender.user_id.as_deref()
    }

    /// Replaces who sent the message.
    pub fn set_sender(&mut self, login: Option<&str>, display_name: &str, user_id: Option<&str>) {
        self.sender = intern::sender(login, display_name, user_id);
    }

    pub fn set_sender_login(&mut self, login: Option<&str>) {
        if self.sender_login() != login {
            self.sender = intern::sender(login, self.display_name(), self.user_id());
        }
    }

    pub fn set_display_name(&mut self, display_name: &str) {
        if self.display_name() != display_name {
            self.sender = intern::sender(self.sender_login(), display_name, self.user_id());
        }
    }

    pub fn set_user_id(&mut self, user_id: Option<&str>) {
        if self.user_id() != user_id {
            self.sender = intern::sender(self.sender_login(), self.display_name(), user_id);
        }
    }

    /// Whether the message has the id `id`.
    pub fn has_id(&self, id: &str) -> bool {
        self.id.as_ref().is_some_and(|own| own.is(id))
    }

    /// The [`Rare`] parts, to change them. This allocates them; to store
    /// what may be a default, use the `set_*` methods.
    pub fn rare_mut(&mut self) -> &mut Rare {
        self.rare.get_mut()
    }

    pub fn set_external_badges(&mut self, badges: Vec<Arc<ExternalBadge>>) {
        if badges.is_empty() && self.rare.external_badges.is_empty() {
            return;
        }
        self.rare_mut().external_badges = badges.into();
    }

    pub fn set_highlight_color(&mut self, color: Option<Rgba>) {
        if self.rare.highlight_color != color {
            self.rare_mut().highlight_color = color;
        }
    }

    pub fn set_whisper_to(&mut self, to: Option<&str>) {
        if self.rare.whisper_to.as_deref() != to {
            self.rare_mut().whisper_to = to.map(Into::into);
        }
    }

    pub fn set_timeout_user(&mut self, user: Option<&str>) {
        if self.rare.timeout_user.as_deref() != user {
            self.rare_mut().timeout_user = user.map(Into::into);
        }
    }

    pub fn set_header(&mut self, header: Option<Header>) {
        if self.rare.header != header {
            self.rare_mut().header = header;
        }
    }

    pub fn set_count(&mut self, count: u32) {
        if self.rare.count != count {
            self.rare_mut().count = count;
        }
    }

    /// Drops spare capacity, for storing.
    pub fn shrink(&mut self) {
        self.words.shrink_to_fit();
    }

    pub fn system(text: &str) -> Self {
        Self {
            kind: MessageKind::System,
            id: None,
            time: Local::now(),
            sender: intern::sender(None, "", None),
            name_color: [180, 180, 180],
            badges: intern::badges(&[]),
            emotes: Box::default(),
            words: text
                .split(' ')
                .filter(|w| !w.is_empty())
                // System messages can have links too, e.g. the sub-only
                // mode notice's subscribe link.
                .map(|w| words::span_or_link(text, w))
                .collect(),
            text: text.into(),
            badge_info: intern::badges(&[]),
            seq: 0,
            is_action: false,
            reply: None,
            highlighted: false,
            show_in_mentions: false,
            no_notification: true,
            channel: intern::str(""),
            disabled: false,
            deleted: false,
            disconnected_marker: false,
            similar: false,
            history: false,
            timeout: false,
            clear_chat: false,
            moderation_action: false,
            pubsub: false,
            untimeout: false,
            author_color: None,
            rare: RareParts::default(),
            traits: MessageTraits::default(),
            client: crate::client_detection::Client::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_twitch::TwitchEvent;
    use chatterino_twitch::irc::IrcMessage;

    fn chat(tags: &str, login: &str, text: &str) -> Message {
        let line = format!("@{tags} :{login}!{login}@{login} PRIVMSG #c :{text}");
        let TwitchEvent::Message(m) = TwitchEvent::from_irc(IrcMessage::parse(&line).unwrap())
        else {
            panic!("not a chat message: {line}");
        };
        Message::from_chat(&m, &EmoteSets::default(), &EmoteSets::default())
    }

    #[test]
    fn messages_from_one_user_share_the_sender() {
        let tags = "display-name=Forsen;user-id=22484632";
        let a = chat(tags, "forsen", "one");
        let mut b = chat(tags, "forsen", "two");
        assert!(Arc::ptr_eq(&a.sender, &b.sender));
        assert_eq!(a.sender_login(), Some("forsen"));
        assert_eq!(a.display_name(), "Forsen");
        assert_eq!(a.user_id(), Some("22484632"));

        // Changing one message's sender leaves the others alone.
        b.set_display_name("Someone");
        assert_eq!(b.display_name(), "Someone");
        assert_eq!(b.sender_login(), Some("forsen"));
        assert_eq!(b.user_id(), Some("22484632"));
        assert_eq!(a.display_name(), "Forsen");
        b.set_sender_login(None);
        b.set_user_id(None);
        assert_eq!((b.sender_login(), b.user_id()), (None, None));
        b.set_sender(Some("forsen"), "Forsen", Some("22484632"));
        assert!(Arc::ptr_eq(&a.sender, &b.sender));

        let system = Message::system("hi");
        assert_eq!(system.sender_login(), None);
        assert_eq!(system.display_name(), "");
        assert_eq!(system.user_id(), None);
    }

    #[test]
    fn ids_keep_their_text() {
        let uuid = "885196de-cb67-427a-baa8-82f9b0fcd05f";
        let m = chat(&format!("id={uuid}"), "a", "x");
        assert!(matches!(m.id, Some(MessageId::Uuid(_))));
        assert!(m.has_id(uuid));
        assert_eq!(
            m.id.as_ref().map(ToString::to_string).as_deref(),
            Some(uuid)
        );
        let m = chat("id=m1", "a", "x");
        assert!(m.has_id("m1") && !m.has_id("m2"));
        assert!(!Message::system("x").has_id(""));
    }

    #[test]
    fn rare_parts_are_only_allocated_when_set() {
        let mut m = chat("id=m1", "a", "x");
        assert!(m.rare.0.is_none());
        assert_eq!((m.rare.count, m.rare.bits), (1, 0));
        let plain = m.clone();

        // Storing defaults allocates nothing.
        m.set_count(1);
        m.set_external_badges(Vec::new());
        m.set_highlight_color(None);
        m.set_whisper_to(None);
        m.set_timeout_user(None);
        assert!(m.rare.0.is_none());

        m.set_count(3);
        m.set_whisper_to(Some("me"));
        assert_eq!(m.rare.count, 3);
        assert_eq!(m.rare.whisper_to.as_deref(), Some("me"));
        assert_ne!(m, plain);
        // Back to the defaults is equal to never set.
        m.set_count(1);
        m.set_whisper_to(None);
        assert!(m.rare.0.is_some());
        assert_eq!(m, plain);

        let cheer = chat("bits=100;custom-reward-id=r1", "a", "cheer100");
        assert_eq!(cheer.rare.bits, 100);
        assert_eq!(cheer.rare.reward_id.as_deref(), Some("r1"));
    }
}
