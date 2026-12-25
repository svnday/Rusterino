//! The chat model behind the Chatterino UI.
//!
//! This crate turns Twitch events into per-channel message history the UI
//! can draw. It does no networking and no drawing, so it is easy to test.

pub mod activity;
pub mod ascii_art;
pub mod channel_action;
pub mod channel_pick;
pub mod channel_points;
pub mod chatter_list;
pub mod chatty_import;
pub mod cheers;
pub mod client_detection;
pub mod cold;
pub mod color;
pub mod command_line;
pub mod commands;
pub mod completion;
pub mod connection_messages;
pub mod emoji;
pub mod emote_popup;
pub mod eventsub;
pub mod filtered_channel;
pub mod filters;
pub mod followed_channels;
pub mod format_time;
pub mod highlights;
pub mod ignores;
pub mod input_history;
pub mod intern;
pub mod layout;
pub mod links;
pub mod live;
pub mod live_emotes;
pub mod logging;
pub mod markdown;
pub mod membership;
mod message;
mod message_id;
pub mod message_json;
pub mod message_view;
pub mod moderation;
pub mod moderation_actions;
pub mod multi_channel;
pub mod notebook;
pub mod notebook_layout;
pub mod notifications;
pub mod overlay;
pub mod own_emotes;
pub mod paths;
pub mod pause;
pub mod personal_emotes;
pub mod pinned;
pub mod platform;
pub mod popup_window;
pub mod quick_switcher;
pub mod recent_messages;
pub mod search;
pub mod seen_names;
pub mod selection;
pub mod send;
pub mod shared_chat;
pub mod similarity;
pub mod site_chat;
pub mod split_header;
pub mod split_menu;
pub mod streamer_mode;
pub mod streamlink;
pub mod tab_groups;
pub mod tab_highlight;
pub mod tab_history;
pub mod theme;
pub mod threads;
pub mod user_data;
pub mod usernotice;
pub mod words;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

pub use chatterino_providers::badges::{ExternalBadge, FfzChannelBadges, SharedBadges};
pub use chatterino_providers::paints::SharedPaints;

use chatterino_twitch::{ChatMessage, ClientEvent, RoomState, TwitchEvent};

use highlights::{
    AnnouncementColor, CheckParams, HighlightController, HighlightSettings, MessageTraits, Sound,
};
use ignores::{IgnoreParams, IgnoreSettings};
use platform::Platform;
use tab_highlight::HighlightState;

pub use message::{Header, HeaderKind, Message, MessageKind, Rare, RareParts, Rgb, Sender};
pub use message_id::{IdText, MessageId};
pub use words::{Button, EmoteSets, Layers, Mention, TwitchGif, Word, WordAction};

/// The sequence number of a channel's first live message.
const FIRST_SEQ: u64 = 1 << 40;

/// Numbers messages so views can cache their layout. Appended messages
/// count up from `FIRST_SEQ`; history added at the start counts down from
/// it, so a channel's front has its lowest numbers. The counters are shared
/// by every channel, so a message's number is unique in the whole app and
/// a multi-channel split can show the same `Arc<Message>` as its source.
static NEXT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(FIRST_SEQ);
static PREV_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(FIRST_SEQ);

/// The number for a message added at the end or in place of another.
pub(crate) fn next_seq() -> u64 {
    NEXT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A number above that of every message there is, wherever it is shown:
/// what [`message_view::MessageIndex::hide_before`] takes to clear a view.
pub fn number_after_all() -> u64 {
    NEXT_SEQ.load(std::sync::atomic::Ordering::Relaxed)
}

/// The number for history added at the start.
pub(crate) fn prev_seq() -> u64 {
    PREV_SEQ.fetch_sub(1, std::sync::atomic::Ordering::Relaxed) - 1
}

/// How many messages a channel keeps. Chatterino's default.
pub const DEFAULT_MESSAGE_LIMIT: usize = 1000;

/// The special channel highlighted messages are copied to.
pub const MENTIONS_CHANNEL: &str = "/mentions";
/// The special channel whispers go to.
pub const WHISPERS_CHANNEL: &str = "/whispers";
/// `TwitchIrcServer::automodChannel`: AutoMod catches from every channel
/// you moderate.
pub const AUTOMOD_CHANNEL: &str = "/automod";
/// `TwitchIrcServer::liveChannel`: where channels announce going live.
pub const LIVE_CHANNEL: &str = "/live";
/// Moltorino's activity feed: alerts from every open channel.
pub use activity::ACTIVITY_CHANNEL;

/// `MessageFlag::Subscription` message types (`SUB_MESSAGE_TYPES` in
/// `MessageBuilder.cpp`).
const SUB_MESSAGE_TYPES: [&str; 4] = ["sub", "subgift", "resub", "submysterygift"];

/// What new messages are checked against: highlights, ignores and who
/// is logged in.
#[derive(Debug, Clone, Copy)]
pub struct Highlighter<'a> {
    pub controller: &'a HighlightController,
    pub ignores: &'a IgnoreSettings,
    /// The logged-in login, `None` when anonymous.
    pub login: Option<&'a str>,
    /// How timeouts and deletions are shown.
    pub moderation: moderation::ModerationOptions,
    /// How replies are built.
    pub replies: threads::ReplyOptions,
    /// Unique chat (R9K) settings.
    pub similarity: similarity::SimilarityOptions,
    /// Room IDs of the open channels: a shared message from one of them
    /// doesn't highlight the tab twice.
    pub open_room_ids: &'a [String],
}

/// A message that triggered a highlight (`HighlightAlert`): what to play
/// and whether to flash the taskbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightAlert {
    pub channel: String,
    pub sound: Option<Sound>,
    pub window_alert: bool,
}

/// `MessageBuilder::parseMessageTags`: message flags from the `msg-id` tag.
/// A notice's system line: its text, the users named in it, and what
/// the highlight checks see.
struct NoticeLine<'a> {
    text: &'a str,
    users: &'a [usernotice::User<'a>],
    highlight_text: &'a str,
    sender: Option<&'a str>,
    /// Whether it may highlight the tab (no `DoNotTriggerNotification`).
    notify: bool,
}

pub fn traits_from_msg_id(msg_id: &str, announcement_color: Option<&str>) -> MessageTraits {
    let mut t = MessageTraits::default();
    match msg_id {
        "" => {}
        "highlighted-message" => t.redeemed = true,
        "gigantified-emote-message" => t.gigantified_emote = true,
        id if SUB_MESSAGE_TYPES.contains(&id) => t.subscription = true,
        "announcement" => {
            t.announcement = true;
            t.announcement_color = announcement_color
                .map_or_else(AnnouncementColor::default, AnnouncementColor::parse);
        }
        // TODO (C++ too): don't label modiversary messages as watch streaks.
        "viewermilestone" | "modiversary" => t.watch_streak = true,
        _ => t.uncategorized_notification = true,
    }
    t
}

/// `processIgnorePhrases` on a copy of the message.
fn process_ignores(ignores: &IgnoreSettings, m: &ChatMessage) -> ChatMessage {
    let mut m = m.clone();
    ignores.process_phrases(&mut m.text, &mut m.emotes);
    m
}

fn chat_traits(m: &ChatMessage) -> MessageTraits {
    let mut t = traits_from_msg_id(m.msg_id.as_deref().unwrap_or_default(), None);
    t.first_message = m.first_message && !m.text.is_empty();
    // RedeemedChannelPointReward
    t.redeemed |= channel_points::chat_reward_id(m).is_some();
    t
}

impl Highlighter<'_> {
    /// Runs the highlight checks on `msg` and sets its highlight flags
    /// (`MessageBuilder::parseHighlights`). `channel_live` is what filter
    /// highlights see as `channel.live`.
    pub fn apply(
        &self,
        msg: &mut Message,
        text: &str,
        traits: MessageTraits,
        channel_live: bool,
        alerts: &mut Vec<HighlightAlert>,
    ) {
        self.apply_colored(msg, text, (traits, None), channel_live, alerts);
    }

    /// [`Self::apply`] for a message with a color of its own, used instead
    /// of the one set for subscriptions.
    pub(crate) fn apply_colored(
        &self,
        msg: &mut Message,
        text: &str,
        (traits, subscription_color): (MessageTraits, Option<highlights::Rgba>),
        channel_live: bool,
        alerts: &mut Vec<HighlightAlert>,
    ) {
        msg.traits = traits;
        let login = msg.sender.login.clone().unwrap_or_default();
        let own = self.login.is_some_and(|me| me.eq_ignore_ascii_case(&login));
        let filter_msg = msg.clone();
        let filter_context = filters::MessageContext {
            message: &filter_msg,
            channel_live,
            watching: None,
            own,
        };
        let Some(result) = self.controller.check(&CheckParams {
            sender_login: &login,
            text,
            badges: &msg.badges,
            traits,
            is_self: own,
            subscription_color,
            filter_context: Some(&filter_context),
        }) else {
            return;
        };
        msg.highlighted = true;
        msg.set_highlight_color(result.color);
        msg.show_in_mentions = result.show_in_mentions;
        // MessageBuilder::triggerHighlights
        if result.alert || result.sound.is_some() {
            alerts.push(HighlightAlert {
                channel: msg.channel.to_string(),
                sound: result.sound,
                window_alert: result.alert,
            });
        }
    }
}

/// One joined channel and its message history.
#[derive(Debug, Clone)]
pub struct Channel {
    /// Channel login, lowercase, without `#`; for another site's chat,
    /// its key ([`platform`]).
    pub name: String,
    /// The newest messages, oldest first. With a big scrollback limit
    /// these are only the hot window; older ones are in [`Self::cold`].
    ///
    /// Shared with search and thread popups, user cards and reply
    /// threads, which hold the same messages instead of copies
    /// (Chatterino's `MessagePtr`). Change one with [`Arc::make_mut`].
    pub messages: VecDeque<Arc<Message>>,
    /// Messages older than `messages`, kept on disk ([`cold`]).
    cold: cold::ColdLog,
    /// The activity feed's alert behind each of its lines, by `seq`, for
    /// their "Hide …" menu entries. Empty in every other channel.
    pub activity_alerts: VecDeque<(u64, activity::Alert)>,
    /// How many messages stay in `messages` once older ones go cold.
    hot_limit: usize,
    pub room_state: RoomState,
    /// Our own standing here, from `USERSTATE` badges.
    pub is_mod: bool,
    pub is_vip: bool,
    pub is_staff: bool,
    /// From the `broadcaster` badge in `USERSTATE`.
    pub is_broadcaster: bool,
    /// The last message we sent, to get around Twitch's duplicate check.
    pub last_sent_message: String,
    /// This channel's FFZ, BTTV and 7TV emotes.
    pub emotes: EmoteSets,
    /// Global emotes, shared by every channel.
    pub global_emotes: EmoteSets,
    /// Chatterino, FFZ, BTTV and 7TV badges, shared by every channel.
    pub badges: SharedBadges,
    /// The channel's own FFZ badges (`ffzChannelBadges`,
    /// `ffzCustomModBadge`, `ffzCustomVipBadge`).
    pub ffz_badges: FfzChannelBadges,
    /// 7TV personal emotes, shared by every channel.
    pub personal_emotes: personal_emotes::SharedPersonalEmotes,
    /// The account's own Twitch emotes; every channel shares them.
    pub own_twitch_emotes: own_emotes::SharedOwnEmotes,
    /// On other sites than Twitch: the site's own emotes that the user can
    /// send here.
    pub site_emotes: Arc<chatterino_providers::EmoteMap>,
    /// The channel's follower emotes, while the account follows it and
    /// isn't subscribed (`TwitchChannel::localTwitchEmotes`).
    pub follower_emotes: chatterino_providers::EmoteMap,
    /// The channel's cheermotes (`cheerEmoteSets_`).
    pub cheers: cheers::CheerSets,
    /// `stackBits`: one cheermote image with the total for a message.
    pub stack_bits: bool,
    /// Recent chatters, for user completion (`ChannelChatters`).
    pub chatters: completion::ChatterSet,
    /// Live status and display name, from Helix.
    pub live: live::LiveState,
    /// Recent-messages history bookkeeping.
    pub history: recent_messages::HistoryState,
    /// Name colors of users seen here (`ChannelChatters::getUserColor`).
    pub user_colors: std::collections::HashMap<String, Rgb>,
    /// Users who joined or left, waiting to be listed together.
    pub(crate) membership: Option<Box<membership::Pending>>,
    /// `TwitchChannel::sendWaitEnd_`: when slow mode or a timeout lets us
    /// chat again.
    pub send_wait_until: Option<std::time::Instant>,
    /// Rusterino: a mod timed us out or banned us here, so the input box
    /// can say so. Twitch doesn't tell chat apps the reason.
    pub chat_block: Option<ChatBlock>,
    /// The shared chat session this channel is in.
    pub shared_chat: shared_chat::SharedChat,
    /// How many of our own messages arrived live (for
    /// `pulseTextInputOnSelfMessage`).
    pub own_messages: u64,
    /// A message of ours, new or old, has said who we are here (its badges).
    pub standing_known: bool,
    /// The site itself said who we are here ([`Self::told_standing`]).
    standing_told: bool,
    /// On other sites than Twitch: whose names have been seen here.
    pub names: seen_names::SeenNames,
    /// `findAllUsernames`: mention names written without an `@`.
    pub find_all_usernames: bool,
    /// `channelLinks` (Technorino): `#name` words open that channel.
    pub channel_links: bool,
    /// Technorino's abnormal nonce detection: chat from a client with an
    /// odd `client-nonce` gets an "Abnormal nonce: x" line above it.
    pub abnormal_nonces: bool,
    /// `markdownParsing` (Technorino): markdown styles in chat.
    pub markdown: bool,
    /// Reply threads by root message id (`TwitchChannel::threads_`).
    pub threads: std::collections::HashMap<String, threads::MessageThread>,
    /// Rewards with user input seen on PubSub, by ID
    /// (`channelPointRewards_`).
    pub channel_point_rewards:
        std::collections::HashMap<String, channel_points::ChannelPointReward>,
    /// Chat messages waiting for their reward (`waitingRedemptions_`).
    waiting_redemptions: Vec<channel_points::QueuedRedemption>,
    limit: usize,
    /// How the message list changed, for views that follow it
    /// incrementally ([`message_view::MessageIndex`]).
    log: MessageLog,
    /// What `log.greyed_out` counted last, newest last.
    greyed_out: VecDeque<moderation::GreyedOut>,
    /// `log.greyed_out` when `/mentions` was last told about it.
    greyed_out_in_mentions: u64,
    /// What `log.removed` counted last, newest last: the number of the
    /// message, and that of the one in its place.
    removed: VecDeque<(u64, Option<u64>)>,
    /// Writes new messages to the chat logs (`Channel::addMessage` with
    /// `MessageContext::Original`). Only the channels the app joins have
    /// one.
    pub logger: Option<logging::SharedLogger>,
}

/// Counts changes to a channel's message list, so a view can catch up by
/// popping from the front and appending at the back instead of
/// rescanning every message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageLog {
    /// Unique per channel instance.
    pub channel: u64,
    /// Bumped on any change other than appending at the back or dropping
    /// from the front: history put at the start, inserted or replaced
    /// messages.
    pub structure: u64,
    /// Messages dropped from the front since the last structure change.
    pub popped: u64,
    /// Messages appended at the back since the last structure change.
    pub pushed: u64,
    /// Messages that were replaced or removed, ever. One that is gone
    /// without that made room for newer ones.
    pub removed: u64,
    /// Bumped when messages were greyed out where they are, which isn't a
    /// structure change.
    pub greyed_out: u64,
    /// Messages appended at the back, ever, that asked their tab to show
    /// "new messages" and "highlighted" ([`tab_highlight::request_for`]).
    /// What happens to a message after that doesn't change these.
    pub asked_new: u64,
    pub asked_highlight: u64,
    /// The numbers of the channel's cold messages ([`cold::ColdLog`]):
    /// `cold_first..cold_end`. Neither ever goes down. While the channel
    /// uses cold storage, every message dropped from the front of the
    /// hot ones becomes the next cold one.
    pub cold_first: u64,
    pub cold_end: u64,
}

/// How many of the messages that were replaced or removed a channel
/// remembers. Those who ask do so many times a second.
const REMOVED_KEPT: usize = 256;

impl MessageLog {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            channel: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            structure: 0,
            popped: 0,
            pushed: 0,
            removed: 0,
            greyed_out: 0,
            asked_new: 0,
            asked_highlight: 0,
            cold_first: 0,
            cold_end: 0,
        }
    }
}

impl Channel {
    pub fn new(name: &str) -> Self {
        Self::with_limit(name, DEFAULT_MESSAGE_LIMIT)
    }

    /// A channel name as channels are keyed: trimmed, without `#`,
    /// lowercase.
    /// Other sites' chats keep their site in front ([`platform`]).
    pub fn normalize_name(name: &str) -> String {
        platform::normalize_key(name)
    }

    pub fn with_limit(name: &str, limit: usize) -> Self {
        let name = Self::normalize_name(name);
        Self {
            room_state: RoomState {
                channel: name.clone(),
                ..RoomState::default()
            },
            name,
            messages: VecDeque::new(),
            cold: cold::ColdLog::default(),
            activity_alerts: VecDeque::new(),
            hot_limit: cold::HOT_MESSAGES,
            is_mod: false,
            is_vip: false,
            is_staff: false,
            is_broadcaster: false,
            last_sent_message: String::new(),
            emotes: EmoteSets::default(),
            global_emotes: EmoteSets::default(),
            badges: SharedBadges::default(),
            ffz_badges: FfzChannelBadges::default(),
            personal_emotes: Default::default(),
            own_twitch_emotes: Default::default(),
            site_emotes: Arc::default(),
            follower_emotes: Default::default(),
            cheers: Default::default(),
            stack_bits: false,
            chatters: completion::ChatterSet::default(),
            live: live::LiveState::default(),
            history: recent_messages::HistoryState::default(),
            user_colors: std::collections::HashMap::new(),
            membership: None,
            send_wait_until: None,
            chat_block: None,
            shared_chat: shared_chat::SharedChat::default(),
            own_messages: 0,
            standing_known: false,
            standing_told: false,
            names: seen_names::SeenNames::default(),
            find_all_usernames: false,
            channel_links: false,
            abnormal_nonces: false,
            markdown: false,
            threads: std::collections::HashMap::new(),
            channel_point_rewards: std::collections::HashMap::new(),
            waiting_redemptions: Vec::new(),
            limit: limit.max(1),
            log: MessageLog::new(),
            greyed_out: VecDeque::new(),
            greyed_out_in_mentions: 0,
            removed: VecDeque::new(),
            logger: None,
        }
    }

    /// The third-party badges a message from its sender gets now.
    pub fn external_badges(&self, msg: &Message) -> Vec<Arc<ExternalBadge>> {
        badges_for(&self.badges, msg, Some(&self.ffz_badges))
    }

    /// A chat message from this channel, with `@name` mentions colored.
    pub fn build_chat(&self, m: &ChatMessage) -> Message {
        let ctx = words::MentionCtx {
            colors: &self.user_colors,
            chatters: &self.chatters,
            find_all: self.find_all_usernames,
            channel_links: self.channel_links,
            markdown: self.markdown,
        };
        let personal = personal_emotes::sets_for(&self.personal_emotes, m.sender_id.as_deref());
        let cheers = m.bits.map(|bits| cheers::CheerCtx {
            sets: &self.cheers,
            bits: i32::try_from(bits).unwrap_or(i32::MAX),
            stack: self.stack_bits,
        });
        let mut message = Message::from_chat_with(
            m,
            &personal,
            &self.emotes,
            &self.global_emotes,
            Some(&ctx),
            cheers.as_ref(),
        );
        if self.abnormal_nonces
            && message.client == client_detection::Client::Abnormal
            && let Some(nonce) = &m.client_nonce
        {
            message.set_header(Some(client_detection::abnormal_nonce_header(nonce)));
        }
        message
    }

    /// `Channel::addMessage`: adds a message at the end and logs it.
    pub fn push(&mut self, message: Message) {
        self.log_message(&message);
        self.push_unlogged(message);
    }

    fn log_message(&self, message: &Message) {
        if let Some(logger) = &self.logger {
            let stream_id = if self.live.status.live {
                self.live.status.stream_id.as_str()
            } else {
                ""
            };
            logger.add_message(&self.name, message, stream_id);
        }
    }

    /// Adds a message that is not logged (`MessageFlag::DoNotLog`: whispers
    /// shown inline in other channels).
    pub fn push_unlogged(&mut self, mut message: Message) {
        if message.kind == MessageKind::Chat
            && !message.moderation_action
            && let Some(login) = &message.sender.login
            && message.rare.whisper_to.is_none()
        {
            self.user_colors
                .insert(login.to_string(), message.name_color);
        }
        message.seq = next_seq();
        message.shrink();
        self.append(Arc::new(message));
    }

    /// Adds a message another channel holds, keeping its number
    /// (`MessageContext::Repost`): not logged, no name color noted.
    pub fn push_shared(&mut self, message: Arc<Message>) {
        self.append(message);
    }

    fn append(&mut self, message: Arc<Message>) {
        self.ask_for_tab(&message);
        self.put_last(message);
    }

    /// Notes that a message came in that may mark the tab showing this.
    pub(crate) fn ask_for_tab(&mut self, message: &Message) {
        // `highlightMentions` is asked when the tabs are marked.
        match tab_highlight::request_for(message, &self.name, true) {
            Some(HighlightState::Highlighted) => self.log.asked_highlight += 1,
            Some(HighlightState::NewMessage) => self.log.asked_new += 1,
            Some(HighlightState::None) | None => {}
        }
    }

    fn put_last(&mut self, message: Arc<Message>) {
        self.make_room();
        self.messages.push_back(message);
        self.log.pushed += 1;
    }

    /// Replaces every message with ones other channels hold, keeping the
    /// newest `limit`.
    ///
    /// Messages this channel already moved to disk stay as they are, since
    /// the channels the messages come from may no longer have them at hand.
    /// What isn't there goes on after them: what this channel had in memory,
    /// what arrived since, and anything else that is newer. Messages go to
    /// disk in the order they arrived, which is not always that of their
    /// times: YouTube's come late.
    pub fn set_shared(&mut self, mut messages: Vec<Arc<Message>>) {
        if let Some(last) = self.cold.newest() {
            let here: HashSet<u64> = self.messages.iter().map(|m| m.seq).collect();
            let highest = here.iter().copied().max().max(self.cold.max_seq());
            let replaced = self.removed.iter();
            let replaced: HashMap<u64, u64> =
                replaced.filter_map(|&(old, by)| Some((by?, old))).collect();
            messages.retain(|m| {
                // One in place of another belongs where that one was: its
                // own number, then those it had before.
                let older = |seq: &u64| replaced.get(seq).copied();
                let numbers = std::iter::successors(Some(m.seq), older);
                if numbers.clone().any(|seq| here.contains(&seq)) {
                    return true;
                }
                let arrived = numbers.clone().last() > highest && !m.history;
                if !arrived && m.time <= last.time {
                    return false;
                }
                let on_disk = numbers.clone().find_map(|seq| self.cold.find_seq(seq));
                on_disk.is_none_or(|old| old.seq != m.seq && m.time > old.time)
            });
        }
        let skip = messages.len().saturating_sub(self.limit);
        self.messages = messages.into_iter().skip(skip).collect();
        self.trim();
        self.structure_changed();
    }

    /// Replaces the messages in memory with ones another channel holds.
    /// Those at the start that stay as they are don't count as a change.
    /// [`Self::ask_for_tab`] is for those that are new.
    pub(crate) fn replace_shared(&mut self, messages: Vec<Arc<Message>>) {
        let same = self
            .messages
            .iter()
            .zip(&messages)
            .take_while(|(old, new)| Arc::ptr_eq(old, new))
            .count();
        let changed = same < self.messages.len();
        self.messages.truncate(same);
        let new = messages.into_iter().skip(same);
        if changed {
            self.messages.extend(new);
            self.trim();
            self.structure_changed();
        } else {
            new.for_each(|m| self.put_last(m));
        }
    }

    /// How many messages the channel keeps.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Changes how many messages the channel keeps (the scrollback
    /// setting); the oldest ones past a smaller limit are dropped.
    pub fn set_limit(&mut self, limit: usize) {
        let limit = limit.max(1);
        if limit == self.limit {
            return;
        }
        self.limit = limit;
        self.trim();
    }

    /// The older messages that are kept on disk; see [`cold`].
    pub fn cold(&self) -> &cold::ColdLog {
        &self.cold
    }

    /// Moves messages past the newest `hot_limit` to cold storage in
    /// `pool` (in memory without one), whatever the scrollback limit.
    /// Channels do this by themselves once [`cold::enable`] was called
    /// and their limit is at least [`cold::MIN_LIMIT`].
    pub fn use_cold_storage(&mut self, pool: Option<Arc<cold::Pool>>, hot_limit: usize) {
        self.hot_limit = hot_limit.max(1);
        self.cold.activate(pool);
        self.trim();
    }

    /// Every message the channel has, hot and cold.
    pub fn total_len(&self) -> usize {
        self.cold.len() + self.messages.len()
    }

    /// Calls `f` with every message, oldest first: the cold ones read
    /// from disk block by block, then the hot ones.
    pub fn for_each_message(&self, f: &mut dyn FnMut(&Arc<Message>)) {
        self.cold.for_each(self.cold.range(), &mut |_, m| f(m));
        for m in &self.messages {
            f(m);
        }
    }

    /// The message numbered `seq`, hot or cold.
    pub fn message_by_seq(&self, seq: u64) -> Option<Arc<Message>> {
        self.messages
            .iter()
            .rev()
            .find(|m| m.seq == seq)
            .cloned()
            .or_else(|| self.cold.find_seq(seq))
    }

    /// The message with this id, if it is at hand: a hot one, or a cold
    /// one that was read lately (one a view shows, say). Old messages
    /// that are only on disk aren't searched.
    pub fn find_message(&self, id: &str) -> Option<Arc<Message>> {
        self.messages
            .iter()
            .rev()
            .find(|m| m.has_id(id))
            .cloned()
            .or_else(|| self.cold.find_id_at_hand(id))
    }

    /// Like [`Self::find_message`], but reads what is on disk too: for
    /// something the user does with one message, which a merged split may
    /// show while this channel hasn't read it.
    pub fn look_up_message(&self, id: &str) -> Option<Arc<Message>> {
        self.find_message(id).or_else(|| self.cold.find_id(id))
    }

    /// Shows what `source` shows: the same hot messages and a snapshot
    /// of its cold ones, shared, not copied.
    pub fn share_messages_of(&mut self, source: &Channel) {
        self.messages = source.messages.clone();
        self.cold = source.cold.clone();
        self.limit = self.limit.max(source.total_len());
        self.log = MessageLog::new();
    }

    /// How many messages `messages` holds before the oldest leaves.
    /// Starts using cold storage when the channel should.
    fn hot_capacity(&mut self) -> usize {
        if !self.cold.is_active()
            && self.limit >= cold::MIN_LIMIT
            && self.messages.len() >= self.hot_limit
            && let Some(pool) = cold::pool()
        {
            self.cold.activate(Some(pool));
        }
        if self.cold.is_active() {
            self.hot_limit.min(self.limit)
        } else {
            self.limit
        }
    }

    /// Makes room for one more message.
    fn make_room(&mut self) {
        let capacity = self.hot_capacity();
        while self.messages.len() >= capacity {
            self.evict_front(capacity);
        }
    }

    /// Brings the channel back under its limits after messages were
    /// inserted or a limit changed.
    pub(crate) fn trim(&mut self) {
        let capacity = self.hot_capacity();
        // The oldest go first: cold ones before hot ones.
        let cold_quota = self.limit - capacity.min(self.limit);
        if self.cold.len() > cold_quota {
            self.cold.drop_front(self.cold.len() - cold_quota);
        }
        while self.messages.len() > capacity {
            self.evict_front(capacity);
        }
    }

    /// Takes the oldest hot message out: into cold storage if the
    /// channel uses it and has room there, otherwise it is dropped.
    fn evict_front(&mut self, capacity: usize) {
        let Some(removed) = self.messages.pop_front() else {
            return;
        };
        self.log.popped += 1;
        self.message_removed_from_start(&removed);
        let cold_quota = self.limit - capacity.min(self.limit);
        if self.cold.is_active() && (cold_quota > 0 || !self.cold.is_empty()) {
            self.cold.push(removed);
            if self.cold.len() > cold_quota {
                self.cold.drop_front(self.cold.len() - cold_quota);
            }
        }
    }

    /// Notes that the message numbered `seq` was removed, or replaced with
    /// the one numbered `by`, for splits that keep what left the channel.
    pub(crate) fn message_removed(&mut self, seq: u64, by: Option<u64>) {
        if self.removed.len() == REMOVED_KEPT {
            self.removed.pop_front();
        }
        self.removed.push_back((seq, by));
        self.log.removed += 1;
    }

    /// What [`Self::message_removed`] noted since [`MessageLog::removed`]
    /// was `seen`.
    pub(crate) fn removed_since(&self, seen: u64) -> impl Iterator<Item = (u64, Option<u64>)> {
        let new = self.log.removed.saturating_sub(seen);
        let known = self.removed.len();
        let new = usize::try_from(new).unwrap_or(known).min(known);
        self.removed.range(known - new..).copied()
    }

    /// The number of the message that is in place of the one numbered `seq`
    /// now, if that was replaced and not long ago.
    pub fn replacement_of(&self, seq: u64) -> Option<u64> {
        let mut now = seq;
        for (old, by) in &self.removed {
            if *old == now {
                now = (*by)?;
            }
        }
        (now != seq).then_some(now)
    }

    /// Takes over which messages of `source` were replaced, for a view of
    /// some of them ([`Self::replacement_of`]).
    pub fn share_replacements_of(&mut self, source: &Channel) {
        self.removed.clone_from(&source.removed);
        self.log.removed = source.log.removed;
    }

    /// How the message list changed; see [`MessageLog`].
    pub fn message_log(&self) -> MessageLog {
        let cold = self.cold.range();
        MessageLog {
            cold_first: cold.start,
            cold_end: cold.end,
            ..self.log
        }
    }

    /// Notes a change other than appending or dropping from the front.
    pub(crate) fn structure_changed(&mut self) {
        self.log.structure += 1;
        self.log.popped = 0;
        self.log.pushed = 0;
    }

    /// The thread a reply belongs to, by root id: the known thread, or a
    /// new one when its root is still here (`IrcMessageHandler`'s reply
    /// handling).
    fn reply_thread(&mut self, m: &ChatMessage, h: &Highlighter<'_>) -> Option<String> {
        let id = m.reply_parent.as_ref()?.thread_id.clone()?;
        if !self.threads.contains_key(&id) {
            let root = self.messages.iter().rev().find(|r| r.has_id(&id))?;
            self.threads
                .insert(id.clone(), threads::MessageThread::new(root.clone()));
        }
        let thread = self.threads.get_mut(&id)?;
        threads::check_thread_subscription(h.replies, h.login, m, thread);
        Some(id)
    }

    /// The reply context: the parent from its thread or this channel, or
    /// only what the tags say (`MessageBuilder::parseThread`).
    fn reply_context(
        &self,
        m: &ChatMessage,
        thread: Option<&str>,
        h: &Highlighter<'_>,
    ) -> Option<threads::Reply> {
        let p = m.reply_parent.as_ref()?;
        if let Some(thread) = thread.and_then(|t| self.threads.get(t)) {
            let parent = if p.thread_id.as_deref() == Some(p.message_id.as_str()) {
                None
            } else if let Some(t) = self.threads.get(&p.message_id) {
                Some(&*t.root)
            } else {
                self.messages
                    .iter()
                    .rev()
                    .find(|r| r.has_id(p.message_id.as_str()))
                    .map(|r| &**r)
            };
            let shown = parent.unwrap_or(&thread.root);
            return Some(threads::Reply::from_message(
                &thread.root_id,
                &p.message_id,
                shown,
            ));
        }
        let blocked = h.ignores.is_ignored(&IgnoreParams {
            message: &m.text,
            user_id: p.user_id.as_deref().unwrap_or_default(),
            is_mod: self.is_mod,
            is_broadcaster: self.is_broadcaster(),
            ..IgnoreParams::default()
        });
        threads::Reply::from_tags(m, blocked)
    }

    /// `TwitchChannel::getOrCreateThread`.
    pub fn get_or_create_thread(
        &mut self,
        root: &Arc<Message>,
    ) -> Option<&mut threads::MessageThread> {
        let id = root.id.clone()?;
        Some(
            self.threads
                .entry(id.to_string())
                .or_insert_with(|| threads::MessageThread::new(root.clone())),
        )
    }

    /// The thread a message is a reply in.
    pub fn thread_of(&self, msg: &Message) -> Option<&threads::MessageThread> {
        self.threads.get(msg.reply.as_ref()?.thread.as_ref()?)
    }

    /// `TwitchChannel::messageRemovedFromStart`: a thread goes once its
    /// last reply has scrolled out.
    fn message_removed_from_start(&mut self, removed: &Message) {
        if let Some(id) = removed.reply.as_ref().and_then(|r| r.thread.as_deref())
            && self.thread_replies(id).next().is_none()
        {
            self.threads.remove(id);
        }
    }

    /// What a reply thread popup shows (`addMessagesFromThread`): the
    /// root, then the replies still in the channel, shared with it. They
    /// keep their channel numbers, which views tell rows apart by; a root
    /// numbered like one of the replies (from elsewhere) gets a copy
    /// numbered 0.
    pub fn thread_messages(&self, root: &Arc<Message>, root_id: &str) -> Vec<Arc<Message>> {
        let replies: Vec<Arc<Message>> = self.thread_replies(root_id).cloned().collect();
        let root = if replies
            .iter()
            .any(|r| r.seq == root.seq && !Arc::ptr_eq(r, root))
        {
            let mut copy = Message::clone(root);
            copy.seq = 0;
            Arc::new(copy)
        } else {
            Arc::clone(root)
        };
        let mut messages = Vec::with_capacity(replies.len() + 1);
        messages.push(root);
        messages.extend(replies);
        messages
    }

    /// A thread's replies still in the channel (`MessageThread::replies`).
    pub fn thread_replies<'a>(
        &'a self,
        root_id: &'a str,
    ) -> impl Iterator<Item = &'a Arc<Message>> {
        self.messages.iter().filter(move |m| {
            m.reply
                .as_ref()
                .and_then(|r| r.thread.as_deref())
                .is_some_and(|t| t == root_id)
        })
    }

    /// Finds the threads of replies added from history, whose roots came
    /// with them.
    pub fn index_threads(&mut self) {
        let mut found = Vec::new();
        for m in &self.messages {
            if let Some(id) = m.reply.as_ref().and_then(|r| r.thread.as_deref())
                && !self.threads.contains_key(id)
                && let Some(root) = self.messages.iter().find(|r| r.has_id(id))
            {
                found.push(root.clone());
            }
        }
        for root in found {
            self.get_or_create_thread(&root);
        }
    }

    /// `MessageBuilder::isIgnored`.
    fn is_ignored(&self, ignores: &IgnoreSettings, m: &ChatMessage) -> bool {
        ignores.hides_user(&m.sender_login, &m.text)
            || ignores.is_ignored(&IgnoreParams {
                message: &m.text,
                user_id: m.sender_id.as_deref().unwrap_or_default(),
                user_login: "",
                is_mod: self.is_mod,
                is_broadcaster: self.is_broadcaster(),
            })
    }

    /// Whether we are this channel's broadcaster. Set from `USERSTATE`'s
    /// broadcaster badge.
    pub fn is_broadcaster(&self) -> bool {
        self.is_broadcaster
    }

    /// `TwitchChannel::hasModRights`.
    pub fn has_mod_rights(&self) -> bool {
        self.is_mod || self.is_broadcaster
    }

    /// `/mentions`, `/whispers` and other channels that aren't a Twitch
    /// channel to join.
    /// `Feed::eventType`: the alert a line of the activity feed came from.
    pub fn activity_alert(&self, seq: u64) -> Option<&activity::Alert> {
        self.activity_alerts
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, alert)| alert)
    }

    /// A channel nobody chats in, such as `/mentions` or a merged split.
    pub fn is_special(&self) -> bool {
        self.name.starts_with('/')
    }

    /// The site this chat is on.
    pub fn platform(&self) -> Platform {
        Platform::of(&self.name)
    }

    /// Whether this is a channel on Twitch: what everything that asks or
    /// tells Twitch about a channel has to check. False for the special
    /// channels and for other sites' chats.
    pub fn is_twitch(&self) -> bool {
        !self.is_special() && self.platform() == Platform::Twitch
    }

    /// Whether `login` (the current user) gets the higher chat rate limit
    /// here: mods, VIPs and the broadcaster. (`TwitchChannel::hasHighRateLimit`.)
    pub fn has_high_rate_limit(&self, login: &str) -> bool {
        self.is_mod || self.is_vip || self.name.eq_ignore_ascii_case(login)
    }

    /// `TwitchChannel::setSendWait`: we can't chat for `secs` more seconds
    /// (0 clears it).
    pub fn set_send_wait(&mut self, secs: u64) {
        self.send_wait_until =
            (secs > 0).then(|| std::time::Instant::now() + std::time::Duration::from_secs(secs));
    }

    /// `syncSendWaitTimer`: what's left of the wait, as the input box shows
    /// it ("1m 30s"), or `None` once we can chat.
    pub fn send_wait_text(&self, now: std::time::Instant) -> Option<String> {
        let left = self.send_wait_until?.checked_duration_since(now)?.as_secs();
        (left > 0).then(|| format_duration_parts(left, 2))
    }

    /// Rusterino: what the input box says while a timeout or ban stops
    /// us from chatting here ("Timed out in xqc: 9m 12s left"), or `None`.
    pub fn chat_block_text(&self, now: std::time::Instant) -> Option<String> {
        let name = platform::short_name(&self.name);
        match self.chat_block? {
            ChatBlock::Banned => Some(format!("Banned from {name}")),
            ChatBlock::TimedOut { until } => {
                let left = until.checked_duration_since(now)?;
                // Round up, so the last second reads "1s", not nothing.
                let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
                (secs > 0).then(|| {
                    format!(
                        "Timed out in {name}: {} left",
                        format_duration_parts(secs, 2)
                    )
                })
            }
        }
    }

    /// We were timed out for `secs` more seconds.
    fn timed_out(&mut self, secs: u64) {
        self.set_send_wait(secs);
        self.chat_block = Some(ChatBlock::TimedOut {
            until: std::time::Instant::now() + std::time::Duration::from_secs(secs),
        });
    }

    /// `parsePrivMessageInto` for our own messages: the badges tell our
    /// standing, and slow mode starts counting.
    fn own_message_seen(&mut self, m: &chatterino_twitch::ChatMessage, login: &str) {
        self.see_own_badges(m);
        self.set_send_wait(0);
        // Our message got through, so any timeout or ban is over.
        self.chat_block = None;
        if !self.has_high_rate_limit(login)
            && let Some(slow) = self.room_state.slow.filter(|&s| s > 0)
        {
            self.set_send_wait(slow);
        }
        self.own_messages += 1;
    }

    /// Someone else is signed in now, or nobody.
    fn forget_standing(&mut self) {
        self.is_mod = false;
        self.is_vip = false;
        self.is_staff = false;
        self.is_broadcaster = false;
        self.own_messages = 0;
        self.standing_known = false;
        self.standing_told = false;
        self.chat_block = None;
        self.set_send_wait(0);
    }

    /// The site was asked who we are here, and said so. That holds until a
    /// new message of ours says otherwise.
    pub fn told_standing(&mut self, is_mod: bool, is_broadcaster: bool) {
        self.is_mod = is_mod;
        self.is_broadcaster = is_broadcaster;
        self.standing_known = true;
        self.standing_told = true;
    }

    /// Our standing here, from the badges on a message of ours.
    fn see_own_badges(&mut self, m: &chatterino_twitch::ChatMessage) {
        let has = |name: &str| m.badges.iter().any(|b| b.name == name);
        self.is_mod = has("moderator") || has("lead_moderator");
        self.is_vip = has("vip");
        self.is_staff = has("staff");
        self.standing_known = true;
    }

    /// Applies a Twitch event addressed to this channel, without
    /// highlights. Returns `false` if the event is for another channel or
    /// isn't shown.
    pub fn apply(&mut self, event: &TwitchEvent) -> bool {
        let none = HighlightController::default();
        let ignores = IgnoreSettings::default();
        let highlighter = Highlighter {
            controller: &none,
            ignores: &ignores,
            login: None,
            moderation: moderation::ModerationOptions::default(),
            replies: threads::ReplyOptions::default(),
            similarity: similarity::SimilarityOptions::default(),
            open_room_ids: &[],
        };
        self.apply_highlighted(event, &highlighter, &mut Vec::new())
    }

    /// The color a notice shows a user's name in
    /// (`twitch::getUserColor`): a color seen in chat, then the tag's.
    fn notice_user_color(&self, login: &str, tag_color: Option<&str>) -> Option<Rgb> {
        self.user_colors
            .get(&login.to_lowercase())
            .copied()
            .or_else(|| {
                let c = chatterino_twitch::Color::parse_hex(tag_color?)?;
                Some(color::normalize([c.r, c.g, c.b], color::light_theme()))
            })
    }

    /// `IrcMessageHandler::parseUserNoticeMessageInto`.
    fn add_user_notice(
        &mut self,
        n: &chatterino_twitch::UserNotice,
        highlighter: &Highlighter<'_>,
        alerts: &mut Vec<HighlightAlert>,
    ) -> bool {
        let raw = &n.raw;
        let tags = &raw.tags;
        let (msg_type, mirrored) = usernotice::message_type(raw);
        if mirrored && msg_type != "announcement" {
            // Avoid confusing broadcasters with payments to other channels.
            return false;
        }
        let content = n.message.as_ref().map_or("", |m| &*m.text);
        if highlighter.ignores.is_ignored(&IgnoreParams {
            message: content,
            user_id: tags.get("user-id").unwrap_or_default(),
            is_mod: self.is_mod,
            is_broadcaster: self.is_broadcaster(),
            ..IgnoreParams::default()
        }) {
            return false;
        }
        let traits = traits_from_msg_id(msg_type, tags.get("msg-param-color"));
        let login = tags.get("login").unwrap_or_default();
        let user_color = self.notice_user_color(login, tags.get("color"));

        if msg_type == "subgift" {
            // Two users: the gifter and the recipient.
            let text = usernotice::subgift_text(raw);
            let gifter_name = match tags.get("display-name") {
                Some(n) if !n.is_empty() => n,
                _ => login,
            };
            let recipient_login = match tags.get("msg-param-recipient-user-name") {
                Some(n) if !n.is_empty() => n,
                _ => tags.get("msg-param-recipient-name").unwrap_or_default(),
            };
            let recipient_name = match tags.get("msg-param-recipient-display-name") {
                Some(n) if !n.is_empty() => n,
                _ => recipient_login,
            };
            let recipient_color = self.notice_user_color(recipient_login, None);
            let users = [
                usernotice::User {
                    display_name: gifter_name,
                    login,
                    color: user_color,
                    bang: false,
                },
                usernotice::User {
                    display_name: recipient_name,
                    login: recipient_login,
                    color: recipient_color,
                    bang: true,
                },
            ];
            // makeSubgiftMessage: highlights see no text and no sender.
            let line = NoticeLine {
                text: &text,
                users: &users,
                highlight_text: "",
                sender: None,
                notify: true,
            };
            self.push_notice_line(&line, traits, highlighter, alerts, n);
            return true;
        }

        let has_content = !content.is_empty();
        let header_kind = match msg_type {
            "announcement" => Some(HeaderKind::Announcement),
            "sub" | "resub" => Some(HeaderKind::Subscription),
            "viewermilestone" => Some(HeaderKind::WatchStreak),
            _ => None,
        };
        let name = usernotice::display_name(raw, msg_type);
        let sender_name = match tags.get("display-name") {
            Some(n) if !n.is_empty() => n,
            _ => login,
        };
        let sender = [usernotice::User {
            display_name: sender_name,
            login,
            color: user_color,
            bang: false,
        }];

        // Sub, resub and watch streak notices are one message: the header
        // over the user's text, or just a system line without any.
        if matches!(
            header_kind,
            Some(HeaderKind::Subscription | HeaderKind::WatchStreak)
        ) {
            let text = if msg_type == "viewermilestone" {
                tags.get("system-msg").map(str::to_owned)
            } else {
                usernotice::sub_text(raw, msg_type)
            };
            match (has_content, &n.message, header_kind, text) {
                (true, Some(m), Some(kind), text) => {
                    // Without `system-msg`, a sub has no header and a watch
                    // streak an empty one (`getOrEmpty`).
                    let header = match (kind, text) {
                        (_, Some(text)) => Some(Header {
                            kind,
                            words: usernotice::words_with_users(&text, &sender),
                            reward: None,
                        }),
                        (HeaderKind::WatchStreak, None) => Some(Header {
                            kind,
                            words: Vec::new(),
                            reward: None,
                        }),
                        _ => None,
                    };
                    self.push_notice_chat(m, header, traits, highlighter, alerts);
                }
                (false, _, _, Some(text)) => {
                    // makeIrcMessage with no content: the sender is kept
                    // and highlights see empty text.
                    let line = NoticeLine {
                        text: &text,
                        users: &sender,
                        highlight_text: "",
                        sender: Some(login),
                        notify: true,
                    };
                    self.push_notice_line(&line, traits, highlighter, alerts, n);
                }
                _ => return false,
            }
            return true;
        }

        // The user's own text comes before Twitch's line about it.
        if usernotice::is_special(msg_type)
            && has_content
            && let Some(m) = &n.message
        {
            let header = (header_kind == Some(HeaderKind::Announcement)).then(|| Header {
                kind: HeaderKind::Announcement,
                words: vec![Word::text("Announcement")],
                reward: None,
            });
            self.push_notice_chat(m, header, traits, highlighter, alerts);
        }
        if let Some(text) = usernotice::system_text(raw, msg_type, &name, login) {
            let users = [usernotice::User {
                display_name: &name,
                login,
                color: user_color,
                bang: false,
            }];
            // makeSystemMessageWithUser: no sender for highlights.
            let line = NoticeLine {
                text: &text,
                users: &users,
                highlight_text: &text,
                sender: None,
                notify: false,
            };
            self.push_notice_line(&line, traits, highlighter, alerts, n);
        }
        true
    }

    /// A system line for a notice (`makeSystemMessageWithUser`).
    fn push_notice_line(
        &mut self,
        line: &NoticeLine<'_>,
        traits: MessageTraits,
        highlighter: &Highlighter<'_>,
        alerts: &mut Vec<HighlightAlert>,
        n: &chatterino_twitch::UserNotice,
    ) {
        let mut msg = Message::system(line.text);
        // makeSubgiftMessage and the sub builders notify;
        // makeSystemMessageWithUser doesn't.
        msg.no_notification = !line.notify;
        msg.words = usernotice::words_with_users(line.text, line.users);
        msg.channel = self.name.clone().into();
        let login = line.sender.filter(|s| !s.is_empty());
        msg.set_sender_login(login);
        if login.is_some() {
            msg.set_user_id(n.raw.tags.get("user-id"));
        }
        let mut sys_alerts = Vec::new();
        highlighter.apply(
            &mut msg,
            line.highlight_text,
            traits,
            self.live.status.live,
            &mut sys_alerts,
        );
        // `historical` messages don't play sounds.
        if !n.raw.tags.contains("historical") {
            alerts.extend(sys_alerts);
        }
        self.push(msg);
    }

    /// A chat message that came with a notice, with its header if any.
    fn push_notice_chat(
        &mut self,
        m: &ChatMessage,
        header: Option<Header>,
        traits: MessageTraits,
        highlighter: &Highlighter<'_>,
        alerts: &mut Vec<HighlightAlert>,
    ) {
        let m = &process_ignores(highlighter.ignores, m);
        let mut msg = self.build_chat(m);
        msg.set_external_badges(self.external_badges(&msg));
        // Keeps an abnormal nonce line when the notice has no header.
        if header.is_some() {
            msg.set_header(header);
        }
        let mut traits = traits;
        traits.first_message = m.first_message;
        let mut own_alerts = Vec::new();
        highlighter.apply(
            &mut msg,
            &m.text,
            traits,
            self.live.status.live,
            &mut own_alerts,
        );
        self.apply_similarity(&mut msg, highlighter, &mut own_alerts);
        alerts.append(&mut own_alerts);
        self.push(msg);
    }

    /// `Channel::applySimilarityFilters` and the check before
    /// `triggerHighlights`: flags `msg` when it is like a recent message,
    /// and drops its alerts unless similar messages may trigger them.
    fn apply_similarity(
        &self,
        msg: &mut Message,
        highlighter: &Highlighter<'_>,
        alerts: &mut Vec<HighlightAlert>,
    ) {
        self.apply_similarity_at(self.messages.len(), msg, highlighter, alerts);
    }

    /// [`Self::apply_similarity`] for a message that goes to `at`: only
    /// the ones before it count.
    fn apply_similarity_at(
        &self,
        at: usize,
        msg: &mut Message,
        highlighter: &Highlighter<'_>,
        alerts: &mut Vec<HighlightAlert>,
    ) {
        let options = &highlighter.similarity;
        similarity::apply(
            msg,
            self.messages.range(..at).map(|m| &**m),
            highlighter.login,
            options,
        );
        if !options.triggers_highlights(msg.similar) {
            alerts.clear();
        }
    }

    /// Like [`Channel::apply`], running highlights on new messages. Alerts
    /// for highlighted messages are added to `alerts`.
    pub fn apply_highlighted(
        &mut self,
        event: &TwitchEvent,
        highlighter: &Highlighter<'_>,
        alerts: &mut Vec<HighlightAlert>,
    ) -> bool {
        match event {
            TwitchEvent::Message(m) if m.channel == self.name => {
                if self.is_ignored(highlighter.ignores, m) {
                    return false;
                }
                let mut m = process_ignores(highlighter.ignores, m);
                threads::strip_leading_reply_mention(highlighter.replies, &mut m);
                let m = &m;
                if let Some(me) = highlighter.login
                    && m.sender_login.eq_ignore_ascii_case(me)
                {
                    self.own_message_seen(m, me);
                }
                let thread = self.reply_thread(m, highlighter);
                let mut msg = self.build_chat(m);
                msg.set_external_badges(self.external_badges(&msg));
                let shared = shared_chat::is_shared(m);
                shared_chat::add_badges(&mut self.shared_chat, m, &mut msg);
                // The reward comes first, or the message waits for it.
                self.add_reward_header(&mut msg);
                self.queue_redemption(&msg);
                let mut traits = chat_traits(m);
                msg.reply = self
                    .reply_context(m, thread.as_deref(), highlighter)
                    .map(Box::new);
                if let Some(t) = thread.as_deref().and_then(|t| self.threads.get(t)) {
                    traits.subscribed_thread = t.subscribed();
                }
                let mut own_alerts = Vec::new();
                highlighter.apply(
                    &mut msg,
                    &m.text,
                    traits,
                    self.live.status.live,
                    &mut own_alerts,
                );
                self.apply_similarity(&mut msg, highlighter, &mut own_alerts);
                if shared {
                    self.shared_chat.probe_wanted = true;
                    // The source channel is open: it highlights its own tab.
                    if m.source_room_id
                        .as_ref()
                        .is_some_and(|id| highlighter.open_room_ids.contains(id))
                    {
                        msg.no_notification = true;
                    }
                }
                alerts.append(&mut own_alerts);
                self.push(msg);
                // IrcMessageHandler: chan->addRecentChatter(msg->displayName)
                self.chatters.add_recent_chatter(&m.display_name);
            }
            TwitchEvent::UserNotice(n) if n.channel == self.name => {
                if !self.add_user_notice(n, highlighter, alerts) {
                    return false;
                }
            }
            TwitchEvent::Notice {
                channel: Some(c),
                text,
                msg_id,
            } if *c == self.name => {
                // Sending was refused: we're timed out (also from before
                // the app started) or banned.
                match msg_id.as_deref() {
                    Some("msg_timedout") => {
                        if let Some(secs) = moderation::timed_out_seconds(text) {
                            self.timed_out(secs);
                        }
                    }
                    Some("msg_banned") => self.chat_block = Some(ChatBlock::Banned),
                    _ => {}
                }
                // Our own login is only needed for channel-less notices.
                if let Some(text) = moderation::notice_text(text, msg_id.as_deref(), None) {
                    self.push(Message::system(&text));
                }
            }
            TwitchEvent::UserState { channel, raw } if *channel == self.name => {
                // IrcMessageHandler::handleUserStateMessage
                if let Some(badges) = raw.tags.get("badges") {
                    let badges = chatterino_twitch::Badge::parse_list(badges);
                    let has = |name: &str| badges.iter().any(|b| b.name == name);
                    self.is_vip = has("vip");
                    self.is_staff = has("staff");
                    self.is_broadcaster = has("broadcaster");
                    if has("moderator") || has("lead_moderator") {
                        self.is_mod = true;
                    } else if let Some(m) = raw.tags.get("mod") {
                        // Badges sometimes go missing; the mod tag doesn't.
                        self.is_mod = m == "1";
                    }
                } else if let Some(m) = raw.tags.get("mod") {
                    self.is_mod = m == "1";
                }
                // Mods and VIPs aren't held back by slow mode or timeouts.
                if self.is_mod || self.is_vip || self.is_broadcaster {
                    self.set_send_wait(0);
                    self.chat_block = None;
                }
                return false;
            }
            TwitchEvent::RoomState(s) if s.channel == self.name => {
                merge_room_state(&mut self.room_state, s);
                // `setRoomModes`: no slow mode, no wait.
                if s.slow == Some(0) {
                    self.set_send_wait(0);
                }
                return false;
            }
            TwitchEvent::ClearChat {
                channel,
                target_login,
                duration_secs,
                ..
            } if *channel == self.name => {
                // IrcMessageHandler::handleClearChatMessage
                let style = highlighter.moderation.stack_style;
                let now = chrono::Local::now();
                // We were timed out: wait it out (`setSendWait`). No
                // length means a ban.
                if let (Some(user), Some(me)) = (target_login, highlighter.login)
                    && user.eq_ignore_ascii_case(me)
                {
                    match *duration_secs {
                        Some(secs) => self.timed_out(secs),
                        None => self.chat_block = Some(ChatBlock::Banned),
                    }
                }
                match target_login {
                    Some(user) => self.add_or_replace_timeout(
                        moderation::timeout_message(user, *duration_secs, now),
                        style,
                    ),
                    None => {
                        self.disable_all_messages();
                        self.add_or_replace_clear_chat(
                            moderation::clear_chat_message(1, now),
                            style,
                        );
                    }
                }
            }
            TwitchEvent::ClearMsg {
                channel,
                target_message_id,
                ..
            } if *channel == self.name => {
                self.delete_message(target_message_id, &highlighter.moderation);
            }
            _ => return false,
        }
        true
    }
}

fn merge_room_state(state: &mut RoomState, update: &RoomState) {
    if update.room_id.is_some() {
        state.room_id.clone_from(&update.room_id);
    }
    macro_rules! merge {
        ($($field:ident),*) => {$(
            if update.$field.is_some() {
                state.$field = update.$field;
            }
        )*};
    }
    merge!(emote_only, followers_only, r9k, slow, subs_only);
}

/// `formatTime(time, components)`: [`format_duration`] with at most
/// `components` parts ("1d 2h" instead of "1d 2h 3m 4s").
pub fn format_duration_parts(secs: u64, components: usize) -> String {
    format_duration(secs)
        .split(' ')
        .take(components)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Rusterino: why we can't chat in a channel right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatBlock {
    /// Timed out until then.
    TimedOut { until: std::time::Instant },
    /// Banned until a mod unbans us (Twitch doesn't tell us when).
    Banned,
}

/// Formats a timeout length the way Chatterino does: `10m`, `1h 30m`, `7d`.
pub fn format_duration(secs: u64) -> String {
    const UNITS: [(u64, &str); 4] = [(86_400, "d"), (3_600, "h"), (60, "m"), (1, "s")];
    if secs == 0 {
        return "0s".into();
    }
    let mut rest = secs;
    let parts: Vec<String> = UNITS
        .iter()
        .filter_map(|&(size, unit)| {
            let n = rest / size;
            rest %= size;
            (n > 0).then(|| format!("{n}{unit}"))
        })
        .collect();
    parts.join(" ")
}

/// Every open channel, plus connection status, fed from client events.
#[derive(Debug)]
pub struct ChatState {
    pub channels: Vec<Channel>,
    /// The connection status line, e.g. "Connected as justinfan123".
    pub status: String,
    pub connected: bool,
    /// The account's own Twitch emotes (`TwitchAccount::accessEmotes`),
    /// shared with every channel.
    pub own_twitch_emotes: own_emotes::SharedOwnEmotes,
    pub global_emotes: EmoteSets,
    /// Chatterino, FFZ, BTTV and 7TV badges; every channel shares it.
    pub badges: SharedBadges,
    /// 7TV personal emotes; every channel shares them.
    pub personal_emotes: personal_emotes::SharedPersonalEmotes,
    /// 7TV name paints, by login; the chat views draw them.
    pub paints: SharedPaints,
    /// `TwitchIrcServer::mentionsChannel`: every highlighted message that
    /// asked to be shown in mentions, from every channel.
    pub mentions: Channel,
    /// `TwitchIrcServer::whispersChannel`.
    pub whispers: Channel,
    /// `TwitchIrcServer::automodChannel`.
    pub automod: Channel,
    /// `TwitchIrcServer::liveChannel`.
    pub live: Channel,
    /// Moltorino's activity feed: subs, cheers, raids and the like.
    pub activity: Channel,
    /// What the activity feed shows (from the settings).
    pub activity_options: activity::ActivityOptions,
    /// When connection lines arrived ("Hide connection messages").
    pub connections: connection_messages::ConnectionTimes,
    /// Highlights waiting to play a sound or flash the window.
    pub alerts: Vec<HighlightAlert>,
    /// `TwitchIrcServer::lastUserThatWhisperedMe`, for `/r`.
    pub last_user_that_whispered_me: Option<String>,
    /// `/whispers/enableInlineWhispers`: also show whispers in every
    /// open channel.
    pub inline_whispers: bool,
    /// `findAllUsernames`, copied to every channel.
    find_all_usernames: bool,
    /// `channelLinks`, copied to every channel.
    channel_links: bool,
    /// Abnormal nonce lines, copied to every channel.
    abnormal_nonces: bool,
    /// `markdownParsing`, copied to every channel.
    markdown: bool,
    stack_bits: bool,
    /// `/misc/scrollback/splitLimit`: messages each opened channel keeps.
    scrollback_limit: usize,
    /// Chat logging; every channel shares it.
    logger: Option<logging::SharedLogger>,
    /// The logged-in login, `None` when anonymous.
    login: Option<String>,
    /// Who is signed in on other sites ([`site_chat`]).
    site_logins: Vec<site_chat::SiteLogin>,
    highlight_settings: HighlightSettings,
    highlights: HighlightController,
    ignores: IgnoreSettings,
    /// How timeouts and deletions are shown (from the settings).
    pub moderation: moderation::ModerationOptions,
    /// How replies are built (from the settings).
    pub replies: threads::ReplyOptions,
    /// Unique chat (R9K) settings (from the settings).
    pub similarity: similarity::SimilarityOptions,
    /// `showJoins` and `showParts` (from the settings).
    pub membership: membership::MembershipOptions,
}

impl Default for ChatState {
    fn default() -> Self {
        Self {
            channels: Vec::new(),
            status: String::new(),
            connected: false,
            own_twitch_emotes: Arc::default(),
            global_emotes: EmoteSets::default(),
            badges: SharedBadges::default(),
            personal_emotes: Default::default(),
            paints: SharedPaints::default(),
            mentions: Channel::new(MENTIONS_CHANNEL),
            whispers: Channel::new(WHISPERS_CHANNEL),
            automod: Channel::new(AUTOMOD_CHANNEL),
            live: Channel::new(LIVE_CHANNEL),
            activity: Channel::new(ACTIVITY_CHANNEL),
            activity_options: activity::ActivityOptions::default(),
            connections: Default::default(),
            alerts: Vec::new(),
            last_user_that_whispered_me: None,
            inline_whispers: true,
            find_all_usernames: false,
            channel_links: false,
            abnormal_nonces: false,
            markdown: false,
            stack_bits: false,
            scrollback_limit: DEFAULT_MESSAGE_LIMIT,
            logger: None,
            login: None,
            site_logins: Vec::new(),
            highlight_settings: HighlightSettings::default(),
            highlights: HighlightController::new(&HighlightSettings::default(), None),
            ignores: IgnoreSettings::default(),
            moderation: moderation::ModerationOptions::default(),
            replies: threads::ReplyOptions::default(),
            similarity: similarity::SimilarityOptions::default(),
            membership: membership::MembershipOptions::default(),
        }
    }
}

impl ChatState {
    /// A regular channel, or `/mentions` or `/whispers`.
    pub fn channel(&self, name: &str) -> Option<&Channel> {
        match name {
            MENTIONS_CHANNEL => Some(&self.mentions),
            WHISPERS_CHANNEL => Some(&self.whispers),
            AUTOMOD_CHANNEL => Some(&self.automod),
            LIVE_CHANNEL => Some(&self.live),
            ACTIVITY_CHANNEL => Some(&self.activity),
            _ => self.channels.iter().find(|c| c.name == name),
        }
    }

    pub fn ignores(&self) -> &IgnoreSettings {
        &self.ignores
    }

    /// Ignored phrases, blocked users and their settings, used for new
    /// messages from now on.
    pub fn set_ignores(&mut self, ignores: IgnoreSettings) {
        self.ignores = ignores;
    }

    pub fn highlight_settings(&self) -> &HighlightSettings {
        &self.highlight_settings
    }

    /// Replaces the highlight settings and rebuilds the checks
    /// (`HighlightController::rebuildChecks`).
    pub fn set_highlight_settings(&mut self, settings: HighlightSettings) {
        self.highlight_settings = settings;
        self.rebuild_highlights();
    }

    /// Sets the logged-in user (`None` for anonymous), which "Your
    /// username" highlights match.
    pub fn set_login(&mut self, login: Option<&str>) {
        self.login = login
            .filter(|l| !l.is_empty() && !l.starts_with("justinfan"))
            .map(str::to_lowercase);
        self.rebuild_highlights();
    }

    fn rebuild_highlights(&mut self) {
        self.highlights = HighlightController::new(&self.highlight_settings, self.login.as_deref());
        self.rebuild_site_highlights();
    }

    /// `findAllUsernames`, for new messages in every channel.
    /// Turns chat logging on for every channel, now and as they open.
    pub fn set_logger(&mut self, logger: Option<logging::SharedLogger>) {
        for channel in self.channels.iter_mut().chain([
            &mut self.mentions,
            &mut self.whispers,
            &mut self.automod,
            &mut self.live,
        ]) {
            channel.logger.clone_from(&logger);
        }
        self.logger = logger;
    }

    pub fn set_find_all_usernames(&mut self, on: bool) {
        self.find_all_usernames = on;
        for channel in &mut self.channels {
            channel.find_all_usernames = on;
        }
    }

    /// `channelLinks` (Technorino), for every channel, now and later.
    pub fn set_channel_links(&mut self, on: bool) {
        self.channel_links = on;
        for channel in &mut self.channels {
            channel.channel_links = on;
        }
    }

    /// Technorino's abnormal nonce lines, for every channel, now and later.
    pub fn set_abnormal_nonces(&mut self, on: bool) {
        self.abnormal_nonces = on;
        for channel in &mut self.channels {
            channel.abnormal_nonces = on;
        }
    }

    /// `markdownParsing` (Technorino), for every channel, now and later.
    pub fn set_markdown(&mut self, on: bool) {
        self.markdown = on;
        for channel in &mut self.channels {
            channel.markdown = on;
        }
    }

    /// `stackBits`, for every channel, now and later.
    pub fn set_stack_bits(&mut self, on: bool) {
        self.stack_bits = on;
        for channel in &mut self.channels {
            channel.stack_bits = on;
        }
    }

    /// `scrollbackSplitLimit`, for every channel, now and later.
    pub fn set_scrollback_limit(&mut self, limit: usize) {
        self.scrollback_limit = limit.max(1);
        let limit = self.scrollback_limit;
        for channel in self.channels.iter_mut().chain([
            &mut self.mentions,
            &mut self.whispers,
            &mut self.automod,
            &mut self.live,
            &mut self.activity,
        ]) {
            channel.set_limit(limit);
        }
    }

    /// The scrollback limit, for channels made outside the state (merged
    /// multi-channel views).
    pub fn scrollback_limit(&self) -> usize {
        self.scrollback_limit
    }

    /// Sets the global emotes for every channel, now and later.
    pub fn set_global_emotes(&mut self, emotes: EmoteSets) {
        for channel in &mut self.channels {
            channel.global_emotes = emotes.clone();
        }
        self.global_emotes = emotes;
    }

    pub fn channel_mut(&mut self, name: &str) -> Option<&mut Channel> {
        match name {
            MENTIONS_CHANNEL => Some(&mut self.mentions),
            WHISPERS_CHANNEL => Some(&mut self.whispers),
            AUTOMOD_CHANNEL => Some(&mut self.automod),
            LIVE_CHANNEL => Some(&mut self.live),
            ACTIVITY_CHANNEL => Some(&mut self.activity),
            _ => self.channels.iter_mut().find(|c| c.name == name),
        }
    }

    /// Adds a channel if it isn't open yet. Returns its index.
    pub fn open(&mut self, name: &str) -> usize {
        let mut channel = Channel::with_limit(name, self.scrollback_limit);
        if name.starts_with('/') {
            // Special channels keep their slash.
            channel.name = name.to_lowercase();
        }
        channel.global_emotes = self.global_emotes.clone();
        channel.badges = self.badges.clone();
        channel.personal_emotes = self.personal_emotes.clone();
        channel.own_twitch_emotes = self.own_twitch_emotes.clone();
        channel.find_all_usernames = self.find_all_usernames;
        channel.channel_links = self.channel_links;
        channel.abnormal_nonces = self.abnormal_nonces;
        channel.markdown = self.markdown;
        channel.stack_bits = self.stack_bits;
        channel.logger.clone_from(&self.logger);
        if let Some(i) = self.channels.iter().position(|c| c.name == channel.name) {
            return i;
        }
        self.channels.push(channel);
        self.channels.len() - 1
    }

    pub fn close(&mut self, index: usize) -> Option<Channel> {
        let channel = (index < self.channels.len()).then(|| self.channels.remove(index))?;
        // `Channel::~Channel`: the log gets its closing line.
        if let Some(logger) = &channel.logger {
            logger.close_channel(&channel.name);
        }
        Some(channel)
    }

    /// Applies a client event to the matching channels.
    pub fn apply(&mut self, event: &ClientEvent) {
        match event {
            ClientEvent::Connected { login, .. } => {
                self.connected = true;
                self.connections.record();
                self.set_login(Some(login));
                self.status = format!("Connected as {login}");
                // TwitchIrcServer::onReadConnected: "reconnected" replaces
                // a trailing "disconnected", otherwise add "connected". A
                // parallel read connection only touches its own channels.
                for channel in self
                    .channels
                    .iter_mut()
                    .filter(|c| c.is_twitch() && event.affects_channel(&c.name))
                {
                    match channel.messages.back() {
                        Some(last) if last.disconnected_marker => {
                            let last = channel.messages.len() - 1;
                            channel.replace_at(last, Message::system("reconnected"));
                        }
                        _ => channel.push(Message::system("connected")),
                    }
                }
            }
            ClientEvent::Disconnected {
                reason,
                retry_in,
                channels: Some(list),
            } => {
                // TwitchReadConnectionPoolMulti::Connection::onDisconnected:
                // only that connection's channels, once per outage.
                self.connections.record();
                for channel in self
                    .channels
                    .iter_mut()
                    .filter(|c| c.is_twitch() && list.contains(&c.name))
                {
                    if channel
                        .messages
                        .back()
                        .is_some_and(|m| m.disconnected_marker)
                    {
                        continue;
                    }
                    let mut msg = Message::system("disconnected");
                    msg.disconnected_marker = true;
                    channel.push(msg);
                }
                self.status = format!(
                    "Disconnected ({reason}), retrying in {}s",
                    retry_in.as_secs().max(1)
                );
            }
            ClientEvent::Disconnected {
                reason,
                retry_in,
                channels: None,
            } => {
                // TwitchIrcServer::onDisconnected, once per outage.
                if self.connected {
                    self.connections.record();
                    for channel in self.channels.iter_mut().filter(|c| c.is_twitch()) {
                        let mut msg = Message::system("disconnected");
                        msg.disconnected_marker = true;
                        channel.push(msg);
                    }
                }
                self.connected = false;
                self.status = format!(
                    "Disconnected ({reason}), retrying in {}s",
                    retry_in.as_secs().max(1)
                );
            }
            ClientEvent::AuthFailed { reason } => {
                self.connected = false;
                self.status = format!("Login failed: {reason}");
                for channel in self.channels.iter_mut().filter(|c| c.is_twitch()) {
                    channel.push(Message::system(&format!("Login failed: {reason}")));
                }
            }
            ClientEvent::Event(TwitchEvent::Whisper(m)) => self.add_whisper(m),
            // handleNoticeMessage: a notice for no channel (or `#jtv`)
            // goes to every channel, the special ones too.
            ClientEvent::Event(TwitchEvent::Notice {
                channel,
                msg_id,
                text,
            }) if channel.as_deref().is_none_or(|c| c == "jtv") => {
                let Some(text) =
                    moderation::notice_text(text, msg_id.as_deref(), self.login.as_deref())
                else {
                    return;
                };
                let msg = Message::system(&text);
                for c in self.channels.iter_mut().filter(|c| c.is_twitch()) {
                    c.push(msg.clone());
                }
                self.mentions.push(msg.clone());
                self.whispers.push(msg);
            }
            ClientEvent::Event(event @ (TwitchEvent::Join { .. } | TwitchEvent::Part { .. })) => {
                self.on_membership(event, std::time::Instant::now())
            }
            ClientEvent::Event(event) => {
                let open_room_ids: Vec<String> = match event {
                    TwitchEvent::Message(m) if m.source_room_id.is_some() => self
                        .channels
                        .iter()
                        .filter_map(|c| c.room_state.room_id.clone())
                        .collect(),
                    _ => Vec::new(),
                };
                let highlighter = Highlighter {
                    controller: &self.highlights,
                    ignores: &self.ignores,
                    login: self.login.as_deref(),
                    moderation: self.moderation,
                    replies: self.replies,
                    similarity: self.similarity,
                    open_room_ids: &open_room_ids,
                };
                let mut mentions = Vec::new();
                let alert = activity::classify(event).filter(|a| self.activity_options.accepts(a));
                let mut alerts = Vec::new();
                for channel in &mut self.channels {
                    if !channel.is_twitch() {
                        continue;
                    }
                    let before = channel.messages.back().map(|m| m.seq);
                    if !channel.apply_highlighted(event, &highlighter, &mut self.alerts) {
                        continue;
                    }
                    if let Some(alert) = &alert
                        && channel.name == alert.channel
                    {
                        alerts.extend(new_messages(channel, before));
                    }
                    // IrcMessageHandler::addMessage: highlighted messages
                    // that show in mentions are copied there once, even if
                    // the channel is open in several tabs.
                    for msg in channel.messages.iter().rev() {
                        if Some(msg.seq) == before {
                            break;
                        }
                        if msg.highlighted
                            && msg.show_in_mentions
                            && !mentions.iter().any(|m: &Arc<Message>| {
                                m.id.is_some() && m.id == msg.id && m.channel == msg.channel
                            })
                        {
                            mentions.push(msg.clone());
                        }
                    }
                }
                for msg in mentions.into_iter().rev() {
                    self.mentions.push(Arc::unwrap_or_clone(msg));
                }
                if let Some(alert) = alert {
                    self.push_activity(alerts, &alert);
                }
                self.grey_out_mentions();
            }
        }
    }

    /// `Feed::appendEvent`: copies an alert's lines into the feed.
    fn push_activity(&mut self, lines: Vec<Arc<Message>>, alert: &activity::Alert) {
        // `MessageContext::Repost`: the channel's own message, shared.
        for msg in lines {
            let seq = msg.seq;
            self.activity.push_shared(msg);
            self.activity
                .activity_alerts
                .push_back((seq, alert.clone()));
        }
        let limit = self.activity.limit();
        while self.activity.activity_alerts.len() > limit {
            self.activity.activity_alerts.pop_front();
        }
    }
}

/// The messages `channel` got after the one numbered `before`, oldest
/// first.
fn new_messages(channel: &Channel, before: Option<u64>) -> Vec<Arc<Message>> {
    let mut out: Vec<_> = channel
        .messages
        .iter()
        .rev()
        .take_while(|m| Some(m.seq) != before)
        .cloned()
        .collect();
    out.reverse();
    out
}

/// The third-party badges for a new message: the sender's Chatterino, FFZ,
/// BTTV and 7TV badges, then the channel's custom FFZ moderator or VIP
/// badge if the message carries that Twitch badge (`appendBadges`).
fn badges_for(
    badges: &SharedBadges,
    msg: &Message,
    channel: Option<&FfzChannelBadges>,
) -> Vec<Arc<ExternalBadge>> {
    let user_id = msg.sender.user_id.as_deref().unwrap_or_default();
    let mut out = match badges.read() {
        Ok(b) => b.for_user(user_id, channel),
        Err(_) => Vec::new(),
    };
    if let Some(c) = channel {
        let has = |name: &str| msg.badges.iter().any(|b| b.name == name);
        if has("moderator")
            && let Some(b) = &c.moderator
        {
            out.push(b.clone());
        }
        if has("vip")
            && let Some(b) = &c.vip
        {
            out.push(b.clone());
        }
    }
    out
}

/// Twitch emote positions for the space-separated words of `text` that are
/// emotes of the account (`appendWhisperMessageWordsLocally` looks each
/// word up in `accessEmotes()`). Positions count characters, like the IRC
/// `emotes` tag.
fn own_emote_ranges(
    text: &str,
    own: &own_emotes::SharedOwnEmotes,
) -> Vec<chatterino_twitch::EmoteRange> {
    let mut ranges = Vec::new();
    let Ok(own) = own.read() else {
        return ranges;
    };
    let emotes = &own.emotes;
    if emotes.is_empty() {
        return ranges;
    }
    let mut start = 0;
    for word in text.split(' ') {
        let len = word.chars().count();
        if len > 0
            && let Some(emote) = emotes.get(word)
        {
            ranges.push(chatterino_twitch::EmoteRange {
                id: emote.id.clone(),
                start,
                end: start + len - 1,
            });
        }
        start += len + 1;
    }
    ranges
}

impl ChatState {
    /// `pointReward.redeemed`: a channel point redemption from PubSub
    /// for the channel with room ID `channel_id`.
    pub fn add_channel_point_reward(
        &mut self,
        channel_id: &str,
        reward: channel_points::ChannelPointReward,
    ) {
        let highlighter = Highlighter {
            controller: &self.highlights,
            ignores: &self.ignores,
            login: self.login.as_deref(),
            moderation: self.moderation,
            replies: self.replies,
            similarity: self.similarity,
            open_room_ids: &[],
        };
        let alert = activity::Alert {
            kind: activity::ActivityKind::Redemption,
            channel: String::new(),
            login: reward.user_login.to_lowercase(),
            amount: -1,
        };
        let Some(channel) = self
            .channels
            .iter_mut()
            .find(|c| c.is_twitch() && c.room_state.room_id.as_deref() == Some(channel_id))
        else {
            return;
        };
        let before = channel.messages.back().map(|m| m.seq);
        channel.add_channel_point_reward(reward, &highlighter, &mut self.alerts);
        let alert = activity::Alert {
            channel: channel.name.clone(),
            ..alert
        };
        if self.activity_options.accepts(&alert) {
            let lines = new_messages(channel, before);
            self.push_activity(lines, &alert);
        }
    }

    /// `appendWhisperMessageWordsLocally`: a whisper we sent (`/w`) shows
    /// as `me -> target: text` in the whispers channel and, with inline
    /// whispers, in every channel. It doesn't highlight or notify.
    ///
    /// `target` is the name as typed; `target_login` is added to the
    /// users the whispers channel completes (`addWhisperUser`).
    pub fn add_sent_whisper(&mut self, sender: &str, target: &str, target_login: &str, text: &str) {
        let me = sender.to_owned();
        if !target_login.is_empty() {
            self.whispers
                .chatters
                .add_recent_chatter(&target_login.to_lowercase());
        }
        let chat = ChatMessage {
            channel: target.to_owned(),
            room_id: None,
            id: None,
            sender_login: me.clone(),
            sender_id: None,
            display_name: me,
            color: None,
            badges: Vec::new(),
            badge_info: Vec::new(),
            // The account's Twitch emotes come first, then BTTV/FFZ globals.
            emotes: own_emote_ranges(text, &self.own_twitch_emotes),
            text: text.to_owned(),
            is_action: false,
            bits: None,
            timestamp_ms: None,
            reply_parent: None,
            is_echo: false,
            first_message: false,
            msg_id: None,
            custom_reward_id: None,
            client_nonce: None,
            source_room_id: None,
            source_badges: Vec::new(),
        };
        let mut msg = Message::from_chat(&chat, &EmoteSets::default(), &self.global_emotes);
        msg.channel = WHISPERS_CHANNEL.to_owned().into();
        msg.set_whisper_to(Some(target));
        if self.inline_whispers {
            for channel in self.channels.iter_mut().filter(|c| c.is_twitch()) {
                channel.push_unlogged(msg.clone());
            }
        }
        self.whispers.push(msg);
    }

    /// `IrcMessageHandler::handleWhisperMessage`.
    fn add_whisper(&mut self, m: &ChatMessage) {
        if self.ignores.is_ignored(&IgnoreParams {
            message: &m.text,
            user_id: m.sender_id.as_deref().unwrap_or_default(),
            ..IgnoreParams::default()
        }) {
            return;
        }
        let m = &process_ignores(&self.ignores, m);
        let mut msg = Message::from_chat(m, &EmoteSets::default(), &self.global_emotes);
        // makeIrcMessage without a Twitch channel: no channel FFZ badges.
        msg.set_external_badges(badges_for(&self.badges, &msg, None));
        msg.channel = WHISPERS_CHANNEL.to_owned().into();
        msg.set_whisper_to(Some(&m.channel));
        self.last_user_that_whispered_me = Some(m.sender_login.clone());
        // addWhisperUser: the whispers channel completes this user.
        if !m.sender_login.is_empty() {
            self.whispers
                .chatters
                .add_recent_chatter(&m.sender_login.to_lowercase());
        }
        let highlighter = Highlighter {
            controller: &self.highlights,
            ignores: &self.ignores,
            login: self.login.as_deref(),
            moderation: self.moderation,
            replies: self.replies,
            similarity: self.similarity,
            open_room_ids: &[],
        };
        let traits = MessageTraits {
            received_whisper: true,
            ..MessageTraits::default()
        };
        highlighter.apply(&mut msg, &m.text, traits, false, &mut self.alerts);
        if msg.show_in_mentions {
            self.mentions.push(msg.clone());
        }
        if self.inline_whispers {
            for channel in self.channels.iter_mut().filter(|c| c.is_twitch()) {
                channel.push_unlogged(msg.clone());
            }
        }
        self.whispers.push(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_twitch::irc::IrcMessage;
    use std::time::Duration;

    fn event(line: &str) -> TwitchEvent {
        TwitchEvent::from_irc(IrcMessage::parse(line).unwrap())
    }

    #[test]
    fn scrollback_limit_applies_to_open_and_new_channels() {
        let mut state = ChatState::default();
        state.open("a");
        for i in 0..10 {
            state.channels[0].push(Message::system(&format!("m{i}")));
        }
        state.set_scrollback_limit(4);
        assert_eq!(state.channels[0].messages.len(), 4);
        assert_eq!(state.channels[0].limit(), 4);
        let b = state.open("b");
        assert_eq!(state.channels[b].limit(), 4);
        assert_eq!(state.mentions.limit(), 4);
        state.set_scrollback_limit(0);
        assert_eq!(state.channels[0].limit(), 1);
    }

    #[test]
    fn keeps_only_the_last_messages() {
        let mut channel = Channel::with_limit("chan", 3);
        for i in 0..5 {
            channel.push(Message::system(&i.to_string()));
        }
        let texts: Vec<_> = channel.messages.iter().map(|m| &*m.text).collect();
        assert_eq!(texts, ["2", "3", "4"]);
    }

    #[test]
    fn routes_messages_to_their_channel() {
        let mut state = ChatState::default();
        state.open("#Forsen");
        state.open("pajlada");
        assert_eq!(state.open("forsen"), 0, "no duplicate tabs");
        state.apply(&ClientEvent::Event(event(":a!a@a PRIVMSG #pajlada :hi")));
        assert!(state.channel("forsen").unwrap().messages.is_empty());
        assert_eq!(
            state.channel("pajlada").unwrap().messages[0].text,
            "hi".into()
        );
    }

    #[test]
    fn messages_keep_the_badges_their_sender_wore() {
        use chatterino_providers::badges::{
            BadgeSource, FfzChannelBadges, ffz_authority_badge, parse_chatterino_badges,
        };
        let mut state = ChatState::default();
        state.open("chan");
        state.badges.write().unwrap().set_chatterino(
            parse_chatterino_badges(r#"{"badges":[{"tooltip":"Dev","image1":"x","users":["7"]}]}"#)
                .unwrap(),
        );
        state.channel_mut("chan").unwrap().ffz_badges = FfzChannelBadges {
            moderator: ffz_authority_badge(&serde_json::json!({"1": "//m/1"}), "Moderator")
                .map(Arc::new),
            ..FfzChannelBadges::default()
        };
        state.apply(&ClientEvent::Event(event(
            "@user-id=7;badges=moderator/1 :a!a@a PRIVMSG #chan :hi",
        )));
        state.apply(&ClientEvent::Event(event(
            "@user-id=8 :b!b@b PRIVMSG #chan :hi",
        )));
        // Badges given out later don't change messages already shown.
        state
            .badges
            .write()
            .unwrap()
            .set_chatterino(Default::default());
        let messages = &state.channel("chan").unwrap().messages;
        let sources: Vec<_> = messages[0]
            .rare
            .external_badges
            .iter()
            .map(|b| b.source)
            .collect();
        assert_eq!(
            sources,
            [BadgeSource::Chatterino, BadgeSource::FfzModerator]
        );
        assert_eq!(messages[0].external_badge_names(), ["chatterino:Dev"]);
        assert!(messages[1].rare.external_badges.is_empty());
    }

    #[test]
    fn timeouts_grey_out_user_messages() {
        let mut channel = Channel::new("chan");
        channel.apply(&event("@id=1 :bad!bad@bad PRIVMSG #chan :spam"));
        channel.apply(&event("@id=2 :good!good@good PRIVMSG #chan :hello"));
        channel.apply(&event(
            "@ban-duration=600 :tmi.twitch.tv CLEARCHAT #chan :bad",
        ));
        assert!(channel.messages[0].disabled);
        assert!(!channel.messages[1].disabled);
        assert_eq!(
            channel.messages[2].text,
            "bad has been timed out for 10m.".into()
        );

        channel.apply(&event(
            "@target-msg-id=2 :tmi.twitch.tv CLEARMSG #chan :hello",
        ));
        assert!(channel.messages[1].deleted);
    }

    #[test]
    fn merges_partial_room_state() {
        let mut channel = Channel::new("chan");
        channel.apply(&event(
            "@emote-only=0;slow=0;subs-only=0;room-id=5 :tmi.twitch.tv ROOMSTATE #chan",
        ));
        channel.apply(&event("@slow=30;room-id=5 :tmi.twitch.tv ROOMSTATE #chan"));
        assert_eq!(channel.room_state.slow, Some(30));
        assert_eq!(channel.room_state.emote_only, Some(false));
        assert!(channel.messages.is_empty());
    }

    fn notice_channel(lines: &[&str]) -> ChatState {
        let mut state = ChatState::default();
        state.open("chan");
        for l in lines {
            state.apply(&ClientEvent::Event(event(l)));
        }
        state
    }

    #[test]
    fn resub_with_text_is_one_message_with_a_header() {
        let state = notice_channel(&[
            "@msg-id=resub;system-msg=bob\\ssubscribed;display-name=bob;login=bob :tmi.twitch.tv USERNOTICE #chan :hype",
        ]);
        let channel = state.channel("chan").unwrap();
        assert_eq!(channel.messages.len(), 1);
        let m = &channel.messages[0];
        assert_eq!(m.kind, MessageKind::Chat);
        assert_eq!(m.text, "hype".into());
        let header = m.rare.header.as_ref().unwrap();
        assert_eq!(header.kind, HeaderKind::Subscription);
        assert!(matches!(&header.words[0], Word::Mention(b) if b.login == "bob"));
        // The Subscriptions highlight colors it.
        let purple = Some(highlights::Rgba::new(196, 102, 255, 100));
        assert_eq!(m.rare.highlight_color, purple);
        assert!(state.mentions.messages.is_empty());
    }

    #[test]
    fn alerts_are_copied_to_the_activity_feed() {
        let mut state = notice_channel(&[
            "@msg-id=resub;system-msg=bob\\ssubscribed;display-name=bob;login=bob :tmi.twitch.tv USERNOTICE #chan :hype",
            "@room-id=1 :carl!carl@carl PRIVMSG #chan :just chatting",
            "@msg-id=raid;msg-param-login=dan;login=dan;system-msg=5\\sraiders :tmi.twitch.tv USERNOTICE #chan",
        ]);
        let feed = state.channel(ACTIVITY_CHANNEL).unwrap();
        assert_eq!(feed.messages.len(), 2);
        assert_eq!(&*feed.messages[0].channel, "chan");
        let alert = feed.activity_alert(feed.messages[1].seq).unwrap();
        assert_eq!(
            (alert.kind, alert.login.as_str()),
            (activity::ActivityKind::Raid, "dan")
        );

        // Turned-off kinds and hidden users stay out.
        state.activity_options.disabled = vec![activity::ActivityKind::Raid];
        state.activity_options.hidden_users = vec!["bob".into()];
        for l in [
            "@msg-id=raid;msg-param-login=eve;login=eve;system-msg=raid :tmi.twitch.tv USERNOTICE #chan",
            "@msg-id=sub;system-msg=bob\\ssubscribed;login=bob :tmi.twitch.tv USERNOTICE #chan",
            "@bits=10;room-id=1 :fay!fay@fay PRIVMSG #chan :Cheer10",
        ] {
            state.apply(&ClientEvent::Event(event(l)));
        }
        let feed = state.channel(ACTIVITY_CHANNEL).unwrap();
        assert_eq!(feed.messages.len(), 3);
        let alert = feed.activity_alert(feed.messages[2].seq).unwrap();
        assert_eq!(
            (alert.kind, alert.amount),
            (activity::ActivityKind::Cheer, 10)
        );
    }

    #[test]
    fn sub_without_text_is_a_system_line() {
        let state = notice_channel(&[
            "@msg-id=sub;system-msg=bob\\ssubscribed;display-name=bob;login=bob :tmi.twitch.tv USERNOTICE #chan",
        ]);
        let channel = state.channel("chan").unwrap();
        assert_eq!(channel.messages.len(), 1);
        assert_eq!(channel.messages[0].kind, MessageKind::System);
        assert!(channel.messages[0].rare.header.is_none());
    }

    #[test]
    fn sub_without_system_text_keeps_the_message() {
        let state = notice_channel(&[
            "@msg-id=resub;display-name=bob;login=bob :tmi.twitch.tv USERNOTICE #chan :hype",
        ]);
        let m = &state.channel("chan").unwrap().messages[0];
        assert_eq!(m.text, "hype".into());
        assert!(m.rare.header.is_none());
    }

    #[test]
    fn announcements_have_a_header_and_no_system_line() {
        let state = notice_channel(&[
            "@msg-id=announcement;msg-param-color=BLUE;system-msg=;display-name=Mod;login=mod :tmi.twitch.tv USERNOTICE #chan :Stream soon",
        ]);
        let channel = state.channel("chan").unwrap();
        assert_eq!(channel.messages.len(), 1);
        let m = &channel.messages[0];
        assert_eq!(
            m.rare.header.as_ref().unwrap().kind,
            HeaderKind::Announcement
        );
        assert!(m.traits.announcement);
    }

    #[test]
    fn gifts_raids_and_shared_chat() {
        let state = notice_channel(&[
            "@msg-id=subgift;system-msg=Al\\sgifted\\sa\\sTier\\s1\\ssub\\sto\\sBo!;display-name=Al;login=al;msg-param-recipient-display-name=Bo;msg-param-recipient-user-name=bo :tmi.twitch.tv USERNOTICE #chan",
            "@msg-id=raid;system-msg=5\\sraiders\\sfrom\\sRaider\\shave\\sjoined!;login=raider;msg-param-displayName=Raider :tmi.twitch.tv USERNOTICE #chan",
            "@msg-id=sharedchatnotice;source-msg-id=sub;system-msg=x;login=z :tmi.twitch.tv USERNOTICE #chan",
        ]);
        let channel = state.channel("chan").unwrap();
        // The notice mirrored from another channel is dropped.
        assert_eq!(channel.messages.len(), 2);
        let gift = &channel.messages[0].words;
        assert!(matches!(&gift[0], Word::Mention(m) if m.login == "al"));
        assert!(
            gift.iter()
                .any(|w| matches!(w, Word::Mention(m) if m.login == "bo"))
        );
        let raid = &channel.messages[1].words;
        assert!(matches!(&raid[3], Word::Mention(m) if m.login == "raider"));
    }

    #[test]
    fn mentions_are_highlighted_and_copied_once() {
        let mut state = ChatState::default();
        state.open("a");
        state.open("b");
        state.apply(&ClientEvent::Connected {
            login: "Me".into(),
            channels: None,
        });
        state.apply(&ClientEvent::Event(event(
            "@id=1 :x!x@x PRIVMSG #a :hey @me",
        )));
        state.apply(&ClientEvent::Event(event("@id=2 :x!x@x PRIVMSG #b :hey")));
        state.apply(&ClientEvent::Event(event(
            "@id=3 :me!me@me PRIVMSG #b :me me me",
        )));
        let a = state.channel("a").unwrap();
        assert!(a.messages.back().unwrap().highlighted);
        assert_eq!(state.mentions.messages.len(), 1);
        assert_eq!(state.mentions.messages[0].channel, "a".into());
        assert_eq!(state.channel(MENTIONS_CHANNEL).unwrap().messages.len(), 1);
        assert_eq!(state.alerts.len(), 1);
        assert!(state.alerts[0].window_alert);
        assert_eq!(state.alerts[0].channel, "a");
    }

    #[test]
    fn twitch_events_leave_other_sites_chats_alone() {
        let mut state = ChatState::default();
        for name in ["xqc", "kick:xqc", "youtube:@xqc"] {
            state.open(name);
        }
        assert_eq!(state.channels.len(), 3);
        state.apply(&ClientEvent::Connected {
            login: "me".into(),
            channels: None,
        });
        state.apply(&ClientEvent::Event(event("@id=1 :x!x@x PRIVMSG #xqc :hi")));
        state.apply(&ClientEvent::AuthFailed {
            reason: "expired".into(),
        });
        state.apply(&ClientEvent::Disconnected {
            reason: "gone".into(),
            retry_in: Duration::from_secs(1),
            channels: None,
        });
        state.add_sent_whisper("me", "bob", "bob", "psst");
        let twitch = state.channel("xqc").unwrap();
        assert!(twitch.is_twitch() && twitch.messages.len() >= 3);
        for name in ["kick:xqc", "youtube:@xqc"] {
            let channel = state.channel(name).unwrap();
            assert!(!channel.is_twitch() && !channel.is_special());
            assert!(channel.messages.is_empty(), "{name}");
        }
        assert!(!state.mentions.is_twitch());
    }

    #[test]
    fn similar_messages_are_flagged_and_stay_in_the_channel() {
        let mut state = ChatState::default();
        state.similarity.enabled = true;
        state.open("a");
        state.apply(&ClientEvent::Connected {
            login: "me".into(),
            channels: None,
        });
        for id in 1..=2 {
            state.apply(&ClientEvent::Event(event(&format!(
                "@id={id} :bob!bob@bob PRIVMSG #a :hello there everyone"
            ))));
        }
        let a = state.channel("a").unwrap();
        let chat: Vec<_> = a
            .messages
            .iter()
            .filter(|m| m.kind == MessageKind::Chat)
            .collect();
        assert_eq!(chat.len(), 2, "similar messages are still stored");
        assert!(!chat[0].similar);
        assert!(chat[1].similar && chat[1].disabled);
    }

    #[test]
    fn mentions_show_what_was_deleted_on_twitch() {
        let mut state = ChatState::default();
        state.set_login(Some("me"));
        state.open("a");
        state.open("b");
        let mut apply = |line: &str| state.apply(&ClientEvent::Event(event(line)));
        apply("@id=1 :bob!bob@bob PRIVMSG #a :hello me");
        apply("@id=2 :bob!bob@bob PRIVMSG #a :me again");
        apply("@id=3 :bob!bob@bob PRIVMSG #b :me too");
        apply("@login=bob;target-msg-id=1 :tmi.twitch.tv CLEARMSG #a :hello me");
        let shown = |state: &ChatState| -> Vec<(bool, bool)> {
            let mentions = state.mentions.messages.iter();
            mentions.map(|m| (m.disabled, m.deleted)).collect()
        };
        assert_eq!(
            shown(&state),
            [(true, true), (false, false), (false, false)]
        );
        let ban = "@ban-duration=600 :tmi.twitch.tv CLEARCHAT #a :bob";
        state.apply(&ClientEvent::Event(event(ban)));
        assert_eq!(shown(&state), [(true, true), (true, false), (false, false)]);
    }

    #[test]
    fn similar_messages_trigger_no_highlight_sound_unless_asked() {
        let mut state = ChatState::default();
        state.similarity.enabled = true;
        state.open("a");
        state.apply(&ClientEvent::Connected {
            login: "me".into(),
            channels: None,
        });
        for id in 1..=2 {
            state.apply(&ClientEvent::Event(event(&format!(
                "@id={id} :bob!bob@bob PRIVMSG #a :hey me me me"
            ))));
        }
        assert_eq!(state.alerts.len(), 1, "the repeat is silent");
        state.similarity.shown_trigger_highlights = true;
        state.apply(&ClientEvent::Event(event(
            "@id=3 :bob!bob@bob PRIVMSG #a :hey me me me",
        )));
        assert_eq!(state.alerts.len(), 2);
    }

    #[test]
    fn anonymous_users_get_no_username_highlights() {
        let mut state = ChatState::default();
        state.open("a");
        state.apply(&ClientEvent::Connected {
            login: "justinfan123".into(),
            channels: None,
        });
        state.apply(&ClientEvent::Event(event(
            ":x!x@x PRIVMSG #a :justinfan123",
        )));
        assert!(!state.channel("a").unwrap().messages[1].highlighted);
    }

    #[test]
    fn sent_whispers_show_in_whispers_and_inline() {
        let mut state = ChatState::default();
        state.open("alice");
        state.open(WHISPERS_CHANNEL);
        state.own_twitch_emotes.write().unwrap().emotes.insert(
            "Kappa".to_owned(),
            Arc::new(chatterino_providers::twitch::emote("25", "Kappa")),
        );
        state.add_sent_whisper("me", "@Bob", "bob", "psst Kappa");
        let w = &state.whispers.messages[0];
        assert_eq!(w.rare.whisper_to.as_deref(), Some("@Bob"));
        assert_eq!(w.sender.display_name.as_ref(), "me");
        assert_eq!(w.emotes.len(), 1, "own Twitch emote: {:?}", w.emotes);
        assert_eq!((w.emotes[0].start, w.emotes[0].end), (5, 9));
        assert!(state.whispers.chatters.contains("bob"));
        assert!(!w.highlighted && !w.show_in_mentions);
        assert_eq!(state.channel("alice").unwrap().messages.len(), 1);
        assert!(state.mentions.messages.is_empty());
    }

    #[test]
    fn whispers_go_to_whispers_and_inline() {
        let mut state = ChatState::default();
        state.open("a");
        state.open(WHISPERS_CHANNEL);
        state.apply(&ClientEvent::Connected {
            login: "me".into(),
            channels: None,
        });
        state.apply(&ClientEvent::Event(event(
            "@display-name=Bob :bob!bob@bob WHISPER me :psst",
        )));
        let w = &state.whispers.messages[0];
        assert_eq!(w.text, "psst".into());
        assert_eq!(w.rare.whisper_to.as_deref(), Some("me"));
        assert_eq!(state.last_user_that_whispered_me.as_deref(), Some("bob"));
        assert!(state.whispers.chatters.contains("bob"), "addWhisperUser");
        assert!(w.highlighted, "the Whispers highlight");
        assert!(!w.show_in_mentions);
        assert_eq!(
            state.channel("a").unwrap().messages.back().unwrap().text,
            "psst".into()
        );
        assert!(state.channels[1].messages.is_empty(), "placeholder tab");
    }

    #[test]
    fn ignores_hide_and_replace() {
        let mut state = ChatState::default();
        state.open("a");
        let mut ignores = IgnoreSettings::default();
        ignores.phrases.push(ignores::IgnorePhrase {
            pattern: "spoiler".into(),
            is_block: true,
            ..Default::default()
        });
        ignores.phrases.push(ignores::IgnorePhrase {
            pattern: "darn".into(),
            ..Default::default()
        });
        ignores.blocked_user_ids.insert("7".into());
        state.set_ignores(ignores);
        state.apply(&ClientEvent::Event(event(":x!x@x PRIVMSG #a :a spoiler")));
        state.apply(&ClientEvent::Event(event(
            "@user-id=7 :y!y@y PRIVMSG #a :hi",
        )));
        state.apply(&ClientEvent::Event(event(":x!x@x PRIVMSG #a :oh darn")));
        let texts: Vec<_> = state
            .channel("a")
            .unwrap()
            .messages
            .iter()
            .map(|m| m.text.to_string())
            .collect();
        assert_eq!(texts, ["oh ***"]);
    }

    #[test]
    fn msg_ids_set_highlight_traits() {
        assert!(traits_from_msg_id("subgift", None).subscription);
        assert!(traits_from_msg_id("highlighted-message", None).redeemed);
        let a = traits_from_msg_id("announcement", Some("BLUE"));
        assert!(a.announcement);
        assert_eq!(a.announcement_color, AnnouncementColor::Blue);
        assert!(traits_from_msg_id("raid", None).uncategorized_notification);
        assert_eq!(traits_from_msg_id("", None), MessageTraits::default());
    }

    #[test]
    fn connection_events_update_status() {
        let mut state = ChatState::default();
        state.open("chan");
        state.apply(&ClientEvent::Connected {
            login: "me".into(),
            channels: None,
        });
        assert!(state.connected);
        state.apply(&ClientEvent::Disconnected {
            reason: "boom".into(),
            retry_in: Duration::from_secs(2),
            channels: None,
        });
        assert!(!state.connected);
        assert!(state.status.contains("retrying in 2s"));
        let texts = |state: &ChatState| -> Vec<String> {
            state.channels[0]
                .messages
                .iter()
                .map(|m| m.text.to_string())
                .collect()
        };
        assert_eq!(texts(&state), ["connected", "disconnected"]);
        state.apply(&ClientEvent::Connected {
            login: "me".into(),
            channels: None,
        });
        assert_eq!(texts(&state), ["connected", "reconnected"]);
    }

    /// A parallel read connection only marks its own channels
    /// (`TwitchReadConnectionPoolMulti::Connection`).
    #[test]
    fn scoped_connection_events_touch_their_channels() {
        let mut state = ChatState::default();
        state.open("a");
        state.open("b");
        let texts = |state: &ChatState, i: usize| -> Vec<String> {
            state.channels[i]
                .messages
                .iter()
                .map(|m| m.text.to_string())
                .collect()
        };
        state.apply(&ClientEvent::Connected {
            login: "me".into(),
            channels: Some(vec!["a".into()]),
        });
        assert!(texts(&state, 1).is_empty());
        state.apply(&ClientEvent::Connected {
            login: "me".into(),
            channels: Some(vec!["b".into()]),
        });
        let drop_b = ClientEvent::Disconnected {
            reason: "boom".into(),
            retry_in: Duration::from_secs(1),
            channels: Some(vec!["b".into()]),
        };
        state.apply(&drop_b);
        state.apply(&drop_b);
        assert_eq!(texts(&state, 0), ["connected"]);
        assert_eq!(texts(&state, 1), ["connected", "disconnected"]);
        state.apply(&ClientEvent::Connected {
            login: "me".into(),
            channels: Some(vec!["b".into()]),
        });
        assert_eq!(texts(&state, 1), ["connected", "reconnected"]);
    }

    #[test]
    fn user_state_sets_our_rate_limit() {
        let mut channel = Channel::new("chan");
        assert!(!channel.has_high_rate_limit("me"));
        assert!(channel.has_high_rate_limit("Chan"), "broadcaster");
        channel.apply(&event("@badges=vip/1 :tmi.twitch.tv USERSTATE #chan"));
        assert!(channel.is_vip && channel.has_high_rate_limit("me"));
        channel.apply(&event(
            "@badges=moderator/1;mod=1 :tmi.twitch.tv USERSTATE #chan",
        ));
        assert!(channel.is_mod && !channel.is_vip);
        channel.apply(&event("@badges=;mod=0 :tmi.twitch.tv USERSTATE #chan"));
        assert!(!channel.has_high_rate_limit("me"));
    }

    /// Our own timeouts and bans show in the input box: from CLEARCHAT
    /// live, and from the notice when a send is refused.
    #[test]
    fn chat_block_follows_our_timeouts_and_bans() {
        let mut state = ChatState::default();
        state.set_login(Some("me"));
        state.open("chan");
        let feed = |state: &mut ChatState, line: &str| {
            state.apply(&ClientEvent::Event(event(line)));
        };
        let now = std::time::Instant::now();
        let text = |state: &ChatState| state.channels[0].chat_block_text(now);
        feed(
            &mut state,
            "@ban-duration=600 :tmi.twitch.tv CLEARCHAT #chan :other",
        );
        assert_eq!(text(&state), None, "someone else's timeout");
        feed(
            &mut state,
            "@ban-duration=600 :tmi.twitch.tv CLEARCHAT #chan :Me",
        );
        assert!(
            text(&state).is_some_and(|t| t.starts_with("Timed out in chan: ")),
            "{:?}",
            text(&state)
        );
        let later = now + std::time::Duration::from_secs(601);
        assert_eq!(state.channels[0].chat_block_text(later), None, "expired");
        feed(&mut state, ":me!me@me PRIVMSG #chan :hi");
        assert_eq!(text(&state), None, "our message got through");
        feed(&mut state, ":tmi.twitch.tv CLEARCHAT #chan :me");
        assert_eq!(text(&state).as_deref(), Some("Banned from chan"));
        feed(
            &mut state,
            "@badges=moderator/1;mod=1 :tmi.twitch.tv USERSTATE #chan",
        );
        assert_eq!(text(&state), None, "modded");
        feed(&mut state, "@badges=;mod=0 :tmi.twitch.tv USERSTATE #chan");
        feed(
            &mut state,
            "@msg-id=msg_timedout :tmi.twitch.tv NOTICE #chan :You are timed out for 90 more seconds.",
        );
        let t = state.channels[0]
            .chat_block_text(std::time::Instant::now())
            .unwrap();
        assert_eq!(t, "Timed out in chan: 1m 30s left");
        assert!(state.channels[0].send_wait_until.is_some());
        feed(
            &mut state,
            "@msg-id=msg_banned :tmi.twitch.tv NOTICE #chan :You are permanently banned from talking in chan.",
        );
        assert_eq!(text(&state).as_deref(), Some("Banned from chan"));
    }

    /// `setSendWait`: slow mode counts from our own message, timeouts
    /// from the ban, and mods wait for nothing.
    #[test]
    fn send_wait_follows_slow_mode_and_timeouts() {
        let mut state = ChatState::default();
        state.set_login(Some("me"));
        state.open("chan");
        let feed = |state: &mut ChatState, line: &str| {
            state.apply(&ClientEvent::Event(event(line)));
        };
        let wait = |state: &ChatState| state.channels[0].send_wait_text(std::time::Instant::now());
        feed(&mut state, "@slow=30 :tmi.twitch.tv ROOMSTATE #chan");
        feed(&mut state, ":other!o@o PRIVMSG #chan :hi");
        assert_eq!(wait(&state), None, "someone else's message");
        feed(&mut state, ":me!me@me PRIVMSG #chan :hi");
        assert_eq!(state.channels[0].own_messages, 1);
        assert!(
            wait(&state).is_some_and(|t| t.ends_with('s')),
            "{:?}",
            wait(&state)
        );
        feed(&mut state, "@slow=0 :tmi.twitch.tv ROOMSTATE #chan");
        assert_eq!(wait(&state), None);
        feed(
            &mut state,
            "@ban-duration=600 :tmi.twitch.tv CLEARCHAT #chan :me",
        );
        assert!(wait(&state).is_some_and(|t| t.starts_with("9m") || t == "10m"));
        feed(&mut state, "@badges=vip/1 :tmi.twitch.tv USERSTATE #chan");
        assert_eq!(wait(&state), None);
        assert_eq!(format_duration_parts(90_061, 2), "1d 1h");
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(600), "10m");
        assert_eq!(format_duration(5_400), "1h 30m");
        assert_eq!(format_duration(1_209_600), "14d");
        assert_eq!(format_duration(61), "1m 1s");
    }
}
