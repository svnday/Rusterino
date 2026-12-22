//! Who a command is about, on sites other than Twitch.
//!
//! Names there can be shared, have spaces and change, so a command acts on
//! a user ID. Clicks give it directly (`id:<user id>`); a typed name is
//! looked up among those who have written in the chat, and one that fits
//! more than one person is refused.

use chatterino_core::commands::Command;
use chatterino_core::platform::Platform;
use chatterino_core::seen_names::plain_name;
use chatterino_core::{Channel, Message};

/// Someone in a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    /// As [`Message::user_id`] has it.
    pub id: String,
    /// Only for telling the user who it is.
    pub name: String,
}

/// The commands whose first argument is a person.
const ABOUT_SOMEONE: [&str; 6] = ["timeout", "untimeout", "ban", "unban", "banid", "usercard"];

/// Who wrote a message that a command is run on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    login: String,
    /// [`Message::sender_id_name`].
    by_id: Option<String>,
}

impl Sender {
    pub fn of(msg: &Message) -> Self {
        Self {
            login: msg.sender_login().unwrap_or_default().to_owned(),
            by_id: msg.sender_id_name(),
        }
    }

    /// What `{user.name}` stands for in `command`: the sender's login, or
    /// `id:` and their ID in what acts on them, where nothing else says who
    /// it is. `custom` are the user's own commands, which `command` may run.
    pub fn variable(self, command: &str, custom: &[Command]) -> String {
        let first = |text: &str| -> String {
            let text = text.trim_start();
            text.split(' ').next().unwrap_or_default().to_owned()
        };
        let mut name = first(command);
        if let Some(command) = custom.iter().find(|c| c.name == name) {
            name = first(&command.func);
        }
        let about_someone = name
            .strip_prefix(['/', '.'])
            .is_some_and(|name| ABOUT_SOMEONE.iter().any(|c| c.eq_ignore_ascii_case(name)));
        match self.by_id {
            Some(id) if about_someone => id,
            _ => self.login,
        }
    }
}

/// The name of `id`, from what they last wrote.
pub fn name_of(channel: &Channel, id: &str) -> Option<String> {
    let theirs = |m: &&std::sync::Arc<Message>| m.user_id() == Some(id);
    let message = channel.messages.iter().rev().find(theirs)?;
    Some(message.display_name().to_owned()).filter(|name| !name.is_empty())
}

/// More than one person has the name.
struct Shared;

/// The one among `people` (their ID, and what they are called) whose name
/// `words` start with, and how many of the words that name is.
fn search<'a>(
    words: &[String],
    people: impl IntoIterator<Item = (&'a str, [&'a str; 2])>,
) -> Result<Option<(Person, usize)>, Shared> {
    // "Bob Smith 10m" can be Bob or Bob Smith.
    let typed: Vec<String> = (1..=words.len())
        .map(|n| plain_name(&words[..n].join(" ")))
        .collect();
    let mut found: Option<(Person, usize)> = None;
    for (id, names) in people {
        let plain = names.map(plain_name);
        let fits = |typed: &String| !typed.is_empty() && plain.contains(typed);
        // The longest that fits.
        let Some(at) = typed.iter().rposition(fits) else {
            continue;
        };
        match &mut found {
            Some((person, _)) if person.id != id => return Err(Shared),
            Some((_, count)) => *count = (*count).max(at + 1),
            None => {
                let person = Person {
                    id: id.to_owned(),
                    name: names[0].to_owned(),
                };
                found = Some((person, at + 1));
            }
        }
    }
    Ok(found)
}

/// Who wrote what is in the chat, the latest first.
fn chatters(channel: &Channel) -> impl Iterator<Item = (&str, [&str; 2])> {
    channel.messages.iter().rev().filter_map(|m| {
        let id = m.user_id().filter(|id| !id.is_empty())?;
        Some((id, [m.display_name(), m.sender_login().unwrap_or_default()]))
    })
}

/// Whether `words` start with the name of someone who has written in
/// `channel`, or of more than one.
pub fn is_known(channel: &Channel, words: &[String]) -> bool {
    !matches!(search(words, chatters(channel)), Ok(None))
}

/// The person that `words` start with, and how many of the words that is.
/// `banned`, if there are any, come before those in the chat: they are who
/// an unban is about. `Err` says why it can't be said who is meant.
pub fn find(
    channel: &Channel,
    words: &[String],
    banned: &[Person],
) -> Result<(Person, usize), String> {
    let Some(first) = words.first().filter(|word| !word.is_empty()) else {
        return Err("Say who it is about.".to_owned());
    };
    if let Some(id) = first.strip_prefix("id:") {
        let known = || banned.iter().find(|person| person.id == id);
        let name = name_of(channel, id)
            .or_else(|| known().map(|person| person.name.clone()))
            .filter(|name| !name.is_empty());
        let person = Person {
            id: id.to_owned(),
            name: name.unwrap_or_else(|| id.to_owned()),
        };
        return Ok((person, 1));
    }
    let is_banned = |person: &Person| banned.iter().any(|p| p.id == person.id);
    let names = banned.iter().map(|p| (&*p.id, [&*p.name, ""]));
    let found = search(words, names).and_then(|found| match found {
        Some(found) => Ok(Some(found)),
        None => search(words, chatters(channel)),
    });
    // Someone else may have had the name whose messages are gone by now.
    let shared = |id: &str| {
        (1..=words.len()).any(|n| {
            let name = plain_name(&words[..n].join(" "));
            channel.names.is_shared(&name, id)
        })
    };
    let found = match found {
        Ok(Some((person, _))) if !is_banned(&person) && shared(&person.id) => Err(Shared),
        found => found,
    };
    let typed = first.trim_start_matches('@');
    match found {
        Ok(Some(found)) => Ok(found),
        Err(Shared) => Err(format!(
            "More than one person here fits \"{typed}\", so nothing was done. Click the name on \
             a message of the right one and use their user card."
        )),
        Ok(None) => {
            let site = Platform::of(&channel.name).name();
            Err(format!(
                "Nobody called \"{typed}\" has written here lately, so nothing was done. {site} \
                 needs more than a name: click the name on one of their messages and use their \
                 user card."
            ))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use chatterino_core::ChatState;
    use chatterino_core::site_chat::SiteMessage;

    use super::*;

    pub const KEY: &str = "youtube:@owner";

    pub fn say(state: &mut ChatState, id: &str, user_id: &str, name: &str, text: &str) {
        let message = SiteMessage {
            id: id.to_owned(),
            user_id: user_id.to_owned(),
            login: name.to_lowercase(),
            name: name.to_owned(),
            color: None,
            roles: Vec::new(),
            badges: Vec::new(),
            text: text.to_owned(),
            emotes: Vec::new(),
            sent_at_ms: Some(1_766_372_400_000),
            reply: None,
            notice: None,
        };
        assert!(state.add_site_message(KEY, &message));
    }

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    fn chat(people: &[(&str, &str)]) -> ChatState {
        let mut state = ChatState::default();
        state.open(KEY);
        for (i, (id, name)) in people.iter().enumerate() {
            say(&mut state, &i.to_string(), id, name, "hi");
        }
        state
    }

    fn who(state: &ChatState, text: &str) -> Option<(String, usize)> {
        let found = find(state.channel(KEY).unwrap(), &words(text), &[]);
        found.ok().map(|(person, n)| (person.id, n))
    }

    #[test]
    fn typed_names_mean_one_person_or_nobody() {
        let state = chat(&[
            ("UC1", "@Bob"),
            ("UC2", "Al Smith"),
            ("UC3", "Al"),
            ("UC4", "eve"),
            ("UC5", "Eve"),
            ("UC6", "Kim Lee"),
            ("UC6", "@kimlee"),
        ]);
        let one = |id: &str, n| Some((id.to_owned(), n));
        for typed in ["bob", "@BOB 10m", "@bob, 10m", "bob smith"] {
            assert_eq!(who(&state, typed), one("UC1", 1), "{typed}");
        }
        assert_eq!(who(&state, "al 10m"), one("UC3", 1));
        // Al for "Smith 10m", or Al Smith?
        assert_eq!(who(&state, "Al Smith 10m"), None);
        assert_eq!(who(&state, "eve"), None);
        assert_eq!(who(&state, "kim lee 10m"), one("UC6", 2));
        assert_eq!(who(&state, "@kimlee"), one("UC6", 1));
        assert_eq!(who(&state, "kim"), None);
        assert_eq!(who(&state, "bo"), None);
        assert_eq!(who(&state, ""), None);
    }

    #[test]
    fn ids_need_no_message() {
        let state = chat(&[("UC1", "@Bob")]);
        let channel = state.channel(KEY).unwrap();
        let person = |id: &str, name: &str| Person {
            id: id.to_owned(),
            name: name.to_owned(),
        };
        let banned = [person("UC2", "@old"), person("UC9", "@bob")];
        let find = |text: &str| find(channel, &words(text), &banned).unwrap().0;
        assert_eq!(find("id:UC1").name, "@Bob");
        assert_eq!(find("id:UC2").name, "@old");
        assert_eq!(find("old").id, "UC2");
        // Whoever has that name in the chat now isn't who was banned.
        assert_eq!(find("bob").id, "UC9");
        let nobody = find("id:UC3 10m");
        assert_eq!((&*nobody.id, &*nobody.name), ("UC3", "UC3"));
    }

    #[test]
    fn commands_about_a_sender_name_them_by_id() {
        let state = chat(&[("UC1", "Bob Smith")]);
        let msg = &state.channel(KEY).unwrap().messages[0];
        let custom = [
            Command::new("/t", "/timeout {1} 10m"),
            Command::new("/hi", "hello {1}"),
        ];
        let name = |command: &str| Sender::of(msg).variable(command, &custom);
        assert_eq!(name("/timeout {user.name} 1h"), "id:UC1");
        assert_eq!(name(".ban {user.name}"), "id:UC1");
        assert_eq!(name("/t {user.name}"), "id:UC1");
        assert_eq!(name("/hi {user.name}"), "bob smith");
        assert_eq!(name("hello {user.name}"), "bob smith");
        assert_eq!(name("/w {user.name} hi"), "bob smith");
    }

    #[test]
    fn a_name_two_people_had_stays_refused() {
        let mut state = chat(&[("UC1", "Bob"), ("UC2", "bob"), ("UC3", "Al Smith")]);
        state.set_scrollback_limit(1);
        say(&mut state, "9", "UC2", "bob", "hi");
        assert_eq!(state.channel(KEY).unwrap().messages.len(), 1);
        assert_eq!(who(&state, "bob"), None);
        say(&mut state, "10", "UC4", "Al", "hi");
        assert_eq!(who(&state, "al 10m"), Some(("UC4".to_owned(), 1)));
        // Al Smith, who isn't in the scrollback any more.
        assert_eq!(who(&state, "al smith"), None);
    }
}
