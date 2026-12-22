//! Chat from sites other than Twitch.
//!
//! The Kick and YouTube readers turn what they read into a
//! [`SiteMessage`] and hand it to [`ChatState::add_site_message`]. From
//! there it is treated like a Twitch message (`IrcMessageHandler`):
//! ignores, highlights, replies, similar messages, `/mentions` and the
//! logs all apply. Deletions, timeouts and history have their own calls,
//! which follow the same settings as Twitch's.
//!
//! Chats are named by their key ([`crate::platform`]) and people by the
//! ID their site gives them; every call does nothing if the chat isn't
//! open.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use chatterino_providers::{Emote, ImageSet, Provider};
use chatterino_twitch::events::ReplyParent;
use chatterino_twitch::{Badge, ChatMessage, Color, EmoteRange};
use chrono::Local;

use crate::highlights::{MessageTraits, Rgba};
use crate::moderation::{clear_chat_message, moderation_message};
use crate::platform::Platform;
use crate::{
    Channel, ChatBlock, ChatState, ExternalBadge, Header, HeaderKind, HighlightAlert, Highlighter,
    Mention, Message, MessageId, MessageKind, Rgb, Sender, Word, format_duration, threads, words,
};

/// A chat message, as a site's reader hands it over.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SiteMessage {
    /// Unique in its chat. Adding a message whose ID is already there does
    /// nothing.
    pub id: String,
    /// The sender's ID, as the site gives it.
    pub user_id: String,
    /// What the sender is called in highlights, ignores and nicknames: the
    /// name in lower case where names are unique.
    pub login: String,
    /// The name shown.
    pub name: String,
    pub color: Option<Rgb>,
    /// Who the sender is in this chat, in Twitch's words (`broadcaster`,
    /// `moderator`, `vip`, `subscriber`), so highlights and filters by
    /// badge work.
    pub roles: Vec<String>,
    /// The badges to draw before the name, in order, with
    /// [`chatterino_providers::badges::BadgeSource::Site`] as their source.
    pub badges: Vec<Arc<ExternalBadge>>,
    pub text: String,
    /// In order. An emote covers its name in `text`.
    pub emotes: Vec<SiteEmote>,
    /// Milliseconds since 1970; now if the site didn't say.
    pub sent_at_ms: Option<i64>,
    pub reply: Option<SiteReply>,
    pub notice: Option<SiteNotice>,
}

/// An emote in a [`SiteMessage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteEmote {
    /// Its name's place in the text, in bytes.
    pub range: Range<usize>,
    /// The image's address, which has to start with `https://`. It can
    /// have any size.
    pub url: String,
}

/// The message a [`SiteMessage`] replies to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SiteReply {
    pub message_id: String,
    pub user_id: String,
    pub login: String,
    pub name: String,
    pub text: String,
}

/// Why a message is special: a Super Chat, a subscription, a gift. Shown
/// like Twitch's sub messages, with a line above the text, or as just the
/// line if there is no text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SiteNotice {
    /// The line above, e.g. `Bob subscribed for 3 months.`
    pub text: String,
    /// The background, instead of the one set for subscriptions. Not used
    /// when those aren't highlighted.
    pub accent: Option<Rgb>,
    /// Only a line: it doesn't count as a subscription, so it isn't
    /// highlighted as one.
    pub quiet: bool,
}

/// A user a line names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SiteUser<'a> {
    pub id: &'a str,
    pub login: &'a str,
    pub name: &'a str,
}

/// How opaque an accent color is drawn behind a message; Chatterino's
/// default highlight colors are about the same.
const ACCENT_ALPHA: u8 = 100;

/// The emote whose image is at `url`, for [`crate::intern::own_emote`].
pub(crate) fn emote(url: &str, name: &str) -> Emote {
    let provider = if url.starts_with("https://files.kick.com/") {
        Provider::Kick
    } else {
        Provider::YouTube
    };
    Emote {
        name: name.to_owned(),
        id: url.to_owned(),
        provider,
        images: ImageSet::fitted(url.to_owned(), 28.0),
        zero_width: false,
        tooltip: format!("{name}\n{} Emote", provider.name()),
        home_page: None,
    }
}

/// `emotes` as Twitch counts them: by character, the last one included.
fn emote_ranges(text: &str, emotes: &[SiteEmote]) -> Vec<EmoteRange> {
    let mut out = Vec::with_capacity(emotes.len());
    let (mut bytes, mut chars) = (0, 0);
    for SiteEmote { range, url } in emotes {
        // Only what is in order and really in the text.
        let (Some(before), Some(name)) = (text.get(bytes..range.start), text.get(range.clone()))
        else {
            continue;
        };
        let len = name.chars().count();
        if len == 0 || !url.starts_with("https://") {
            continue;
        }
        let start = chars + before.chars().count();
        out.push(EmoteRange {
            id: url.clone(),
            start,
            end: start + len - 1,
        });
        (bytes, chars) = (range.end, start + len);
    }
    out
}

impl Channel {
    /// The Twitch form of a site's message, which the rest of the app
    /// knows how to handle.
    fn chat_message(&self, m: &SiteMessage) -> ChatMessage {
        let platform = Platform::of(&self.name);
        let badges: Vec<Badge> = m
            .roles
            .iter()
            .map(|name| Badge {
                name: name.clone(),
                version: "1".to_owned(),
            })
            .collect();
        ChatMessage {
            channel: self.name.clone(),
            room_id: None,
            id: Some(m.id.clone()).filter(|id| !id.is_empty()),
            sender_login: m.login.clone(),
            sender_id: user_key(platform, &m.user_id),
            display_name: m.name.clone(),
            color: m.color.map(|[r, g, b]| Color { r, g, b }),
            badges,
            badge_info: Vec::new(),
            emotes: emote_ranges(&m.text, &m.emotes),
            text: m.text.clone(),
            is_action: false,
            bits: None,
            timestamp_ms: m.sent_at_ms,
            reply_parent: m.reply.as_ref().map(|r| ReplyParent {
                message_id: r.message_id.clone(),
                thread_id: self.thread_root(&r.message_id),
                user_id: user_key(platform, &r.user_id),
                user_login: r.login.clone(),
                display_name: r.name.clone(),
                text: r.text.clone(),
            }),
            is_echo: false,
            first_message: false,
            msg_id: None,
            custom_reward_id: None,
            client_nonce: None,
            source_room_id: None,
            source_badges: Vec::new(),
        }
    }

    /// The first message of the thread a reply to `parent` belongs to.
    /// Twitch says which one it is; here it is found through the parent.
    fn thread_root(&self, parent: &str) -> Option<String> {
        let message = self.messages.iter().rev().find(|m| m.has_id(parent))?;
        let known = message.reply.as_ref().and_then(|r| r.thread.clone());
        Some(known.unwrap_or_else(|| parent.to_owned()))
    }

    /// A site's message as it is shown, or `None` when it is ignored: the
    /// `TwitchEvent::Message` arm of [`Channel::apply_highlighted`].
    fn build_site_message(
        &mut self,
        site: &SiteMessage,
        h: &Highlighter<'_>,
        alerts: &mut Vec<HighlightAlert>,
    ) -> Option<Message> {
        let mut m = self.chat_message(site);
        if self.is_ignored(h.ignores, &m) {
            return None;
        }
        m = crate::process_ignores(h.ignores, &m);
        threads::strip_leading_reply_mention(h.replies, &mut m);
        if let Some(me) = h.login
            && m.sender_login.eq_ignore_ascii_case(me)
        {
            self.own_message_seen(&m, me);
            self.is_broadcaster = site.roles.iter().any(|r| r == "broadcaster");
            if self.is_broadcaster {
                // Slow mode isn't for the streamer.
                self.set_send_wait(0);
            }
        }
        let mut msg = self.build_chat(&m);
        let mut traits = MessageTraits::default();
        let mut only_a_line = false;
        if let Some(notice) = &site.notice {
            traits.subscription = !notice.quiet;
            let user = SiteUser {
                id: &site.user_id,
                login: &site.login,
                name: &site.name,
            };
            let words = line_words(&notice.text, &[(user, Some(msg.name_color))]);
            only_a_line = m.text.trim().is_empty();
            if only_a_line {
                msg.kind = MessageKind::System;
                msg.text = notice.text.trim().into();
                msg.words = words;
                msg.no_notification = notice.quiet;
            } else {
                msg.set_header(Some(Header {
                    kind: HeaderKind::Subscription,
                    words,
                    reward: None,
                }));
            }
        }
        if !only_a_line {
            let mut badges = site.badges.clone();
            badges.extend(self.external_badges(&msg));
            msg.set_external_badges(badges);
            let thread = self.reply_thread(&m, h);
            msg.reply = self.reply_context(&m, thread.as_deref(), h).map(Box::new);
            if let Some(t) = thread.as_deref().and_then(|t| self.threads.get(t)) {
                traits.subscribed_thread = t.subscribed();
            }
        }
        let mut own_alerts = Vec::new();
        h.apply(
            &mut msg,
            &m.text,
            traits,
            self.live.status.live,
            &mut own_alerts,
        );
        if let Some(notice) = &site.notice {
            accent(&mut msg, notice);
        }
        if !only_a_line {
            self.apply_similarity(&mut msg, h, &mut own_alerts);
        }
        alerts.append(&mut own_alerts);
        Some(msg)
    }

    /// Greys out everything `user_key` wrote. Returns them as a sender if
    /// there was anything new to grey out.
    fn disable_site_user(&mut self, user_key: &str) -> Option<Arc<Sender>> {
        let mut found = None;
        for msg in &mut self.messages {
            if msg.user_id() == Some(user_key) && !msg.moderation_action && !msg.disabled {
                found = Some(msg.sender.clone());
                Arc::make_mut(msg).disabled = true;
            }
        }
        // Old messages on disk are only known by login.
        if let Some(login) = found.as_ref().and_then(|s| s.login.as_deref()) {
            self.cold.disable_user(login);
        }
        found
    }

    /// `msg` with the names of the users in it colored and clickable.
    fn line_with_users(&self, mut msg: Message, users: &[SiteUser<'_>]) -> Message {
        let users: Vec<_> = users
            .iter()
            .map(|u| (*u, self.notice_user_color(u.login, None)))
            .collect();
        msg.words = line_words(&msg.text, &users);
        msg.channel = crate::intern::str(&self.name);
        msg
    }
}

/// What a site's user has as [`crate::Sender::user_id`].
fn user_key(platform: Platform, id: &str) -> Option<String> {
    (!id.is_empty()).then(|| platform.user_key(id))
}

/// One open chat of another site, with what of the state its new messages
/// need.
struct SiteChat<'a> {
    channel: &'a mut Channel,
    highlighter: Highlighter<'a>,
    alerts: &'a mut Vec<HighlightAlert>,
    mentions: &'a mut Channel,
}

impl ChatState {
    /// Who is signed in on a site other than Twitch: which messages there
    /// are ours. `None` after signing out.
    pub fn set_site_login(&mut self, platform: Platform, login: Option<&str>) {
        self.site_logins.retain(|(p, _)| *p != platform);
        if let Some(login) = login {
            self.site_logins.push((platform, login.to_lowercase()));
        }
    }

    /// The open chat with this key, if it is another site's.
    fn site_chat(&mut self, key: &str) -> Option<SiteChat<'_>> {
        let platform = Platform::of(key);
        if platform == Platform::Twitch {
            return None;
        }
        let me = self.site_logins.iter().find(|(p, _)| *p == platform);
        Some(SiteChat {
            channel: self.channels.iter_mut().find(|c| c.name == key)?,
            highlighter: Highlighter {
                controller: &self.highlights,
                ignores: &self.ignores,
                login: me.map(|(_, login)| login.as_str()),
                moderation: self.moderation,
                replies: self.replies,
                similarity: self.similarity,
                open_room_ids: &[],
            },
            alerts: &mut self.alerts,
            mentions: &mut self.mentions,
        })
    }

    /// Adds a new message. Returns whether it was shown: not when it is
    /// already there or ignored.
    pub fn add_site_message(&mut self, key: &str, message: &SiteMessage) -> bool {
        let Some(chat) = self.site_chat(key) else {
            return false;
        };
        let channel = chat.channel;
        if position(channel, &message.id).is_some() {
            return false;
        }
        let Some(msg) = channel.build_site_message(message, &chat.highlighter, chat.alerts) else {
            return false;
        };
        if msg.highlighted && msg.show_in_mentions {
            chat.mentions.push(msg.clone());
        }
        channel.push(msg);
        channel.chatters.add_recent_chatter(&message.name);
        true
    }

    /// Puts a message in place of the one with the same ID, such as one
    /// that was held for review and is now allowed. Returns `false`, and
    /// adds nothing, if there is none.
    pub fn replace_site_message(&mut self, key: &str, message: &SiteMessage) -> bool {
        let Some(chat) = self.site_chat(key) else {
            return false;
        };
        let channel = chat.channel;
        let Some(at) = position(channel, &message.id) else {
            return false;
        };
        let Some(msg) = channel.build_site_message(message, &chat.highlighter, chat.alerts) else {
            return false;
        };
        if msg.highlighted && msg.show_in_mentions {
            chat.mentions.push(msg.clone());
        }
        channel.replace_at(at, msg);
        true
    }

    /// Adds older messages, on joining a chat or after a reconnect, oldest
    /// first. The ones already there are skipped, the others go where
    /// their time puts them. They are highlighted, but make no sound and
    /// don't mark the tab.
    pub fn add_site_history(&mut self, key: &str, messages: &[SiteMessage]) {
        let Some(chat) = self.site_chat(key) else {
            return;
        };
        let channel = chat.channel;
        // Built in a channel of its own, so that replies find what they
        // answer (as in `build_recent_messages_highlighted`).
        let mut scratch = Channel {
            is_mod: channel.is_mod,
            is_broadcaster: channel.is_broadcaster,
            emotes: channel.emotes.clone(),
            global_emotes: channel.global_emotes.clone(),
            badges: channel.badges.clone(),
            personal_emotes: channel.personal_emotes.clone(),
            find_all_usernames: channel.find_all_usernames,
            channel_links: channel.channel_links,
            markdown: channel.markdown,
            user_colors: std::mem::take(&mut channel.user_colors),
            ..Channel::with_limit(key, usize::MAX)
        };
        for message in messages {
            if position(&scratch, &message.id).is_some() {
                continue;
            }
            if let Some(msg) =
                scratch.build_site_message(message, &chat.highlighter, &mut Vec::new())
            {
                scratch.push(msg);
                channel.chatters.add_recent_chatter(&message.name);
            }
        }
        channel.user_colors = scratch.user_colors;
        // Our own messages say whether we are a moderator, unless a newer
        // one did already.
        if scratch.own_messages > 0 && channel.own_messages == 0 {
            channel.is_mod = scratch.is_mod;
            channel.is_vip = scratch.is_vip;
            channel.is_broadcaster = scratch.is_broadcaster;
        }
        let known: HashSet<MessageId> = channel
            .messages
            .iter()
            .filter_map(|m| m.id.clone())
            .collect();
        let history: Vec<Message> = scratch
            .messages
            .into_iter()
            .filter(|m| m.id.as_ref().is_none_or(|id| !known.contains(id)))
            .map(|m| {
                let mut m = Arc::unwrap_or_clone(m);
                m.history = true;
                m
            })
            .collect();
        // The app's own lines (`connected`) have no ID and don't count.
        let first = channel
            .messages
            .iter()
            .find(|m| m.id.is_some())
            .map(|m| m.time);
        let (before, between): (Vec<_>, Vec<_>) = history
            .iter()
            .cloned()
            .partition(|m| first.is_none_or(|first| m.time < first));
        if !before.is_empty() {
            channel.add_messages_at_start(before);
        }
        channel.fill_in_missing_messages(between);
        self.add_history_mentions(&history);
    }

    /// Adds a line of the app's own (`connected`) or about the chat
    /// (`Slow mode (5s) has been enabled.`). `users` are the ones it names.
    pub fn add_site_line(&mut self, key: &str, text: &str, users: &[SiteUser<'_>]) {
        if let Some(SiteChat { channel, .. }) = self.site_chat(key) {
            let msg = channel.line_with_users(Message::system(text), users);
            channel.push(msg);
        }
    }

    /// Adds a line about a subscription, gift or the like that comes
    /// without a message, highlighted like Twitch's.
    pub fn add_site_notice(&mut self, key: &str, notice: &SiteNotice, users: &[SiteUser<'_>]) {
        let Some(chat) = self.site_chat(key) else {
            return;
        };
        let channel = chat.channel;
        let mut msg = channel.line_with_users(Message::system(&notice.text), users);
        if notice.quiet {
            channel.push(msg);
            return;
        }
        msg.no_notification = false;
        let traits = MessageTraits {
            subscription: true,
            ..MessageTraits::default()
        };
        let live = channel.live.status.live;
        // Like `makeSubgiftMessage`, highlights see no text.
        (chat.highlighter).apply(&mut msg, "", traits, live, chat.alerts);
        accent(&mut msg, notice);
        channel.push(msg);
    }

    /// A moderator deleted a message. Returns whether it was there.
    pub fn delete_site_message(&mut self, key: &str, id: &str) -> bool {
        self.site_chat(key).is_some_and(|chat| {
            chat.channel
                .delete_message(id, &chat.highlighter.moderation)
        })
    }

    /// The site took away everything a user wrote, without saying whether
    /// they were timed out or banned. Returns whether there was anything
    /// to take away.
    pub fn delete_site_author(&mut self, key: &str, user_id: &str) -> bool {
        let user = Platform::of(key).user_key(user_id);
        let Some(chat) = self.site_chat(key) else {
            return false;
        };
        let channel = chat.channel;
        let Some(sender) = channel.disable_site_user(&user) else {
            return false;
        };
        let name = &*sender.display_name;
        let named = SiteUser {
            id: user_id,
            login: sender.login.as_deref().unwrap_or_default(),
            name,
        };
        let text = format!("All messages from {name} were removed.");
        let mut msg = moderation_message(&text, Local::now());
        msg.timeout = true;
        msg.set_timeout_user(Some(&user));
        let msg = channel.line_with_users(msg, &[named]);
        channel.add_or_replace_timeout(msg, chat.highlighter.moderation.stack_style);
        true
    }

    /// `by` timed `user` out for `secs`, or banned them for good (`None`).
    /// Greys out what they wrote and says so. `by` may be unknown (no
    /// name).
    pub fn add_site_timeout(
        &mut self,
        key: &str,
        by: SiteUser<'_>,
        user: SiteUser<'_>,
        secs: Option<u64>,
    ) {
        let Some(chat) = self.site_chat(key) else {
            return;
        };
        let channel = chat.channel;
        if is_me(&chat.highlighter, user) {
            match secs {
                Some(secs) => channel.timed_out(secs),
                None => channel.chat_block = Some(ChatBlock::Banned),
            }
        }
        let name = user.name;
        let text = match (by.name, secs.map(format_duration)) {
            ("", Some(time)) => format!("{name} has been timed out for {time}."),
            ("", None) => format!("{name} has been permanently banned."),
            (by, Some(time)) => format!("{by} timed out {name} for {time}."),
            (by, None) => format!("{by} permanently banned {name}."),
        };
        let user_key = channel.platform().user_key(user.id);
        channel.disable_site_user(&user_key);
        let mut msg = moderation_message(&text, Local::now());
        msg.timeout = true;
        msg.set_timeout_user(Some(&user_key));
        let msg = channel.line_with_users(msg, &[by, user]);
        channel.add_or_replace_timeout(msg, chat.highlighter.moderation.stack_style);
    }

    /// `by` ended `user`'s ban or timeout. `by` may be unknown (no name).
    pub fn add_site_untimeout(
        &mut self,
        key: &str,
        by: SiteUser<'_>,
        user: SiteUser<'_>,
        was_ban: bool,
    ) {
        let Some(chat) = self.site_chat(key) else {
            return;
        };
        let channel = chat.channel;
        if is_me(&chat.highlighter, user) {
            channel.set_send_wait(0);
            channel.chat_block = None;
        }
        let (name, what) = (user.name, if was_ban { "unbanned" } else { "untimed out" });
        let text = match by.name {
            "" if was_ban => format!("{name} is no longer banned."),
            "" => format!("{name} is no longer timed out."),
            by => format!("{by} {what} {name}."),
        };
        let mut msg = moderation_message(&text, Local::now());
        msg.untimeout = true;
        msg.set_timeout_user(Some(&channel.platform().user_key(user.id)));
        let msg = channel.line_with_users(msg, &[by, user]);
        channel.push(msg);
    }

    /// A moderator cleared the chat.
    pub fn clear_site_chat(&mut self, key: &str) {
        if let Some(chat) = self.site_chat(key) {
            chat.channel.disable_all_messages();
            chat.channel.add_or_replace_clear_chat(
                clear_chat_message(1, Local::now()),
                chat.highlighter.moderation.stack_style,
            );
        }
    }
}

fn is_me(h: &Highlighter<'_>, user: SiteUser<'_>) -> bool {
    h.login
        .is_some_and(|me| user.login.eq_ignore_ascii_case(me))
}

fn position(channel: &Channel, id: &str) -> Option<usize> {
    if id.is_empty() {
        return None;
    }
    channel.messages.iter().rposition(|m| m.has_id(id))
}

/// The notice's color, where subscriptions are highlighted at all.
fn accent(msg: &mut Message, notice: &SiteNotice) {
    if let Some([r, g, b]) = notice.accent
        && msg.highlighted
        && !notice.quiet
    {
        let a = ACCENT_ALPHA;
        msg.set_highlight_color(Some(Rgba { r, g, b, a }));
    }
}

/// `text` as words, with the names of `users` in it colored and
/// clickable. Unlike in `usernotice::words_with_users`, a name can have
/// spaces and punctuation after it.
fn line_words(text: &str, users: &[(SiteUser<'_>, Option<Rgb>)]) -> Vec<Word> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let named = users.iter().find_map(|(user, color)| {
            let after = rest
                .strip_prefix(user.name)
                .filter(|_| !user.name.is_empty())?;
            let ends = !after.starts_with(|c: char| c.is_alphanumeric() || c == '_');
            ends.then_some((user, *color, after))
        });
        if let Some((user, color, after)) = named {
            out.push(Word::Mention(Box::new(Mention {
                text: user.name.to_owned(),
                login: user.login.to_owned(),
                color,
                text_fallback: false,
                trailing_space: after.starts_with(' ') || after.is_empty(),
            })));
            // What touches the name is a word of its own.
            let end = after.find(' ').unwrap_or(after.len());
            if end > 0 {
                out.push(Word::text(&after[..end]));
            }
            rest = after[end..].trim_start();
        } else {
            let end = rest.find(' ').unwrap_or(rest.len());
            out.push(words::text_or_link(&rest[..end]));
            rest = rest[end..].trim_start();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use chatterino_providers::badges::{BadgeSource, SiteBadge};
    use chrono::{TimeZone, Utc};

    use super::*;
    use crate::ignores::{IgnorePhrase, IgnoreSettings};
    use crate::tab_highlight::{HighlightState, request_for};

    const KEY: &str = "kick:streamer";

    fn message(id: &str, name: &str, text: &str) -> SiteMessage {
        SiteMessage {
            id: id.to_owned(),
            user_id: name.len().to_string(),
            login: name.to_lowercase(),
            name: name.to_owned(),
            text: text.to_owned(),
            ..SiteMessage::default()
        }
    }

    fn at(secs: i64, mut m: SiteMessage) -> SiteMessage {
        m.sent_at_ms = Some(1_760_000_000_000 + secs * 1000);
        m
    }

    fn user(name: &str) -> SiteUser<'_> {
        // The ID is what `message` gives someone with this name.
        let id = ["", "1", "2", "3", "4", "5", "6", "7"][name.len()];
        let login = match name {
            "Alice" => "alice",
            "Bob" => "bob",
            other => other,
        };
        SiteUser { id, login, name }
    }

    /// A Kick chat, with "me" signed in on Twitch only.
    fn state() -> ChatState {
        let mut state = ChatState::default();
        state.set_login(Some("me"));
        state.open(KEY);
        state.open("streamer");
        state
    }

    fn kick(state: &ChatState) -> &Channel {
        state.channel(KEY).unwrap()
    }

    fn texts(c: &Channel) -> Vec<&str> {
        c.messages.iter().map(|m| &*m.text).collect()
    }

    /// The words of a line as they read, and the names that are linked.
    fn shown(words: &[Word]) -> (String, Vec<String>) {
        let (mut text, mut names) = (String::new(), Vec::new());
        for word in words {
            match word {
                Word::Mention(m) => {
                    text += &m.text;
                    names.push(m.login.clone());
                    if m.trailing_space {
                        text.push(' ');
                    }
                }
                other => {
                    text += other.plain("").unwrap_or_default();
                    text.push(' ');
                }
            }
        }
        (text.trim_end().to_owned(), names)
    }

    #[test]
    fn messages_go_to_their_chat_once() {
        let mut state = state();
        assert!(state.add_site_message(KEY, &message("1", "Bob", "hi there")));
        assert!(!state.add_site_message(KEY, &message("1", "Bob", "hi there")));
        assert!(!state.add_site_message("kick:other", &message("2", "Bob", "x")));
        assert!(!state.add_site_message("streamer", &message("3", "Bob", "x")));
        assert_eq!(texts(kick(&state)), ["hi there"]);
        assert!(state.channel("streamer").unwrap().messages.is_empty());

        let m = &kick(&state).messages[0];
        assert_eq!(&*m.channel, KEY);
        assert_eq!(m.platform(), Platform::Kick);
        assert_eq!(m.user_id(), Some("kick:3"));
        assert_eq!((m.sender_login(), m.display_name()), (Some("bob"), "Bob"));
        assert!(kick(&state).chatters.contains("bob"));
    }

    #[test]
    fn emotes_are_drawn_from_their_address() {
        let mut state = state();
        let url = "https://files.kick.com/emotes/37226/fullsize";
        let mut m = message("1", "Bob", "ü KEKW, KEKW x");
        m.emotes = [3..7, 9..13]
            .map(|range| SiteEmote {
                range,
                url: url.to_owned(),
            })
            .to_vec();
        // Out of order, past the end, inside a character, and not https.
        for range in [0..2, 14..99, 1..3] {
            let url = url.to_owned();
            m.emotes.push(SiteEmote { range, url });
        }
        m.emotes.push(SiteEmote {
            range: 14..15,
            url: "http://files.kick.com/x".to_owned(),
        });
        state.add_site_message(KEY, &m);
        let words = &kick(&state).messages[0].words;
        let emotes: Vec<_> = words
            .iter()
            .filter_map(|w| match w {
                Word::Emote {
                    emote,
                    trailing_space,
                    ..
                } => Some((emote, *trailing_space)),
                _ => None,
            })
            .collect();
        assert_eq!(emotes.len(), 2, "{words:?}");
        let (emote, space) = emotes[0];
        assert_eq!((&*emote.name, space), ("KEKW", false));
        assert_eq!(emote.provider, Provider::Kick);
        assert_eq!(emote.images.images[0].as_ref().unwrap().url, url);
        assert_eq!(emote.tooltip, "KEKW\nKick Emote");
        assert!(Arc::ptr_eq(emote, emotes[1].0));

        let youtube = super::emote("https://yt3.ggpht.com/abc=w48-h48", ":wave:");
        assert_eq!(youtube.provider, Provider::YouTube);
    }

    #[test]
    fn roles_count_as_badges_and_the_site_draws_them() {
        let mut state = state();
        let badge = Arc::new(ExternalBadge {
            source: BadgeSource::Site(SiteBadge::ChannelAuthority),
            name: "kick:moderator".into(),
            id: "moderator".into(),
            images: ImageSet::fitted("https://x/mod.png".into(), 18.0),
            static_images: None,
            tooltip: "Moderator".into(),
            background: None,
        });
        let mut m = message("1", "Bob", "hi");
        m.roles = vec!["moderator".into()];
        m.badges = vec![badge.clone()];
        state.add_site_message(KEY, &m);
        let m = &kick(&state).messages[0];
        assert_eq!(m.badges[0].name, "moderator");
        assert!(m.twitch_badges().is_empty());
        assert_eq!(*m.rare.external_badges, [badge]);
    }

    #[test]
    fn highlights_sound_and_go_to_mentions() {
        let mut state = state();
        state.add_site_message(KEY, &message("1", "Bob", "hey me"));
        let m = &kick(&state).messages[0];
        assert!(m.highlighted && m.show_in_mentions);
        assert_eq!(state.alerts.len(), 1);
        assert_eq!(state.alerts[0].channel, KEY);
        assert_eq!(texts(&state.mentions), ["hey me"]);
        assert_eq!(&*state.mentions.messages[0].channel, KEY);
    }

    #[test]
    fn ignores_apply() {
        let mut state = state();
        let mut ignores = IgnoreSettings::default();
        ignores.phrases.push(IgnorePhrase {
            pattern: "spoiler".into(),
            is_block: true,
            ..IgnorePhrase::default()
        });
        // Twitch's user 3 is someone else than Kick's.
        ignores.blocked_user_ids.insert("3".into());
        state.set_ignores(ignores);
        assert!(!state.add_site_message(KEY, &message("1", "Bob", "a spoiler")));
        assert!(state.add_site_message(KEY, &message("2", "Bob", "hi")));
    }

    #[test]
    fn our_own_messages_say_who_we_are_there() {
        let mut state = state();
        let mut m = message("1", "Mod-Me", "hi Mod-Me");
        m.roles = vec!["moderator".into()];
        state.add_site_message(KEY, &m);
        assert!(!kick(&state).is_mod, "not signed in there");

        state.set_site_login(Platform::Kick, Some("Mod-Me"));
        m.id = "2".into();
        state.add_site_message(KEY, &m);
        assert!(kick(&state).is_mod && !kick(&state).is_broadcaster);
        assert_eq!(kick(&state).own_messages, 1);

        m.id = "3".into();
        m.roles = vec!["broadcaster".into()];
        state.add_site_message(KEY, &m);
        assert!(kick(&state).is_broadcaster && !kick(&state).is_mod);

        state.set_site_login(Platform::Kick, None);
        m.id = "4".into();
        state.add_site_message(KEY, &m);
        assert_eq!(kick(&state).own_messages, 2);
    }

    #[test]
    fn replies_find_their_thread() {
        let mut state = state();
        state.add_site_message(KEY, &message("1", "Bob", "first"));
        let reply = |id: &str, parent: &str, name: &str, text: &str| {
            let mut m = message(id, "Alice", text);
            m.reply = Some(SiteReply {
                message_id: parent.to_owned(),
                login: name.to_lowercase(),
                name: name.to_owned(),
                text: "as the site has it".into(),
                ..SiteReply::default()
            });
            m
        };
        state.add_site_message(KEY, &reply("2", "1", "Bob", "@Bob second"));
        state.add_site_message(KEY, &reply("3", "2", "Alice", "third"));
        state.add_site_message(KEY, &reply("4", "gone", "Carl", "late"));
        let messages = &kick(&state).messages;
        let reply_of = |i: usize| messages[i].reply.as_ref().unwrap();
        assert_eq!(&*messages[1].text, "second", "the mention is left out");
        assert_eq!(reply_of(1).thread.as_deref(), Some("1"));
        assert_eq!(reply_of(1).text, "first");
        assert_eq!(reply_of(2).thread.as_deref(), Some("1"));
        assert_eq!(reply_of(2).text, "second");
        assert_eq!(reply_of(3).thread, None);
        assert_eq!(reply_of(3).text, "as the site has it");
        assert_eq!(kick(&state).thread_replies("1").count(), 2);
    }

    #[test]
    fn notices_look_like_subscriptions() {
        let mut state = state();
        let mut m = message("1", "Big Bob", "love it");
        m.notice = Some(SiteNotice {
            text: "Big Bob, a member, subscribed for 3 months.".into(),
            accent: Some([1, 2, 3]),
            quiet: false,
        });
        state.add_site_message(KEY, &m);
        let m = &kick(&state).messages[0];
        assert!(m.traits.subscription && m.highlighted && !m.show_in_mentions);
        let header = m.rare.header.as_ref().unwrap();
        assert_eq!(header.kind, HeaderKind::Subscription);
        assert_eq!(
            shown(&header.words),
            (
                "Big Bob, a member, subscribed for 3 months.".to_owned(),
                vec!["big bob".to_owned()]
            )
        );
        let color = m.rare.highlight_color.unwrap();
        assert_eq!([color.r, color.g, color.b], [1, 2, 3]);

        let gift = SiteNotice {
            text: "Bob gifted a subscription to Alice!".into(),
            ..SiteNotice::default()
        };
        state.add_site_notice(KEY, &gift, &[user("Bob"), user("Alice")]);
        let m = &kick(&state).messages[1];
        assert_eq!(m.kind, MessageKind::System);
        assert!(m.highlighted && !m.no_notification);
        assert_eq!(shown(&m.words).0, gift.text);
        assert_eq!(shown(&m.words).1, ["bob", "alice"]);
        assert!(state.mentions.messages.is_empty());
        assert!(state.alerts.is_empty());
    }

    #[test]
    fn notices_without_a_message_are_one_line() {
        let mut state = state();
        let mut sticker = message("1", "Bob", "");
        sticker.notice = Some(SiteNotice {
            text: "Bob sent a sticker for $5.".into(),
            accent: Some([1, 2, 3]),
            quiet: false,
        });
        state.add_site_message(KEY, &at(10, sticker.clone()));
        assert!(!state.add_site_message(KEY, &sticker), "already there");
        let m = &kick(&state).messages[0];
        assert_eq!(m.kind, MessageKind::System);
        assert_eq!(&*m.text, "Bob sent a sticker for $5.");
        assert_eq!(shown(&m.words).1, ["bob"]);
        assert!(m.rare.header.is_none() && m.highlighted && m.traits.subscription);
        assert_eq!(m.time, Utc.timestamp_opt(1_760_000_010, 0).unwrap());
        // Another one isn't taken for spam, and older chat goes before it.
        sticker.id = "2".into();
        state.add_site_message(KEY, &at(11, sticker));
        assert!(!kick(&state).messages[1].similar);
        state.add_site_history(KEY, &[at(5, message("0", "Alice", "first"))]);
        assert_eq!(texts(kick(&state))[0], "first");
        assert!(state.delete_site_message(KEY, "1"));
        assert!(kick(&state).messages[1].disabled);
        assert!(state.delete_site_author(KEY, "3"));
        assert!(kick(&state).messages[2].disabled);
    }

    #[test]
    fn quiet_notices_are_not_highlighted() {
        let mut state = state();
        let mut m = message("1", "Bob", "hi");
        let notice = SiteNotice {
            text: "Bob was gifted a membership by Alice.".into(),
            accent: Some([1, 2, 3]),
            quiet: true,
        };
        m.notice = Some(notice.clone());
        state.add_site_message(KEY, &m);
        (m.id, m.text) = ("2".into(), String::new());
        state.add_site_message(KEY, &m);
        state.add_site_notice(KEY, &notice, &[user("Bob"), user("Alice")]);
        let messages = &kick(&state).messages;
        assert!(
            messages
                .iter()
                .all(|m| !m.highlighted && !m.traits.subscription)
        );
        assert!(messages[0].rare.header.is_some());
        assert!(messages[1].no_notification && messages[2].no_notification);
    }

    #[test]
    fn deleting_and_replacing_messages() {
        let mut state = state();
        for (id, text) in [("1", "one"), ("2", "held for review"), ("3", "three")] {
            state.add_site_message(KEY, &message(id, "Bob", text));
        }
        assert!(state.replace_site_message(KEY, &message("2", "Bob", "two")));
        assert!(!state.replace_site_message(KEY, &message("9", "Bob", "nine")));
        assert_eq!(texts(kick(&state)), ["one", "two", "three"]);

        assert!(state.delete_site_message(KEY, "2"));
        assert!(!state.delete_site_message(KEY, "9"));
        let messages = &kick(&state).messages;
        assert!(messages[1].disabled && messages[1].deleted);
        assert!(!messages[0].disabled);
        state.moderation.show_deletions = true;
        state.delete_site_message(KEY, "3");
        assert_eq!(
            texts(kick(&state)).last(),
            Some(&"A message from Bob was deleted: three")
        );
    }

    #[test]
    fn removing_all_of_a_users_messages() {
        let mut state = state();
        state.add_site_message(KEY, &message("1", "Bob", "one"));
        state.add_site_message(KEY, &message("2", "Alice", "two"));
        state.add_site_message(KEY, &message("3", "Bob", "three"));
        assert!(state.delete_site_author(KEY, "3"));
        assert!(!state.delete_site_author(KEY, "3"), "already gone");
        assert!(!state.delete_site_author(KEY, "99"));
        let messages = &kick(&state).messages;
        let disabled: Vec<_> = messages.iter().map(|m| m.disabled).collect();
        assert_eq!(disabled, [true, false, true, false]);
        assert_eq!(&*messages[3].text, "All messages from Bob were removed.");
        assert!(messages[3].moderation_action);
    }

    #[test]
    fn timeouts_and_bans() {
        let mut state = state();
        state.set_site_login(Platform::Kick, Some("bob"));
        state.add_site_message(KEY, &message("1", "Bob", "one"));
        state.add_site_message(KEY, &message("2", "Alice", "two"));
        // On Twitch, bob is someone else.
        state
            .channel_mut("streamer")
            .unwrap()
            .push(Message::system("x"));
        state.add_site_timeout(KEY, user("Alice"), user("Bob"), Some(600));
        let c = kick(&state);
        assert!(c.messages[0].disabled && !c.messages[1].disabled);
        let line = &c.messages[2];
        assert_eq!(&*line.text, "Alice timed out Bob for 10m.");
        assert_eq!(shown(&line.words).0, &*line.text);
        assert_eq!(shown(&line.words).1, ["alice", "bob"]);
        assert!(line.timeout && line.moderation_action);
        assert!(matches!(c.chat_block, Some(ChatBlock::TimedOut { .. })));

        state.add_site_untimeout(KEY, user("Alice"), user("Bob"), false);
        assert!(kick(&state).chat_block.is_none());
        state.add_site_timeout(KEY, SiteUser::default(), user("Bob"), None);
        state.add_site_untimeout(KEY, SiteUser::default(), user("Bob"), true);
        state.add_site_timeout(KEY, user("Bob"), user("Alice"), None);
        assert_eq!(
            texts(kick(&state))[3..],
            [
                "Alice untimed out Bob.",
                "Bob has been permanently banned.",
                "Bob is no longer banned.",
                "Bob permanently banned Alice.",
            ]
        );
        assert!(kick(&state).chat_block.is_none());

        state.clear_site_chat(KEY);
        assert!(kick(&state).messages[1].disabled);
    }

    #[test]
    fn history_goes_where_its_time_says() {
        let mut state = state();
        state.add_site_line(KEY, "connected", &[]);
        state.add_site_message(KEY, &at(30, message("3", "Bob", "three")));
        let mut own = at(20, message("2", "Alice", "two, me"));
        own.roles = vec!["moderator".into()];
        state.set_site_login(Platform::Kick, Some("alice"));
        let history = [
            at(10, message("1", "Bob", "one, me")),
            own,
            at(30, message("3", "Bob", "three")),
        ];
        state.add_site_history(KEY, &history);
        let c = kick(&state);
        assert_eq!(texts(c), ["one, me", "two, me", "connected", "three"]);
        assert!(c.is_mod);
        assert!(c.messages[0].highlighted && c.messages[0].history);
        assert!(!c.messages[3].history);
        assert_eq!(request_for(&c.messages[0], KEY, true), None);
        assert!(state.alerts.is_empty(), "history is silent");
        assert_eq!(state.mentions.messages.len(), 1, "our own isn't one");

        // After a reconnect: what was missed goes in between.
        state.add_site_message(KEY, &at(60, message("6", "Bob", "six")));
        let missed = [
            at(30, message("3", "Bob", "three")),
            at(40, message("4", "Bob", "four")),
            at(60, message("6", "Bob", "six")),
        ];
        state.add_site_history(KEY, &missed);
        assert_eq!(
            texts(kick(&state)),
            ["one, me", "two, me", "connected", "three", "four", "six"]
        );
        state.add_site_history(KEY, &missed);
        assert_eq!(kick(&state).messages.len(), 6);
        assert_eq!(
            request_for(&kick(&state).messages[5], KEY, true),
            Some(HighlightState::NewMessage)
        );
        let time = Utc.timestamp_opt(1_760_000_040, 0).unwrap();
        assert_eq!(kick(&state).messages[4].time, time);
    }
}
