//! The activity feed (Moltorino's `activityfeed`): subs, gifted subs,
//! cheers, raids, channel point redemptions and watch streaks from every
//! open channel, copied into one `/activity` split.
//!
//! Nothing here touches the UI. [`classify`] says whether a Twitch event
//! is an alert, and [`ActivityOptions`] holds the feed's filters, read
//! from the settings.

use chatterino_twitch::TwitchEvent;

use crate::usernotice;

/// The special channel the feed is shown in.
pub const ACTIVITY_CHANNEL: &str = "/activity";

/// `activityfeed::EventType`, without the platforms Rusterino doesn't
/// have (follows need EventSub moderator scopes and aren't ported).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityKind {
    Sub,
    GiftSub,
    /// Cheers and charity donations.
    Cheer,
    Raid,
    Redemption,
    /// Watch streaks and bits badges.
    Milestone,
}

impl ActivityKind {
    pub const ALL: [Self; 6] = [
        Self::Sub,
        Self::GiftSub,
        Self::Cheer,
        Self::Raid,
        Self::Redemption,
        Self::Milestone,
    ];

    /// `eventTypeName`: the plural for "Hide all …" in the menu.
    pub fn plural(self) -> &'static str {
        match self {
            Self::Sub => "subs",
            Self::GiftSub => "gifted subs",
            Self::Cheer => "cheers and donations",
            Self::Raid => "raids",
            Self::Redemption => "redemptions",
            Self::Milestone => "watch streaks and badges",
        }
    }
}

/// One alert found in an event: what it is, the channel it happened in,
/// who did it and how many bits it was (`-1` when it isn't paid).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub kind: ActivityKind,
    pub channel: String,
    pub login: String,
    pub amount: i64,
}

/// What the feed shows (Moltorino's `Config`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActivityOptions {
    /// Kinds that are turned off.
    pub disabled: Vec<ActivityKind>,
    /// `activityFeed/minBits`: smaller cheers are left out.
    pub min_bits: i64,
    /// Lowercase logins whose alerts are left out.
    pub hidden_users: Vec<String>,
    /// Lowercase channels to show; empty means every open channel.
    pub channels: Vec<String>,
}

impl ActivityOptions {
    /// `Config::accepts` plus the open chat filter.
    pub fn accepts(&self, alert: &Alert) -> bool {
        !self.disabled.contains(&alert.kind)
            && !self
                .hidden_users
                .iter()
                .any(|u| u.eq_ignore_ascii_case(&alert.login))
            && (self.channels.is_empty()
                || self
                    .channels
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&alert.channel)))
            && (alert.kind != ActivityKind::Cheer
                || alert.amount < 0
                || alert.amount >= self.min_bits)
    }
}

/// A list typed in the settings ("a, b #c"): lowercase names without `#`
/// (the `[\s,#]+` split in `Feed::restore`).
pub fn parse_names(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == ',' || c == '#')
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Adds `name` to a list typed in the settings, unless it's there.
pub fn add_name(text: &str, name: &str) -> String {
    let name = name.to_lowercase();
    if name.is_empty() || parse_names(text).contains(&name) {
        return text.to_owned();
    }
    let text = text.trim_end();
    if text.is_empty() {
        name
    } else {
        format!("{text}, {name}")
    }
}

/// Gift bombs send a `submysterygift` and then one `subgift` per
/// recipient, which would flood the feed: only the first is kept.
fn is_bomb_part(event: &chatterino_twitch::UserNotice) -> bool {
    event.raw.tags.get("msg-param-community-gift-id").is_some()
}

/// `addUserNotice` and `addCheer`: the alert an event is, if any. Shared
/// chat copies of other channels' events aren't alerts here.
pub fn classify(event: &TwitchEvent) -> Option<Alert> {
    match event {
        TwitchEvent::UserNotice(n) => {
            let (msg_type, mirrored) = usernotice::message_type(&n.raw);
            if mirrored {
                return None;
            }
            let kind = match msg_type {
                "sub"
                | "resub"
                | "giftpaidupgrade"
                | "anongiftpaidupgrade"
                | "primepaidupgrade" => ActivityKind::Sub,
                "subgift" if is_bomb_part(n) => return None,
                "subgift" | "submysterygift" | "communitypayforward" | "standardpayforward" => {
                    ActivityKind::GiftSub
                }
                "raid" => ActivityKind::Raid,
                "charitydonation" => ActivityKind::Cheer,
                "viewermilestone" | "bitsbadgetier" => ActivityKind::Milestone,
                _ => return None,
            };
            let tags = &n.raw.tags;
            let login = match msg_type {
                "raid" => tags.get("msg-param-login").or_else(|| tags.get("login")),
                _ => tags.get("login"),
            }
            .unwrap_or_default()
            .to_lowercase();
            Some(Alert {
                kind,
                channel: n.channel.clone(),
                login,
                amount: -1,
            })
        }
        TwitchEvent::Message(m) => {
            let shared = matches!(
                (&m.room_id, &m.source_room_id),
                (Some(room), Some(source)) if room != source
            );
            if shared {
                return None;
            }
            let kind = if m.bits.is_some_and(|b| b > 0) {
                ActivityKind::Cheer
            } else if m.custom_reward_id.is_some() {
                ActivityKind::Redemption
            } else {
                return None;
            };
            Some(Alert {
                kind,
                channel: m.channel.clone(),
                login: m.sender_login.to_lowercase(),
                amount: m.bits.map_or(-1, |b| i64::try_from(b).unwrap_or(i64::MAX)),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_twitch::irc::IrcMessage;

    fn event(line: &str) -> TwitchEvent {
        TwitchEvent::from_irc(IrcMessage::parse(line).unwrap())
    }

    #[test]
    fn classifies_notices_and_cheers() {
        let sub = event(
            "@msg-id=resub;login=alice;room-id=1;system-msg=alice\\ssubscribed :tmi.twitch.tv USERNOTICE #chan :hi",
        );
        let alert = classify(&sub).unwrap();
        assert_eq!(alert.kind, ActivityKind::Sub);
        assert_eq!(
            (alert.channel.as_str(), alert.login.as_str()),
            ("chan", "alice")
        );

        let raid = event(
            "@msg-id=raid;login=Bob;msg-param-login=bob;room-id=1 :tmi.twitch.tv USERNOTICE #chan",
        );
        assert_eq!(classify(&raid).unwrap().kind, ActivityKind::Raid);

        let bomb = event(
            "@msg-id=subgift;login=a;msg-param-community-gift-id=5;room-id=1 :tmi.twitch.tv USERNOTICE #chan",
        );
        assert!(classify(&bomb).is_none());

        let shared =
            event("@msg-id=sub;login=a;room-id=1;source-room-id=2 :tmi.twitch.tv USERNOTICE #chan");
        assert!(classify(&shared).is_none());

        let announcement =
            event("@msg-id=announcement;login=a;room-id=1 :tmi.twitch.tv USERNOTICE #chan :hey");
        assert!(classify(&announcement).is_none());

        let cheer = event("@bits=100;room-id=1;user-id=3 :carl!carl@carl PRIVMSG #chan :Cheer100");
        let alert = classify(&cheer).unwrap();
        assert_eq!((alert.kind, alert.amount), (ActivityKind::Cheer, 100));

        let chat = event("@room-id=1 :carl!carl@carl PRIVMSG #chan :hello");
        assert!(classify(&chat).is_none());
    }

    #[test]
    fn options_filter() {
        let alert = Alert {
            kind: ActivityKind::Cheer,
            channel: "chan".into(),
            login: "alice".into(),
            amount: 50,
        };
        let mut options = ActivityOptions::default();
        assert!(options.accepts(&alert));
        options.min_bits = 100;
        assert!(!options.accepts(&alert));
        options.min_bits = 0;
        options.hidden_users = parse_names("Alice, bob");
        assert!(!options.accepts(&alert));
        options.hidden_users.clear();
        options.channels = parse_names("#other");
        assert!(!options.accepts(&alert));
        options.channels = parse_names("#Chan other");
        assert!(options.accepts(&alert));
        options.disabled = vec![ActivityKind::Cheer];
        assert!(!options.accepts(&alert));
    }

    #[test]
    fn adds_names_once() {
        assert_eq!(add_name("", "Bob"), "bob");
        assert_eq!(add_name("alice ", "bob"), "alice, bob");
        assert_eq!(add_name("alice, bob", "BOB"), "alice, bob");
    }
}
