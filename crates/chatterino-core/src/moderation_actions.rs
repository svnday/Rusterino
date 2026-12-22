//! Moderation buttons (`controllers/moderationactions/ModerationAction`):
//! the commands from Settings → Moderation → Moderation buttons, shown in
//! front of chat messages while a split is in moderation mode
//! (`TwitchModerationElement`).

use std::sync::LazyLock;

use regex::Regex;

use crate::Message;
use crate::message::MessageKind;
use crate::platform::Platform;

/// `ModerationAction::Type`: which icon a button gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionType {
    Timeout,
    Ban,
    Delete,
    Custom,
}

/// One moderation button, parsed from its command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModerationAction {
    /// The command run when it's clicked, with `{user.name}`, `{msg.id}`
    /// and the other custom command variables.
    pub action: String,
    pub kind: ActionType,
    /// The two short lines drawn when there's no icon: `10`/`m` for a ten
    /// minute timeout, the first four letters of a custom command.
    pub line1: String,
    pub line2: String,
    /// The icon the user picked (a `file://` URL); empty for none.
    pub icon: String,
}

static TIMEOUT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[./]timeout.* (\d+)([mhdw]?)").expect("valid regex"));

impl ModerationAction {
    /// `ModerationAction::ModerationAction`.
    pub fn new(action: &str, icon: &str) -> Self {
        let (kind, line1, line2) = if let Some(caps) = TIMEOUT.captures(action) {
            const MINUTE: i64 = 60;
            const HOUR: i64 = 60 * MINUTE;
            const DAY: i64 = 24 * HOUR;
            const WEEK: i64 = 7 * DAY;
            // QString::toInt: 0 when it doesn't fit.
            let amount: i64 = caps[1].parse::<i32>().map_or(0, i64::from);
            let amount = amount
                * match &caps[2] {
                    "m" => MINUTE,
                    "h" => HOUR,
                    "d" => DAY,
                    "w" => WEEK,
                    _ => 1,
                };
            let (line1, line2) = if amount < MINUTE {
                (amount.to_string(), "s")
            } else if amount < HOUR {
                ((amount / MINUTE).to_string(), "m")
            } else if amount < DAY {
                ((amount / HOUR).to_string(), "h")
            } else if amount < WEEK {
                ((amount / DAY).to_string(), "d")
            } else if amount > 2 * WEEK {
                // Twitch's longest timeout.
                (">2".to_owned(), "w")
            } else {
                ((amount / WEEK).to_string(), "w")
            };
            (ActionType::Timeout, line1, line2.to_owned())
        } else if action.starts_with("/ban ") {
            (ActionType::Ban, String::new(), String::new())
        } else if action.starts_with("/delete ") {
            (ActionType::Delete, String::new(), String::new())
        } else {
            let letters: Vec<char> = action
                .chars()
                .filter(|c| !matches!(c, '!' | '/' | '.'))
                .collect();
            let part = |from: usize| letters.iter().skip(from).take(2).collect::<String>();
            (ActionType::Custom, part(0), part(2))
        };
        Self {
            action: action.to_owned(),
            kind,
            line1,
            line2,
            icon: icon.to_owned(),
        }
    }

    /// `ModerationAction::getImage`'s choice: the user's icon, else the ban
    /// or trash can button; `None` draws the two lines of text.
    pub fn image(&self) -> Option<ActionImage<'_>> {
        if !self.icon.is_empty() {
            return Some(ActionImage::Url(&self.icon));
        }
        match self.kind {
            ActionType::Ban => Some(ActionImage::Ban),
            ActionType::Delete => Some(ActionImage::TrashCan),
            _ => None,
        }
    }
}

/// What a moderation button is drawn with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionImage<'a> {
    Url(&'a str),
    Ban,
    TrashCan,
}

/// `MessageBuilder`'s `shouldAddModerationElements`: chat messages get
/// moderation buttons unless they're from the broadcaster, or from a
/// moderator while we aren't the broadcaster. `me` is our login on Twitch.
pub fn has_buttons(msg: &Message, me: Option<&str>) -> bool {
    if msg.kind != MessageKind::Chat || msg.rare.whisper_to.is_some() || msg.traits.received_whisper
    {
        return false;
    }
    // AutoMod's notices to the sender ("Your message is being checked")
    // are Chatterino's own lines, with no buttons in C++.
    if msg.sender_login() == Some("automod") {
        return false;
    }
    if msg.platform() != Platform::Twitch {
        // Nor on other sites, which say who it is by the badge. Whether we
        // are the broadcaster isn't known here, so a moderator's messages
        // have none either: their user card has the buttons.
        return !msg
            .badges
            .iter()
            .any(|b| matches!(b.name.as_str(), "broadcaster" | "moderator"));
    }
    let channel = msg.channel.trim_start_matches('#');
    let is_sender = |login: &str| login.eq_ignore_ascii_case(channel);
    // You can't time out the broadcaster.
    if msg.sender_login().is_some_and(is_sender) {
        return false;
    }
    // Moderators only by the broadcaster (`user-type=mod`).
    let sender_is_mod = msg
        .badges
        .iter()
        .any(|b| matches!(b.name.as_str(), "moderator" | "lead_moderator"));
    !sender_is_mod || me.is_some_and(is_sender)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(action: &str) -> (ActionType, String, String) {
        let a = ModerationAction::new(action, "");
        (a.kind, a.line1, a.line2)
    }

    #[test]
    fn parses_like_cpp() {
        let t = |l1: &str, l2: &str| (ActionType::Timeout, l1.to_owned(), l2.to_owned());
        assert_eq!(lines("/timeout {user.name} 1"), t("1", "s"));
        assert_eq!(lines("/timeout {user.name} 300"), t("5", "m"));
        assert_eq!(lines("/timeout {user.name} 10m"), t("10", "m"));
        assert_eq!(lines("/timeout {user.name} 90m"), t("1", "h"));
        assert_eq!(lines(".timeout {user.name} 1d"), t("1", "d"));
        assert_eq!(lines("/timeout {user.name} 2w"), t("2", "w"));
        assert_eq!(lines("/timeout {user.name} 3w"), t(">2", "w"));
        assert_eq!(lines("/timeout {user.name} 30d"), t(">2", "w"));
        assert_eq!(
            lines("/ban {user.name}"),
            (ActionType::Ban, String::new(), String::new())
        );
        assert_eq!(
            lines("/delete {msg.id}"),
            (ActionType::Delete, String::new(), String::new())
        );
        assert_eq!(
            lines("/vip {user.name}"),
            (ActionType::Custom, "vi".to_owned(), "p ".to_owned())
        );
        assert_eq!(
            lines("!a"),
            (ActionType::Custom, "a".to_owned(), String::new())
        );
        // No duration: not a timeout.
        assert_eq!(lines("/timeout {user.name}").0, ActionType::Custom);
    }

    #[test]
    fn images() {
        assert_eq!(
            ModerationAction::new("/ban {user.name}", "").image(),
            Some(ActionImage::Ban)
        );
        assert_eq!(
            ModerationAction::new("/delete {msg.id}", "").image(),
            Some(ActionImage::TrashCan)
        );
        assert_eq!(
            ModerationAction::new("/timeout {user.name} 1", "file:///x.png").image(),
            Some(ActionImage::Url("file:///x.png"))
        );
        assert_eq!(ModerationAction::new("/w a b", "").image(), None);
    }

    #[test]
    fn buttons_skip_the_broadcaster_and_mods() {
        use chatterino_twitch::Badge;
        let msg = |login: &str, badge: Option<&str>| {
            let mut m = Message::system("hi");
            m.kind = MessageKind::Chat;
            m.channel = "#forsen".into();
            m.set_sender_login(Some(login));
            m.badges = badge
                .map(|b| {
                    vec![Badge {
                        name: b.to_owned(),
                        version: "1".to_owned(),
                    }]
                })
                .unwrap_or_default()
                .into();
            m
        };
        assert!(has_buttons(&msg("pajlada", None), Some("me")));
        assert!(!has_buttons(&msg("Forsen", None), Some("forsen")));
        assert!(!has_buttons(&msg("pajlada", Some("moderator")), Some("me")));
        assert!(has_buttons(
            &msg("pajlada", Some("moderator")),
            Some("forsen")
        ));
        assert!(has_buttons(&msg("pajlada", Some("vip")), None));
        assert!(!has_buttons(&Message::system("x"), Some("me")));
        assert!(!has_buttons(&msg("automod", None), Some("me")));

        let on_youtube = |badge| {
            let mut m = msg("pajlada", badge);
            m.channel = "youtube:@pajlada".into();
            has_buttons(&m, Some("pajlada"))
        };
        assert!(on_youtube(None) && on_youtube(Some("subscriber")));
        assert!(!on_youtube(Some("broadcaster")) && !on_youtube(Some("moderator")));
    }
}
