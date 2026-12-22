//! The add-chat dialogs, for both renderers: which site the typed name is
//! on, the line under the field, and the chat to open.

use chatterino_core::channel_pick::ChatTarget;
use chatterino_core::platform::{Platform, short_name, split_key};
use chatterino_kick::slug;
use chatterino_youtube::Source;

use crate::Session;
use crate::youtube::Tone;

/// The sites whose chats can be added, in the order of the switch.
pub const SITES: [Platform; 3] = [Platform::Twitch, Platform::YouTube, Platform::Kick];

/// The site a pasted link is to, if it is a link to one of [`SITES`].
pub fn linked_site(text: &str) -> Option<Platform> {
    if Source::is_link(text) {
        return Some(Platform::YouTube);
    }
    if slug::from_link(text).is_some() {
        return Some(Platform::Kick);
    }
    let text = text.trim();
    let rest = text.split_once("://").map_or(text, |(_, rest)| rest);
    let host = rest.split('/').next()?.to_ascii_lowercase();
    let twitch = host == "twitch.tv" || host.ends_with(".twitch.tv");
    (twitch && rest.contains('/')).then_some(Platform::Twitch)
}

/// What the empty field says.
pub fn placeholder(site: Platform) -> &'static str {
    match site {
        Platform::Twitch => "channel name",
        Platform::YouTube => "@handle, channel link or stream link",
        Platform::Kick => "channel name or link",
    }
}

/// The Twitch login in `text`: a name with or without `#`, or a link to
/// the channel or its popout chat.
fn twitch_login(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.rsplit_once("twitch.tv/").map_or(text, |(_, rest)| {
        let rest = rest.strip_prefix("popout/").unwrap_or(rest);
        rest.split(['/', '?']).next().unwrap_or(rest)
    });
    let login = Platform::Twitch.key(text);
    let valid = login.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (valid && !login.is_empty()).then_some(login)
}

/// The chat meant by a name or link typed where there is no switch, as in
/// the quick switcher: Twitch's, unless it is a link to another site.
/// `None` when it can't be a chat.
pub fn typed_chat(text: &str) -> Option<String> {
    match linked_site(text) {
        Some(Platform::YouTube) => {
            Source::parse(text).map(|source| Platform::YouTube.key(&source.to_string()))
        }
        Some(Platform::Kick) => slug::parse(text).map(|slug| Platform::Kick.key(&slug)),
        Some(Platform::Twitch) => twitch_login(text),
        // Only YouTube's names start like this.
        None if text.trim().starts_with('@') => {
            Source::parse(text).map(|source| Platform::YouTube.key(&source.to_string()))
        }
        None => match split_key(text.trim().trim_start_matches('#')) {
            (Platform::Twitch, _) => twitch_login(text),
            (Platform::YouTube, name) => {
                Source::parse(name).map(|source| Platform::YouTube.key(&source.to_string()))
            }
            (Platform::Kick, name) => slug::parse(name).map(|slug| Platform::Kick.key(&slug)),
        },
    }
}

/// What the empty field of the "Multi" page says.
pub const MULTI_PLACEHOLDER: &str = "name or link";

/// The site of what is typed where there is no switch, even while it can't
/// be a chat.
fn typed_site(text: &str) -> Platform {
    linked_site(text).unwrap_or_else(|| {
        let text = text.trim();
        if text.starts_with('@') {
            return Platform::YouTube;
        }
        split_key(text).0
    })
}

impl Session {
    /// [`Self::add_chat_line`] for the "Multi" page, where names and links
    /// of every site go in one field.
    pub fn multi_line(&mut self, text: &str) -> Option<(String, Tone)> {
        self.add_chat_line(typed_site(text), short_name(text.trim()))
    }

    /// The chat to add to the "Multi" page's list for `text`; `None` when
    /// it can't be one, or is known not to exist.
    pub fn multi_chat(&mut self, text: &str) -> Option<String> {
        let key = typed_chat(text)?;
        let (site, name) = split_key(&key);
        self.add_chat_target(site, name).map(|target| target.key)
    }

    /// The line under the field while `text` is typed for `site`, looking
    /// it up where needed. Call it whenever the dialog is drawn.
    pub fn add_chat_line(&mut self, site: Platform, text: &str) -> Option<(String, Tone)> {
        if text.trim().is_empty() {
            return None;
        }
        let wrong = match site {
            Platform::Twitch if twitch_login(text).is_some() => return None,
            Platform::Twitch => "That isn't a Twitch channel name.",
            Platform::YouTube => {
                if let Some(source) = Source::parse(text) {
                    let found = self.youtube.look_up(&source);
                    return Some((found.text(&source), found.tone()));
                }
                "That isn't a YouTube channel or stream."
            }
            Platform::Kick => {
                if let Some(slug) = slug::parse(text) {
                    let found = self.kick.look_up(&slug);
                    return Some((found.text(), found.tone()));
                }
                "That isn't a Kick channel name."
            }
        };
        Some((wrong.to_owned(), Tone::Error))
    }

    /// The chat to open once OK is pressed; `None` when `text` can't be
    /// one, or is known not to exist.
    pub fn add_chat_target(&mut self, site: Platform, text: &str) -> Option<ChatTarget> {
        match site {
            Platform::YouTube => self.youtube.target(text),
            Platform::Kick => self.kick.target(text),
            Platform::Twitch => Some(ChatTarget {
                key: twitch_login(text)?,
                name: None,
            }),
        }
    }
}

impl Tone {
    /// The color of the line's dot, and of the line itself when it says
    /// that something is wrong. `None`: the color of quiet text.
    pub fn color(self) -> Option<[u8; 3]> {
        match self {
            Self::Quiet => None,
            Self::Live => Some([0xff, 0x4d, 0x4d]),
            Self::Error => Some([0xff, 0xb0, 0xa8]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_say_their_site() {
        for (text, site) in [
            (
                "https://www.youtube.com/@early/live",
                Some(Platform::YouTube),
            ),
            ("youtu.be/jfKfPfyJRdk", Some(Platform::YouTube)),
            ("https://www.twitch.tv/xqc", Some(Platform::Twitch)),
            (" m.twitch.tv/xqc?x=1", Some(Platform::Twitch)),
            ("https://kick.com/xqc", Some(Platform::Kick)),
            ("kick.com/popout/xqc/chat", Some(Platform::Kick)),
            ("https://kick.com/browse", None),
            ("xqc", None),
            ("@early", None),
            ("https://example.com/twitch.tv/xqc", None),
            ("nottwitch.tv/xqc", None),
        ] {
            assert_eq!(linked_site(text), site, "{text}");
        }
    }

    #[test]
    fn typed_names_and_links_say_their_chat() {
        for (text, key) in [
            (" #Forsen", Some("forsen")),
            ("https://www.twitch.tv/xqc", Some("xqc")),
            (
                "https://www.youtube.com/@Early/live",
                Some("youtube:@early"),
            ),
            ("youtu.be/jfKfPfyJRdk", Some("youtube:watch/jfKfPfyJRdk")),
            ("youtube:@early", Some("youtube:@early")),
            ("Kick:XQC", Some("kick:xqc")),
            ("https://kick.com/Some_One?x=1", Some("kick:some_one")),
            ("kick:two words", None),
            ("kick:", None),
            ("@Early", Some("youtube:@early")),
            ("@", None),
            ("foo.bar", None),
            ("https://example.com/x", None),
            ("two words", None),
            ("", None),
        ] {
            assert_eq!(typed_chat(text).as_deref(), key, "{text}");
        }
    }

    #[test]
    fn unfinished_names_have_a_site() {
        for (text, site) in [
            ("xqc", Platform::Twitch),
            ("two words", Platform::Twitch),
            ("@", Platform::YouTube),
            ("youtube:", Platform::YouTube),
            ("youtu.be/", Platform::YouTube),
            ("kick:xqc", Platform::Kick),
            ("kick:", Platform::Kick),
            ("kick.com/xqc", Platform::Kick),
        ] {
            assert_eq!(typed_site(text), site, "{text}");
        }
    }

    #[test]
    fn twitch_logins() {
        for (text, login) in [
            ("  #Forsen ", Some("forsen")),
            ("https://www.twitch.tv/xQc?x=1", Some("xqc")),
            ("twitch.tv/some_name/videos", Some("some_name")),
            ("twitch.tv/popout/forsen/chat", Some("forsen")),
            ("two words", None),
            ("@early", None),
            ("  ", None),
        ] {
            assert_eq!(twitch_login(text).as_deref(), login, "{text}");
        }
    }
}
