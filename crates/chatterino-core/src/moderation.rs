//! Timeouts, bans, chat clears and deleted messages from IRC
//! (`IrcMessageHandler::handleClearChatMessage` and
//! `handleClearMessageMessage`), with Chatterino's stacking of repeated
//! timeouts (`util/ChannelHelpers.hpp`).

use chrono::{DateTime, Local, TimeDelta};
use std::sync::Arc;

use crate::{Channel, Message, MessageId, MessageKind, Word, format_duration};

/// `TimeoutStackStyle`: whether repeated timeouts of one user, or
/// repeated clears, are merged into one line with a count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeoutStackStyle {
    StackHard,
    /// Stop stacking once the user has written something since.
    #[default]
    DontStackBeyondUserMessage,
    DontStack,
}

impl TimeoutStackStyle {
    /// The `/moderation/timeoutStackStyle` setting's value.
    pub fn from_setting(value: i64) -> Self {
        match value {
            0 => Self::StackHard,
            2 => Self::DontStack,
            _ => Self::DontStackBeyondUserMessage,
        }
    }
}

/// The settings that change how moderation shows up in chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModerationOptions {
    /// `timeoutStackStyle`.
    pub stack_style: TimeoutStackStyle,
    /// `!hideDeletionActions`.
    pub show_deletions: bool,
    /// `deletedMessageLengthLimit`; 0 means no limit.
    pub deleted_message_length_limit: usize,
    /// Streamer mode is on and `streamerModeHideBlockedTermText`: AutoMod
    /// lines name how many blocked terms matched, not which.
    pub hide_blocked_term_text: bool,
}

impl Default for ModerationOptions {
    fn default() -> Self {
        Self {
            stack_style: TimeoutStackStyle::default(),
            show_deletions: true,
            deleted_message_length_limit: DELETED_MESSAGE_LENGTH_LIMIT,
            hide_blocked_term_text: false,
        }
    }
}

/// `deletedMessageLengthLimit`'s default.
pub const DELETED_MESSAGE_LENGTH_LIMIT: usize = 50;

/// How far back a new timeout or clear looks for one to stack onto.
const STACK_LOOKBACK: usize = 20;
const STACK_SECONDS: i64 = 5;

pub(crate) fn moderation_message(text: &str, time: DateTime<Local>) -> Message {
    let mut msg = Message::system(text);
    msg.time = time;
    msg.moderation_action = true;
    msg
}

/// `MessageBuilder(timeoutMessage, username, durationInSeconds, ...)`.
pub fn timeout_message(user: &str, duration_secs: Option<u64>, time: DateTime<Local>) -> Message {
    let text = match duration_secs {
        Some(secs) => format!("{user} has been timed out for {}.", format_duration(secs)),
        None => format!("{user} has been permanently banned."),
    };
    let mut msg = moderation_message(&text, time);
    msg.timeout = true;
    msg.set_timeout_user(Some(user));
    msg
}

/// `MessageBuilder::makeClearChatMessage` for a clear from IRC.
pub fn clear_chat_message(count: u32, time: DateTime<Local>) -> Message {
    let mut text = "Chat has been cleared by a moderator.".to_owned();
    if count > 1 {
        text.push_str(&format!(" ({count} times)"));
    }
    let mut msg = moderation_message(&text, time);
    msg.clear_chat = true;
    msg.set_count(count);
    msg
}

/// `MessageBuilder::makeDeletionMessageFromIRC`.
pub fn deletion_message(original: &Message, length_limit: usize) -> Message {
    let text = shortened(&original.text, length_limit);
    let name = if original.sender.display_name.is_empty() {
        original.sender.login.as_deref().unwrap_or_default()
    } else {
        &original.sender.display_name
    };
    let mut msg = moderation_message(
        &format!("A message from {name} was deleted: {text}"),
        Local::now(),
    );
    // The deleted text scrolls to the message (`Link::JumpToMessage`).
    if let Some(id) = &original.id {
        msg.words = format!("A message from {name} was deleted:")
            .split(' ')
            .map(Word::text)
            .chain(crate::words::jump_to_message_words(&text, &id.to_string()))
            .collect();
    }
    msg.set_timeout_user(
        original
            .id
            .as_ref()
            .map(|id| format!("msg:{id}"))
            .as_deref(),
    );
    msg
}

/// A message's text as a line about it quotes it
/// (`deletedMessageLengthLimit`; 0 is no limit).
pub(crate) fn shortened(text: &str, length_limit: usize) -> String {
    if length_limit > 0 && text.chars().count() > length_limit {
        text.chars().take(length_limit).collect::<String>() + "…"
    } else {
        text.to_owned()
    }
}

/// The seconds left in a `msg_timedout` notice: "You are timed out for
/// 123 more seconds."
pub fn timed_out_seconds(text: &str) -> Option<u64> {
    text.split(' ').nth(5)?.parse().ok()
}

/// The line to show for a `NOTICE` (`parseNoticeMessage` and
/// `handleNoticeMessage`). `None` for notices Chatterino drops.
pub fn notice_text(text: &str, msg_id: Option<&str>, login: Option<&str>) -> Option<String> {
    if text
        .get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("Login auth"))
    {
        return Some(format!(
            "Login expired for user \"{}\"! Try adding your account again.",
            login.unwrap_or_default()
        ));
    }
    if text.starts_with("You are permanently banned ") {
        // generateBannedMessage(true)
        return Some(
            "You were banned from this channel! If you believe you have been unbanned, try reconnecting."
                .to_owned(),
        );
    }
    Some(match msg_id.unwrap_or_default() {
        "msg_timedout" => {
            let remaining = timed_out_seconds(text).map_or_else(|| "n/a".to_owned(), format_duration);
            format!("You are timed out for {remaining}.")
        }
        "usage_delete" => {
            "Usage: /delete <msg-id> - Deletes the specified message. Can't take more than one argument."
                .to_owned()
        }
        "bad_delete_message_error" => {
            "There was a problem deleting the message. It might be from another channel or too old to delete."
                .to_owned()
        }
        // Hosting no longer exists.
        "host_on" | "host_target_went_offline" => return None,
        id @ ("room_mods" | "vips_success") => {
            // makeListOfUsersMessage: "The VIPs of this channel are: a, b."
            let text = if id == "vips_success" {
                text.strip_suffix('.').unwrap_or(text)
            } else {
                text
            };
            let (prefix, users) = text.split_once(':')?;
            let mut users: Vec<&str> = users.trim_start().split(", ").collect();
            users.sort_by_key(|u| u.to_lowercase());
            format!("{prefix}: {}", users.join(", "))
        }
        _ => text.to_owned(),
    })
}

/// `MessageBuilder::makeListOfUsersMessage` for Helix users (`/mods`,
/// `/vips`): the prefix, then each `(display name, login)` as a clickable
/// name in its user color, separated by commas. The text has a space
/// after the prefix, which the C++ Helix overload leaves out (a bug that
/// only shows in search and copied text).
pub fn list_of_users_message(
    prefix: &str,
    users: &[(String, String)],
    colors: &std::collections::HashMap<String, crate::Rgb>,
) -> Message {
    let names: Vec<&str> = users.iter().map(|(name, _)| name.as_str()).collect();
    let mut msg = Message::system(&format!("{prefix} {}", names.join(", ")));
    let mut words: Vec<crate::Word> = prefix
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(crate::Word::text)
        .collect();
    for (i, (name, login)) in users.iter().enumerate() {
        if i > 0 {
            words.push(crate::Word::text(","));
        }
        words.push(crate::Word::Mention(Box::new(crate::Mention {
            text: name.clone(),
            login: login.clone(),
            user: None,
            color: colors.get(&login.to_lowercase()).copied(),
            text_fallback: false,
            trailing_space: false,
        })));
    }
    msg.words = words;
    msg
}

/// Changes that greyed messages out which a channel remembers, for the
/// channels that show some of its messages. Those look at least once a
/// second, and bots can ban many users in that time.
const GREYED_OUT_KEPT: usize = 1000;

/// A timeout, a cleared chat or a deletion: which messages it greys out.
#[derive(Debug, Clone)]
pub(crate) struct GreyedOut {
    what: Which,
    /// In a merged channel, the chat it is about. Users with the same name
    /// in the others have nothing to do with it.
    chat: Option<Arc<str>>,
    /// In `/mentions`: only what was sent from then on.
    since: Option<DateTime<Local>>,
}

#[derive(Debug, Clone)]
enum Which {
    /// Everything but system lines and whispers.
    All,
    /// By [`Message::timeout_key`].
    User(Arc<str>),
    Message {
        id: MessageId,
        deleted: bool,
        /// The chat had it in memory, so whoever shows it has it there too.
        in_memory: bool,
    },
}

impl GreyedOut {
    fn new(what: Which) -> Self {
        Self {
            what,
            chat: None,
            since: None,
        }
    }

    pub(crate) fn message(id: &str) -> Self {
        Self::new(Which::Message {
            id: MessageId::new(id),
            deleted: false,
            in_memory: true,
        })
    }

    fn deleted(id: &str, in_memory: bool) -> Self {
        Self::new(Which::Message {
            id: MessageId::new(id),
            deleted: true,
            in_memory,
        })
    }

    /// The same change where `chat`'s messages are merged with others.
    pub(crate) fn within(mut self, chat: &str) -> Self {
        self.chat.get_or_insert_with(|| chat.into());
        self
    }

    fn deletes(&self) -> bool {
        matches!(self.what, Which::Message { deleted: true, .. })
    }

    /// Whether `msg` looks different after this.
    fn changes(&self, msg: &Message) -> bool {
        let elsewhere = |chat: &Arc<str>| {
            let from = msg.channel.trim_start_matches('#');
            !from.eq_ignore_ascii_case(chat)
        };
        let too_old = self.since.is_some_and(|since| msg.time < since);
        if too_old || self.chat.as_ref().is_some_and(elsewhere) {
            return false;
        }
        match &self.what {
            Which::All => !msg.disabled && msg.goes_with_its_chat(),
            Which::User(user) => {
                let theirs = msg.timeout_key() == Some(&**user);
                !msg.disabled && theirs && msg.goes_with_its_sender()
            }
            Which::Message { id, deleted, .. } => {
                msg.id.as_ref() == Some(id) && (!msg.disabled || (*deleted && !msg.deleted))
            }
        }
    }
}

impl Message {
    /// Whether clearing the chat greys this out: not system lines and
    /// whispers.
    pub(crate) fn goes_with_its_chat(&self) -> bool {
        let system = self.kind == MessageKind::System && !self.is_redemption_line();
        !system && self.rare.whisper_to.is_none()
    }

    /// Whether a timeout or ban of who wrote this greys it out.
    pub(crate) fn goes_with_its_sender(&self) -> bool {
        !self.moderation_action && self.rare.whisper_to.is_none()
    }
}

impl crate::ChatState {
    /// Greys out in `/mentions` what the chats just greyed out. In C++ both
    /// have the same message; here it has a copy. One the chat no longer has
    /// only changes when it is deleted itself.
    pub(crate) fn grey_out_mentions(&mut self) {
        for channel in &mut self.channels {
            let seen =
                std::mem::replace(&mut channel.greyed_out_in_mentions, channel.log.greyed_out);
            if seen == channel.log.greyed_out {
                continue;
            }
            let since = channel.oldest_time();
            for change in channel.greyed_out_since(seen) {
                let mut change = change.clone().within(&channel.name);
                match &mut change.what {
                    Which::Message { id, in_memory, .. } => {
                        let has = |m: &&Arc<Message>| m.id.as_ref() == Some(id);
                        let known = channel.messages.iter().rev().find(has);
                        // What the chat has in memory can be on disk here,
                        // or never have been here.
                        *in_memory = known.is_some_and(|m| !m.show_in_mentions)
                            || self.mentions.messages.iter().any(|m| has(&m));
                    }
                    // The chat has no messages.
                    _ if since.is_none() => continue,
                    _ => change.since = since,
                }
                self.mentions.grey_out(change);
            }
        }
    }
}

impl Channel {
    /// Greys out the messages `change` is about, on disk too.
    pub(crate) fn grey_out(&mut self, change: GreyedOut) {
        for msg in &mut self.messages {
            if change.changes(msg) {
                let msg = Arc::make_mut(msg);
                msg.disabled = true;
                msg.deleted |= change.deletes();
            }
        }
        self.grey_out_on_disk(&change);
        self.messages_greyed_out(change);
    }

    fn grey_out_on_disk(&mut self, change: &GreyedOut) {
        let user = match &change.what {
            // Only so many of these are remembered.
            Which::Message {
                id,
                deleted: true,
                in_memory: false,
            } => {
                self.cold.delete(&id.to_string());
                return;
            }
            Which::Message { .. } => return,
            Which::All => None,
            // Deletion lines name a message (`msg:<id>`), not a user.
            Which::User(user) if user.starts_with("msg:") => return,
            Which::User(user) => Some(&**user),
        };
        self.cold
            .grey_out(change.chat.as_deref(), user, change.since);
    }

    /// Greys out what `chat` just greyed out, where its messages are merged
    /// with others'. Its newest may not be here yet.
    pub(crate) fn grey_out_in(&mut self, chat: &Channel, change: &GreyedOut) {
        let mut change = change.clone().within(&chat.name);
        if let Which::Message { id, in_memory, .. } = &mut change.what {
            let has = |m: &&Arc<Message>| m.id.as_ref() == Some(id);
            let newest_on_disk = self.cold.max_seq();
            let to_come = |m: &Arc<Message>| Some(m.seq) > newest_on_disk;
            *in_memory = self.messages.iter().any(|m| has(&m))
                || chat.messages.iter().rev().find(has).is_some_and(to_come);
        }
        self.grey_out(change);
    }

    /// When the oldest chat message the channel has was sent.
    fn oldest_time(&self) -> Option<DateTime<Local>> {
        let on_disk = self.cold.oldest_time();
        on_disk.or_else(|| crate::cold::oldest_time(&self.messages))
    }

    /// Greys out what `user` ([`Message::timeout_key`]) wrote, also what is
    /// only on disk or in a filtered split any more, without a line about
    /// it.
    pub(crate) fn disable_user(&mut self, user: &str) {
        self.grey_out(GreyedOut::new(Which::User(user.into())));
    }

    /// Notes that some messages were greyed out, for splits that merge
    /// this chat with others or show only part of it.
    pub(crate) fn messages_greyed_out(&mut self, change: GreyedOut) {
        if self.greyed_out.len() == GREYED_OUT_KEPT {
            self.greyed_out.pop_front();
        }
        self.greyed_out.push_back(change);
        self.log.greyed_out += 1;
    }

    /// What was greyed out since [`MessageLog::greyed_out`] was `seen`,
    /// oldest first.
    ///
    /// [`MessageLog::greyed_out`]: crate::MessageLog::greyed_out
    pub(crate) fn greyed_out_since(&self, seen: u64) -> impl Iterator<Item = &GreyedOut> {
        let new = self.log.greyed_out.saturating_sub(seen);
        let known = self.greyed_out.len();
        let new = usize::try_from(new).unwrap_or(known).min(known);
        self.greyed_out.range(known - new..)
    }

    /// Puts `message` in place of the one at `index`, with a new number so
    /// views lay it out again (`Channel::replaceMessage`).
    pub(crate) fn replace_at(&mut self, index: usize, mut message: Message) {
        let seq = crate::next_seq();
        message.seq = seq;
        let old = std::mem::replace(&mut self.messages[index], message.into());
        self.message_removed(old.seq, Some(seq));
        self.structure_changed();
    }

    /// `Channel::disableAllMessages`: everything but system lines and
    /// whispers is greyed out.
    pub fn disable_all_messages(&mut self) {
        self.grey_out(GreyedOut::new(Which::All));
    }

    /// `Channel::addOrReplaceTimeout` / `addOrReplaceChannelTimeout`: greys
    /// out the user's messages, and adds the timeout line or bumps the
    /// count of a recent one for the same user.
    pub fn add_or_replace_timeout(&mut self, message: Message, style: TimeoutStackStyle) {
        let user = message.rare.timeout_user.clone();
        let minimum_time = message.time - TimeDelta::seconds(STACK_SECONDS);
        let mut add = true;
        let len = self.messages.len();
        for i in (len.saturating_sub(STACK_LOOKBACK)..len).rev() {
            let s = &self.messages[i];
            if s.time < minimum_time {
                break;
            }
            if s.untimeout && s.rare.timeout_user == user {
                break;
            }
            if style == TimeoutStackStyle::DontStackBeyondUserMessage
                && user.is_some()
                && s.timeout_key() == user.as_deref()
                && !s.disabled
                && !s.moderation_action
            {
                break;
            }
            if s.timeout && s.rare.timeout_user == user {
                // An EventSub line (with the moderator) replaces the IRC one,
                // and an IRC line after an EventSub one is dropped.
                if message.pubsub && !s.pubsub {
                    self.replace_at(i, message.clone());
                    add = false;
                    break;
                }
                if !message.pubsub && s.pubsub {
                    add = false;
                    break;
                }
                if style == TimeoutStackStyle::DontStack {
                    break;
                }
                // MessageBuilder(timeoutMessage, timeoutUser, sourceUser,
                // channel, systemMessageText, times, time).
                let count = s.rare.count + 1;
                let times = format!("({count} times)");
                let mut replacement = message.clone();
                replacement.text = format!("{} {times}", message.text.trim()).into();
                replacement.words.extend(times.split(' ').map(Word::text));
                replacement.set_count(count);
                replacement.no_notification = true;
                self.replace_at(i, replacement);
                add = false;
                break;
            }
        }
        if let Some(user) = &user {
            self.disable_user(user);
        }
        if add {
            self.push(message);
        }
    }

    /// `Channel::addOrReplaceClearChat` / `addOrReplaceChannelClear`.
    pub fn add_or_replace_clear_chat(&mut self, message: Message, style: TimeoutStackStyle) {
        if style == TimeoutStackStyle::DontStack {
            self.push(message);
            return;
        }
        let minimum_time = message.time - TimeDelta::seconds(STACK_SECONDS);
        let len = self.messages.len();
        for i in (len.saturating_sub(STACK_LOOKBACK)..len).rev() {
            let s = &self.messages[i];
            if s.time < minimum_time {
                break;
            }
            if !s.clear_chat {
                if style == TimeoutStackStyle::DontStackBeyondUserMessage {
                    break;
                }
                continue;
            }
            if s.pubsub != message.pubsub {
                continue;
            }
            if style == TimeoutStackStyle::DontStackBeyondUserMessage
                && s.pubsub
                && s.rare.timeout_user != message.rare.timeout_user
            {
                break;
            }
            let replacement = if message.pubsub {
                let actor = message.rare.timeout_user.as_deref().unwrap_or_default();
                crate::eventsub::clear_chat_message(actor, s.rare.count + 1, message.time)
            } else {
                clear_chat_message(s.rare.count + 1, message.time)
            };
            self.replace_at(i, replacement);
            return;
        }
        self.push(message);
    }

    /// `IrcMessageHandler::handleClearMessageMessage`: greys out the
    /// message and says what was deleted.
    pub fn delete_message(&mut self, id: &str, options: &ModerationOptions) -> bool {
        let in_memory = self.messages.iter_mut().find(|m| m.has_id(id));
        let in_memory = in_memory.map(|msg| {
            let changed = Arc::make_mut(msg);
            changed.disabled = true;
            changed.deleted = true;
            msg.clone()
        });
        // A filtered split may still show one that is gone here.
        self.messages_greyed_out(GreyedOut::deleted(id, in_memory.is_some()));
        // An old message that went to disk is marked there, and only gets a
        // line here if it is at hand without reading the file.
        let deleted = in_memory.or_else(|| self.cold.delete(id));
        let Some(deleted) = deleted else {
            return false;
        };
        if options.show_deletions {
            let deletion = deletion_message(&deleted, options.deleted_message_length_limit);
            self.push(deletion);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_of_users_has_clickable_colored_names() {
        let colors = std::collections::HashMap::from([("bob".to_owned(), [1, 2, 3])]);
        let users = vec![
            ("Bob".to_owned(), "bob".to_owned()),
            ("alice".to_owned(), "alice".to_owned()),
        ];
        let msg = list_of_users_message("The moderators of this channel are", &users, &colors);
        assert_eq!(&*msg.text, "The moderators of this channel are Bob, alice");
        let mentions: Vec<_> = msg
            .words
            .iter()
            .filter_map(|w| match w {
                crate::Word::Mention(m) => Some((m.text.as_str(), m.login.as_str(), m.color)),
                _ => None,
            })
            .collect();
        assert_eq!(
            mentions,
            [("Bob", "bob", Some([1, 2, 3])), ("alice", "alice", None)]
        );
        assert!(
            msg.words
                .iter()
                .any(|w| matches!(w, crate::Word::Text(t) if &**t == ","))
        );
    }

    fn chat(login: &str, id: &str, text: &str) -> Message {
        let mut m = Message::system(text);
        m.kind = MessageKind::Chat;
        m.set_sender_login(Some(login));
        m.set_display_name(&login.to_uppercase());
        m.id = Some(id.into());
        m
    }

    fn texts(c: &Channel) -> Vec<String> {
        c.messages.iter().map(|m| m.text.to_string()).collect()
    }

    #[test]
    fn repeated_timeouts_stack() {
        let mut c = Channel::new("x");
        c.push(chat("bob", "1", "hi"));
        let now = Local::now();
        let style = TimeoutStackStyle::default();
        c.add_or_replace_timeout(timeout_message("bob", Some(600), now), style);
        c.add_or_replace_timeout(timeout_message("bob", Some(600), now), style);
        c.add_or_replace_timeout(timeout_message("bob", Some(600), now), style);
        assert_eq!(
            texts(&c),
            ["hi", "bob has been timed out for 10m. (3 times)"]
        );
        assert!(c.messages[0].disabled);
        assert_eq!(c.messages[1].rare.count, 3);
    }

    #[test]
    fn a_new_message_stops_stacking() {
        let mut c = Channel::new("x");
        let now = Local::now();
        let style = TimeoutStackStyle::default();
        c.add_or_replace_timeout(timeout_message("bob", None, now), style);
        c.push(chat("bob", "2", "back"));
        c.add_or_replace_timeout(timeout_message("bob", None, now), style);
        assert_eq!(c.messages.len(), 3);
        // StackHard ignores the user's message.
        c.add_or_replace_timeout(
            timeout_message("bob", None, now),
            TimeoutStackStyle::StackHard,
        );
        assert_eq!(c.messages.len(), 3);
        assert_eq!(
            c.messages[2].text,
            "bob has been permanently banned. (2 times)".into()
        );
    }

    #[test]
    fn old_timeouts_do_not_stack() {
        let mut c = Channel::new("x");
        let now = Local::now();
        let style = TimeoutStackStyle::default();
        c.add_or_replace_timeout(
            timeout_message("bob", Some(1), now - TimeDelta::seconds(10)),
            style,
        );
        c.add_or_replace_timeout(timeout_message("bob", Some(1), now), style);
        assert_eq!(c.messages.len(), 2);
    }

    #[test]
    fn clears_disable_and_stack() {
        let mut c = Channel::new("x");
        c.push(chat("bob", "1", "hi"));
        c.push(Message::system("connected"));
        let now = Local::now();
        let style = TimeoutStackStyle::default();
        c.disable_all_messages();
        c.add_or_replace_clear_chat(clear_chat_message(1, now), style);
        c.add_or_replace_clear_chat(clear_chat_message(1, now), style);
        assert_eq!(
            texts(&c),
            [
                "hi",
                "connected",
                "Chat has been cleared by a moderator. (2 times)"
            ]
        );
        assert!(c.messages[0].disabled && !c.messages[1].disabled);
    }

    #[test]
    fn notices() {
        assert_eq!(
            notice_text(
                "You are timed out for 90 more seconds.",
                Some("msg_timedout"),
                None
            )
            .unwrap(),
            "You are timed out for 1m 30s."
        );
        assert_eq!(
            notice_text(
                "The VIPs of this channel are: zed, Bob, alice.",
                Some("vips_success"),
                None
            )
            .unwrap(),
            "The VIPs of this channel are: alice, Bob, zed"
        );
        assert_eq!(
            notice_text("Login authentication failed", None, Some("me")).unwrap(),
            "Login expired for user \"me\"! Try adding your account again."
        );
        assert!(notice_text("Now hosting x.", Some("host_on"), None).is_none());
        assert_eq!(notice_text("hi", Some("other"), None).unwrap(), "hi");
    }

    #[test]
    fn deletions_say_what_was_deleted() {
        let mut c = Channel::new("x");
        c.push(chat("bob", "abc", &"a".repeat(60)));
        assert!(c.delete_message("abc", &ModerationOptions::default()));
        assert!(c.messages[0].deleted);
        assert_eq!(
            c.messages[1].text,
            format!("A message from BOB was deleted: {}…", "a".repeat(50)).into()
        );
        // The deleted text scrolls to the message.
        assert!(matches!(
            c.messages[1].words.last(),
            Some(crate::Word::Button(b))
                if b.action == crate::WordAction::JumpToMessage("abc".to_owned())
        ));
        assert!(!c.delete_message("missing", &ModerationOptions::default()));
    }
}
