//! `/timeout`, `/ban`, `/unban` and `/delete` in YouTube chats.
//!
//! YouTube takes no reasons. Words that are left over are refused rather
//! than ignored, since names there can have spaces: "/ban Bob Smith" must
//! not ban Bob. Commands from clicks name people by ID, and may have a
//! reason for Twitch.

use chatterino_core::Channel;
use chatterino_core::channel_action::parse_duration_to_seconds;
use chatterino_youtube_api::is_channel_id;

use super::{CommandContext, CommandHost};
use crate::people::{self, Person};
use crate::youtube_actions::timeout_length;
use crate::youtube_tools::Ask;

const TIMEOUT: &str = "Usage: \"/timeout <name> [length]\" - Keeps someone from chatting for a \
    while: 10 minutes, or a length such as 30s, 5m or 1h, up to 24h. A timeout on YouTube can't be \
    undone.";
const BAN: &str = "Usage: \"/ban <name>\" - Keeps someone from chatting for good. Lift it with \
    /unban.";
const UNBAN: &str = "Usage: \"/unban <name>\" - Lifts a ban that was made in Rusterino.";
const DELETE: &str = "Usage: \"/delete <message ID>\" - Deletes a message.";

/// What `words` ask for, in a chat where `banned` were banned from here.
/// `Err` is what to tell the user.
fn parse(channel: &Channel, words: &[String], banned: &[Person]) -> Result<Ask, String> {
    let (name, words) = words.split_first().ok_or(BAN)?;
    let usage = match name.as_str() {
        "/timeout" => TIMEOUT,
        "/ban" | "/banid" => BAN,
        "/delete" => DELETE,
        _ => UNBAN,
    };
    let words: Vec<String> = words.iter().filter(|w| !w.is_empty()).cloned().collect();
    let first = words.first().ok_or(usage)?;
    if name == "/delete" {
        return Ok(Ask::Delete(first.clone()));
    }
    let lifts = usage == UNBAN;
    let (person, rest) = if name == "/banid" {
        let id = first.strip_prefix("id:").unwrap_or(first);
        let words = [format!("id:{id}")];
        (people::find(channel, &words, &[])?.0, &[][..])
    } else {
        let banned = if lifts { banned } else { &[] };
        let (person, n) = people::find(channel, &words, banned)?;
        (person, &words[n..])
    };
    if !is_channel_id(&person.id) {
        return Err(format!(
            "\"{}\" isn't the ID of a YouTube channel.",
            person.id
        ));
    }
    let clicked = first.starts_with("id:");
    let length = rest.first().filter(|_| name == "/timeout");
    let left = rest.len() - usize::from(length.is_some());
    if left > 0 && !clicked {
        return Err(format!(
            "Did you mean {}? Nothing was done, because of the words after the name: names on \
             YouTube can have spaces, and YouTube takes no reasons.",
            person.name
        ));
    }
    Ok(match name.as_str() {
        "/timeout" => {
            let seconds = length.map_or(600, |text| parse_duration_to_seconds(text, 1));
            if seconds <= 0 {
                return Err(format!("Invalid duration - {usage}"));
            }
            Ask::TimeOut(person, timeout_length(seconds)?)
        }
        "/ban" | "/banid" => Ask::Ban(person),
        _ => Ask::Unban(person),
    })
}

pub(super) fn run(host: &mut dyn CommandHost, ctx: &CommandContext) {
    let session = host.session();
    let Some(channel) = session.state.channel(&ctx.channel) else {
        return;
    };
    let banned = session.banned_on_youtube(&ctx.channel);
    let done = parse(channel, &ctx.words, &banned)
        .and_then(|ask| host.session_mut().moderate_youtube(&ctx.channel, ask));
    if let Err(why) = done {
        host.add_system_message(&ctx.channel, &why);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chatterino_core::ChatState;

    use super::*;
    use crate::people::tests::{KEY, say};

    const BOB: &str = "UCbbbbbbbbbbbbbbbbbbbbbb";
    const SMITH: &str = "UCssssssssssssssssssssss";

    fn person(id: &str, name: &str) -> Person {
        Person {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }

    fn ask(text: &str) -> Result<Ask, String> {
        let mut state = ChatState::default();
        state.open(KEY);
        say(&mut state, "1", BOB, "@Bob", "hi");
        say(&mut state, "2", SMITH, "Al Smith", "hi");
        let words: Vec<String> = text.split(' ').map(str::to_owned).collect();
        let gone = person("UCgggggggggggggggggggggg", "@gone");
        parse(state.channel(KEY).unwrap(), &words, &[gone])
    }

    #[test]
    fn says_what_to_do() {
        let (bob, smith) = (person(BOB, "@Bob"), person(SMITH, "Al Smith"));
        let time_out =
            |who: &Person, secs| Ok(Ask::TimeOut(who.clone(), Duration::from_secs(secs)));
        assert_eq!(ask("/timeout @bob"), time_out(&bob, 600));
        assert_eq!(ask("/timeout bob 1h"), time_out(&bob, 3600));
        assert_eq!(ask("/timeout al smith 90"), time_out(&smith, 90));
        assert_eq!(ask("/ban  bob"), Ok(Ask::Ban(bob.clone())));
        assert_eq!(ask(&format!("/banid {BOB}")), Ok(Ask::Ban(bob.clone())));
        assert_eq!(ask("/unban bob"), Ok(Ask::Unban(bob.clone())));
        let gone = person("UCgggggggggggggggggggggg", "@gone");
        assert_eq!(ask("/unban gone"), Ok(Ask::Unban(gone)));
        assert_eq!(ask("/delete a.b"), Ok(Ask::Delete("a.b".to_owned())));

        // From a button, which may have a reason for Twitch.
        let clicked = ask(&format!("/timeout id:{BOB} 10m no spoilers"));
        assert_eq!(clicked, time_out(&bob, 600));
        assert_eq!(ask(&format!("/ban id:{BOB} spam")), Ok(Ask::Ban(bob)));
    }

    #[test]
    fn does_nothing_when_unsure() {
        for text in [
            "/ban",
            "/ban ",
            "/ban nobody",
            // Banned from here once, but not in the chat.
            "/ban gone",
            "/ban bob smith",
            "/ban bob spam",
            "/unban bob smith",
            "/timeout bob smith",
            "/timeout bob smith 10m",
            "/timeout bob 10m spam",
            "/timeout bob 0",
            "/timeout bob 25h",
            "/ban id:",
            "/ban id:12345",
            "/banid bob",
            "/delete",
        ] {
            assert!(ask(text).is_err(), "{text}: {:?}", ask(text));
        }
    }
}
