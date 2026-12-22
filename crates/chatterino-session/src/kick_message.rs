//! Turns Kick's messages and events into ours, worded as Chatterino7 has
//! them (`KickMessageBuilder.cpp`).

use std::sync::Arc;

use chatterino_core::platform::split_key;
use chatterino_core::site_chat::{SiteEmote, SiteMessage, SiteNotice, SiteReply, SiteUser};
use chatterino_core::split_header::localize_number;
use chatterino_core::{ChatState, ExternalBadge, Rgb, format_duration};
use chatterino_kick::content::{self, Segment};
use chatterino_kick::{Badge, BadgeKind, Channel, ChatMessage, Event, Modes, Sender, User, UserId};
use chatterino_providers::badges::{BadgeSource, SiteBadge};
use chatterino_providers::{ImageSet, kick_badges, site_badges};
use chatterino_twitch::RoomState;

/// Puts what happened into the chat `key`, which is the one of `about`.
/// `modes` are the ones it had until now.
pub fn apply(state: &mut ChatState, key: &str, event: Event, about: &Channel, modes: &mut Modes) {
    match event {
        Event::Message(message) => {
            if let Some(message) = convert(&message, about) {
                state.add_site_message(key, &message);
            }
        }
        Event::MessageDeleted { message_id } => {
            state.delete_site_message(key, &message_id);
        }
        Event::Cleared => state.clear_site_chat(key),
        Event::Banned(ban) => {
            let (by, user) = (Person::new(&ban.by), Person::new(&ban.user));
            let secs = ban.minutes.map(|minutes| minutes.saturating_mul(60));
            state.add_site_timeout(key, by.as_user(), user.as_user(), secs);
        }
        Event::Unbanned {
            user,
            by,
            was_permanent,
        } => {
            let (by, user) = (Person::new(&by), Person::new(&user));
            state.add_site_untimeout(key, by.as_user(), user.as_user(), was_permanent);
        }
        Event::Subscribed {
            name,
            months,
            message,
        } => {
            let notice = SiteNotice {
                text: format!("{name} subscribed for {}.", count(months, "month")),
                ..SiteNotice::default()
            };
            add_notice(state, key, &name, &message, &notice);
        }
        Event::Gifted {
            gifter,
            recipients,
            gifter_total,
        } => gifted(state, key, &gifter, &recipients, gifter_total),
        Event::RewardRedeemed { title, name, input } => {
            add_reward(state, key, &name, &input, ["redeemed", "Redeemed"], &title);
        }
        Event::KicksGifted {
            name,
            gift,
            amount,
            message,
        } => {
            let kicks = if amount == 1 { "Kick" } else { "Kicks" };
            let what = format!("{gift} ({} {kicks})", localize_number(amount));
            add_reward(state, key, &name, &message, ["gifted", "Gifted"], &what);
        }
        Event::Hosted { by, viewers } => {
            let viewers = count(viewers, "viewer");
            let line = format!("{by} hosted the stream with {viewers}.");
            state.add_site_line(key, &line, &[Person::named(&by).as_user()]);
        }
        Event::Pinned {
            by,
            message_id,
            content,
        } => {
            let text = content::plain_text(&content);
            state.add_site_pin(key, Person::named(&by).as_user(), &message_id, &text);
        }
        Event::Unpinned => state.add_site_line(key, "The pinned message was unpinned.", &[]),
        Event::ModesChanged(new) => {
            for line in mode_lines(modes, &new) {
                state.add_site_line(key, &line, &[]);
            }
            state.set_site_modes(key, room_state(&new));
            *modes = new;
        }
        // The first two are the channel's, not the chat's: see `kick.rs`.
        Event::WentLive { .. } | Event::WentOffline | Event::Other(_) => {}
    }
}

/// Adds what was written before joining, or while the chat was lost.
pub fn add_history(state: &mut ChatState, key: &str, messages: &[ChatMessage], about: &Channel) {
    let messages: Vec<_> = messages.iter().filter_map(|m| convert(m, about)).collect();
    state.add_site_history(key, &messages);
}

/// `None` for a message without text.
fn convert(message: &ChatMessage, about: &Channel) -> Option<SiteMessage> {
    let (text, emotes) = text_and_emotes(&message.content);
    if text.trim().is_empty() {
        return None;
    }
    let sender = &message.sender;
    let person = Person::new(&sender.user);
    Some(SiteMessage {
        id: message.id.clone(),
        user_id: person.id,
        login: person.login,
        name: person.name,
        color: sender.color,
        roles: roles(sender),
        badges: sender
            .badges
            .iter()
            .filter_map(|b| badge(b, about))
            .collect(),
        text,
        emotes,
        sent_at_ms: message.sent_at_ms,
        reply: message.reply.as_ref().map(|reply| SiteReply {
            message_id: reply.message_id.clone(),
            login: reply.author.to_lowercase(),
            name: reply.author.clone(),
            text: content::plain_text(&reply.content),
            ..SiteReply::default()
        }),
        notice: None,
    })
}

/// [`content::plain_text`], and where in it the emotes are.
fn text_and_emotes(content: &str) -> (String, Vec<SiteEmote>) {
    let (mut text, mut emotes) = (String::with_capacity(content.len()), Vec::new());
    let mut after_emote = false;
    for segment in content::segments(content) {
        let (piece, emote) = match segment {
            Segment::Text(text) => (text, None),
            Segment::Emote { id, name } => (name, Some(id)),
        };
        // An emote is a word of its own.
        let apart = text.is_empty()
            || text.ends_with(char::is_whitespace)
            || piece.starts_with(char::is_whitespace);
        if !apart && (after_emote || emote.is_some()) {
            text.push(' ');
        }
        let start = text.len();
        text.push_str(piece);
        if let Some(id) = emote {
            emotes.push(SiteEmote {
                range: start..text.len(),
                url: content::emote_url(id),
            });
        }
        after_emote = emote.is_some();
    }
    (text, emotes)
}

/// Someone a message or line names, as [`SiteUser`] borrows them.
struct Person {
    id: String,
    login: String,
    name: String,
}

impl Person {
    fn new(user: &User) -> Self {
        let id = Some(user.id).filter(|id| *id != UserId::default());
        Self {
            id: id.map(|id| id.to_string()).unwrap_or_default(),
            ..Self::named(&user.name)
        }
    }

    /// For events that only have the name.
    fn named(name: &str) -> Self {
        Self {
            id: String::new(),
            login: name.to_lowercase(),
            name: name.to_owned(),
        }
    }

    fn as_user(&self) -> SiteUser<'_> {
        SiteUser {
            id: &self.id,
            login: &self.login,
            name: &self.name,
        }
    }
}

/// Adds something `name` did that can come with a message of theirs.
fn add_notice(state: &mut ChatState, key: &str, name: &str, message: &str, notice: &SiteNotice) {
    let (text, emotes) = text_and_emotes(message);
    if text.is_empty() {
        state.add_site_notice(key, notice, &[Person::named(name).as_user()]);
        return;
    }
    let login = name.to_lowercase();
    let (user_id, color) = seen_before(state, key, &login).unwrap_or_default();
    let message = SiteMessage {
        user_id,
        login,
        name: name.to_owned(),
        color,
        text,
        emotes,
        notice: Some(notice.clone()),
        ..SiteMessage::default()
    };
    state.add_site_message(key, &message);
}

/// [`add_notice`] for what is highlighted like a redeemed reward. `verb`
/// is how the line reads after the name and, when there is a message below
/// that has the name, without it.
fn add_reward(
    state: &mut ChatState,
    key: &str,
    name: &str,
    message: &str,
    [after_name, alone]: [&str; 2],
    what: &str,
) {
    let text = if message.is_empty() {
        format!("{name} {after_name} {what}")
    } else {
        format!("{alone} {what}")
    };
    let notice = SiteNotice {
        text,
        reward: true,
        ..SiteNotice::default()
    };
    add_notice(state, key, name, message, &notice);
}

/// The user ID and name color of someone who wrote in this chat before,
/// for events that only have the name.
fn seen_before(state: &ChatState, key: &str, login: &str) -> Option<(String, Option<Rgb>)> {
    let mut messages = state.channel(key)?.messages.iter().rev();
    let message = messages.find(|m| m.sender_login() == Some(login) && m.user_id().is_some())?;
    let id = split_key(message.user_id()?).1.to_owned();
    Some((id, message.author_color))
}

fn gifted(state: &mut ChatState, key: &str, gifter: &str, recipients: &[String], total: u64) {
    let names = match recipients {
        [] => return,
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [first @ .., last] => format!("{}, and {last}", first.join(", ")),
    };
    let what = count(recipients.len() as u64, "subscription");
    let by = match gifter {
        "" => "An anonymous user",
        name => name,
    };
    let mut text = format!("{by} gifted {what} to {names}.");
    if total > 0 && !gifter.is_empty() {
        text += &format!(" They gifted {} in total.", count(total, "sub"));
    }
    let people: Vec<Person> = std::iter::once(gifter)
        .chain(recipients.iter().map(String::as_str))
        .map(Person::named)
        .collect();
    let users: Vec<_> = people.iter().map(Person::as_user).collect();
    let notice = SiteNotice {
        text,
        ..SiteNotice::default()
    };
    state.add_site_notice(key, &notice, &users);
}

/// `1 month`, `3 months`.
fn count(n: u64, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The modes as Twitch has them, for the split header and the wait after
/// a message.
pub fn room_state(modes: &Modes) -> RoomState {
    let followers = |minutes| i64::from(u32::try_from(minutes).unwrap_or(u32::MAX));
    RoomState {
        emote_only: Some(modes.emotes),
        subs_only: Some(modes.subscribers),
        slow: Some(modes.slow.unwrap_or(0)),
        followers_only: Some(modes.followers.map_or(-1, followers)),
        ..RoomState::default()
    }
}

/// A line for each mode that is not as it was
/// (`KickChatServer::onChatroomUpdatedEvent`).
fn mode_lines(old: &Modes, new: &Modes) -> Vec<String> {
    let line = |mode: &str, on: bool, secs: Option<u64>| {
        let length = secs.filter(|secs| *secs > 0).map(format_duration);
        let length = length.map(|l| format!(" ({l})")).unwrap_or_default();
        let done = if on { "enabled" } else { "disabled" };
        format!("{mode} mode{length} has been {done}.")
    };
    let mut lines = Vec::new();
    if new.subscribers != old.subscribers {
        lines.push(line("Subscribers", new.subscribers, None));
    }
    if new.emotes != old.emotes {
        lines.push(line("Emote-only", new.emotes, None));
    }
    if new.slow != old.slow {
        lines.push(line("Slow", new.slow.is_some(), new.slow));
    }
    if new.followers != old.followers {
        let secs = new.followers.map(|minutes| minutes.saturating_mul(60));
        lines.push(line("Followers-only", new.followers.is_some(), secs));
    }
    lines
}

/// Kick's role names in Twitch's words.
fn roles(sender: &Sender) -> Vec<String> {
    let role = |badge: &Badge| match &badge.kind {
        BadgeKind::Role { id, .. } => Some(match id.as_str() {
            "verified" => "partner".to_owned(),
            "sub_gifter" => "sub-gifter".to_owned(),
            other => other.to_owned(),
        }),
        BadgeKind::Image { .. } => None,
    };
    sender.badges.iter().filter_map(role).collect()
}

/// `KickBadges::lookup` and friends; `None` for a role that has no badge.
fn badge(badge: &Badge, about: &Channel) -> Option<Arc<ExternalBadge>> {
    use SiteBadge::{ChannelAuthority, GlobalAuthority, Subscription, Vanity};
    let (kind, name, url, tooltip) = match &badge.kind {
        BadgeKind::Image { url } => (
            Vanity,
            badge.title.as_str(),
            Some(url.clone()),
            badge.title.clone(),
        ),
        BadgeKind::Role { id, count } => {
            let shipped = || kick_badges::url(id);
            let (kind, url, tooltip) = match id.as_str() {
                "broadcaster" => (
                    ChannelAuthority,
                    Some(site_badges::BROADCASTER.to_owned()),
                    "Broadcaster",
                ),
                "moderator" => (
                    ChannelAuthority,
                    Some(site_badges::MODERATOR.to_owned()),
                    "Moderator",
                ),
                "vip" => (ChannelAuthority, shipped(), "VIP"),
                "staff" => (GlobalAuthority, shipped(), "Staff"),
                "founder" => (Subscription, shipped(), "Founder"),
                "subscriber" => (Subscription, shipped(), "Subscriber"),
                "sub_gifter" => (Vanity, shipped(), "Sub Gifter"),
                "bot" => (Vanity, shipped(), "Bot"),
                "og" => (Vanity, shipped(), "OG"),
                "sidekick" => (Vanity, shipped(), "Sidekick"),
                "trainwreckstv" => (Vanity, shipped(), "TrainwrecksTV"),
                "verified" => (Vanity, shipped(), "Verified"),
                _ => return None,
            };
            // The images that depend on for how long or how many.
            let (own, own_tooltip) = match id.as_str() {
                "subscriber" => (
                    about.subscriber_badge(*count).map(str::to_owned),
                    match count {
                        1 => "1-Month Subscriber".to_owned(),
                        months => format!("{months}-Months Subscriber"),
                    },
                ),
                "sub_gifter" => (
                    kick_badges::gifter_url(*count),
                    format!("Gifted {}", self::count(u64::from(*count), "sub")),
                ),
                _ => (None, String::new()),
            };
            match own {
                Some(own) => (kind, id.as_str(), Some(own), own_tooltip),
                None => (kind, id.as_str(), url, tooltip.to_owned()),
            }
        }
    };
    Some(Arc::new(ExternalBadge {
        source: BadgeSource::Site(kind),
        name: format!("kick:{name}"),
        id: name.to_owned(),
        images: ImageSet::fitted(url?, 18.0),
        static_images: None,
        tooltip,
        background: None,
    }))
}

#[cfg(test)]
mod tests {
    use chatterino_core::words::Word;
    use chatterino_kick::{Ban, Reply};

    use super::*;

    const KEY: &str = "kick:xqc";

    fn user(name: &str, id: u64) -> User {
        User {
            id: UserId(id),
            name: name.to_owned(),
            slug: name.to_lowercase(),
        }
    }

    fn message(id: &str, name: &str, content: &str) -> ChatMessage {
        ChatMessage {
            id: id.to_owned(),
            sender: Sender {
                user: user(name, 7),
                color: Some([1, 2, 3]),
                badges: Vec::new(),
            },
            content: content.to_owned(),
            ..ChatMessage::default()
        }
    }

    fn role(id: &str, count: u32) -> Badge {
        Badge {
            kind: BadgeKind::Role {
                id: id.to_owned(),
                count,
            },
            title: id.to_owned(),
        }
    }

    fn state() -> ChatState {
        let mut state = ChatState::default();
        state.open(KEY);
        state
    }

    fn plain(words: &[Word]) -> String {
        let words = words.iter().map(|word| match word {
            Word::Mention(m) => {
                let space = if m.trailing_space { " " } else { "" };
                format!("{}{space}", m.text)
            }
            other => format!("{} ", other.plain("").unwrap_or_default()),
        });
        words.collect::<String>().trim_end().to_owned()
    }

    /// The line above the last message, and its text.
    fn last(state: &ChatState) -> (String, String) {
        let last = state.channel(KEY).unwrap().messages.back().unwrap();
        let above = last.rare.header.as_ref();
        let above = above.map(|h| plain(&h.words)).unwrap_or_default();
        (above, last.text.to_string())
    }

    /// The line `event` puts in the chat, or above its message.
    fn line(event: Event) -> (String, String) {
        let mut state = state();
        let mut modes = Modes::default();
        apply(&mut state, KEY, event, &Channel::default(), &mut modes);
        last(&state)
    }

    #[test]
    fn a_message_has_its_emotes_and_reply() {
        let mut m = message("1", "Bob_B", "hé[emote:37226:KEKW][emote:1:x] ok");
        m.reply = Some(Reply {
            message_id: "0".to_owned(),
            author: "Al".to_owned(),
            content: "look [emote:1:x]".to_owned(),
        });
        let shown = convert(&m, &Channel::default()).unwrap();
        assert_eq!(shown.text, "hé KEKW x ok");
        assert_eq!(shown.text, content::plain_text(&m.content));
        let emotes: Vec<_> = shown
            .emotes
            .iter()
            .map(|e| (&shown.text[e.range.clone()], e.url.clone()))
            .collect();
        assert_eq!(
            emotes,
            [
                ("KEKW", content::emote_url(37226)),
                ("x", content::emote_url(1))
            ]
        );
        assert_eq!(
            (shown.login.as_str(), shown.user_id.as_str()),
            ("bob_b", "7")
        );
        let reply = shown.reply.unwrap();
        assert_eq!(
            (reply.login.as_str(), reply.text.as_str()),
            ("al", "look x")
        );
        assert!(convert(&message("2", "Bob", " "), &Channel::default()).is_none());
    }

    #[test]
    fn badges_say_what_they_are_and_which_setting_hides_them() {
        use SiteBadge::{ChannelAuthority, GlobalAuthority, Subscription, Vanity};
        let about = Channel {
            subscriber_badges: vec![(1, "https://k/1".to_owned()), (3, "https://k/3".to_owned())],
            ..Channel::default()
        };
        let level = Badge {
            kind: BadgeKind::Image {
                url: "https://k/level".to_owned(),
            },
            title: "Level 41".to_owned(),
        };
        let mut m = message("1", "Bob", "hi");
        m.sender.badges = vec![
            role("moderator", 0),
            role("staff", 0),
            role("subscriber", 5),
            role("sub_gifter", 25),
            role("new_kind", 0),
            level,
        ];
        let shown = convert(&m, &about).unwrap();
        let badges: Vec<_> = shown
            .badges
            .iter()
            .map(|b| (b.source, b.tooltip.as_str()))
            .collect();
        assert_eq!(
            badges,
            [
                (BadgeSource::Site(ChannelAuthority), "Moderator"),
                (BadgeSource::Site(GlobalAuthority), "Staff"),
                (BadgeSource::Site(Subscription), "5-Months Subscriber"),
                (BadgeSource::Site(Vanity), "Gifted 25 subs"),
                (BadgeSource::Site(Vanity), "Level 41"),
            ]
        );
        assert_eq!(shown.roles[2..4], ["subscriber", "sub-gifter"]);
        assert_eq!(
            badge(&role("subscriber", 5), &about).unwrap().images,
            ImageSet::fitted("https://k/3".to_owned(), 18.0)
        );
    }

    #[test]
    fn events_read_as_in_chatterino7() {
        let gifted = |gifter: &str, recipients: &[&str], gifter_total| Event::Gifted {
            gifter: gifter.to_owned(),
            recipients: recipients.iter().map(|r| (*r).to_owned()).collect(),
            gifter_total,
        };
        for (event, wanted) in [
            (
                Event::Subscribed {
                    name: "Bob".to_owned(),
                    months: 1,
                    message: String::new(),
                },
                "Bob subscribed for 1 month.",
            ),
            (
                gifted("Bob", &["Al", "Cy", "Di"], 12),
                "Bob gifted 3 subscriptions to Al, Cy, and Di. They gifted 12 subs in total.",
            ),
            (
                gifted("", &["Al", "Cy"], 2),
                "An anonymous user gifted 2 subscriptions to Al and Cy.",
            ),
            (
                Event::RewardRedeemed {
                    title: "Hydrate".to_owned(),
                    name: "Bob".to_owned(),
                    input: String::new(),
                },
                "Bob redeemed Hydrate",
            ),
            (
                Event::KicksGifted {
                    name: "Bob".to_owned(),
                    gift: "Rage Quit".to_owned(),
                    amount: 1500,
                    message: String::new(),
                },
                "Bob gifted Rage Quit (1,500 Kicks)",
            ),
            (
                Event::Hosted {
                    by: "Bob".to_owned(),
                    viewers: 1,
                },
                "Bob hosted the stream with 1 viewer.",
            ),
            (
                Event::Pinned {
                    by: "Bob".to_owned(),
                    message_id: "1".to_owned(),
                    content: "read [emote:1:this]".to_owned(),
                },
                "Bob pinned read this",
            ),
            (Event::Unpinned, "The pinned message was unpinned."),
            (
                Event::Banned(Ban {
                    user: user("Al", 1),
                    by: user("Bob", 2),
                    minutes: Some(5),
                }),
                "Bob timed out Al for 5m.",
            ),
        ] {
            assert_eq!(line(event), (String::new(), wanted.to_owned()));
        }
    }

    #[test]
    fn what_comes_with_a_message_is_said_above_it() {
        let mut state = state();
        let about = Channel::default();
        let mut run = |event| {
            apply(&mut state, KEY, event, &about, &mut Modes::default());
            last(&state)
        };
        run(Event::Message(Box::new(message("1", "Bob", "hi"))));
        let shown = run(Event::RewardRedeemed {
            title: "Hydrate".to_owned(),
            name: "Bob".to_owned(),
            input: "drink [emote:1:up]".to_owned(),
        });
        assert_eq!(shown, ("Redeemed Hydrate".into(), "drink up".into()));
        let shown = run(Event::Subscribed {
            name: "Bob".to_owned(),
            months: 3,
            message: "gg".to_owned(),
        });
        assert_eq!(shown, ("Bob subscribed for 3 months.".into(), "gg".into()));
        // These events only have a name; the rest is from Bob's message.
        for m in &state.channel(KEY).unwrap().messages {
            assert_eq!(m.user_id(), Some("kick:7"));
            assert_eq!(m.author_color, Some([1, 2, 3]));
        }
    }

    #[test]
    fn only_modes_that_changed_are_told() {
        let mut state = state();
        let mut modes = Modes {
            emotes: true,
            slow: Some(5),
            ..Modes::default()
        };
        let new = Modes {
            slow: Some(5),
            followers: Some(10),
            subscribers: true,
            emotes: false,
        };
        let about = Channel::default();
        for _ in 0..2 {
            let event = Event::ModesChanged(new.clone());
            apply(&mut state, KEY, event, &about, &mut modes);
        }
        let messages = &state.channel(KEY).unwrap().messages;
        let lines: Vec<_> = messages.iter().map(|m| &*m.text).collect();
        assert_eq!(
            lines,
            [
                "Subscribers mode has been enabled.",
                "Emote-only mode has been disabled.",
                "Followers-only mode (10m) has been enabled.",
            ]
        );
        assert_eq!(modes, new);
    }
}
