//! EventSub notifications as chat lines: moderation actions
//! (`channel.moderate` v2) and the AutoMod notices for your own held
//! messages (`channel.chat.user_message_hold/update`).
//!
//! Ported from `providers/twitch/eventsub/MessageBuilder.cpp`
//! (`makeModerateMessage`, `makeUserMessageHeldMessage`,
//! `makeUserMessageUpdateMessage`), `MessageHandlers.cpp`
//! (`handleModerateMessage` for clear, timeout and ban),
//! `Connection.cpp` (`onChannelModerate`, `hideDeletionActions`) and the
//! subscriptions made in `TwitchChannel::refreshPubSub`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use chatterino_helix::SubscriptionRequest;
use chrono::{DateTime, Local, Utc};
use serde_json::Value;

use crate::moderation::{GreyedOut, ModerationOptions};
use crate::{Button, Channel, Mention, Message, Rgb, Word, WordAction, format_duration};

/// The subscriptions `TwitchChannel::refreshPubSub` keeps for a channel.
/// Moderators get moderation actions; everyone else gets the AutoMod
/// notices for their own messages. Anonymous users get none.
pub fn channel_subscriptions(
    room_id: &str,
    user_id: &str,
    is_mod: bool,
) -> Vec<SubscriptionRequest> {
    if room_id.is_empty() || user_id.is_empty() {
        return Vec::new();
    }
    let make = |kind: &str, version: &str, user_key: &str| SubscriptionRequest {
        subscription_type: kind.to_owned(),
        subscription_version: version.to_owned(),
        owner_user_id: user_id.to_owned(),
        conditions: BTreeMap::from([
            ("broadcaster_user_id".to_owned(), room_id.to_owned()),
            (user_key.to_owned(), user_id.to_owned()),
        ]),
    };
    if is_mod {
        vec![
            make("channel.moderate", "2", "moderator_user_id"),
            make("automod.message.hold", "2", "moderator_user_id"),
            make("automod.message.update", "2", "moderator_user_id"),
            make("channel.suspicious_user.message", "1", "moderator_user_id"),
            make("channel.suspicious_user.update", "1", "moderator_user_id"),
        ]
    } else {
        vec![
            make("channel.chat.user_message_hold", "1", "user_id"),
            make("channel.chat.user_message_update", "1", "user_id"),
        ]
    }
}

/// Builds a system line from parts the way `emplaceSystemTextAndUpdate`
/// and `appendUser` do: the words to draw, and the message text (which
/// names users by login, as C++ does).
struct Line<'a> {
    words: Vec<Word>,
    text: String,
    colors: &'a HashMap<String, Rgb>,
}

impl<'a> Line<'a> {
    fn new(colors: &'a HashMap<String, Rgb>) -> Self {
        Self {
            words: Vec::new(),
            text: String::new(),
            colors,
        }
    }

    fn space(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with(' ') {
            self.text.push(' ');
        }
    }

    fn word(&mut self, word: &str) -> &mut Self {
        self.space();
        self.text.push_str(word);
        self.words.push(Word::text(word));
        self
    }

    /// Appends without a space before (punctuation after a name).
    fn glue(&mut self, word: &str) -> &mut Self {
        self.text.push_str(word);
        match self.words.last_mut() {
            Some(Word::Text(t)) => *t = format!("{t}{word}").into(),
            Some(Word::Mention(m)) => {
                m.trailing_space = false;
                self.words.push(Word::text(word));
            }
            _ => self.words.push(Word::text(word)),
        }
        self
    }

    /// Text that scrolls to the message `id` when clicked
    /// (`Link::JumpToMessage`).
    fn jump(&mut self, text: &str, id: &str) -> &mut Self {
        self.space();
        self.text.push_str(text);
        self.words
            .extend(crate::words::jump_to_message_words(text, id));
        self
    }

    /// `EventSubMessageBuilder::appendUser`.
    fn user(&mut self, name: &str, login: &str) -> &mut Self {
        self.space();
        self.text.push_str(login);
        self.words.push(Word::Mention(Box::new(Mention {
            text: name.to_owned(),
            login: login.to_owned(),
            user: None,
            color: self.colors.get(login).copied(),
            text_fallback: false,
            trailing_space: true,
        })));
        self
    }

    fn message(self, time: DateTime<Local>) -> Message {
        let mut msg = system(&self.text, time);
        msg.words = self.words;
        msg
    }
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A user's display name and login from `<prefix>name` / `<prefix>login`.
fn user(v: &Value, prefix: &str) -> (String, String) {
    let login = str_of(v, &format!("{prefix}login")).to_owned();
    let name = str_of(v, &format!("{prefix}name"));
    let name = if name.is_empty() {
        login.clone()
    } else {
        name.to_owned()
    };
    (name, login)
}

/// EventSub lines notify (`EventSubMessageBuilder` doesn't set
/// `DoNotTriggerNotification`), except deletions and suspicious-user
/// updates, which set it themselves.
fn system(text: &str, time: DateTime<Local>) -> Message {
    let mut msg = Message::system(text);
    msg.time = time;
    msg.no_notification = false;
    msg
}

/// `MessageBuilder::makeClearChatMessage` with an actor.
pub fn clear_chat_message(actor: &str, count: u32, time: DateTime<Local>) -> Message {
    let mut text = format!("{actor} cleared the chat.");
    if count > 1 {
        text.push_str(&format!(" ({count} times)"));
    }
    let mut msg = system(&text, time);
    // MentionElement(actor, actor, System, System): no user color.
    if msg.words.first().and_then(|w| w.plain(&msg.text)) == Some(actor) {
        msg.words[0] = Word::Mention(Box::new(Mention {
            text: actor.to_owned(),
            login: actor.to_owned(),
            user: None,
            color: None,
            text_fallback: false,
            trailing_space: true,
        }));
    }
    msg.clear_chat = true;
    msg.moderation_action = true;
    msg.pubsub = true;
    msg.set_count(count);
    msg.set_timeout_user(Some(actor));
    msg
}

/// What a `channel.moderate` event does to the channel.
#[derive(Debug, Clone, PartialEq)]
pub enum ModerateOutcome {
    /// A plain line (`makeModerateMessage`).
    Message(Message),
    /// `addOrReplaceTimeout`: timeouts and bans.
    Timeout(Message),
    /// `addOrReplaceClearChat`.
    Clear(Message),
    /// Unknown action, or hidden by `hideDeletionActions`.
    Nothing,
}

/// `Connection::onChannelModerate`.
pub fn moderate(
    event: &Value,
    time: DateTime<Utc>,
    options: &ModerationOptions,
    colors: &HashMap<String, Rgb>,
) -> ModerateOutcome {
    let time = time.with_timezone(&Local);
    let action = str_of(event, "action");
    let moderator = user(event, "moderator_user_");
    let source = event
        .get("source_broadcaster_user_login")
        .and_then(Value::as_str)
        .map(|_| user(event, "source_broadcaster_user_"));
    // The action's own object, e.g. `"ban": {...}`.
    let field = match action {
        "add_blocked_term"
        | "add_permitted_term"
        | "remove_blocked_term"
        | "remove_permitted_term" => "automod_terms",
        "approve_unban_request" | "deny_unban_request" => "unban_request",
        a => a,
    };
    let data = event.get(field).cloned().unwrap_or(Value::Null);
    let target = user(&data, "user_");
    let target_login = target.1.clone();
    let reason = str_of(&data, "reason");

    // handleModerateMessage: clear, timeouts and bans always show.
    match action {
        "clear" => {
            return ModerateOutcome::Clear(clear_chat_message(
                str_of(event, "moderator_user_login"),
                1,
                time,
            ));
        }
        "timeout" | "shared_chat_timeout" | "ban" | "shared_chat_ban" => {
            let mut line = Line::new(colors);
            if action.ends_with("timeout") {
                let expires = DateTime::parse_from_rfc3339(str_of(&data, "expires_at"))
                    .map_or(time.with_timezone(&Utc), |t| t.with_timezone(&Utc));
                let secs = (expires - time.with_timezone(&Utc)).num_milliseconds() as f64 / 1000.0;
                let secs = secs.round().max(0.0) as u64;
                line.user(&moderator.0, &moderator.1)
                    .word("timed out")
                    .user(&target.0, &target.1)
                    .word("for")
                    .word(&format_duration(secs));
            } else {
                line.user(&moderator.0, &moderator.1)
                    .word("banned")
                    .user(&target.0, &target.1);
            }
            if let Some(source) = &source {
                line.word("in").user(&source.0, &source.1);
            }
            if reason.is_empty() {
                line.glue(".");
            } else {
                line.glue(":").word(reason);
            }
            let mut msg = line.message(time);
            msg.timeout = true;
            msg.moderation_action = true;
            msg.pubsub = true;
            msg.set_timeout_user(Some(&target_login));
            return ModerateOutcome::Timeout(msg);
        }
        _ => {}
    }

    // FIXME in C++: the message should be hidden during layout instead.
    if !options.show_deletions {
        return ModerateOutcome::Nothing;
    }

    let mut line = Line::new(colors);
    let mut moderation_action = false;
    let mut untimeout = false;
    let mode = |line: &mut Line<'_>, mode: &str, on: bool, duration: Option<String>| {
        line.user(&moderator.0, &moderator.1)
            .word("turned")
            .word(if on { "on" } else { "off" })
            .word(mode)
            .word("mode.");
        if let Some(duration) = duration {
            line.word(&duration);
        }
    };
    match action {
        "vip" => {
            line.user(&moderator.0, &moderator.1)
                .word("has added")
                .user(&target.0, &target.1)
                .word("as a VIP of this channel.");
        }
        "unvip" => {
            line.user(&moderator.0, &moderator.1)
                .word("has removed")
                .user(&target.0, &target.1)
                .word("as a VIP of this channel.");
        }
        "warn" => {
            moderation_action = true;
            line.user(&moderator.0, &moderator.1)
                .word("has warned")
                .user(&target.0, &target.1);
            let mut reasons: Vec<&str> = Vec::new();
            if !reason.is_empty() {
                reasons.push(reason);
            }
            if let Some(rules) = data.get("chat_rules_cited").and_then(Value::as_array) {
                reasons.extend(
                    rules
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|r| !r.is_empty()),
                );
            }
            if reasons.is_empty() {
                line.glue(".");
            } else {
                line.glue(":").word(&reasons.join(", "));
            }
        }
        "unban" | "shared_chat_unban" | "untimeout" | "shared_chat_untimeout" => {
            moderation_action = true;
            untimeout = true;
            let verb = if action.contains("unban") {
                "unbanned"
            } else {
                "untimedout"
            };
            line.user(&moderator.0, &moderator.1)
                .word(verb)
                .user(&target.0, &target.1);
            if let Some(source) = &source {
                line.word("in").user(&source.0, &source.1);
            }
            line.glue(".");
        }
        "delete" | "shared_chat_delete" => {
            moderation_action = true;
            line.user(&moderator.0, &moderator.1)
                .word("deleted message from")
                .user(&target.0, &target.1);
            if let Some(source) = &source {
                line.word("in").user(&source.0, &source.1);
            }
            line.word("saying:");
            let body = str_of(&data, "message_body");
            let id = str_of(&data, "message_id");
            let limit = options.deleted_message_length_limit;
            if limit > 0 && body.chars().count() > limit {
                line.jump(&(body.chars().take(limit).collect::<String>() + "…"), id);
            } else {
                line.jump(body, id);
            }
        }
        "followers" => {
            let minutes = data
                .get("follow_duration_minutes")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let duration = (minutes > 0).then(|| format!("({minutes} minutes)"));
            mode(&mut line, "followers-only", true, duration);
        }
        "followersoff" => mode(&mut line, "followers-only", false, None),
        "emoteonly" => mode(&mut line, "emote-only", true, None),
        "emoteonlyoff" => mode(&mut line, "emote-only", false, None),
        "slow" => {
            let secs = data
                .get("wait_time_seconds")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            mode(&mut line, "slow", true, Some(format!("({secs} seconds)")));
        }
        "slowoff" => mode(&mut line, "slow", false, None),
        "subscribers" => mode(&mut line, "subscribers-only", true, None),
        "subscribersoff" => mode(&mut line, "subscribers-only", false, None),
        "uniquechat" => mode(&mut line, "unique-chat", true, None),
        "uniquechatoff" => mode(&mut line, "unique-chat", false, None),
        "add_blocked_term"
        | "add_permitted_term"
        | "remove_blocked_term"
        | "remove_permitted_term" => {
            moderation_action = true;
            let terms: Vec<&str> = data
                .get("terms")
                .and_then(Value::as_array)
                .map(|t| t.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            line.user(&moderator.0, &moderator.1)
                .word(if str_of(&data, "action") == "add" {
                    "added"
                } else {
                    "removed"
                })
                .word(&join_terms(&terms))
                .word("as");
            if terms.len() == 1 {
                line.word("a");
            }
            line.word(str_of(&data, "list"))
                .word(if terms.len() == 1 { "term" } else { "terms" })
                .word("on AutoMod.");
        }
        "mod" | "unmod" => {
            line.user(&moderator.0, &moderator.1)
                .word(if action == "mod" {
                    "modded"
                } else {
                    "unmodded"
                })
                .user(&target.0, &target.1)
                .glue(".");
        }
        "raid" => {
            line.user(&moderator.0, &moderator.1)
                .word("initiated a raid to")
                .user(&target.0, &target.1)
                .glue(".");
        }
        "unraid" => {
            line.user(&moderator.0, &moderator.1)
                .word("canceled the raid to")
                .user(&target.0, &target.1)
                .glue(".");
        }
        "approve_unban_request" | "deny_unban_request" => {
            moderation_action = true;
            let approved = data
                .get("is_approved")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            line.user(&moderator.0, &moderator.1)
                .word(if approved { "approved" } else { "denied" })
                .word("the unban request from")
                .user(&target.0, &target.1);
            let message = str_of(&data, "moderator_message");
            if message.is_empty() {
                line.glue(".");
            } else {
                line.glue(":").word(message);
            }
        }
        other => {
            tracing::warn!("Unhandled moderation action: {other}");
            return ModerateOutcome::Nothing;
        }
    }
    let mut msg = line.message(time);
    msg.moderation_action = moderation_action;
    msg.no_notification = matches!(action, "delete" | "shared_chat_delete");
    msg.untimeout = untimeout;
    msg.pubsub = untimeout;
    if !target_login.is_empty() && action != "raid" && action != "unraid" {
        msg.set_timeout_user(Some(&target_login));
    }
    ModerateOutcome::Message(msg)
}

/// `"a"`, `"a" and "b"`, `"a", "b", and "c"`.
fn join_terms(terms: &[&str]) -> String {
    let mut out = String::new();
    for (i, term) in terms.iter().enumerate() {
        if i != 0 {
            if i == terms.len() - 1 {
                out.push_str(if terms.len() == 2 { " and " } else { ", and " });
            } else {
                out.push_str(", ");
            }
        }
        out.push('"');
        out.push_str(term);
        out.push('"');
    }
    out
}

/// `makeUserMessageHeldMessage` / `makeUserMessageUpdateMessage`.
pub fn user_message_notice(kind: &str, event: &Value, time: DateTime<Utc>) -> Option<Message> {
    let text = match kind {
        "channel.chat.user_message_hold" => {
            "Hey! Your message is being checked by mods and has not been sent."
        }
        "channel.chat.user_message_update" => match str_of(event, "status") {
            "approved" => "Mods have accepted your message.",
            "denied" => "Mods have denied your message.",
            _ => "Your message was lost in the void.",
        },
        _ => return None,
    };
    let mut msg = system(text, time.with_timezone(&Local));
    msg.kind = crate::MessageKind::Chat;
    msg.id = Some(format!("automod_{}", str_of(event, "message_id")).into());
    msg.set_sender_login(Some("automod"));
    msg.set_display_name("AutoMod");
    // QColor(0, 0, 255), shown as the name.
    msg.name_color = [0, 0, 255];
    msg.channel = str_of(event, "broadcaster_user_login").to_owned().into();
    Some(msg)
}

/// `stringifyAutomodReason`.
fn automod_reason(event: &Value, message: &str, hide_terms: bool) -> String {
    match str_of(event, "reason") {
        "automod" => {
            let automod = &event["automod"];
            format!(
                "{} level {}",
                str_of(automod, "category"),
                automod.get("level").and_then(Value::as_i64).unwrap_or(0)
            )
        }
        "blocked_term" => {
            let chars: Vec<char> = message.chars().collect();
            // Deduped case-insensitively, empty terms dropped (a blocked
            // emote can hit an empty range, a Twitch bug).
            let mut hit: Vec<String> = Vec::new();
            let terms = event["blocked_term"]["terms_found"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            for term in &terms {
                let boundary = &term["boundary"];
                let start = boundary["start_pos"].as_u64().unwrap_or(0) as usize;
                let end = (boundary["end_pos"].as_u64().unwrap_or(0) as usize + 1).min(chars.len());
                if start >= end {
                    continue;
                }
                let text: String = chars[start..end].iter().collect();
                if !hit.iter().any(|h| h.to_lowercase() == text.to_lowercase()) {
                    hit.push(text);
                }
            }
            if hit.is_empty() {
                return "blocked term usage".to_owned();
            }
            hit.sort_by_key(|h| h.to_lowercase());
            let mut out = if hit.len() == 1 {
                "matches 1 blocked term".to_owned()
            } else {
                format!("matches {} blocked terms", hit.len())
            };
            if hide_terms {
                return out;
            }
            out.push_str(" \"");
            out.push_str(&hit.join("\", \""));
            out.push('"');
            out
        }
        other => other.replace('_', " "),
    }
}

/// `localizedDisplayName` with the default `usernameDisplayMode`
/// (username and localized name): `login(Name)` for localized names.
fn localized_display_name(login: &str, name: &str) -> String {
    if name.is_empty() || name.eq_ignore_ascii_case(login) {
        if name.is_empty() {
            login.to_owned()
        } else {
            name.to_owned()
        }
    } else {
        format!("{login}({name})")
    }
}

/// A line headed by AutoMod's blue bold name, like `makeAutomodHoldMessage`
/// and `makeSuspiciousUserMessage` build.
fn automod_style(name: &str, text: &str, time: DateTime<Local>) -> Message {
    let mut msg = system(text, time);
    msg.kind = crate::MessageKind::Chat;
    msg.set_display_name(name);
    // QColor(0, 0, 255)
    msg.name_color = [0, 0, 255];
    msg.words.clear();
    msg
}

fn text_words(text: &str) -> impl Iterator<Item = Word> + '_ {
    text.split(' ').filter(|w| !w.is_empty()).map(Word::text)
}

/// The second line both AutoMod and suspicious-user messages end with:
/// `#channel`, timestamp, then the user's name and message.
fn held_message_tail(
    msg: &mut Message,
    channel: &str,
    time: DateTime<Local>,
    name: &str,
    login: &str,
    text: &str,
    colors: &HashMap<String, Rgb>,
) {
    msg.words.push(Word::LineBreak);
    msg.words.push(Word::ChannelName(channel.into()));
    msg.words.push(Word::Timestamp(time));
    msg.words.push(Word::Mention(Box::new(Mention {
        text: format!("{name}:"),
        login: login.to_owned(),
        user: None,
        color: colors.get(login).copied(),
        text_fallback: true,
        trailing_space: true,
    })));
    msg.words.extend(text_words(text));
}

/// `makeAutomodHoldMessage`: the held message with Allow and Deny.
pub fn automod_hold_message(
    event: &Value,
    time: DateTime<Utc>,
    colors: &HashMap<String, Rgb>,
    hide_blocked_terms: bool,
) -> Message {
    let time = time.with_timezone(&Local);
    let id = str_of(event, "message_id");
    let text = str_of(&event["message"], "text");
    let login = str_of(event, "user_login");
    let display = localized_display_name(login, str_of(event, "user_name"));
    let reason = automod_reason(event, text, hide_blocked_terms);
    let header = format!("Held a message for reason: {reason}. Allow will post it in chat.");
    let mut msg = automod_style(
        "AutoMod",
        &format!("AutoMod: {header} Allow Deny {display}: {text}"),
        time,
    );
    msg.id = Some(format!("automod_{id}").into());
    msg.channel = str_of(event, "broadcaster_user_login").to_owned().into();
    msg.set_sender_login(Some(login));
    msg.moderation_action = true;
    msg.pubsub = true;
    msg.traits.automod_blocked_term = str_of(event, "reason") == "blocked_term";
    msg.words.extend(text_words(&header));
    msg.words.push(Word::Button(Box::new(Button {
        text: "Allow".to_owned(),
        color: [0, 255, 0],
        action: WordAction::AutoModAllow(id.to_owned()),
    })));
    msg.words.push(Word::Button(Box::new(Button {
        text: "Deny".to_owned(),
        color: [255, 0, 0],
        action: WordAction::AutoModDeny(id.to_owned()),
    })));
    let channel = msg.channel.clone();
    held_message_tail(&mut msg, &channel, time, &display, login, text, colors);
    msg
}

/// `makeSuspiciousUserMessage`; `None` unless the user is restricted
/// (monitored users' messages come over IRC).
pub fn suspicious_user_message(
    event: &Value,
    time: DateTime<Utc>,
    colors: &HashMap<String, Rgb>,
) -> Option<Message> {
    if str_of(event, "low_trust_status") != "restricted" {
        return None;
    }
    let time = time.with_timezone(&Local);
    let mut header = "Restricted".to_owned();
    let types: Vec<&str> = event["types"]
        .as_array()
        .map(|t| t.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if types.contains(&"ban_evader_detector") {
        let evader = if str_of(event, "ban_evasion_evaluation") == "likely" {
            "likely"
        } else {
            "possible"
        };
        header.push_str(&format!(". Detected as {evader} ban evader"));
    }
    if types.contains(&"shared_channel_ban") {
        let n = event["shared_ban_channel_ids"]
            .as_array()
            .map_or(0, Vec::len);
        header.push_str(&format!(". Banned in {n} shared channels"));
    }
    let (name, login) = user(event, "user_");
    let text = str_of(&event["message"], "text");
    let mut msg = automod_style(
        "Suspicious User",
        &format!("Suspicious User: {header} {name}: {text}"),
        time,
    );
    msg.channel = str_of(event, "broadcaster_user_login").to_owned().into();
    msg.set_sender_login(Some(&login));
    msg.pubsub = true;
    msg.traits.restricted = true;
    msg.words.extend(text_words(&header));
    let channel = msg.channel.clone();
    held_message_tail(&mut msg, &channel, time, &name, &login, text, colors);
    Some(msg)
}

/// `makeSuspiciousUserUpdate`.
pub fn suspicious_user_update(
    event: &Value,
    time: DateTime<Utc>,
    colors: &HashMap<String, Rgb>,
) -> Message {
    let moderator = user(event, "moderator_user_");
    let target = user(event, "user_");
    let mut line = Line::new(colors);
    line.user(&moderator.0, &moderator.1);
    match str_of(event, "low_trust_status") {
        "active_monitoring" => {
            line.word("added")
                .user(&target.0, &target.1)
                .word("as a monitored suspicious chatter.");
        }
        "restricted" => {
            line.word("added")
                .user(&target.0, &target.1)
                .word("as a restricted suspicious chatter.");
        }
        _ => {
            line.word("removed")
                .user(&target.0, &target.1)
                .word("from the suspicious user list.");
        }
    }
    let mut msg = line.message(time.with_timezone(&Local));
    msg.moderation_action = true;
    msg.no_notification = true;
    msg
}

impl crate::ChatState {
    /// Routes an EventSub notification to its channel by
    /// `broadcaster_user_login` (`Connection::on*`); AutoMod catches also
    /// go to `/automod`.
    pub fn apply_eventsub(&mut self, kind: &str, event: &Value, time: DateTime<Utc>) {
        let login = str_of(event, "broadcaster_user_login").to_owned();
        let options = self.moderation;
        match kind {
            "automod.message.hold" => {
                let Some(channel) = self.channel_mut(&login) else {
                    return;
                };
                let msg = automod_hold_message(
                    event,
                    time,
                    &channel.user_colors,
                    options.hide_blocked_term_text,
                );
                channel.push(msg.clone());
                self.automod.push(msg);
            }
            // Grey out Allow/Deny once a mod acted.
            "automod.message.update" => {
                let id = format!("automod_{}", str_of(event, "message_id"));
                if let Some(channel) = self.channel_mut(&login) {
                    channel.disable_message(&id);
                }
                self.automod.disable_message(&id);
            }
            "channel.suspicious_user.message" => {
                if let Some(channel) = self.channel_mut(&login)
                    && let Some(msg) = suspicious_user_message(event, time, &channel.user_colors)
                {
                    channel.push(msg);
                }
            }
            "channel.suspicious_user.update" => {
                if let Some(channel) = self.channel_mut(&login) {
                    let msg = suspicious_user_update(event, time, &channel.user_colors);
                    channel.push(msg);
                }
            }
            _ => match self.channel_mut(&login) {
                Some(channel) => {
                    channel.apply_eventsub(kind, event, time, &options);
                    self.grey_out_mentions();
                }
                None => {
                    tracing::debug!("{kind} event for broadcaster we're not interested in: {login}")
                }
            },
        }
    }
}

impl Channel {
    /// `Channel::disableMessage`.
    pub fn disable_message(&mut self, id: &str) {
        if let Some(msg) = self.messages.iter_mut().find(|m| m.has_id(id)) {
            Arc::make_mut(msg).disabled = true;
        }
        self.messages_greyed_out(GreyedOut::message(id));
    }

    /// Applies an EventSub notification for this channel.
    pub fn apply_eventsub(
        &mut self,
        kind: &str,
        event: &Value,
        time: DateTime<Utc>,
        options: &ModerationOptions,
    ) {
        match kind {
            "channel.moderate" => match moderate(event, time, options, &self.user_colors) {
                ModerateOutcome::Message(msg) => self.push(msg),
                ModerateOutcome::Timeout(msg) => {
                    self.add_or_replace_timeout(msg, options.stack_style)
                }
                ModerateOutcome::Clear(msg) => {
                    self.add_or_replace_clear_chat(msg, options.stack_style)
                }
                ModerateOutcome::Nothing => {}
            },
            _ => {
                if let Some(msg) = user_message_notice(kind, event, time) {
                    self.push(msg);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(action: &str, data: &str) -> Value {
        let field = match action {
            "add_blocked_term" | "remove_permitted_term" => "automod_terms",
            "approve_unban_request" | "deny_unban_request" => "unban_request",
            a => a,
        };
        serde_json::from_str(&format!(
            r#"{{"broadcaster_user_login":"pajlada","source_broadcaster_user_login":null,"moderator_user_id":"1","moderator_user_login":"modguy","moderator_user_name":"ModGuy","action":"{action}","{field}":{data}}}"#
        ))
        .unwrap()
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2025-02-01T12:01:02Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    /// What the line shows: mentions by display name.
    fn shown(msg: &Message) -> String {
        let mut out = String::new();
        for word in &msg.words {
            let (text, space) = match word {
                Word::Text(_) | Word::Span { .. } => {
                    (word.plain(&msg.text).unwrap_or_default(), true)
                }
                Word::Mention(m) => (&*m.text, m.trailing_space),
                Word::Button(b) if matches!(b.action, WordAction::JumpToMessage(_)) => {
                    (&*b.text, true)
                }
                _ => continue,
            };
            out.push_str(text);
            if space {
                out.push(' ');
            }
        }
        out.trim_end().to_owned()
    }

    fn text(action: &str, data: &str) -> String {
        match moderate(
            &event(action, data),
            now(),
            &ModerationOptions::default(),
            &HashMap::new(),
        ) {
            ModerateOutcome::Message(m)
            | ModerateOutcome::Timeout(m)
            | ModerateOutcome::Clear(m) => shown(&m),
            ModerateOutcome::Nothing => String::new(),
        }
    }

    const USER: &str = r#""user_id":"7","user_login":"weeb123","user_name":"WEEB123""#;

    #[test]
    fn bans_and_timeouts() {
        assert_eq!(
            text("ban", &format!(r#"{{{USER},"reason":""}}"#)),
            "ModGuy banned WEEB123."
        );
        assert_eq!(
            text("ban", &format!(r#"{{{USER},"reason":"spam"}}"#)),
            "ModGuy banned WEEB123: spam"
        );
        assert_eq!(
            text(
                "timeout",
                &format!(r#"{{{USER},"reason":"","expires_at":"2025-02-01T12:11:02.4Z"}}"#)
            ),
            "ModGuy timed out WEEB123 for 10m."
        );
        assert_eq!(
            text("unban", &format!("{{{USER}}}")),
            "ModGuy unbanned WEEB123."
        );
        assert_eq!(
            text("untimeout", &format!("{{{USER}}}")),
            "ModGuy untimedout WEEB123."
        );
    }

    #[test]
    fn shared_chat() {
        let mut e = event("ban", &format!(r#"{{{USER},"reason":""}}"#));
        e["action"] = "shared_chat_ban".into();
        e["shared_chat_ban"] = e["ban"].clone();
        e["source_broadcaster_user_login"] = "forsen".into();
        e["source_broadcaster_user_name"] = "Forsen".into();
        let ModerateOutcome::Timeout(m) =
            moderate(&e, now(), &ModerationOptions::default(), &HashMap::new())
        else {
            panic!()
        };
        assert_eq!(shown(&m), "ModGuy banned WEEB123 in Forsen.");
        assert_eq!(m.text, "modguy banned weeb123 in forsen.".into());
        assert!(matches!(&m.words[0], Word::Mention(m) if m.login == "modguy"));
    }

    #[test]
    fn modes() {
        assert_eq!(
            text("slow", r#"{"wait_time_seconds":30}"#),
            "ModGuy turned on slow mode. (30 seconds)"
        );
        assert_eq!(text("slowoff", "null"), "ModGuy turned off slow mode.");
        assert_eq!(
            text("followers", r#"{"follow_duration_minutes":10}"#),
            "ModGuy turned on followers-only mode. (10 minutes)"
        );
        assert_eq!(
            text("followers", r#"{"follow_duration_minutes":0}"#),
            "ModGuy turned on followers-only mode."
        );
        assert_eq!(
            text("emoteonly", "null"),
            "ModGuy turned on emote-only mode."
        );
        assert_eq!(
            text("subscribersoff", "null"),
            "ModGuy turned off subscribers-only mode."
        );
        assert_eq!(
            text("uniquechat", "null"),
            "ModGuy turned on unique-chat mode."
        );
    }

    #[test]
    fn other_actions() {
        assert_eq!(
            text("vip", &format!("{{{USER}}}")),
            "ModGuy has added WEEB123 as a VIP of this channel."
        );
        assert_eq!(
            text("unvip", &format!("{{{USER}}}")),
            "ModGuy has removed WEEB123 as a VIP of this channel."
        );
        assert_eq!(
            text("mod", &format!("{{{USER}}}")),
            "ModGuy modded WEEB123."
        );
        assert_eq!(
            text("unmod", &format!("{{{USER}}}")),
            "ModGuy unmodded WEEB123."
        );
        assert_eq!(
            text("raid", &format!(r#"{{{USER},"viewer_count":3}}"#)),
            "ModGuy initiated a raid to WEEB123."
        );
        assert_eq!(
            text("unraid", &format!("{{{USER}}}")),
            "ModGuy canceled the raid to WEEB123."
        );
        assert_eq!(
            text(
                "warn",
                &format!(r#"{{{USER},"reason":"be nice","chat_rules_cited":["Rule 1",""]}}"#)
            ),
            "ModGuy has warned WEEB123: be nice, Rule 1"
        );
        assert_eq!(
            text(
                "warn",
                &format!(r#"{{{USER},"reason":"","chat_rules_cited":null}}"#)
            ),
            "ModGuy has warned WEEB123."
        );
        assert_eq!(
            text(
                "delete",
                &format!(r#"{{{USER},"message_id":"m1","message_body":"hello there"}}"#)
            ),
            "ModGuy deleted message from WEEB123 saying: hello there"
        );
        // The deleted text scrolls to the message.
        let ModerateOutcome::Message(msg) = moderate(
            &event(
                "delete",
                &format!(r#"{{{USER},"message_id":"m1","message_body":"hello there"}}"#),
            ),
            now(),
            &ModerationOptions::default(),
            &HashMap::new(),
        ) else {
            panic!("a deletion line");
        };
        let jumps: Vec<_> = msg
            .words
            .iter()
            .filter_map(|w| match w {
                Word::Button(b) => Some((b.text.as_str(), b.action.clone())),
                _ => None,
            })
            .collect();
        let to_m1 = WordAction::JumpToMessage("m1".to_owned());
        assert_eq!(jumps, [("hello", to_m1.clone()), ("there", to_m1)]);
        assert_eq!(
            text(
                "approve_unban_request",
                &format!(r#"{{"is_approved":true,{USER},"moderator_message":""}}"#)
            ),
            "ModGuy approved the unban request from WEEB123."
        );
        assert_eq!(
            text(
                "deny_unban_request",
                &format!(r#"{{"is_approved":false,{USER},"moderator_message":"no"}}"#)
            ),
            "ModGuy denied the unban request from WEEB123: no"
        );
    }

    #[test]
    fn automod_terms() {
        assert_eq!(
            text(
                "add_blocked_term",
                r#"{"action":"add","list":"blocked","terms":["a"],"from_automod":false}"#
            ),
            "ModGuy added \"a\" as a blocked term on AutoMod."
        );
        assert_eq!(
            text(
                "remove_permitted_term",
                r#"{"action":"remove","list":"permitted","terms":["a","b","c"],"from_automod":false}"#
            ),
            "ModGuy removed \"a\", \"b\", and \"c\" as permitted terms on AutoMod."
        );
        assert_eq!(join_terms(&["a", "b"]), "\"a\" and \"b\"");
    }

    #[test]
    fn hide_deletion_actions_hides_lines_but_not_timeouts() {
        let options = ModerationOptions {
            show_deletions: false,
            ..ModerationOptions::default()
        };
        let vip = event("vip", &format!("{{{USER}}}"));
        assert_eq!(
            moderate(&vip, now(), &options, &HashMap::new()),
            ModerateOutcome::Nothing
        );
        let ban = event("ban", &format!(r#"{{{USER},"reason":""}}"#));
        assert!(matches!(
            moderate(&ban, now(), &options, &HashMap::new()),
            ModerateOutcome::Timeout(_)
        ));
    }

    #[test]
    fn eventsub_timeout_replaces_irc_timeout() {
        let mut channel = Channel::new("pajlada");
        let mut chat = Message::system("hi");
        chat.kind = crate::MessageKind::Chat;
        chat.set_sender_login(Some("weeb123"));
        channel.push(chat);
        let irc = crate::moderation::timeout_message("weeb123", Some(600), Local::now());
        channel.add_or_replace_timeout(irc, Default::default());
        let mut e = event(
            "timeout",
            &format!(r#"{{{USER},"reason":"","expires_at":"2025-02-01T12:11:02Z"}}"#),
        );
        e["moderator_user_name"] = "ModGuy".into();
        channel.apply_eventsub(
            "channel.moderate",
            &e,
            Utc::now(),
            &ModerationOptions::default(),
        );
        let texts: Vec<_> = channel.messages.iter().map(|m| shown(m)).collect();
        assert_eq!(texts.len(), 2);
        assert!(
            texts[1].starts_with("ModGuy timed out WEEB123 for"),
            "{texts:?}"
        );
        assert!(channel.messages[0].disabled);
        // The IRC line arriving after the EventSub one is dropped.
        let irc = crate::moderation::timeout_message("weeb123", Some(600), Local::now());
        channel.add_or_replace_timeout(irc, Default::default());
        assert_eq!(channel.messages.len(), 2);
    }

    #[test]
    fn clear() {
        let mut channel = Channel::new("pajlada");
        let e = event("clear", "null");
        channel.apply_eventsub(
            "channel.moderate",
            &e,
            Utc::now(),
            &ModerationOptions::default(),
        );
        channel.apply_eventsub(
            "channel.moderate",
            &e,
            Utc::now(),
            &ModerationOptions::default(),
        );
        let texts: Vec<_> = channel
            .messages
            .iter()
            .map(|m| m.text.to_string())
            .collect();
        assert_eq!(texts, ["modguy cleared the chat. (2 times)"]);
    }

    #[test]
    fn held_message_notices() {
        let e: Value = serde_json::from_str(
            r#"{"broadcaster_user_login":"pajlada","message_id":"abc","status":"denied"}"#,
        )
        .unwrap();
        let held = user_message_notice("channel.chat.user_message_hold", &e, now()).unwrap();
        assert_eq!(
            held.text,
            "Hey! Your message is being checked by mods and has not been sent.".into()
        );
        assert_eq!(held.sender.display_name, "AutoMod".into());
        assert!(held.has_id("automod_abc"));
        let update = user_message_notice("channel.chat.user_message_update", &e, now()).unwrap();
        assert_eq!(update.text, "Mods have denied your message.".into());
    }

    #[test]
    fn subscriptions_follow_mod_status() {
        let mods = channel_subscriptions("11", "22", true);
        assert_eq!(mods.len(), 5);
        assert_eq!(mods[1].subscription_type, "automod.message.hold");
        assert_eq!(mods[4].subscription_type, "channel.suspicious_user.update");
        assert_eq!(mods[0].subscription_type, "channel.moderate");
        assert_eq!(mods[0].conditions["moderator_user_id"], "22");
        let users = channel_subscriptions("11", "22", false);
        assert_eq!(users[0].subscription_type, "channel.chat.user_message_hold");
        assert_eq!(users[1].conditions["user_id"], "22");
        assert!(channel_subscriptions("11", "", true).is_empty());
    }

    fn hold_event(reason: &str) -> Value {
        serde_json::from_str(&format!(
            r#"{{"broadcaster_user_login":"pajlada","user_login":"weeb123","user_name":"Weeb","message_id":"m1","message":{{"text":"bad Word here BAD","fragments":[]}},{reason}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn automod_reasons() {
        let e = hold_event(
            r#""reason":"automod","automod":{"category":"swearing","level":4,"boundaries":[]},"blocked_term":null"#,
        );
        assert_eq!(automod_reason(&e, "x", false), "swearing level 4");
        let e = hold_event(
            r#""reason":"blocked_term","automod":null,"blocked_term":{"terms_found":[{"term_id":"1","boundary":{"start_pos":0,"end_pos":2}},{"term_id":"2","boundary":{"start_pos":14,"end_pos":16}},{"term_id":"3","boundary":{"start_pos":4,"end_pos":7}}]}"#,
        );
        let text = "bad Word here BAD";
        assert_eq!(
            automod_reason(&e, text, false),
            r#"matches 2 blocked terms "bad", "Word""#
        );
        assert_eq!(automod_reason(&e, text, true), "matches 2 blocked terms");
        let e = hold_event(r#""reason":"blocked_term","blocked_term":{"terms_found":[]}"#);
        assert_eq!(automod_reason(&e, text, false), "blocked term usage");
        let e = hold_event(r#""reason":"some_new_reason""#);
        assert_eq!(automod_reason(&e, text, false), "some new reason");
    }

    #[test]
    fn automod_queue() {
        let mut state = crate::ChatState::default();
        state.open("pajlada");
        let e = hold_event(r#""reason":"automod","automod":{"category":"swearing","level":4}"#);
        state.apply_eventsub("automod.message.hold", &e, now());
        let msg = state
            .channel("pajlada")
            .unwrap()
            .messages
            .back()
            .unwrap()
            .clone();
        assert_eq!(
            msg.text,
            "AutoMod: Held a message for reason: swearing level 4. Allow will post it in chat. Allow Deny weeb123(Weeb): bad Word here BAD".into()
        );
        assert_eq!(msg.sender.display_name, "AutoMod".into());
        assert!(msg.has_id("automod_m1"));
        assert!(msg.words.contains(&Word::Button(Box::new(Button {
            text: "Allow".into(),
            color: [0, 255, 0],
            action: WordAction::AutoModAllow("m1".into()),
        }))));
        assert!(msg.words.contains(&Word::ChannelName("pajlada".into())));
        assert!(msg.words.iter().any(
            |w| matches!(w, Word::Mention(m) if m.text == "weeb123(Weeb):" && m.login == "weeb123")
        ));
        assert_eq!(
            state
                .channel(crate::AUTOMOD_CHANNEL)
                .unwrap()
                .messages
                .len(),
            1
        );
        // A mod allowed it: Allow/Deny grey out everywhere.
        let update: Value = serde_json::from_str(
            r#"{"broadcaster_user_login":"pajlada","message_id":"m1","status":"approved"}"#,
        )
        .unwrap();
        state.apply_eventsub("automod.message.update", &update, now());
        assert!(
            state
                .channel("pajlada")
                .unwrap()
                .messages
                .back()
                .unwrap()
                .disabled
        );
        assert!(state.channel(crate::AUTOMOD_CHANNEL).unwrap().messages[0].disabled);
    }

    #[test]
    fn suspicious_users() {
        let e: Value = serde_json::from_str(
            r#"{"broadcaster_user_login":"pajlada","user_login":"sus","user_name":"Sus","low_trust_status":"restricted","shared_ban_channel_ids":["1","2"],"types":["ban_evader_detector","shared_channel_ban"],"ban_evasion_evaluation":"likely","message":{"text":"hi there","fragments":[]}}"#,
        )
        .unwrap();
        let msg = suspicious_user_message(&e, now(), &HashMap::new()).unwrap();
        assert_eq!(
            msg.text,
            "Suspicious User: Restricted. Detected as likely ban evader. Banned in 2 shared channels Sus: hi there".into()
        );
        assert_eq!(msg.sender.display_name, "Suspicious User".into());
        assert!(msg.traits.restricted);
        let mut monitored = e.clone();
        monitored["low_trust_status"] = "active_monitoring".into();
        assert!(suspicious_user_message(&monitored, now(), &HashMap::new()).is_none());

        let update = |status: &str| {
            let e: Value = serde_json::from_str(&format!(
                r#"{{"broadcaster_user_login":"pajlada","moderator_user_login":"modguy","moderator_user_name":"ModGuy","user_login":"sus","user_name":"Sus","low_trust_status":"{status}"}}"#
            ))
            .unwrap();
            shown(&suspicious_user_update(&e, now(), &HashMap::new()))
        };
        assert_eq!(
            update("none"),
            "ModGuy removed Sus from the suspicious user list."
        );
        assert_eq!(
            update("active_monitoring"),
            "ModGuy added Sus as a monitored suspicious chatter."
        );
        assert_eq!(
            update("restricted"),
            "ModGuy added Sus as a restricted suspicious chatter."
        );
    }

    #[test]
    fn mentions_use_known_user_colors() {
        let colors = HashMap::from([("weeb123".to_owned(), [1, 2, 3])]);
        let e = event("vip", &format!("{{{USER}}}"));
        let ModerateOutcome::Message(m) =
            moderate(&e, now(), &ModerationOptions::default(), &colors)
        else {
            panic!()
        };
        assert!(m.words.iter().any(
            |w| matches!(w, Word::Mention(m) if m.color == Some([1, 2, 3]) && m.login == "weeb123")
        ));
        assert!(
            m.words
                .iter()
                .any(|w| matches!(w, Word::Mention(m) if m.color.is_none() && m.login == "modguy"))
        );
    }
}
