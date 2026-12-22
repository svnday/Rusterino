//! The text of `USERNOTICE` lines: subs, gifts, raids and so on.
//!
//! Ported from `IrcMessageHandler::parseUserNoticeMessageInto` and
//! `MessageBuilder::{parseMessageTags, makeSubgiftMessage,
//! makeSystemMessageWithUser}`. Nothing here touches a channel: the
//! functions take tags and return text or words.

use chatterino_twitch::irc::IrcMessage;

use crate::Rgb;
use crate::words::{Mention, Word};

/// `ANONYMOUS_GIFTER_ID`.
const ANONYMOUS_GIFTER_ID: &str = "274598607";

/// Types that may carry a message of the user's own (`SPECIAL_MESSAGE_TYPES`).
pub fn is_special(msg_type: &str) -> bool {
    matches!(
        msg_type,
        "sub"
            | "resub"
            | "bitsbadgetier"
            | "ritual"
            | "announcement"
            | "modiversary"
            | "socialsharingbadge"
    )
}

fn tag<'a>(raw: &'a IrcMessage, key: &str) -> &'a str {
    raw.tags.get(key).unwrap_or_default()
}

/// `parseMessageType` and the room check in `parseUserNoticeMessageInto`:
/// the real type, and whether the notice was mirrored from another
/// channel's shared chat.
pub fn message_type(raw: &IrcMessage) -> (&str, bool) {
    let id = tag(raw, "msg-id");
    if id == "sharedchatnotice" {
        return (tag(raw, "source-msg-id"), true);
    }
    let mirrored = match (raw.tags.get("room-id"), raw.tags.get("source-room-id")) {
        (Some(room), Some(source)) => room != source,
        _ => false,
    };
    (id, mirrored)
}

/// `kFormatNumbers`.
fn format_number(n: i64) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{}K", n / 1000)
    }
}

fn int(raw: &IrcMessage, key: &str) -> i64 {
    tag(raw, key).parse().unwrap_or(0)
}

/// The header of a sub or resub (`parseMessageTags`): Twitch's text, except
/// for subs bought months ahead.
pub fn sub_text(raw: &IrcMessage, msg_type: &str) -> Option<String> {
    let mut text = raw.tags.get("system-msg")?.to_owned();
    // `tenure->toInt() == 0`: an empty or bad number counts too.
    if raw.tags.contains("msg-param-multimonth-tenure")
        && int(raw, "msg-param-multimonth-tenure") == 0
    {
        let months = int(raw, "msg-param-multimonth-duration");
        if months > 1 {
            let tier = int(raw, "msg-param-sub-plan") / 1000;
            text = format!(
                "{} subscribed at Tier {tier} for {months} months in advance",
                tag(raw, "display-name")
            );
            if msg_type == "resub" {
                let cumulative = int(raw, "msg-param-cumulative-months");
                text.push_str(&format!(
                    ", reaching {cumulative} months cumulatively so far!"
                ));
            } else {
                text.push('!');
            }
        }
    }
    Some(text)
}

/// `makeSubgiftMessage`'s text.
pub fn subgift_text(raw: &IrcMessage) -> String {
    let mut text = tag(raw, "system-msg").to_owned();
    if let Some(months) = raw.tags.get("msg-param-gift-months") {
        let months: i64 = months.parse().unwrap_or(0);
        if months > 1 {
            let plan = tag(raw, "msg-param-sub-plan");
            let name = if tag(raw, "user-id") == ANONYMOUS_GIFTER_ID {
                "An anonymous user"
            } else {
                tag(raw, "display-name")
            };
            text = format!(
                "{name} gifted {months} months of a Tier {} sub to {}!",
                plan.chars().next().unwrap_or('1'),
                tag(raw, "msg-param-recipient-display-name"),
            );
            if let Some(count) = raw.tags.get("msg-param-sender-count") {
                let count: i64 = count.parse().unwrap_or(0);
                if count > months {
                    text.push_str(&format!(" They've gifted {count} months in the channel."));
                }
            }
        }
    }
    text
}

/// The line for every other type, from `system-msg`. `None` where the
/// header or the message already shows it (`announcement`, `sub`,
/// `resub`) or Twitch sent no text.
pub fn system_text(
    raw: &IrcMessage,
    msg_type: &str,
    display_name: &str,
    login: &str,
) -> Option<String> {
    let mut text = raw.tags.get("system-msg")?.to_owned();
    match msg_type {
        "bitsbadgetier" => {
            text = format!(
                "{} just earned a new {} Bits badge!",
                tag(raw, "display-name"),
                format_number(int(raw, "msg-param-threshold"))
            );
        }
        "announcement" | "sub" | "resub" => return None,
        "socialsharingbadge" => {
            text = format!(
                "{} earned a Level {} Social Media Badge!",
                tag(raw, "display-name"),
                int(raw, "msg-param-current-badge-level")
            );
        }
        // Twitch leaves the name out of "has been a moderator for ...".
        "modiversary" if !text.starts_with(login) && !text.starts_with(display_name) => {
            text = format!("{display_name} {text}");
        }
        _ => {}
    }
    Some(text)
}

/// The name shown for the user of a notice: the raider for a raid.
pub fn display_name(raw: &IrcMessage, msg_type: &str) -> String {
    let name = if msg_type == "raid" {
        tag(raw, "msg-param-displayName")
    } else {
        tag(raw, "display-name")
    };
    if name.is_empty() {
        tag(raw, "login")
    } else {
        name
    }
    .to_owned()
}

/// A user named in a notice's text.
pub struct User<'a> {
    pub display_name: &'a str,
    pub login: &'a str,
    pub color: Option<Rgb>,
    /// The name may be followed by `!` (a gift's recipient).
    pub bang: bool,
}

/// `makeSystemMessageWithUser` and friends: the words of `text`, with
/// each user's name a colored, clickable mention.
pub fn words_with_users(text: &str, users: &[User<'_>]) -> Vec<Word> {
    let mut out = Vec::new();
    for word in text.split_whitespace() {
        let mention = |u: &User<'_>, trailing_space: bool| {
            Word::Mention(Box::new(Mention {
                text: u.display_name.to_owned(),
                login: u.login.to_owned(),
                user: None,
                color: u.color,
                text_fallback: false,
                trailing_space,
            }))
        };
        // A gift's recipient is only linked as `Name!`.
        if let Some(u) = users.iter().find(|u| !u.bang && u.display_name == word) {
            out.push(mention(u, true));
        } else if let Some(u) = users.iter().find(|u| {
            u.bang
                && word.len() == u.display_name.len() + 1
                && word.starts_with(u.display_name)
                && word.ends_with('!')
        }) {
            out.push(mention(u, false));
            out.push(Word::text("!"));
        } else {
            out.push(Word::text(word));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(s: &str) -> IrcMessage {
        IrcMessage::parse(s).unwrap()
    }

    #[test]
    fn mirrored_notices() {
        let r = raw("@msg-id=sharedchatnotice;source-msg-id=subgift :tmi.twitch.tv USERNOTICE #c");
        assert_eq!(message_type(&r), ("subgift", true));
        let r = raw("@msg-id=sub;room-id=1;source-room-id=2 :tmi.twitch.tv USERNOTICE #c");
        assert_eq!(message_type(&r), ("sub", true));
        let r = raw("@msg-id=sub;room-id=1;source-room-id=1 :tmi.twitch.tv USERNOTICE #c");
        assert_eq!(message_type(&r), ("sub", false));
    }

    #[test]
    fn multimonth_sub() {
        let r = raw(
            "@msg-id=resub;system-msg=x;display-name=Bob;msg-param-multimonth-tenure=0;msg-param-multimonth-duration=3;msg-param-sub-plan=2000;msg-param-cumulative-months=9 :tmi.twitch.tv USERNOTICE #c",
        );
        assert_eq!(
            sub_text(&r, "resub").unwrap(),
            "Bob subscribed at Tier 2 for 3 months in advance, reaching 9 months cumulatively so far!"
        );
        let r = raw(
            "@msg-id=sub;system-msg=Bob\\ssubscribed;display-name=Bob :tmi.twitch.tv USERNOTICE #c",
        );
        assert_eq!(sub_text(&r, "sub").unwrap(), "Bob subscribed");
    }

    #[test]
    fn subgift_months() {
        let r = raw(
            "@msg-id=subgift;system-msg=orig;display-name=Al;user-id=1;msg-param-gift-months=3;msg-param-sub-plan=1000;msg-param-recipient-display-name=Bo;msg-param-sender-count=10 :tmi.twitch.tv USERNOTICE #c",
        );
        assert_eq!(
            subgift_text(&r),
            "Al gifted 3 months of a Tier 1 sub to Bo! They've gifted 10 months in the channel."
        );
        let r = raw(
            "@msg-id=subgift;system-msg=Al\\sgifted\\sa\\ssub;msg-param-gift-months=1 :tmi.twitch.tv USERNOTICE #c",
        );
        assert_eq!(subgift_text(&r), "Al gifted a sub");
        let r = raw(
            "@msg-id=subgift;user-id=274598607;msg-param-gift-months=2;msg-param-sub-plan=Prime;msg-param-recipient-display-name=Bo :tmi.twitch.tv USERNOTICE #c",
        );
        assert_eq!(
            subgift_text(&r),
            "An anonymous user gifted 2 months of a Tier P sub to Bo!"
        );
    }

    #[test]
    fn other_texts() {
        let r = raw(
            "@msg-id=bitsbadgetier;system-msg=x;display-name=Bob;msg-param-threshold=5000 :tmi.twitch.tv USERNOTICE #c",
        );
        assert_eq!(
            system_text(&r, "bitsbadgetier", "Bob", "bob").unwrap(),
            "Bob just earned a new 5K Bits badge!"
        );
        let r = raw(
            "@msg-id=modiversary;system-msg=has\\sbeen\\sa\\smod\\sfor\\sa\\syear :tmi.twitch.tv USERNOTICE #c",
        );
        assert_eq!(
            system_text(&r, "modiversary", "Bob", "bob").unwrap(),
            "Bob has been a mod for a year"
        );
        assert!(system_text(&r, "announcement", "Bob", "bob").is_none());
        let r = raw(
            "@msg-id=raid;login=raider;msg-param-displayName=Raider :tmi.twitch.tv USERNOTICE #c",
        );
        assert_eq!(display_name(&r, "raid"), "Raider");
    }

    #[test]
    fn mentions_in_text() {
        let users = [
            User {
                display_name: "Al",
                login: "al",
                color: Some([1, 2, 3]),
                bang: false,
            },
            User {
                display_name: "Bo",
                login: "bo",
                color: None,
                bang: true,
            },
        ];
        let words = words_with_users("Al gifted Bo! now", &users);
        assert_eq!(words.len(), 5);
        assert!(matches!(&words[0], Word::Mention(m) if m.login == "al" && m.trailing_space));
        assert!(matches!(&words[2], Word::Mention(m) if m.login == "bo" && !m.trailing_space));
        assert!(matches!(&words[3], Word::Text(t) if &**t == "!"));
    }
}
