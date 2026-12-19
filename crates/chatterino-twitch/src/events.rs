//! Typed Twitch chat events built from raw IRC messages.
//!
//! Reference: <https://dev.twitch.tv/docs/chat/irc/> and the C++
//! implementation in `src/providers/twitch/IrcMessageHandler.cpp`.

use chatterino_irc::IrcMessage;

/// An RGB color, as sent in the `color` tag (`#RRGGBB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    /// Parses `#RRGGBB`. Returns `None` for an empty or malformed value
    /// (users who never picked a color send an empty tag).
    pub fn parse_hex(value: &str) -> Option<Self> {
        let hex = value.strip_prefix('#')?;
        if hex.len() != 6 || !hex.is_ascii() {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Self {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
        })
    }
}

/// A chat badge such as `moderator/1` or `subscriber/12`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Badge {
    pub name: String,
    pub version: String,
}

impl Badge {
    /// Parses a `badges` or `badge-info` tag value.
    pub fn parse_list(value: &str) -> Vec<Self> {
        value
            .split(',')
            .filter(|b| !b.is_empty())
            .map(|b| match b.split_once('/') {
                Some((name, version)) => Self {
                    name: name.to_owned(),
                    version: version.to_owned(),
                },
                None => Self {
                    name: b.to_owned(),
                    version: String::new(),
                },
            })
            .collect()
    }
}

/// Where a Twitch emote appears in a message's text.
///
/// `start` and `end` are inclusive indices counted in Unicode code points
/// (`char`s), which is how Twitch counts them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EmoteRange {
    pub id: String,
    pub start: usize,
    pub end: usize,
}

impl EmoteRange {
    /// Parses an `emotes` tag value like `25:0-4,12-16/1902:6-10`. The result
    /// is sorted by position. Malformed entries are skipped.
    pub fn parse_list(value: &str) -> Vec<Self> {
        let mut ranges: Vec<Self> = value
            .split('/')
            .filter_map(|entry| entry.split_once(':'))
            .flat_map(|(id, positions)| {
                positions.split(',').filter_map(move |pos| {
                    let (start, end) = pos.split_once('-')?;
                    let start = start.parse().ok()?;
                    let end = end.parse().ok()?;
                    (start <= end).then(|| Self {
                        id: id.to_owned(),
                        start,
                        end,
                    })
                })
            })
            .collect();
        ranges.sort_by_key(|r| r.start);
        ranges
    }

    /// Prefix of [`EmoteRange::id`] for a Twitch GIF (power-up) instead
    /// of an emote; the rest is the GIPHY id.
    pub const GIF_PREFIX: &'static str = "gif:";

    /// Parses the `emotes` tag and the `gifs` tag
    /// (`parseTwitchOccurrences`), sorted by position. A `gifs` entry is
    /// `<start>-<end>|<giphy id>|<url>`; it becomes a range whose id is
    /// [`EmoteRange::GIF_PREFIX`] and the GIPHY id.
    pub fn parse_with_gifs(emotes: &str, gifs: &str) -> Vec<Self> {
        let mut ranges = Self::parse_list(emotes);
        if gifs.is_empty() {
            return ranges;
        }
        ranges.extend(gifs.split(',').filter_map(|entry| {
            let (range, rest) = entry.split_once('|')?;
            let (id, link) = rest.split_once('|')?;
            if id.is_empty() || link.is_empty() {
                return None;
            }
            let (start, end) = range.split_once('-')?;
            let (start, end) = (start.parse().ok()?, end.parse().ok()?);
            (start <= end).then(|| Self {
                id: format!("{}{id}", Self::GIF_PREFIX),
                start,
                end,
            })
        }));
        ranges.sort_by_key(|r| r.start);
        ranges
    }

    /// The GIPHY id of a Twitch GIF range.
    pub fn gif_id(&self) -> Option<&str> {
        self.id.strip_prefix(Self::GIF_PREFIX)
    }

    /// The emote's name as it appears in `text`, if the range fits.
    pub fn name_in<'a>(&self, text: &'a str) -> Option<&'a str> {
        let mut indices = text.char_indices().map(|(i, _)| i).chain([text.len()]);
        let start = indices.nth(self.start)?;
        let end = indices.nth(self.end - self.start)?;
        text.get(start..end)
    }
}

/// The parent of a reply, from the `reply-parent-*` tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyParent {
    pub message_id: String,
    /// `reply-thread-parent-msg-id`: the thread's first message.
    pub thread_id: Option<String>,
    /// `reply-parent-user-id`.
    pub user_id: Option<String>,
    pub user_login: String,
    pub display_name: String,
    pub text: String,
}

/// A chat message (`PRIVMSG`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    /// Channel login, without the `#`.
    pub channel: String,
    pub room_id: Option<String>,
    pub id: Option<String>,
    pub sender_login: String,
    pub sender_id: Option<String>,
    /// The display name, falling back to the login when the tag is empty.
    pub display_name: String,
    pub color: Option<Color>,
    pub badges: Vec<Badge>,
    pub badge_info: Vec<Badge>,
    pub emotes: Vec<EmoteRange>,
    /// The message text, with the `/me` wrapper removed for actions.
    pub text: String,
    /// Whether this was a `/me` action.
    pub is_action: bool,
    pub bits: Option<u64>,
    /// Server timestamp in milliseconds since the Unix epoch.
    pub timestamp_ms: Option<i64>,
    pub reply_parent: Option<ReplyParent>,
    /// Whether this is a message we sent, echoed back to us.
    pub is_echo: bool,
    /// `first-msg=1`: the sender's first message in this channel.
    pub first_message: bool,
    /// The `msg-id` tag, e.g. `highlighted-message` for a channel point
    /// "Highlight my message" redemption.
    pub msg_id: Option<String>,
    /// `custom-reward-id`: sent with a channel point reward's text.
    pub custom_reward_id: Option<String>,
    /// `client-nonce`: set by the sender's client; its shape tells which
    /// client sent the message (Technorino's client detection).
    pub client_nonce: Option<String>,
    /// `source-room-id`: in a shared chat session, the channel it was
    /// sent in.
    pub source_room_id: Option<String>,
    /// `source-badges`: the sender's badges in that channel.
    pub source_badges: Vec<Badge>,
}

/// A `USERNOTICE`: subs, resubs, raids, announcements and so on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserNotice {
    pub channel: String,
    /// The `msg-id` tag, e.g. `sub`, `resub`, `raid`, `announcement`.
    pub kind: String,
    /// Text Twitch generates for the event, e.g. "X subscribed for 3 months".
    pub system_message: String,
    /// A message attached to the event, if the user wrote one.
    pub message: Option<ChatMessage>,
    pub raw: IrcMessage,
}

/// Room settings from `ROOMSTATE`. Fields are `None` when not included in
/// the update (Twitch sends partial updates when a single setting changes).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RoomState {
    pub channel: String,
    pub room_id: Option<String>,
    pub emote_only: Option<bool>,
    /// `-1` means off, otherwise minutes of required follow age.
    pub followers_only: Option<i64>,
    pub r9k: Option<bool>,
    /// Slow mode delay in seconds, `0` when off.
    pub slow: Option<u64>,
    pub subs_only: Option<bool>,
}

/// A typed Twitch event. Anything not modelled yet is passed through as
/// [`TwitchEvent::Other`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // Moved through channels once; boxing buys nothing.
pub enum TwitchEvent {
    Message(ChatMessage),
    Whisper(ChatMessage),
    UserNotice(UserNotice),
    RoomState(RoomState),
    /// A timeout or ban (`target` is set) or a full chat clear (`target` is `None`).
    ClearChat {
        channel: String,
        target_login: Option<String>,
        target_id: Option<String>,
        /// Timeout length in seconds; `None` with a target means a ban.
        duration_secs: Option<u64>,
    },
    /// A single message was deleted.
    ClearMsg {
        channel: String,
        target_message_id: String,
        login: Option<String>,
    },
    /// A server notice such as "This room is now in slow mode."
    Notice {
        channel: Option<String>,
        msg_id: Option<String>,
        text: String,
    },
    Join {
        channel: String,
        login: String,
    },
    Part {
        channel: String,
        login: String,
    },
    /// Our own state in a channel (badges, color), sent after joining or sending.
    UserState {
        channel: String,
        raw: IrcMessage,
    },
    GlobalUserState {
        raw: IrcMessage,
    },
    /// Twitch asks us to reconnect. The client handles this itself.
    Reconnect,
    Other(IrcMessage),
}

impl TwitchEvent {
    /// Converts a raw IRC message into a typed event.
    pub fn from_irc(msg: IrcMessage) -> Self {
        match msg.command.as_str() {
            "PRIVMSG" => match parse_chat_message(&msg) {
                Some(m) => Self::Message(m),
                None => Self::Other(msg),
            },
            "WHISPER" => match parse_chat_message(&msg) {
                Some(m) => Self::Whisper(m),
                None => Self::Other(msg),
            },
            "USERNOTICE" => parse_user_notice(msg),
            "ROOMSTATE" => match parse_room_state(&msg) {
                Some(s) => Self::RoomState(s),
                None => Self::Other(msg),
            },
            "CLEARCHAT" => match msg.param(0).map(channel_name) {
                Some(channel) => Self::ClearChat {
                    channel,
                    target_login: msg.param(1).map(str::to_owned),
                    target_id: tag(&msg, "target-user-id"),
                    duration_secs: msg.tags.get("ban-duration").and_then(|d| d.parse().ok()),
                },
                None => Self::Other(msg),
            },
            "CLEARMSG" => match (msg.param(0), msg.tags.get("target-msg-id")) {
                (Some(channel), Some(id)) => Self::ClearMsg {
                    channel: channel_name(channel),
                    target_message_id: id.to_owned(),
                    login: tag(&msg, "login"),
                },
                _ => Self::Other(msg),
            },
            "NOTICE" => Self::Notice {
                channel: msg
                    .param(0)
                    .filter(|c| c.starts_with('#'))
                    .map(channel_name),
                msg_id: tag(&msg, "msg-id"),
                text: msg.trailing().unwrap_or_default().to_owned(),
            },
            "JOIN" | "PART" => match (msg.param(0), &msg.prefix) {
                (Some(channel), Some(prefix)) => {
                    let channel = channel_name(channel);
                    let login = prefix.nick().to_owned();
                    if msg.command == "JOIN" {
                        Self::Join { channel, login }
                    } else {
                        Self::Part { channel, login }
                    }
                }
                _ => Self::Other(msg),
            },
            "USERSTATE" => match msg.param(0).map(channel_name) {
                Some(channel) => Self::UserState { channel, raw: msg },
                None => Self::Other(msg),
            },
            "GLOBALUSERSTATE" => Self::GlobalUserState { raw: msg },
            "RECONNECT" => Self::Reconnect,
            _ => Self::Other(msg),
        }
    }
}

/// Strips the leading `#` from a channel parameter and lowercases it.
fn channel_name(param: &str) -> String {
    param.trim_start_matches('#').to_lowercase()
}

/// A non-empty tag value.
fn tag(msg: &IrcMessage, key: &str) -> Option<String> {
    msg.tags
        .get(key)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

/// Chatterino and 7TV-style clients append an invisible character (and a
/// space) to a message that repeats the last one, to get past Twitch's
/// duplicate check. Some fonts draw it as a small circle, so it's dropped.
fn strip_duplicate_suffix(mut text: String) -> String {
    let trimmed = text.trim_end_matches(['\u{034f}', '\u{e0000}']);
    if trimmed.len() != text.len() {
        let keep = trimmed.trim_end_matches(' ').len();
        text.truncate(keep);
    }
    text
}

fn parse_chat_message(msg: &IrcMessage) -> Option<ChatMessage> {
    let channel = channel_name(msg.param(0)?);
    let sender_login = match &msg.prefix {
        Some(prefix) => prefix.nick().to_owned(),
        None => tag(msg, "login")?,
    };
    let raw_text = if msg.params.len() >= 2 {
        msg.trailing().unwrap_or_default()
    } else {
        ""
    };
    let (text, is_action) = match raw_text
        .strip_prefix("\u{1}ACTION ")
        .and_then(|t| t.strip_suffix('\u{1}'))
    {
        Some(action) => (action.to_owned(), true),
        None => (raw_text.to_owned(), false),
    };
    let text = strip_duplicate_suffix(text);

    let reply_parent = tag(msg, "reply-parent-msg-id").map(|message_id| ReplyParent {
        message_id,
        thread_id: tag(msg, "reply-thread-parent-msg-id"),
        user_id: tag(msg, "reply-parent-user-id"),
        user_login: tag(msg, "reply-parent-user-login").unwrap_or_default(),
        display_name: tag(msg, "reply-parent-display-name").unwrap_or_default(),
        text: msg
            .tags
            .get("reply-parent-msg-body")
            .unwrap_or_default()
            .to_owned(),
    });

    Some(ChatMessage {
        channel,
        room_id: tag(msg, "room-id"),
        id: tag(msg, "id").or_else(|| tag(msg, "message-id")),
        display_name: tag(msg, "display-name").unwrap_or_else(|| sender_login.clone()),
        sender_login,
        sender_id: tag(msg, "user-id"),
        color: msg.tags.get("color").and_then(Color::parse_hex),
        badges: Badge::parse_list(msg.tags.get("badges").unwrap_or_default()),
        badge_info: Badge::parse_list(msg.tags.get("badge-info").unwrap_or_default()),
        emotes: EmoteRange::parse_with_gifs(
            msg.tags.get("emotes").unwrap_or_default(),
            msg.tags.get("gifs").unwrap_or_default(),
        ),
        text,
        is_action,
        bits: msg.tags.get("bits").and_then(|b| b.parse().ok()),
        timestamp_ms: message_time_ms(msg),
        reply_parent,
        is_echo: false,
        first_message: msg.tags.get("first-msg") == Some("1"),
        msg_id: tag(msg, "msg-id"),
        custom_reward_id: tag(msg, "custom-reward-id"),
        client_nonce: tag(msg, "client-nonce"),
        source_room_id: tag(msg, "source-room-id"),
        source_badges: Badge::parse_list(msg.tags.get("source-badges").unwrap_or_default()),
    })
}

fn parse_user_notice(msg: IrcMessage) -> TwitchEvent {
    let Some(channel) = msg.param(0).map(channel_name) else {
        return TwitchEvent::Other(msg);
    };
    // `trimSubscriberUsername`: the sender is the `login` tag, not the
    // `tmi.twitch.tv` prefix (`MessageBuilder::parseUsername`).
    let message = if msg.params.len() >= 2 {
        parse_chat_message(&msg).map(|mut m| {
            if let Some(login) = tag(&msg, "login") {
                m.sender_login = login;
            }
            m
        })
    } else {
        None
    };
    TwitchEvent::UserNotice(UserNotice {
        channel,
        kind: msg.tags.get("msg-id").unwrap_or_default().to_owned(),
        system_message: msg.tags.get("system-msg").unwrap_or_default().to_owned(),
        message,
        raw: msg,
    })
}

fn parse_room_state(msg: &IrcMessage) -> Option<RoomState> {
    let flag = |key: &str| msg.tags.get(key).map(|v| v == "1");
    Some(RoomState {
        channel: channel_name(msg.param(0)?),
        room_id: tag(msg, "room-id"),
        emote_only: flag("emote-only"),
        followers_only: msg.tags.get("followers-only").and_then(|v| v.parse().ok()),
        r9k: flag("r9k"),
        slow: msg.tags.get("slow").and_then(|v| v.parse().ok()),
        subs_only: flag("subs-only"),
    })
}

/// `calculateMessageTimeBase` (`util/IrcHelpers.cpp`): messages from the
/// recent-messages API (`historical`) use `rm-received-ts`, falling back to
/// `tmi-sent-ts`; live messages use `tmi-sent-ts`.
fn message_time_ms(msg: &IrcMessage) -> Option<i64> {
    let ts = |name: &str| msg.tags.get(name).and_then(|t| t.parse().ok());
    if msg.tags.get("historical").is_some() {
        return ts("rm-received-ts").or_else(|| ts("tmi-sent-ts"));
    }
    ts("tmi-sent-ts")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(line: &str) -> TwitchEvent {
        TwitchEvent::from_irc(IrcMessage::parse(line).unwrap())
    }

    #[test]
    fn duplicate_check_suffix_is_dropped() {
        assert_eq!(strip_duplicate_suffix("hello \u{034f}".to_owned()), "hello");
        assert_eq!(
            strip_duplicate_suffix("hello \u{e0000}".to_owned()),
            "hello"
        );
        assert_eq!(strip_duplicate_suffix("hello ".to_owned()), "hello ");
    }

    #[test]
    fn parses_privmsg() {
        let TwitchEvent::Message(m) = event(
            "@badge-info=subscriber/14;badges=moderator/1,subscriber/12;color=#1E90FF;display-name=Pajlada;emotes=25:0-4,12-16/1902:6-10;id=abc;room-id=11148817;tmi-sent-ts=1594556065407;user-id=11148817 :pajlada!pajlada@pajlada.tmi.twitch.tv PRIVMSG #Pajlada :Kappa Keepo Kappa",
        ) else {
            panic!("expected a chat message");
        };
        assert_eq!(m.channel, "pajlada");
        assert_eq!(m.sender_login, "pajlada");
        assert_eq!(m.display_name, "Pajlada");
        assert_eq!(
            m.color,
            Some(Color {
                r: 0x1E,
                g: 0x90,
                b: 0xFF
            })
        );
        assert_eq!(m.badges.len(), 2);
        assert_eq!(m.badges[0].name, "moderator");
        assert_eq!(m.badge_info[0].version, "14");
        assert_eq!(m.emotes.len(), 3);
        assert_eq!(m.emotes[1].id, "1902");
        assert_eq!(m.emotes[1].name_in(&m.text), Some("Keepo"));
        assert_eq!(m.emotes[2].name_in(&m.text), Some("Kappa"));
        assert_eq!(m.timestamp_ms, Some(1_594_556_065_407));
        assert!(!m.is_action);
    }

    #[test]
    fn emote_indices_count_code_points() {
        let text = "👋 Kappa";
        let ranges = EmoteRange::parse_list("25:2-6");
        assert_eq!(ranges[0].name_in(text), Some("Kappa"));
        assert_eq!(EmoteRange::parse_list("25:2-60")[0].name_in(text), None);
    }

    #[test]
    fn parses_action_and_missing_display_name() {
        let TwitchEvent::Message(m) =
            event(":someone!someone@x PRIVMSG #chan :\u{1}ACTION waves\u{1}")
        else {
            panic!("expected a chat message");
        };
        assert!(m.is_action);
        assert_eq!(m.text, "waves");
        assert_eq!(m.display_name, "someone");
        assert_eq!(m.color, None);
    }

    #[test]
    fn parses_reply() {
        let TwitchEvent::Message(m) = event(
            "@reply-parent-msg-id=p1;reply-thread-parent-msg-id=r1;reply-parent-user-id=7;reply-parent-user-login=bob;reply-parent-display-name=Bob;reply-parent-msg-body=hi\\sthere :a!a@a PRIVMSG #c :@Bob hello",
        ) else {
            panic!("expected a chat message");
        };
        let parent = m.reply_parent.unwrap();
        assert_eq!(parent.message_id, "p1");
        assert_eq!(parent.thread_id.as_deref(), Some("r1"));
        assert_eq!(parent.user_id.as_deref(), Some("7"));
        assert_eq!(parent.text, "hi there");
    }

    #[test]
    fn parses_clearchat_variants() {
        assert_eq!(
            event("@ban-duration=600;target-user-id=42 :tmi.twitch.tv CLEARCHAT #chan :baduser"),
            TwitchEvent::ClearChat {
                channel: "chan".into(),
                target_login: Some("baduser".into()),
                target_id: Some("42".into()),
                duration_secs: Some(600),
            }
        );
        assert_eq!(
            event(":tmi.twitch.tv CLEARCHAT #chan"),
            TwitchEvent::ClearChat {
                channel: "chan".into(),
                target_login: None,
                target_id: None,
                duration_secs: None,
            }
        );
    }

    #[test]
    fn parses_clearmsg_and_notice() {
        assert_eq!(
            event("@login=bob;target-msg-id=m1 :tmi.twitch.tv CLEARMSG #chan :oops"),
            TwitchEvent::ClearMsg {
                channel: "chan".into(),
                target_message_id: "m1".into(),
                login: Some("bob".into()),
            }
        );
        assert_eq!(
            event("@msg-id=slow_on :tmi.twitch.tv NOTICE #chan :This room is now in slow mode."),
            TwitchEvent::Notice {
                channel: Some("chan".into()),
                msg_id: Some("slow_on".into()),
                text: "This room is now in slow mode.".into(),
            }
        );
        assert_eq!(
            event(":tmi.twitch.tv NOTICE * :Login authentication failed"),
            TwitchEvent::Notice {
                channel: None,
                msg_id: None,
                text: "Login authentication failed".into(),
            }
        );
    }

    #[test]
    fn parses_usernotice() {
        let TwitchEvent::UserNotice(n) = event(
            "@msg-id=resub;system-msg=bob\\ssubscribed\\sfor\\s3\\smonths;display-name=Bob;login=bob :tmi.twitch.tv USERNOTICE #chan :great stream",
        ) else {
            panic!("expected a user notice");
        };
        assert_eq!(n.kind, "resub");
        assert_eq!(n.system_message, "bob subscribed for 3 months");
        let m = n.message.unwrap();
        assert_eq!(m.sender_login, "bob");
        assert_eq!(m.text, "great stream");

        let TwitchEvent::UserNotice(n) =
            event("@msg-id=raid;system-msg=raid :tmi.twitch.tv USERNOTICE #chan")
        else {
            panic!("expected a user notice");
        };
        assert!(n.message.is_none());
    }

    #[test]
    fn parses_partial_roomstate() {
        let TwitchEvent::RoomState(s) = event("@room-id=1;slow=10 :tmi.twitch.tv ROOMSTATE #chan")
        else {
            panic!("expected room state");
        };
        assert_eq!(s.slow, Some(10));
        assert_eq!(s.emote_only, None);
    }

    #[test]
    fn parses_join_part_reconnect() {
        assert_eq!(
            event(":bob!bob@bob.tmi.twitch.tv JOIN #chan"),
            TwitchEvent::Join {
                channel: "chan".into(),
                login: "bob".into()
            }
        );
        assert_eq!(event(":tmi.twitch.tv RECONNECT"), TwitchEvent::Reconnect);
        assert!(matches!(
            event(":tmi.twitch.tv 001 me :Welcome"),
            TwitchEvent::Other(_)
        ));
    }

    #[test]
    fn color_parsing() {
        assert_eq!(Color::parse_hex(""), None);
        assert_eq!(Color::parse_hex("#12345"), None);
        assert_eq!(Color::parse_hex("#GGGGGG"), None);
        assert_eq!(
            Color::parse_hex("#ff00AA"),
            Some(Color {
                r: 255,
                g: 0,
                b: 170
            })
        );
    }
}
