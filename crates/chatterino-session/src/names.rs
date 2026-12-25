//! The names chat shows for the people in it.
//!
//! Ported from `stylizeUsername` in `messages/MessageBuilder.cpp` and
//! `displayedUsername` in `providers/kick/KickMessageBuilder.cpp`. Only what
//! is drawn, copied as text and searched goes by these names: user cards,
//! mentions, replies and commands need the real ones.

use std::borrow::Cow;
use std::sync::Arc;

use chatterino_core::pinned::{NameMode, formatted_user};
use chatterino_core::platform::Platform;
use chatterino_core::{Message, threads::Reply};
use chatterino_settings::Settings;
use chatterino_settings::nicknames::{self, Nicknames};

/// `usernameDisplayMode` and the nicknames from the settings.
#[derive(Debug, Clone, Default)]
pub struct Names {
    mode: NameMode,
    nicknames: Arc<Nicknames>,
}

/// Equal names look the same everywhere, so nothing has to be laid out
/// again.
impl PartialEq for Names {
    fn eq(&self, other: &Self) -> bool {
        self.mode == other.mode && Arc::ptr_eq(&self.nicknames, &other.nicknames)
    }
}

impl Names {
    /// Takes over changed settings. A nickname list that is still the same
    /// is kept, so that these names stay equal.
    pub fn update(&mut self, settings: &Settings) {
        self.mode = crate::pinned::name_mode(settings);
        let list = nicknames::load(settings);
        if !self.nicknames.is_of(&list) {
            self.nicknames = Arc::new(Nicknames::new(list));
        }
    }

    /// The sender's name in front of a message.
    pub fn shown(&self, msg: &Message) -> String {
        let shown = msg.shown_name(self.mode);
        self.match_nickname(&shown).unwrap_or(shown)
    }

    /// The sender's nickname.
    pub fn nickname(&self, msg: &Message) -> Option<String> {
        self.match_nickname(&msg.shown_name(self.mode))
    }

    /// The name in "Replying to @name" above `msg`. Someone whose message
    /// isn't here, only quoted by the site, keeps their own name
    /// (`MessageBuilder::parseThread`).
    pub fn replied_to<'a>(&self, msg: &Message, reply: &'a Reply) -> Cow<'a, str> {
        let nickname = reply.thread.as_ref().and_then(|_| {
            if msg.platform() == Platform::Twitch {
                self.match_nickname(&formatted_user(&reply.login, &reply.name, self.mode))
            } else {
                self.match_nickname(&reply.name)
            }
        });
        nickname.map_or(Cow::Borrowed(&*reply.name), Cow::Owned)
    }

    fn match_nickname(&self, shown: &str) -> Option<String> {
        if self.nicknames.is_empty() {
            return None;
        }
        self.nicknames.match_nickname(shown).or_else(|| {
            // Chatterino writes `login(Name)`, and that is how its nicknames
            // have it.
            let (login, name) = shown.strip_suffix(')')?.split_once(" (")?;
            self.nicknames.match_nickname(&format!("{login}({name})"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_core::MessageKind;
    use chatterino_settings::keys;
    use chatterino_settings::nicknames::{Nickname, store};

    fn message(channel: &str, login: &str, name: &str) -> Message {
        let mut msg = Message::system("hi");
        msg.kind = MessageKind::Chat;
        msg.channel = channel.into();
        msg.set_sender(Some(login), name, None);
        msg
    }

    fn names(settings: &mut Settings, list: &[Nickname]) -> Names {
        store(settings, list);
        let mut names = Names::default();
        names.update(settings);
        names
    }

    /// The nickname takes the place of the whole shown name, or of what a
    /// regular expression finds in it. Everything that acts on the sender
    /// still gets the real name.
    #[test]
    fn nicknames_are_shown_and_not_acted_on() {
        let mut settings = Settings::in_memory();
        let list = [
            Nickname::new("someone", "The One", false, false),
            Nickname::new("Exact", "never", false, true),
            Nickname::new("bot$", " (a bot)", true, false),
        ];
        let names = names(&mut settings, &list);
        for channel in ["pajlada", "kick:pajlada", "youtube:@pajlada"] {
            let msg = message(channel, "someone", "SomeOne");
            assert_eq!(names.shown(&msg), "The One", "{channel}");
            assert_eq!(names.nickname(&msg).as_deref(), Some("The One"));
            assert_eq!(msg.card_user(), "SomeOne");
            assert_eq!(msg.name_to_mention(), "SomeOne");
            let msg = message(channel, "exact", "exact");
            assert_eq!(names.shown(&msg), "exact");
            assert_eq!(names.nickname(&msg), None);
            let msg = message(channel, "nightbot", "Nightbot");
            assert_eq!(names.shown(&msg), "Night (a bot)");
        }
    }

    /// What is matched is the name as `usernameDisplayMode` shows it.
    #[test]
    fn nicknames_match_the_name_as_shown() {
        let mut settings = Settings::in_memory();
        let msg = message("pajlada", "someone", "이름");
        let shown = |settings: &mut Settings, name: &str| {
            names(settings, &[Nickname::new(name, "found", false, false)]).shown(&msg)
        };
        assert_eq!(shown(&mut settings, "someone"), "someone (이름)");
        assert_eq!(shown(&mut settings, "someone (이름)"), "found");
        // As Chatterino has it.
        assert_eq!(shown(&mut settings, "someone(이름)"), "found");
        settings.set_raw(keys::USERNAME_DISPLAY_MODE.path, serde_json::json!(1));
        assert_eq!(shown(&mut settings, "someone"), "found");
        assert_eq!(shown(&mut settings, "이름"), "someone");
    }

    #[test]
    fn the_reply_line_has_nicknames_of_messages_that_are_here() {
        let mut settings = Settings::in_memory();
        let list = [Nickname::new("someone", "The One", false, false)];
        let names = names(&mut settings, &list);
        for channel in ["pajlada", "kick:pajlada"] {
            let parent = message(channel, "someone", "Someone");
            let msg = message(channel, "other", "Other");
            let mut reply = Reply::from_message("root", "parent", &parent);
            assert_eq!(names.replied_to(&msg, &reply), "The One");
            assert_eq!(reply.login, "someone");
            reply.thread = None;
            assert_eq!(names.replied_to(&msg, &reply), "Someone");
        }
    }

    /// Chats are laid out again when the names they show changed, and only
    /// then.
    #[test]
    fn only_a_changed_list_makes_other_names() {
        let mut settings = Settings::in_memory();
        let list = [Nickname::new("someone", "The One", false, false)];
        let mut names = names(&mut settings, &list);
        let before = names.clone();
        settings.set(&keys::SHOW_TIMESTAMPS, false);
        names.update(&settings);
        assert!(names == before);
        store(&mut settings, &[]);
        names.update(&settings);
        assert!(names != before);
        assert_eq!(
            names.shown(&message("pajlada", "someone", "Someone")),
            "Someone"
        );
    }
}
