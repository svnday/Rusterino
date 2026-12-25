//! What happens in a chat, parsed from Kick's JSON.
//!
//! The feed is undocumented and changes without notice, so parsing is
//! forgiving: a missing or oddly typed field gives an empty value instead
//! of losing the message, and only an event without its essential part (a
//! message without an ID or sender, a ban without a user) is dropped.

use serde_json::Value;

use crate::site::{Livestream, parse_livestream};

/// A person's number on Kick; 0 if Kick didn't say. A channel and its chat
/// have numbers of their own, so this has its own type: a mod action must
/// never get one of those.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UserId(pub u64);

impl std::fmt::Display for UserId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A person, as events name them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct User {
    pub id: UserId,
    /// As shown, e.g. `xQc`.
    pub name: String,
    pub slug: String,
}

/// Who wrote a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sender {
    pub user: User,
    /// `#rrggbb` as RGB.
    pub color: Option<[u8; 3]>,
    /// In the order Kick shows them.
    pub badges: Vec<Badge>,
}

impl Sender {
    fn has(&self, wanted: &str) -> bool {
        self.badges
            .iter()
            .any(|b| matches!(&b.kind, BadgeKind::Role { id, .. } if id == wanted))
    }

    pub fn is_broadcaster(&self) -> bool {
        self.has("broadcaster")
    }

    pub fn is_moderator(&self) -> bool {
        self.has("moderator")
    }

    pub fn is_vip(&self) -> bool {
        self.has("vip")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub kind: BadgeKind,
    /// For the tooltip, e.g. `Moderator` or `Level 41`.
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BadgeKind {
    /// A badge Kick only names, such as `moderator`, `vip`, `og`,
    /// `subscriber` or `sub_gifter`. `count` is the months subscribed or
    /// subs gifted.
    Role { id: String, count: u32 },
    /// A cosmetic badge with its own image (levels and such).
    Image { url: String },
}

/// The message a reply answers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    pub message_id: String,
    pub author: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatMessage {
    pub id: String,
    pub sender: Sender,
    /// With emotes inline; see [`crate::content::segments`].
    pub content: String,
    pub sent_at_ms: Option<i64>,
    pub reply: Option<Reply>,
}

/// A timeout or ban.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ban {
    pub user: User,
    pub by: User,
    /// `None` is a permanent ban. Kick counts in whole minutes.
    pub minutes: Option<u64>,
}

/// Chat modes, with their durations where they have one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Modes {
    /// Seconds between messages.
    pub slow: Option<u64>,
    /// Minutes one must have followed.
    pub followers: Option<u64>,
    pub subscribers: bool,
    pub emotes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Message(Box<ChatMessage>),
    MessageDeleted {
        message_id: String,
    },
    /// A moderator cleared the chat.
    Cleared,
    Banned(Ban),
    Unbanned {
        user: User,
        by: User,
        /// It was a ban, not a timeout.
        was_permanent: bool,
    },
    Subscribed {
        name: String,
        months: u64,
        message: String,
    },
    Gifted {
        /// Empty for an anonymous gift.
        gifter: String,
        recipients: Vec<String>,
        /// All subs they ever gifted here; 0 if unknown.
        gifter_total: u64,
    },
    Pinned {
        by: String,
        message_id: String,
        content: String,
    },
    Unpinned,
    RewardRedeemed {
        title: String,
        name: String,
        input: String,
    },
    /// Kicks, Kick's paid currency.
    KicksGifted {
        name: String,
        gift: String,
        amount: u64,
        message: String,
    },
    Hosted {
        by: String,
        viewers: u64,
    },
    ModesChanged(Modes),
    WentLive(Livestream),
    WentOffline,
    /// An event this app doesn't use.
    Other(String),
}

/// Laravel's class prefix on the names of most events.
const PREFIX: &str = "App\\Events\\";

/// Parses one event. `None` if it lacks what makes it usable.
pub fn parse(name: &str, data: &Value) -> Option<Event> {
    let name = name.strip_prefix(PREFIX).unwrap_or(name);
    Some(match name {
        "ChatMessageEvent" => Event::Message(Box::new(parse_message(data)?)),
        "MessageDeletedEvent" => Event::MessageDeleted {
            message_id: required(&data["message"]["id"])?,
        },
        "ChatroomClearEvent" => Event::Cleared,
        "UserBannedEvent" => Event::Banned(parse_ban(data)?),
        "UserUnbannedEvent" => Event::Unbanned {
            user: parse_target(&data["user"])?,
            by: parse_user(&data["unbanned_by"]),
            was_permanent: flag(&data["permanent"]),
        },
        "SubscriptionEvent" => Event::Subscribed {
            name: required(&data["username"])?,
            months: number(&data["months"]).unwrap_or(1),
            message: text(&data["custom_message"]),
        },
        "GiftedSubscriptionsEvent" => Event::Gifted {
            gifter: text(&data["gifter_username"]),
            recipients: items(&data["gifted_usernames"])
                .iter()
                .filter_map(required)
                .collect(),
            gifter_total: number(&data["gifter_total"]).unwrap_or(0),
        },
        "PinnedMessageCreatedEvent" => {
            let message = &data["message"];
            let content = match text(&message["content"]) {
                content if content.is_empty() => text(&message["text"]),
                content => content,
            };
            Event::Pinned {
                by: text(&data["pinnedBy"]["username"]),
                message_id: text(&message["id"]),
                content,
            }
        }
        "PinnedMessageDeletedEvent" => Event::Unpinned,
        "RewardRedeemedEvent" => Event::RewardRedeemed {
            title: text(&data["reward_title"]),
            name: required(&data["username"])?,
            input: text(&data["user_input"]),
        },
        "KicksGifted" => Event::KicksGifted {
            name: required(&data["sender"]["username"])?,
            gift: text(&data["gift"]["name"]),
            amount: number(&data["gift"]["amount"]).unwrap_or(0),
            message: text(&data["message"]),
        },
        "StreamHostEvent" => Event::Hosted {
            by: required(&data["host_username"])?,
            viewers: number(&data["number_viewers"]).unwrap_or(0),
        },
        "ChatroomUpdatedEvent" => Event::ModesChanged(parse_modes(data)),
        "StreamerIsLive" => Event::WentLive(parse_livestream(&data["livestream"])),
        "StopStreamBroadcast" => Event::WentOffline,
        other => Event::Other(other.to_owned()),
    })
}

/// A chat message, from the feed or from the history. `None` too for the
/// odd entry of another kind (such as `celebration`) that says nothing.
pub(crate) fn parse_message(data: &Value) -> Option<ChatMessage> {
    let content = text(&data["content"]);
    let is_message = matches!(data["type"].as_str(), None | Some("message" | "reply"));
    if content.is_empty() && !is_message {
        return None;
    }
    let sender = &data["sender"];
    let user = parse_target(sender)?;
    // The history has the metadata as JSON in a string.
    let unpacked;
    let metadata = match &data["metadata"] {
        Value::String(json) => {
            unpacked = serde_json::from_str(json).unwrap_or_default();
            &unpacked
        }
        other => other,
    };
    let reply = required(&metadata["original_message"]["id"]).map(|message_id| Reply {
        message_id,
        author: text(&metadata["original_sender"]["username"]),
        content: text(&metadata["original_message"]["content"]),
    });
    let identity = &sender["identity"];
    Some(ChatMessage {
        id: required(&data["id"])?,
        sender: Sender {
            user,
            color: color(&identity["color"]),
            badges: parse_badges(identity),
        },
        content,
        sent_at_ms: time_ms(&data["created_at"]),
        reply,
    })
}

/// The chosen image badges, then the role badges, each in Kick's order.
fn parse_badges(identity: &Value) -> Vec<Badge> {
    let sorted = |list: &Value| {
        let mut list: Vec<Value> = items(list).to_vec();
        list.sort_by_key(|b| number(&b["sort_order"]).unwrap_or(0));
        list
    };
    let images = sorted(&identity["badges_v2"])
        .into_iter()
        .filter(|b| flag(&b["selected"]))
        .filter_map(|b| {
            let name = text(&b["name"]);
            let title = match number(&b["metadata"]["level"]) {
                Some(level) if name == "level" => format!("Level {level}"),
                _ => name,
            };
            let url = required(&b["image_url"]).filter(|u| u.starts_with("https://"))?;
            Some(Badge {
                kind: BadgeKind::Image { url },
                title,
            })
        });
    let roles = sorted(&identity["badges"]).into_iter().filter_map(|b| {
        let count = number(&b["count"]).unwrap_or(1);
        Some(Badge {
            kind: BadgeKind::Role {
                id: required(&b["type"])?,
                count: count.try_into().unwrap_or(u32::MAX),
            },
            title: text(&b["text"]),
        })
    });
    images.chain(roles).collect()
}

fn parse_ban(data: &Value) -> Option<Ban> {
    let minutes = if flag(&data["permanent"]) {
        None
    } else {
        // Never show a timeout as a ban: without a duration, count from the
        // end time, and call anything else one minute.
        Some(
            number(&data["duration"])
                .filter(|minutes| *minutes != 0)
                .or_else(|| {
                    let left = time_ms(&data["expires_at"])? - now_ms();
                    u64::try_from(left).ok().map(|ms| (ms + 30_000) / 60_000)
                })
                .unwrap_or(1)
                .max(1),
        )
    };
    Some(Ban {
        user: parse_target(&data["user"])?,
        by: parse_user(&data["banned_by"]),
        minutes,
    })
}

/// The modes as `ChatroomUpdatedEvent` has them.
fn parse_modes(data: &Value) -> Modes {
    let on = |mode: &str| flag(&data[mode]["enabled"]);
    let duration =
        |mode: &str, field: &str| on(mode).then(|| number(&data[mode][field]).unwrap_or_default());
    Modes {
        slow: duration("slow_mode", "message_interval"),
        followers: duration("followers_mode", "min_duration"),
        subscribers: on("subscribers_mode"),
        emotes: on("emotes_mode"),
    }
}

fn parse_user(data: &Value) -> User {
    User {
        id: UserId(number(&data["id"]).unwrap_or(0)),
        name: text(&data["username"]),
        slug: text(&data["slug"]),
    }
}

/// A user an action can be aimed at, so one with an ID and a name.
fn parse_target(data: &Value) -> Option<User> {
    let user = parse_user(data);
    (user.id != UserId(0) && !user.name.is_empty()).then_some(user)
}

// ------------------------------------------------------------------ fields

/// A number, which Kick sometimes writes as a string.
pub(crate) fn number(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Like `QString::simplified`: runs of whitespace become one space, so
/// nothing can break out of its line.
pub(crate) fn text(value: &Value) -> String {
    let text = value.as_str().unwrap_or_default();
    let mut out = String::with_capacity(text.len());
    for word in text.split(|c: char| c.is_whitespace() || c.is_control()) {
        if !word.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
    }
    out
}

/// A non-empty string.
pub(crate) fn required(value: &Value) -> Option<String> {
    Some(text(value)).filter(|t| !t.is_empty())
}

/// A bool, which some answers have as 0 or 1.
pub(crate) fn flag(value: &Value) -> bool {
    value.as_bool().unwrap_or(value.as_u64() == Some(1))
}

pub(crate) fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn color(value: &Value) -> Option<[u8; 3]> {
    let hex = value.as_str()?.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

/// Milliseconds since 1970 of `2026-12-22T02:59:59Z` or, as the website's
/// older answers have it, `2026-12-22 02:59:59` (UTC).
pub(crate) fn time_ms(value: &Value) -> Option<i64> {
    let text = value.as_str()?;
    chrono::DateTime::parse_from_rfc3339(text)
        .map(|t| t.timestamp_millis())
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S")
                .map(|t| t.and_utc().timestamp_millis())
        })
        .ok()
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn message() -> Value {
        json!({
            "id": "01a29bb1-03a0-7762-b2b3-cb688ed20bd4",
            "chatroom_id": 668,
            "content": "hello  [emote:37226:KEKW]\nworld",
            "type": "message",
            "created_at": "2026-12-22T02:59:59Z",
            "sender": {
                "id": 42,
                "username": "Some_One",
                "slug": "some-one",
                "identity": {
                    "color": "#93EBE0",
                    "badges": [
                        {"type": "subscriber", "text": "Subscriber", "count": 8, "sort_order": 9},
                        {"type": "moderator", "text": "Moderator", "sort_order": 2}
                    ],
                    "badges_v2": [
                        {"name": "Ghost", "badge_type": "global", "image_url": "https://ext.cdn.kick.com/g.png",
                         "selected": true, "sort_order": 4},
                        {"name": "level", "badge_type": "global", "image_url": "https://ext.cdn.kick.com/41.png",
                         "selected": true, "metadata": {"level": 41}, "sort_order": 1},
                        {"name": "Hidden", "image_url": "https://ext.cdn.kick.com/h.png", "selected": false}
                    ]
                }
            },
            "metadata": {"message_ref": "x"}
        })
    }

    #[test]
    fn chat_message() {
        let Some(Event::Message(m)) = parse("App\\Events\\ChatMessageEvent", &message()) else {
            panic!("not a message");
        };
        assert_eq!(m.id, "01a29bb1-03a0-7762-b2b3-cb688ed20bd4");
        assert_eq!(m.content, "hello [emote:37226:KEKW] world");
        assert_eq!(m.sent_at_ms, Some(1_797_908_399_000));
        assert_eq!(m.sender.user.id, UserId(42));
        assert_eq!(m.sender.user.name, "Some_One");
        assert_eq!(m.sender.color, Some([0x93, 0xEB, 0xE0]));
        let titles: Vec<_> = m.sender.badges.iter().map(|b| b.title.as_str()).collect();
        assert_eq!(titles, ["Level 41", "Ghost", "Moderator", "Subscriber"]);
        assert!(m.sender.is_moderator());
        assert!(!m.sender.is_broadcaster());
        assert_eq!(
            m.sender.badges[3].kind,
            BadgeKind::Role {
                id: "subscriber".into(),
                count: 8
            }
        );
        assert_eq!(m.reply, None);
    }

    #[test]
    fn replies_from_the_feed_and_the_history() {
        let metadata = json!({
            "original_message": {"id": "abc", "content": "first\nline"},
            "original_sender": {"id": 7, "username": "Other"},
            "message_ref": "x"
        });
        let mut feed = message();
        feed["type"] = json!("reply");
        feed["metadata"] = metadata.clone();
        let mut history = feed.clone();
        history["metadata"] = json!(metadata.to_string());
        let reply = parse_message(&feed).unwrap().reply.unwrap();
        assert_eq!(reply.message_id, "abc");
        assert_eq!(reply.author, "Other");
        assert_eq!(reply.content, "first line");
        assert_eq!(parse_message(&history).unwrap().reply, Some(reply));
    }

    #[test]
    fn a_message_needs_an_id_and_a_sender() {
        for path in ["id", "sender"] {
            let mut data = message();
            data[path] = Value::Null;
            assert_eq!(parse("ChatMessageEvent", &data), None, "{path}");
        }
        // Everything else may be missing.
        let bare = json!({"id": "a", "sender": {"id": "42", "username": "x"}});
        let m = parse_message(&bare).unwrap();
        assert_eq!(m.sender.user.id, UserId(42));
        assert_eq!(m.content, "");
    }

    #[test]
    fn entries_that_say_nothing() {
        let mut data = message();
        data["type"] = json!("celebration");
        assert!(parse_message(&data).is_some());
        data["content"] = json!("");
        assert_eq!(parse("ChatMessageEvent", &data), None);
    }

    #[test]
    fn bans_and_timeouts() {
        let mut data = json!({
            "id": "1",
            "user": {"id": 5, "username": "Bad", "slug": "bad"},
            "banned_by": {"id": 6, "username": "Mod", "slug": "mod"},
            "permanent": false,
            "duration": 10,
            "expires_at": "2026-12-22T03:10:00+00:00"
        });
        let ban = |data: &Value| match parse("App\\Events\\UserBannedEvent", data) {
            Some(Event::Banned(ban)) => ban,
            other => panic!("{other:?}"),
        };
        let timeout = ban(&data);
        assert_eq!(timeout.minutes, Some(10));
        assert_eq!((timeout.user.id, timeout.by.id), (UserId(5), UserId(6)));

        // Without a duration, the end time tells. The clocks may differ a
        // little.
        for (missing, skew) in [(Value::Null, 20), (json!(0), -20)] {
            let end = chrono::Utc::now() + chrono::TimeDelta::seconds(600 + skew);
            data["duration"] = missing;
            data["expires_at"] = json!(end.to_rfc3339());
            assert_eq!(ban(&data).minutes, Some(10));
        }
        data["expires_at"] = Value::Null;
        assert_eq!(ban(&data).minutes, Some(1));

        data["permanent"] = json!(true);
        assert_eq!(ban(&data).minutes, None);

        data["user"]["id"] = Value::Null;
        assert_eq!(parse("UserBannedEvent", &data), None);

        let unban = json!({
            "user": {"id": 5, "username": "Bad"},
            "unbanned_by": {"id": 6, "username": "Mod"},
            "permanent": true
        });
        assert!(matches!(
            parse("UserUnbannedEvent", &unban),
            Some(Event::Unbanned { user, was_permanent: true, .. }) if user.id == UserId(5)
        ));
    }

    #[test]
    fn modes() {
        let data = json!({
            "id": 668,
            "slow_mode": {"enabled": true, "message_interval": 5},
            "subscribers_mode": {"enabled": false},
            "followers_mode": {"enabled": true, "min_duration": 0},
            "emotes_mode": {"enabled": true}
        });
        assert_eq!(
            parse("App\\Events\\ChatroomUpdatedEvent", &data),
            Some(Event::ModesChanged(Modes {
                slow: Some(5),
                followers: Some(0),
                subscribers: false,
                emotes: true,
            }))
        );
    }

    #[test]
    fn notices() {
        let cases = [
            (
                "MessageDeletedEvent",
                json!({"id": "x", "message": {"id": "m1"}}),
                Event::MessageDeleted {
                    message_id: "m1".into(),
                },
            ),
            ("ChatroomClearEvent", json!({"id": "x"}), Event::Cleared),
            (
                "SubscriptionEvent",
                json!({"username": "A", "months": 3, "custom_message": null}),
                Event::Subscribed {
                    name: "A".into(),
                    months: 3,
                    message: String::new(),
                },
            ),
            (
                "GiftedSubscriptionsEvent",
                json!({"gifter_username": "A", "gifted_usernames": ["B", "C"], "gifter_total": 12}),
                Event::Gifted {
                    gifter: "A".into(),
                    recipients: vec!["B".into(), "C".into()],
                    gifter_total: 12,
                },
            ),
            (
                "PinnedMessageCreatedEvent",
                json!({"message": {"id": "m1", "content": "read this"}, "pinnedBy": {"username": "Mod"}}),
                Event::Pinned {
                    by: "Mod".into(),
                    message_id: "m1".into(),
                    content: "read this".into(),
                },
            ),
            ("PinnedMessageDeletedEvent", json!([]), Event::Unpinned),
            (
                "StreamHostEvent",
                json!({"host_username": "A", "number_viewers": 7}),
                Event::Hosted {
                    by: "A".into(),
                    viewers: 7,
                },
            ),
            (
                "StreamerIsLive",
                json!({"livestream": {
                    "id": 31, "channel_id": 668, "session_title": "Blitz\nchess",
                    "source": null, "created_at": "2026-12-22T00:05:21.000000Z"
                }}),
                Event::WentLive(Livestream {
                    id: Some(31),
                    title: "Blitz chess".into(),
                    viewers: 0,
                    started_at_ms: Some(1_797_897_921_000),
                }),
            ),
            (
                "KicksGifted",
                json!({"sender": {"username": "A"}, "gift": {"name": "Rose", "amount": 10}, "message": "gg"}),
                Event::KicksGifted {
                    name: "A".into(),
                    gift: "Rose".into(),
                    amount: 10,
                    message: "gg".into(),
                },
            ),
            (
                "RewardRedeemedEvent",
                json!({"reward_title": "Hydrate\nnow", "username": "A", "user_input": ""}),
                Event::RewardRedeemed {
                    title: "Hydrate now".into(),
                    name: "A".into(),
                    input: String::new(),
                },
            ),
            (
                "SomethingNew",
                json!({}),
                Event::Other("SomethingNew".into()),
            ),
        ];
        for (name, data, expected) in cases {
            assert_eq!(
                parse(&format!("App\\Events\\{name}"), &data),
                Some(expected)
            );
        }
    }

    #[test]
    fn odd_values() {
        assert_eq!(color(&json!("#12345")), None);
        assert_eq!(color(&json!("#+12345")), None);
        assert_eq!(color(&json!("red")), None);
        assert_eq!(number(&json!("17")), Some(17));
        assert_eq!(number(&json!(-1)), None);
        assert_eq!(
            time_ms(&json!("2026-12-22 02:59:59")),
            time_ms(&json!("2026-12-22T02:59:59Z"))
        );
        assert_eq!(text(&json!(" a\u{0}\r\n b\t")), "a b");
    }
}
