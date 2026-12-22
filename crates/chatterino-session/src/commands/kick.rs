//! `/timeout`, `/ban`, `/unban` and `/delete` in Kick chats
//! (`commands/builtin/kick/ModerationActions.cpp`).
//!
//! Names there are one word and nobody shares them, so a name that nobody
//! here is known by can be looked up. Unlike in Chatterino7 a plain number
//! is seconds, as in Twitch chats: moderation buttons run the same command
//! in both.

use chatterino_core::Channel;
use chatterino_core::channel_action::parse_duration_to_seconds;
use chatterino_core::platform::Platform;
use chatterino_core::seen_names::plain_name;
use chatterino_kick::UserId;
use chatterino_kick_api::{MAX_REASON_CHARS, MessageId, TimeoutLength};

use super::{CommandContext, CommandHost};
use crate::kick_actions::{Ask, Whom};
use crate::people;

const TIMEOUT: &str = "Usage: \"/timeout <username> [length] [reason]\" - Keeps someone from \
    chatting for a while: 10 minutes, or a length such as 5m, 1h or 3d, from one minute up to 7 \
    days. A number alone is seconds.";
const BAN: &str = "Usage: \"/ban <username> [reason]\" - Keeps someone from chatting for good. \
    Lift it with /unban.";
const BAN_ID: &str = "Usage: \"/banid <user ID> [reason]\" - Bans someone by their ID on Kick.";
const UNBAN: &str = "Usage: \"/unban <username>\" - Lifts a ban or timeout.";
const DELETE: &str = "Usage: \"/delete <message ID>\" - Deletes a message.";

/// The number in `text`, as `5` or as the app writes it, `kick:5`.
pub(super) fn user_id(text: &str) -> Option<UserId> {
    let number = text.strip_prefix("kick:").unwrap_or(text);
    let id = number.parse().ok().filter(|id| *id != 0)?;
    Some(UserId(id))
}

/// Who `id` is, by what they wrote here.
fn by_id(channel: &Channel, id: &str) -> Result<Whom, String> {
    let id = user_id(id).ok_or_else(|| format!("\"{id}\" isn't the ID of someone on Kick."))?;
    let name = people::name_of(channel, &Platform::Kick.key(&id.to_string()));
    Ok(Whom {
        name: name.unwrap_or_else(|| id.0.to_string()),
        id: Some(id),
    })
}

/// Who is meant by `word`, a name or `id:` and an ID.
fn whom(channel: &Channel, word: &str) -> Result<Whom, String> {
    if let Some(id) = word.strip_prefix("id:") {
        return by_id(channel, id);
    }
    let name = plain_name(word);
    let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    if name.is_empty() || !name.chars().all(is_name) {
        return Err(format!(
            "\"{word}\" can't be a name on Kick, so nothing was done."
        ));
    }
    // Two people had the name while this chat was open: Kick knows who has
    // it now.
    let known = people::find(channel, std::slice::from_ref(&name), &[]);
    let known = known.ok().and_then(|(person, _)| {
        let id = user_id(&person.id)?;
        Some(Whom {
            id: Some(id),
            name: person.name,
        })
    });
    Ok(known.unwrap_or(Whom { id: None, name }))
}

/// What `words` ask for in `channel`. `Err` is what to tell the user.
fn parse(channel: &Channel, words: &[String]) -> Result<Ask, String> {
    let mut words = words.iter().map(String::as_str).filter(|w| !w.is_empty());
    let name = words.next().unwrap_or_default();
    let usage = match name {
        "/timeout" => TIMEOUT,
        "/ban" => BAN,
        "/banid" => BAN_ID,
        "/delete" => DELETE,
        _ => UNBAN,
    };
    let first = words.next().ok_or(usage)?;
    let mut length = TimeoutLength::from_secs(600);
    if name == "/timeout"
        && let Some(text) = words.next()
    {
        let secs = u64::try_from(parse_duration_to_seconds(text, 1)).unwrap_or(0);
        if secs == 0 {
            return Err(format!("Invalid duration \"{text}\" - {usage}"));
        }
        length = TimeoutLength::from_secs(secs);
    }
    let reason = words.collect::<Vec<_>>().join(" ");
    Ok(match name {
        "/timeout" => {
            let length = length.map_err(|err| err.to_string())?;
            Ask::TimeOut(whom(channel, first)?, length, reason)
        }
        "/ban" => Ask::Ban(whom(channel, first)?, reason),
        "/banid" => {
            let id = first.strip_prefix("id:").unwrap_or(first);
            Ask::Ban(by_id(channel, id)?, reason)
        }
        "/delete" => Ask::Delete(MessageId::new(first).map_err(|err| format!("{err}."))?),
        _ => Ask::Unban(whom(channel, first)?),
    })
}

/// Whether Kick keeps less than the whole reason.
fn is_cut(ask: &Ask) -> bool {
    match ask {
        Ask::TimeOut(_, _, reason) | Ask::Ban(_, reason) => {
            reason.trim().chars().count() > MAX_REASON_CHARS
        }
        Ask::Unban(_) | Ask::Delete(_) => false,
    }
}

pub(super) fn run(host: &mut dyn CommandHost, ctx: &CommandContext) {
    let Some(channel) = host.session().state.channel(&ctx.channel) else {
        return;
    };
    let done = parse(channel, &ctx.words).and_then(|ask| {
        let is_cut = is_cut(&ask);
        host.session_mut().moderate_kick(&ctx.channel, ask)?;
        Ok(is_cut)
    });
    match done {
        Ok(false) => {}
        Ok(true) => {
            let text =
                format!("Kick only keeps the first {MAX_REASON_CHARS} characters of a reason.");
            host.add_system_message(&ctx.channel, &text);
        }
        Err(why) => host.add_system_message(&ctx.channel, &why),
    }
}

#[cfg(test)]
mod tests {
    use chatterino_core::ChatState;
    use chatterino_core::site_chat::SiteMessage;

    use super::*;

    const KEY: &str = "kick:owner";
    const MESSAGE: &str = "0b9e4a1c-7f0e-4c56-9d0e-1a2b3c4d5e6f";

    fn ask(text: &str) -> Result<Ask, String> {
        let mut state = ChatState::default();
        state.open(KEY);
        // Two people were called Al, one after the other.
        for (id, name) in [("5", "Bob_X"), ("6", "Al"), ("7", "al")] {
            let message = SiteMessage {
                id: id.to_owned(),
                user_id: id.to_owned(),
                login: name.to_lowercase(),
                name: name.to_owned(),
                text: "hi".to_owned(),
                ..SiteMessage::default()
            };
            assert!(state.add_site_message(KEY, &message));
        }
        let words: Vec<String> = text.split(' ').map(str::to_owned).collect();
        parse(state.channel(KEY).unwrap(), &words)
    }

    fn whom(id: Option<u64>, name: &str) -> Whom {
        Whom {
            id: id.map(UserId),
            name: name.to_owned(),
        }
    }

    #[test]
    fn says_what_to_do() {
        let bob = || whom(Some(5), "Bob_X");
        let time_out = |who: Whom, secs, reason: &str| {
            let length = TimeoutLength::from_secs(secs).unwrap();
            Ok(Ask::TimeOut(who, length, reason.to_owned()))
        };
        assert_eq!(ask("/timeout bob_x"), time_out(bob(), 600, ""));
        assert_eq!(ask("/timeout @Bob_X, 1h"), time_out(bob(), 3600, ""));
        let clicked = ask("/timeout id:kick:5 300 no  spoilers");
        assert_eq!(clicked, time_out(bob(), 300, "no spoilers"));
        assert_eq!(
            ask("/ban bob_x be nice"),
            Ok(Ask::Ban(bob(), "be nice".to_owned()))
        );
        assert_eq!(ask("/ban  bob_x"), Ok(Ask::Ban(bob(), String::new())));
        assert_eq!(ask("/unban bob_x"), Ok(Ask::Unban(bob())));
        assert_eq!(ask("/untimeout id:5"), Ok(Ask::Unban(bob())));
        for id in ["5", "id:5", "kick:5", "id:kick:5"] {
            let ban = ask(&format!("/banid {id}"));
            assert_eq!(ban, Ok(Ask::Ban(bob(), String::new())), "{id}");
        }
        let delete = ask(&format!("/delete {MESSAGE}"));
        assert_eq!(delete, Ok(Ask::Delete(MessageId::new(MESSAGE).unwrap())));
    }

    #[test]
    fn kick_says_who_has_a_name_that_is_unclear_here() {
        for (typed, name) in [("Nobody", "nobody"), ("@al", "al"), ("bob", "bob")] {
            let ask = ask(&format!("/unban {typed}"));
            assert_eq!(ask, Ok(Ask::Unban(whom(None, name))), "{typed}");
        }
        // Nobody who wrote here.
        assert_eq!(ask("/unban id:9"), Ok(Ask::Unban(whom(Some(9), "9"))));
    }

    #[test]
    fn says_when_kick_cuts_the_reason() {
        let ban = |chars: usize| ask(&format!("/ban bob_x {}", "é".repeat(chars))).unwrap();
        assert!(!is_cut(&ban(100)));
        assert!(is_cut(&ban(101)));
        assert!(!is_cut(&ask("/unban bob_x").unwrap()));
    }

    #[test]
    fn does_nothing_when_unsure() {
        for text in [
            "/ban",
            "/ban ",
            "/ban @",
            "/ban ../bob",
            "/ban https://kick.com/bob_x",
            "/ban id:",
            "/ban id:bob",
            "/ban id:0",
            "/ban id:kick:",
            "/ban id:youtube:5",
            "/banid bob_x",
            "/unban",
            "/timeout",
            // What was meant as a reason must not become ten minutes.
            "/timeout bob_x spam",
            "/timeout bob_x 0",
            "/timeout bob_x 59",
            "/timeout bob_x 8d",
            "/delete",
            "/delete 5",
        ] {
            assert!(ask(text).is_err(), "{text}: {:?}", ask(text));
        }
        let too_short = ask("/timeout bob_x 30").unwrap_err();
        assert_eq!(
            too_short,
            "Timeouts shorter than one minute are not supported on Kick."
        );
    }
}
