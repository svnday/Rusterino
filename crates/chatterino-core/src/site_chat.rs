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
use chatterino_twitch::{Badge, ChatMessage, Color, EmoteRange, RoomState};
use chrono::{Local, TimeZone, Utc};

use crate::highlights::{HighlightController, MessageTraits, Rgba};
use crate::moderation::{clear_chat_message, moderation_message, shortened};
use crate::platform::Platform;
use crate::{
    Channel, ChatBlock, ChatState, ExternalBadge, Header, HeaderKind, HighlightAlert, Highlighter,
    Mention, Message, MessageId, MessageKind, Rgb, Word, format_duration, threads, words,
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
    /// The background, instead of the one set for subscriptions: not used
    /// when those aren't highlighted, or something else is highlighted
    /// first.
    pub accent: Option<Rgb>,
    /// Only a line: it doesn't count as a subscription, so it isn't
    /// highlighted as one.
    pub quiet: bool,
    /// A redeemed reward or the like: highlighted as those are on Twitch,
    /// not as a subscription.
    pub reward: bool,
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

/// The emote whose image is at `url`.
pub fn emote(url: &str, name: &str) -> Emote {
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

impl SiteNotice {
    /// What the highlight checks see: whether it is a subscription, and
    /// its color.
    fn highlight(&self) -> (MessageTraits, Option<Rgba>) {
        let traits = MessageTraits {
            subscription: !self.quiet && !self.reward,
            redeemed: !self.quiet && self.reward,
            ..MessageTraits::default()
        };
        let a = ACCENT_ALPHA;
        (traits, self.accent.map(|[r, g, b]| Rgba { r, g, b, a }))
    }
}

/// Who is signed in on a site other than Twitch.
#[derive(Debug)]
pub(crate) struct SiteLogin {
    platform: Platform,
    /// In lower case.
    login: String,
    /// The highlight checks for that site's chats. "Your username" is this
    /// name there, or the one on Twitch.
    highlights: HighlightController,
}

/// Where a message goes in its chat, and why.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// At the end: it was just sent.
    New,
    /// Before the message at this index: it was sent earlier.
    History(usize),
    /// Instead of the message at this index.
    Replace(usize),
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
        // Threads outlive their first message in the chat.
        if self.threads.contains_key(parent) {
            return Some(parent.to_owned());
        }
        let message = self.find_message(parent)?;
        let known = message.reply.as_ref().and_then(|r| r.thread.clone());
        Some(known.unwrap_or_else(|| parent.to_owned()))
    }

    /// A site's message as it is shown, or `None` when it is ignored: the
    /// `TwitchEvent::Message` arm of [`Channel::apply_highlighted`].
    fn build_site_message(
        &mut self,
        site: &SiteMessage,
        place: Place,
        h: &Highlighter<'_>,
        alerts: &mut Vec<HighlightAlert>,
    ) -> Option<Message> {
        let mut m = self.chat_message(site);
        if self.is_ignored(h.ignores, &m) {
            return None;
        }
        m = crate::process_ignores(h.ignores, &m);
        threads::strip_leading_reply_mention(h.replies, &mut m);
        // Kick's notices don't say who someone is in the chat.
        let says_who = site.notice.is_none() || !site.roles.is_empty();
        if let Some(me) = h.login
            && says_who
            && m.sender_login.eq_ignore_ascii_case(me)
        {
            let broadcaster = site.roles.iter().any(|r| r == "broadcaster");
            match place {
                Place::New => {
                    self.own_message_seen(&m, me);
                    self.is_broadcaster = broadcaster;
                    if broadcaster {
                        // Slow mode isn't for the streamer.
                        self.set_send_wait(0);
                    }
                }
                // An old message says who we are until there is a new one,
                // unless the site itself said so.
                Place::History(_) if self.own_messages == 0 && !self.standing_told => {
                    self.see_own_badges(&m);
                    self.is_broadcaster = broadcaster;
                }
                Place::History(_) | Place::Replace(_) => {}
            }
        }
        let mut msg = self.build_chat(&m);
        let (mut traits, mut color) = (MessageTraits::default(), None);
        let mut only_a_line = false;
        if let Some(notice) = &site.notice {
            (traits, color) = notice.highlight();
            let user = SiteUser {
                id: &site.user_id,
                login: &site.login,
                name: &site.name,
            };
            let words = line_words(
                &notice.text,
                &[(user, Some(msg.name_color))],
                self.platform(),
            );
            only_a_line = m.text.trim().is_empty();
            if only_a_line {
                msg.kind = MessageKind::System;
                msg.text = notice.text.trim().into();
                msg.words = words;
                msg.no_notification = notice.quiet;
            } else {
                let kind = if notice.reward {
                    HeaderKind::ChannelPointReward
                } else {
                    HeaderKind::Subscription
                };
                msg.set_header(Some(Header {
                    kind,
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
        h.apply_colored(
            &mut msg,
            &m.text,
            (traits, color),
            self.live.status.live,
            &mut own_alerts,
        );
        if !only_a_line {
            let at = match place {
                Place::New => self.messages.len(),
                Place::History(at) | Place::Replace(at) => at,
            };
            self.apply_similarity_at(at, &mut msg, h, &mut own_alerts);
        }
        alerts.append(&mut own_alerts);
        Some(msg)
    }

    /// `msg` with the names of the users in it colored and clickable.
    fn line_with_users(&self, mut msg: Message, users: &[SiteUser<'_>]) -> Message {
        let users: Vec<_> = users
            .iter()
            .map(|u| (*u, self.notice_user_color(u.login, None)))
            .collect();
        msg.words = line_words(&msg.text, &users, self.platform());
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
    /// are ours, and which ones name us. `None` after signing out.
    pub fn set_site_login(&mut self, platform: Platform, login: Option<&str>) {
        self.site_logins.retain(|l| l.platform != platform);
        // What is known about our standing was about someone else.
        for channel in &mut self.channels {
            if channel.platform() == platform {
                channel.forget_standing();
            }
        }
        if let Some(login) = login {
            self.site_logins.push(SiteLogin {
                platform,
                login: login.to_lowercase(),
                highlights: HighlightController::default(),
            });
            self.rebuild_site_highlights();
        }
    }

    /// Who is signed in on a site other than Twitch, in lower case.
    pub fn site_login(&self, platform: Platform) -> Option<&str> {
        let site = self.site_logins.iter().find(|l| l.platform == platform);
        site.map(|l| l.login.as_str())
    }

    pub(crate) fn rebuild_site_highlights(&mut self) {
        for site in &mut self.site_logins {
            // YouTube's names start with an "@", and not everyone types it.
            let mut names = vec![site.login.trim_start_matches('@')];
            names.extend(self.login.as_deref());
            site.highlights = HighlightController::for_names(&self.highlight_settings, &names);
        }
    }

    /// The open chat with this key, if it is another site's.
    fn site_chat(&mut self, key: &str) -> Option<SiteChat<'_>> {
        let platform = Platform::of(key);
        if platform == Platform::Twitch {
            return None;
        }
        let me = self.site_logins.iter().find(|l| l.platform == platform);
        Some(SiteChat {
            channel: self.channels.iter_mut().find(|c| c.name == key)?,
            highlighter: Highlighter {
                controller: me.map_or(&self.highlights, |me| &me.highlights),
                ignores: &self.ignores,
                login: me.map(|me| me.login.as_str()),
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
        let h = &chat.highlighter;
        let Some(msg) = channel.build_site_message(message, Place::New, h, chat.alerts) else {
            return false;
        };
        if msg.highlighted && msg.show_in_mentions {
            chat.mentions.push(msg.clone());
        }
        channel.names.see(&msg);
        channel.push(msg);
        channel.chatters.add_recent_chatter(&message.name);
        true
    }

    /// Puts `message` in place of the one with the ID `id`, such as one
    /// that was held for review and is now allowed. Its own ID can be
    /// another one. Returns `false`, and adds nothing, if there is none.
    pub fn replace_site_message(&mut self, key: &str, id: &str, message: &SiteMessage) -> bool {
        let Some(chat) = self.site_chat(key) else {
            return false;
        };
        let channel = chat.channel;
        let Some(at) = position(channel, id) else {
            return false;
        };
        if position(channel, &message.id).is_some_and(|other| other != at) {
            // It is there already: only the old one has to go.
            if let Some(old) = channel.messages.remove(at) {
                channel.message_removed(old.seq, None);
            }
            channel.structure_changed();
            return true;
        }
        let mut alerts = Vec::new();
        let place = Place::Replace(at);
        let Some(msg) = channel.build_site_message(message, place, &chat.highlighter, &mut alerts)
        else {
            return false;
        };
        let old = &channel.messages[at];
        // Its highlight is news only if the old one had none.
        if !old.highlighted {
            chat.alerts.append(&mut alerts);
        }
        let mention = chat.mentions.messages.iter();
        let mention = mention
            .rev()
            .position(|m| m.has_id(id) && *m.channel == *key);
        if let Some(back) = mention {
            let at = chat.mentions.messages.len() - 1 - back;
            chat.mentions.replace_at(at, msg.clone());
        } else if msg.highlighted
            && msg.show_in_mentions
            && !(old.highlighted && old.show_in_mentions)
        {
            chat.mentions.push(msg.clone());
        }
        channel.names.see(&msg);
        channel.replace_at(at, msg);
        true
    }

    /// Adds older messages, on joining a chat or after a reconnect, oldest
    /// first. The ones already there are skipped, and say where the others
    /// go; without any, the times do. They are highlighted, but make no
    /// sound and don't mark the tab.
    pub fn add_site_history(&mut self, key: &str, messages: &[SiteMessage]) {
        let Some(chat) = self.site_chat(key) else {
            return;
        };
        let channel = chat.channel;
        let known: HashSet<MessageId> = channel
            .messages
            .iter()
            .filter_map(|m| m.id.clone())
            .collect();
        let is_known = |m: &&SiteMessage| known.contains(&MessageId::new(&m.id));
        // Lower than every number in the chat, for what goes before it.
        let mut early: Vec<u64> = messages.iter().map(|_| crate::prev_seq()).collect();
        // How many of these messages the chat starts with.
        let mut start = 0;
        // Behind the last of these messages that is in the chat.
        let mut after = 0;
        let mut mentions = Vec::new();
        for (i, message) in messages.iter().enumerate() {
            if let Some(at) = position(channel, &message.id) {
                after = after.max(at + 1);
                continue;
            }
            let next = messages[i + 1..].iter().find(is_known);
            let before = next
                .and_then(|m| position(channel, &m.id))
                .unwrap_or(channel.messages.len())
                .max(after);
            // What the chat has in between isn't in this history, so it
            // came later or was deleted since.
            let time = message
                .sent_at_ms
                .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
                .unwrap_or_else(Utc::now);
            let mut at = (after..before)
                .find(|&i| {
                    let m = &channel.messages[i];
                    m.id.is_some() && m.time >= time
                })
                .unwrap_or(before);
            // The app's own lines (`connected`) have no ID, and older chat
            // goes before them.
            let mut lines = channel.messages.range(start..at);
            let first = lines.all(|m| m.id.is_none());
            if first {
                if !channel.cold.is_empty() {
                    // It is older than what already went to disk.
                    continue;
                }
                at = start;
            }
            let place = Place::History(at);
            let h = &chat.highlighter;
            let Some(mut msg) = channel.build_site_message(message, place, h, &mut Vec::new())
            else {
                continue;
            };
            msg.history = true;
            msg.seq = match early.pop() {
                Some(seq) if first => seq,
                _ => crate::next_seq(),
            };
            msg.shrink();
            channel.chatters.add_recent_chatter(&message.name);
            if let Some(login) = &msg.sender.login {
                let colors = &mut channel.user_colors;
                colors.entry(login.to_string()).or_insert(msg.name_color);
            }
            if msg.highlighted && msg.show_in_mentions {
                mentions.push(msg.clone());
            }
            channel.names.see(&msg);
            channel.messages.insert(at, msg.into());
            start += usize::from(first);
            after = at + 1;
        }
        channel.trim();
        channel.structure_changed();
        self.add_history_mentions(&mentions);
    }

    /// Adds a line of the app's own (`connected`) or about the chat
    /// (`Slow mode (5s) has been enabled.`). `users` are the ones it names.
    pub fn add_site_line(&mut self, key: &str, text: &str, users: &[SiteUser<'_>]) {
        if let Some(SiteChat { channel, .. }) = self.site_chat(key) {
            let msg = channel.line_with_users(Message::system(text), users);
            channel.push(msg);
        }
    }

    /// `by` pinned the message with the ID `id`, which reads `text`. The
    /// text in the line jumps to it (`makePinnedMessage`). `by` may be
    /// unknown (no name).
    pub fn add_site_pin(&mut self, key: &str, by: SiteUser<'_>, id: &str, text: &str) {
        let Some(chat) = self.site_chat(key) else {
            return;
        };
        let channel = chat.channel;
        let shown = position(channel, id).map(|at| channel.messages[at].text.clone());
        let limit = chat.highlighter.moderation.deleted_message_length_limit;
        let text = shortened(shown.as_deref().unwrap_or(text), limit);
        let start = match by.name {
            "" => "A moderator pinned".to_owned(),
            name => format!("{name} pinned"),
        };
        let mut msg = channel.line_with_users(Message::system(&start), &[by]);
        msg.words.extend(words::jump_to_message_words(&text, id));
        msg.text = format!("{start} {text}").into();
        channel.push(msg);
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
        let live = channel.live.status.live;
        // Like `makeSubgiftMessage`, highlights see no text.
        (chat.highlighter).apply_colored(&mut msg, "", notice.highlight(), live, chat.alerts);
        if msg.highlighted && msg.show_in_mentions {
            chat.mentions.push(msg.clone());
        }
        channel.push(msg);
    }

    /// A moderator deleted a message. Returns whether it was there.
    pub fn delete_site_message(&mut self, key: &str, id: &str) -> bool {
        let deleted = self.site_chat(key).is_some_and(|chat| {
            chat.channel
                .delete_message(id, &chat.highlighter.moderation)
        });
        self.grey_out_mentions();
        deleted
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
        let theirs = |m: &&Arc<Message>| {
            m.timeout_key() == Some(&*user) && !m.moderation_action && !channel.is_taken_away(m)
        };
        let Some(sender) = channel.messages.iter().rev().find(theirs) else {
            // There may still be old ones on disk, or in a filtered split.
            channel.disable_user(&user);
            self.grey_out_mentions();
            return false;
        };
        let sender = sender.sender.clone();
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
        self.grey_out_mentions();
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
        let mut msg = moderation_message(&text, Local::now());
        msg.timeout = true;
        // As for Twitch, the line that says who did it stays, and takes the
        // place of one that doesn't.
        msg.pubsub = !by.name.is_empty();
        msg.set_timeout_user(Some(&user_key));
        let msg = channel.line_with_users(msg, &[by, user]);
        channel.add_or_replace_timeout(msg, chat.highlighter.moderation.stack_style);
        self.grey_out_mentions();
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

    /// Which modes a chat is in now.
    pub fn set_site_modes(&mut self, key: &str, modes: RoomState) {
        if let Some(chat) = self.site_chat(key) {
            // `setRoomModes`: no slow mode, no wait. A timeout goes on.
            if modes.slow.is_none_or(|secs| secs == 0) && chat.channel.chat_block.is_none() {
                chat.channel.set_send_wait(0);
            }
            chat.channel.room_state = modes;
        }
    }

    /// A moderator cleared the chat.
    pub fn clear_site_chat(&mut self, key: &str) {
        if let Some(chat) = self.site_chat(key) {
            chat.channel.disable_all_messages();
            chat.channel.add_or_replace_clear_chat(
                clear_chat_message(1, Local::now()),
                chat.highlighter.moderation.stack_style,
            );
            self.grey_out_mentions();
        }
    }
}

impl Channel {
    /// Whether the site took away the message with the ID `id`.
    pub fn is_gone(&self, id: &str) -> bool {
        self.find_message(id)
            .is_some_and(|m| self.is_taken_away(&m))
    }

    /// Whether the site took `msg` away. Greyed out messages were, except
    /// for one that only is because it is similar to another: that one went
    /// when a line since says that its author's messages did.
    pub fn is_taken_away(&self, msg: &Message) -> bool {
        let removes = |line: &Arc<Message>| {
            line.timeout && line.rare.timeout_user.as_deref() == msg.timeout_key()
        };
        let mut since = self.messages.iter().rev().take_while(|m| m.seq != msg.seq);
        msg.deleted || (msg.disabled && (!msg.similar || since.any(removes)))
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

/// `text` as words, with the names of `users` in it colored and
/// clickable. Unlike in `usernotice::words_with_users`, a name can have
/// spaces and punctuation after it.
fn line_words(text: &str, users: &[(SiteUser<'_>, Option<Rgb>)], platform: Platform) -> Vec<Word> {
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
                user: user_key(platform, user.id).map(|id| format!("id:{id}")),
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

    use super::*;
    use crate::filtered_channel::{FilteredChannel, Rules};
    use crate::highlights::{HighlightSettings, Kind};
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
    fn our_name_there_is_highlighted_too() {
        let mut state = state();
        state.set_site_login(Platform::Kick, Some("Moddy"));
        state.open("youtube:@streamer");
        state.add_site_message(KEY, &message("1", "Bob", "@moddy hello"));
        state.add_site_message(KEY, &message("2", "Bob", "hey me"));
        state.add_site_message("youtube:@streamer", &message("3", "Bob", "moddy"));
        assert_eq!(texts(&state.mentions), ["@moddy hello", "hey me"]);

        // Signed in only there.
        state.set_login(None);
        state.add_site_message(KEY, &message("4", "Bob", "moddy again"));
        state.add_site_message(KEY, &message("5", "Bob", "me again"));
        state.set_site_login(Platform::Kick, None);
        state.add_site_message(KEY, &message("6", "Bob", "moddy at last"));
        assert_eq!(texts(&state.mentions)[2..], ["moddy again"]);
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
        assert!(!kick(&state).has_mod_rights(), "that was someone else");
        m.id = "4".into();
        state.add_site_message(KEY, &m);
        assert_eq!(kick(&state).own_messages, 0);
    }

    #[test]
    fn a_redeemed_reward_does_not_say_who_we_are() {
        let mut state = state();
        state.set_site_login(Platform::Kick, Some("me"));
        let mut m = message("1", "Me", "hi");
        m.roles = vec!["moderator".into()];
        state.add_site_message(KEY, &m);
        let notice = SiteNotice {
            text: "Redeemed Hydrate".to_owned(),
            reward: true,
            ..SiteNotice::default()
        };
        let mut reward = message("2", "Me", "drink");
        reward.notice = Some(notice);
        assert!(state.add_site_message(KEY, &reward));
        assert!(kick(&state).is_mod);
        assert_eq!(kick(&state).own_messages, 1);
    }

    #[test]
    fn what_the_site_said_about_us_beats_old_messages() {
        let mut state = state();
        state.set_site_login(Platform::Kick, Some("me"));
        let mut old = message("1", "Me", "from before");
        old.roles = vec!["moderator".into()];
        state.add_site_history(KEY, std::slice::from_ref(&old));
        assert!(kick(&state).is_mod);
        state.channel_mut(KEY).unwrap().told_standing(false, false);
        old.id = "2".into();
        state.add_site_history(KEY, &[old]);
        assert!(!kick(&state).is_mod);
        // A new message knows best.
        let mut new = message("3", "Me", "now");
        new.roles = vec!["moderator".into()];
        state.add_site_message(KEY, &new);
        assert!(kick(&state).is_mod);
    }

    #[test]
    fn slow_mode_makes_us_wait_after_a_message() {
        let mut state = state();
        state.set_site_login(Platform::Kick, Some("me"));
        let slow = |secs| RoomState {
            slow: Some(secs),
            ..RoomState::default()
        };
        let waits = |state: &ChatState| kick(state).send_wait_until.is_some();
        state.set_site_modes(KEY, slow(30));
        assert!(!waits(&state));
        state.add_site_message(KEY, &message("1", "Bob", "hi"));
        assert!(!waits(&state), "that was someone else");
        state.add_site_message(KEY, &message("2", "me", "hi"));
        assert!(waits(&state));
        state.set_site_modes(KEY, slow(0));
        assert!(!waits(&state));

        state.set_site_modes(KEY, slow(30));
        let mut m = message("3", "me", "hi");
        m.roles = vec!["moderator".into()];
        state.add_site_message(KEY, &m);
        assert!(!waits(&state), "it isn't for moderators");

        let user = |login| SiteUser {
            id: "9",
            login,
            name: login,
        };
        state.add_site_timeout(KEY, user("bob"), user("me"), Some(60));
        state.set_site_modes(KEY, slow(0));
        assert!(waits(&state), "a timeout goes on");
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

        // The thread goes on after its first message has scrolled out.
        state.channel_mut(KEY).unwrap().set_limit(3);
        assert!(kick(&state).find_message("1").is_none());
        state.add_site_message(KEY, &reply("5", "1", "Bob", "fifth"));
        let last = kick(&state).messages.back().unwrap();
        let reply_of = last.reply.as_ref().unwrap();
        assert_eq!(reply_of.thread.as_deref(), Some("1"));
        assert_eq!(reply_of.text, "first");

        // Old replies find what they answer in the chat.
        let mut state = self::state();
        state.add_site_message(KEY, &at(10, message("1", "Bob", "first")));
        state.add_site_message(KEY, &at(20, reply("2", "1", "Bob", "second")));
        let missed = [
            at(20, reply("2", "1", "Bob", "second")),
            at(30, reply("3", "2", "Alice", "third")),
        ];
        state.add_site_history(KEY, &missed);
        let third = &kick(&state).messages[2];
        let reply_of = third.reply.as_ref().unwrap();
        assert_eq!(reply_of.thread.as_deref(), Some("1"));
        assert_eq!(reply_of.text, "second");
    }

    #[test]
    fn notices_look_like_subscriptions() {
        let mut state = state();
        let mut m = message("1", "Big Bob", "love it");
        m.notice = Some(SiteNotice {
            text: "Big Bob, a member, subscribed for 3 months.".into(),
            accent: Some([1, 2, 3]),
            ..SiteNotice::default()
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

        // The highlight says whether they go to /mentions, and what is
        // highlighted first keeps its color.
        let mut settings = HighlightSettings::default();
        for h in &mut settings.highlights {
            if h.kind == Kind::Subscriptions {
                h.outcome.show_in_mentions = Some(true);
            }
        }
        state.set_highlight_settings(settings.clone());
        state.add_site_notice(KEY, &gift, &[]);
        assert_eq!(texts(&state.mentions), [&*gift.text]);
        settings
            .highlights
            .retain(|h| h.kind != Kind::Subscriptions);
        state.set_highlight_settings(settings);
        let mut m = message("2", "Bob", "hey me");
        m.notice = Some(SiteNotice {
            accent: Some([1, 2, 3]),
            ..gift
        });
        state.add_site_message(KEY, &m);
        let m = kick(&state).messages.back().unwrap();
        let color = m.rare.highlight_color.unwrap();
        assert!(m.highlighted);
        assert_ne!([color.r, color.g, color.b], [1, 2, 3]);
    }

    #[test]
    fn notices_without_a_message_are_one_line() {
        let mut state = state();
        let mut sticker = message("1", "Bob", "");
        sticker.notice = Some(SiteNotice {
            text: "Bob sent a sticker for $5.".into(),
            accent: Some([1, 2, 3]),
            ..SiteNotice::default()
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
            ..SiteNotice::default()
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
    fn rewards_are_highlighted_as_rewards() {
        let mut state = state();
        let mut m = message("", "Bob", "drink up");
        let notice = SiteNotice {
            text: "Redeemed Hydrate".into(),
            reward: true,
            ..SiteNotice::default()
        };
        m.notice = Some(notice.clone());
        state.add_site_message(KEY, &m);
        state.add_site_notice(KEY, &notice, &[user("Bob")]);
        let messages = &kick(&state).messages;
        assert!(
            messages
                .iter()
                .all(|m| m.traits.redeemed && !m.traits.subscription && m.highlighted)
        );
        let header = messages[0].rare.header.as_ref().unwrap();
        assert_eq!(header.kind, HeaderKind::ChannelPointReward);
    }

    #[test]
    fn pins_quote_the_message_and_lead_to_it() {
        let mut state = state();
        state.moderation.deleted_message_length_limit = 5;
        state.add_site_message(KEY, &message("1", "Alice", "read the rules"));
        state.add_site_pin(KEY, user("Bob"), "1", "as the site has it");
        let m = &kick(&state).messages[1];
        assert_eq!(&*m.text, "Bob pinned read …");
        assert_eq!(shown(&m.words[..2]).1, ["bob"]);
        assert!(matches!(
            &m.words[2],
            Word::Button(b) if b.action == words::WordAction::JumpToMessage("1".into())
        ));
        state.add_site_pin(KEY, SiteUser::default(), "0", "hi");
        assert_eq!(&*kick(&state).messages[2].text, "A moderator pinned hi");
    }

    #[test]
    fn deleting_and_replacing_messages() {
        let mut state = state();
        for (id, text) in [("1", "one"), ("2", "held for review"), ("3", "three")] {
            state.add_site_message(KEY, &message(id, "Bob", text));
        }
        assert!(state.replace_site_message(KEY, "2", &message("2", "Bob", "two")));
        assert!(!state.replace_site_message(KEY, "9", &message("9", "Bob", "nine")));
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
    fn a_replacement_can_have_another_id() {
        let mut state = state();
        for (id, text) in [("1", "one"), ("2", "two"), ("3", "three")] {
            state.add_site_message(KEY, &message(id, "Bob", text));
        }
        assert!(state.replace_site_message(KEY, "2", &message("b", "Bob", "new two")));
        assert_eq!(texts(kick(&state)), ["one", "new two", "three"]);
        assert!(!state.delete_site_message(KEY, "2"));
        // One that is shown already isn't shown twice.
        assert!(state.replace_site_message(KEY, "1", &message("3", "Bob", "three")));
        assert_eq!(texts(kick(&state)), ["new two", "three"]);
        assert!(state.delete_site_message(KEY, "b"));
    }

    #[test]
    fn a_replacement_is_not_a_new_message() {
        let mut state = state();
        state.similarity.enabled = true;
        state.set_site_login(Platform::Kick, Some("bob"));
        state.add_site_message(KEY, &message("1", "Alice", "a question for me"));
        state.add_site_message(KEY, &message("2", "Bob", "held for review"));
        state.add_site_message("kick:other", &message("1", "Alice", "x"));
        assert_eq!((state.alerts.len(), kick(&state).own_messages), (1, 1));

        // The same text again isn't spam, and doesn't sound or count again.
        let again = message("b", "Alice", "a question for me!");
        assert!(state.replace_site_message(KEY, "1", &again));
        assert!(state.replace_site_message(KEY, "2", &message("2", "Bob", "held for review")));
        let c = kick(&state);
        assert!(c.messages.iter().all(|m| !m.similar && !m.disabled));
        assert_eq!((state.alerts.len(), c.own_messages), (1, 1));
        assert_eq!(texts(&state.mentions), ["a question for me!"]);
        assert!(state.mentions.messages[0].has_id("b"));

        // One that only names us now does sound.
        state.add_site_message(KEY, &message("4", "Alice", "something else entirely"));
        let named = message("4", "Alice", "me, bob");
        assert!(state.replace_site_message(KEY, "4", &named));
        assert_eq!(state.alerts.len(), 2);
        assert_eq!(texts(&state.mentions), ["a question for me!", "me, bob"]);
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
    fn a_message_greyed_out_as_similar_can_still_be_taken_away() {
        let mut state = state();
        state.similarity.enabled = true;
        // Only the second is Bob's.
        state.similarity.by_same_user = false;
        state.add_site_message(KEY, &message("1", "Alice", "the very same words"));
        state.add_site_message(KEY, &message("2", "Bob", "the very same words"));
        let similar = &kick(&state).messages[1];
        assert!(similar.similar && similar.disabled);
        assert!(state.delete_site_author(KEY, "3"));
        // Joining again brings the last ones once more.
        assert!(!state.delete_site_author(KEY, "3"), "already gone");
        let removed = "All messages from Bob were removed.";
        assert_eq!(texts(kick(&state))[2..], [removed]);

        // What Bob writes after that is there again.
        state.add_site_message(KEY, &message("3", "Bob", "the very same words"));
        assert!(kick(&state).messages[3].similar);
        assert!(state.delete_site_message(KEY, "3"));
        assert!(!state.delete_site_author(KEY, "3"), "deleted one by one");
    }

    #[test]
    fn mentions_follow_what_the_chat_greys_out() {
        let mut state = state();
        let other = "kick:other";
        state.open(other);
        for key in [KEY, other] {
            state.add_site_message(key, &message("1", "Bob", "one for me"));
            state.add_site_message(key, &message("2", "Bob", "two for me"));
            state.add_site_message(key, &message("3", "Alice", "three for me"));
        }
        let shown = |state: &ChatState| -> Vec<(bool, bool)> {
            let mentions = state.mentions.messages.iter();
            mentions.map(|m| (m.disabled, m.deleted)).collect()
        };
        let (plain, grey, deleted) = ((false, false), (true, false), (true, true));
        assert_eq!(shown(&state), [plain; 6]);
        assert!(state.delete_site_message(KEY, "1"));
        assert_eq!(shown(&state)[..3], [deleted, plain, plain]);
        state.add_site_timeout(KEY, SiteUser::default(), user("Bob"), Some(60));
        assert_eq!(shown(&state)[..3], [deleted, grey, plain]);
        // What someone writes after that is as it was.
        state.add_site_message(KEY, &message("4", "Bob", "four for me"));
        state.clear_site_chat(other);
        let other_chat = [plain, grey, grey, grey];
        assert_eq!(shown(&state)[2..6], other_chat);
        assert_eq!(shown(&state)[6], plain);
        assert!(state.delete_site_author(KEY, "3"));
        assert_eq!(shown(&state)[6], grey);
        assert_eq!(shown(&state)[2], plain);
    }

    #[test]
    fn mentions_the_chat_no_longer_has_stay_as_they_are() {
        let greyed_out = |limit: usize, on_disk: bool, change: fn(&mut ChatState)| {
            let mut state = state();
            let c = state.channel_mut(KEY).unwrap();
            c.set_limit(limit);
            if on_disk {
                c.use_cold_storage(None, 2);
            }
            // Its time is from this computer, and later than the others'.
            state.add_site_line(KEY, "Joined the chat.", &[]);
            for i in 0..8 {
                let name = if i % 2 == 0 { "Bob" } else { "Alice" };
                let text = format!("{i} for me");
                state.add_site_message(KEY, &at(i, message(&i.to_string(), name, &text)));
            }
            let mut filtered = FilteredChannel::default();
            let rules = Rules {
                includes: &|_| true,
                generation: 0,
                thread: &|_| None,
            };
            filtered.sync(&state.mentions, &rules);
            change(&mut state);
            filtered.sync(&state.mentions, &rules);
            let shown = |c: &Channel| -> Vec<usize> {
                let messages = c.messages.iter().enumerate();
                let grey = messages.filter(|(_, m)| m.disabled);
                grey.map(|(i, _)| i).collect()
            };
            let mentions = shown(&state.mentions);
            assert_eq!(shown(&filtered.channel), mentions, "a split with filters");
            mentions
        };
        let time_out: fn(&mut ChatState) =
            |state| state.add_site_timeout(KEY, SiteUser::default(), user("Bob"), Some(1));
        let remove: fn(&mut ChatState) = |state| {
            state.delete_site_author(KEY, "3");
        };
        let clear: fn(&mut ChatState) = |state| state.clear_site_chat(KEY);
        for (limit, on_disk) in [(5, false), (5, true)] {
            // The line about it takes a place too.
            assert_eq!(greyed_out(limit, on_disk, time_out), [4, 6]);
            assert_eq!(greyed_out(limit, on_disk, remove), [4, 6]);
            assert_eq!(greyed_out(limit, on_disk, clear), [4, 5, 6, 7]);
        }
        for on_disk in [false, true] {
            assert_eq!(greyed_out(100, on_disk, time_out), [0, 2, 4, 6]);
            assert_eq!(greyed_out(100, on_disk, remove), [0, 2, 4, 6]);
            assert_eq!(greyed_out(100, on_disk, clear).len(), 8);
        }
        // A deleted message is deleted wherever it still shows.
        let delete: fn(&mut ChatState) = |state| {
            state.delete_site_message(KEY, "1");
        };
        assert_eq!(greyed_out(2, false, delete), [1]);
        // A chat that was opened again has nothing yet.
        let open_again: fn(&mut ChatState) = |state| {
            state.channels.clear();
            state.open(KEY);
            state.clear_site_chat(KEY);
        };
        assert_eq!(greyed_out(100, false, open_again), [0; 0]);
    }

    #[test]
    fn a_deleted_mention_on_disk_is_greyed_out_too() {
        let mut state = state();
        state.mentions.set_limit(100);
        state.mentions.use_cold_storage(None, 2);
        for i in 0..6 {
            let text = if i == 3 { "hi" } else { "one for me" };
            state.add_site_message(KEY, &message(&i.to_string(), "Bob", text));
        }
        let deleted = |state: &ChatState| {
            let mut out = Vec::new();
            state.mentions.for_each_message(&mut |m| {
                assert_eq!(m.deleted, m.disabled);
                if m.deleted {
                    out.push(m.id.as_ref().unwrap().to_string());
                }
            });
            out
        };
        // The chat still has all of them in memory.
        assert!(state.delete_site_message(KEY, "1"));
        assert_eq!(deleted(&state), ["1"]);
        assert!(state.delete_site_message(KEY, "5"));
        assert_eq!(deleted(&state), ["1", "5"]);
        // Only so many are remembered, so none that never was there.
        let changes = state.mentions.cold().changes();
        assert!(state.delete_site_message(KEY, "3"));
        assert_eq!(state.mentions.cold().changes(), changes);
        // One the chat has lost can still be there.
        state.channel_mut(KEY).unwrap().set_limit(1);
        assert!(!state.delete_site_message(KEY, "2"));
        assert_eq!(deleted(&state), ["1", "2", "5"]);
    }

    #[test]
    fn mentions_on_disk_follow_timeouts_and_clears_too() {
        let mut state = state();
        let other = "kick:other";
        state.open(other);
        state.mentions.set_limit(100);
        state.mentions.use_cold_storage(None, 2);
        for i in 0..4 {
            for key in [KEY, other] {
                let name = if i % 2 == 0 { "Bob" } else { "Alice" };
                let text = format!("{key} {i} for me");
                state.add_site_message(key, &at(i, message(&i.to_string(), name, &text)));
            }
        }
        // What `/mentions` greys out, and a filtered split of it.
        let mut filtered = FilteredChannel::default();
        let mut disabled = |state: &ChatState| {
            let rules = Rules {
                includes: &|_| true,
                generation: 0,
                thread: &|_| None,
            };
            filtered.sync(&state.mentions, &rules);
            let shown = |c: &Channel| -> Vec<String> {
                let mut out = Vec::new();
                c.for_each_message(&mut |m| {
                    let text = m.text.trim_end_matches(" for me").to_owned();
                    out.extend(m.disabled.then_some(text));
                });
                out
            };
            let mentions = shown(&state.mentions);
            assert_eq!(shown(&filtered.channel), mentions, "a split with filters");
            mentions
        };
        assert_eq!(state.mentions.cold().len(), 6);
        assert!(disabled(&state).is_empty());
        // Bob of the other chat has nothing to do with it.
        state.add_site_timeout(KEY, SiteUser::default(), user("Bob"), Some(60));
        let bob = [format!("{KEY} 0"), format!("{KEY} 2")];
        assert_eq!(disabled(&state), bob);
        // This chat has only its last message left, and the line about it.
        state.channel_mut(other).unwrap().set_limit(2);
        state.clear_site_chat(other);
        let mut expected = bob.to_vec();
        expected.push(format!("{other} 3"));
        assert_eq!(disabled(&state), expected);
        state.clear_site_chat(KEY);
        let mut expected: Vec<String> = (0..4).map(|i| format!("{KEY} {i}")).collect();
        expected.push(format!("{other} 3"));
        assert_eq!(disabled(&state), expected);
        // What comes in later stays as it is, also once it is on disk.
        for i in 4..8 {
            let text = format!("{KEY} {i} for me");
            state.add_site_message(KEY, &at(i, message(&i.to_string(), "Bob", &text)));
        }
        assert_eq!(disabled(&state), expected);
    }

    #[test]
    fn a_filtered_split_hears_of_a_removed_user_too() {
        let mut state = state();
        state.channel_mut(KEY).unwrap().set_limit(2);
        let mut filtered = FilteredChannel::default();
        let mut sync = |state: &ChatState| {
            let rules = Rules {
                includes: &|m| &*m.sender.display_name == "Bob",
                generation: 0,
                thread: &|_| None,
            };
            filtered.sync(kick(state), &rules);
            let shown = &filtered.channel.messages;
            shown.iter().map(|m| m.disabled).collect::<Vec<_>>()
        };
        state.add_site_message(KEY, &message("1", "Bob", "one"));
        assert_eq!(sync(&state), [false]);
        for i in 2..4 {
            state.add_site_message(KEY, &message(&i.to_string(), "Alice", "hi"));
        }
        assert_eq!(sync(&state), [false]);
        assert!(!state.delete_site_author(KEY, "3"), "nothing here any more");
        assert_eq!(sync(&state), [true]);
    }

    #[test]
    fn old_messages_on_disk_are_greyed_out_too() {
        let mut state = state();
        let c = state.channel_mut(KEY).unwrap();
        c.set_limit(100);
        c.use_cold_storage(None, 2);
        for i in 0..6 {
            let name = if i % 2 == 0 { "Bob" } else { "Alice" };
            state.add_site_message(KEY, &message(&i.to_string(), name, "hi"));
        }
        // Someone else with Bob's name; on YouTube names aren't unique.
        let mut other = message("6", "Bob", "hi");
        other.user_id = "33".into();
        state.add_site_message(KEY, &other);
        state.add_site_message(KEY, &message("7", "Carl", "hi"));
        let disabled = |state: &ChatState| {
            let mut out = Vec::new();
            kick(state).for_each_message(&mut |m| {
                if m.kind == MessageKind::Chat {
                    out.push(m.disabled);
                }
            });
            out
        };
        assert_eq!(disabled(&state), [false; 8]);
        // Nothing of Bob's is at hand, so there is no line about it.
        assert!(!state.delete_site_author(KEY, "3"));
        let bob = [true, false, true, false, true, false, false, false];
        assert_eq!(disabled(&state), bob);
        state.add_site_timeout(KEY, SiteUser::default(), user("Alice"), Some(60));
        let both = [true, true, true, true, true, true, false, false];
        assert_eq!(disabled(&state), both);
    }

    #[test]
    fn timeout_lines_stack_up_to_a_new_message() {
        let mut state = state();
        state.add_site_message(KEY, &message("1", "Bob", "one"));
        for _ in 0..2 {
            state.add_site_timeout(KEY, user("Alice"), user("Bob"), Some(600));
        }
        let c = kick(&state);
        assert_eq!(texts(c), ["one", "Alice timed out Bob for 10m. (2 times)"]);
        let line = &c.messages[1];
        assert_eq!(shown(&line.words).0, &*line.text);
        assert_eq!(shown(&line.words).1, ["alice", "bob"]);
        assert_eq!((&*line.channel, line.rare.count), (KEY, 2));

        state.add_site_message(KEY, &message("2", "Bob", "two"));
        state.add_site_timeout(KEY, user("Alice"), user("Bob"), Some(600));
        let c = kick(&state);
        assert_eq!(texts(c)[3], "Alice timed out Bob for 10m.");
        assert!(c.messages[2].disabled);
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
        // Their cards open by ID: others can have the name.
        let cards: Vec<_> = (line.words.iter())
            .filter_map(|word| match word {
                Word::Mention(m) => Some(m.card_user()),
                _ => None,
            })
            .collect();
        assert_eq!(cards, ["id:kick:5", "id:kick:3"]);
        assert!(line.timeout && line.moderation_action);
        assert!(matches!(c.chat_block, Some(ChatBlock::TimedOut { .. })));
        let block = c.chat_block_text(std::time::Instant::now()).unwrap();
        assert!(block.starts_with("Timed out in streamer: "), "{block}");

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
        let seqs: Vec<_> = kick(&state).messages.iter().map(|m| m.seq).collect();
        assert!(seqs[..3].is_sorted(), "the start counts up: {seqs:?}");
    }

    /// Kick's times are whole seconds.
    #[test]
    fn history_keeps_its_order_within_a_second() {
        let msg = |id: &str, secs| at(secs, message(id, "Bob", id));
        let mut state = state();
        for m in [msg("c", 5), msg("d", 6)] {
            state.add_site_message(KEY, &m);
        }
        let history = ["a", "b", "c", "d"].map(|id| msg(id, if id == "d" { 6 } else { 5 }));
        state.add_site_history(KEY, &history);
        assert_eq!(texts(kick(&state)), ["a", "b", "c", "d"]);

        // Missed at the end: before what came after the history was read.
        state.add_site_line(KEY, "disconnected", &[]);
        state.add_site_line(KEY, "connected", &[]);
        state.add_site_message(KEY, &msg("g", 7));
        let missed = [msg("d", 6), msg("e", 6), msg("f", 7), msg("e", 6)];
        state.add_site_history(KEY, &missed);
        assert_eq!(
            texts(kick(&state)),
            [
                "a",
                "b",
                "c",
                "d",
                "disconnected",
                "connected",
                "e",
                "f",
                "g"
            ]
        );
        // Nothing in common: by time.
        state.add_site_history(KEY, &[msg("0", 1), msg("0a", 5), msg("h", 9)]);
        assert_eq!(texts(kick(&state))[..3], ["0", "0a", "a"]);
        assert_eq!(texts(kick(&state)).last(), Some(&"h"));
    }

    #[test]
    fn history_keeps_to_the_limit() {
        let mut state = state();
        state.channel_mut(KEY).unwrap().set_limit(3);
        state.add_site_message(KEY, &at(50, message("5", "Bob", "5")));
        let history: Vec<_> = (0..5)
            .map(|i| at(i * 10, message(&i.to_string(), "Bob", &i.to_string())))
            .collect();
        state.add_site_history(KEY, &history);
        assert_eq!(texts(kick(&state)), ["3", "4", "5"]);

        // What went to disk is newer than history from before it.
        let c = state.channel_mut(KEY).unwrap();
        c.set_limit(10);
        c.use_cold_storage(None, 1);
        state.add_site_history(KEY, &history);
        assert_eq!(texts(kick(&state)), ["5"]);
    }
}
