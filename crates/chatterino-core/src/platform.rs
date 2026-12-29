//! The sites a chat can come from, and how an open chat is named.
//!
//! Every open chat has one key, used as [`crate::Channel::name`],
//! [`crate::layout::Split::channel`], a merged split's children and
//! [`crate::Message::channel`]. A Twitch channel's key is its login, as it
//! always was (`forsen`); another site's has that site in front
//! (`youtube:@handle`, `kick:name`), so the same streamer's chats on two
//! sites never mix. Twitch logins can't contain a `:`.

use chatterino_providers::{ImageSet, site_badges};

/// A site whose chat a split can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Platform {
    Twitch,
    YouTube,
    Kick,
}

impl Platform {
    pub const ALL: [Self; 3] = [Self::Twitch, Self::YouTube, Self::Kick];

    /// What `Split::kind` is for a chat on this site, and the `type` it
    /// is saved with.
    pub fn id(self) -> &'static str {
        match self {
            Self::Twitch => "twitch",
            Self::YouTube => "youtube",
            Self::Kick => "kick",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// The site's name. Also how a merged split's children save it
    /// (chatterino7's `MultiChannel`).
    pub fn name(self) -> &'static str {
        match self {
            Self::Twitch => "Twitch",
            Self::YouTube => "YouTube",
            Self::Kick => "Kick",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    /// The color of the site's logo.
    pub fn color(self) -> [u8; 3] {
        match self {
            Self::Twitch => [0x91, 0x46, 0xff],
            Self::YouTube => [0xff, 0x00, 0x33],
            Self::Kick => [0x53, 0xfc, 0x18],
        }
    }

    /// The site a chat's key is on. Special channels such as `/mentions`
    /// count as Twitch's; see [`crate::Channel::is_twitch`].
    pub fn of(key: &str) -> Self {
        split_key(key).0
    }

    /// What a user of this site has as [`crate::Sender::user_id`]. Names,
    /// notes, 7TV looks and badges are looked up by that ID, and Kick
    /// numbers its users like Twitch does, so theirs have to differ.
    /// YouTube's (`UC…`) can't be mistaken for either.
    pub fn user_key(self, id: &str) -> String {
        match self {
            Self::Twitch | Self::YouTube => id.to_owned(),
            Self::Kick => format!("kick:{id}"),
        }
    }

    /// The site's logo, an SVG in its own colors.
    pub fn logo_svg(self) -> &'static [u8] {
        match self {
            Self::Twitch => include_bytes!("../../../resources/platforms/twitch.svg"),
            Self::YouTube => include_bytes!("../../../resources/platforms/youtube.svg"),
            Self::Kick => include_bytes!("../../../resources/platforms/kick.svg"),
        }
    }

    /// The same logo as an image to go among a message's badges.
    pub fn logo_image(self) -> ImageSet {
        let url = match self {
            Self::Twitch => site_badges::TWITCH,
            Self::YouTube => site_badges::YOUTUBE,
            Self::Kick => site_badges::KICK,
        };
        ImageSet::fitted(url.to_owned(), 18.0)
    }

    /// The key of the chat named `id` on this site.
    pub fn key(self, id: &str) -> String {
        match self {
            Self::Twitch => id.trim().trim_start_matches('#').to_lowercase(),
            // Slugs, like Twitch logins, ignore case.
            Self::Kick => format!("kick:{}", id.trim().to_lowercase()),
            // Handles ignore case; channel and video IDs don't.
            Self::YouTube => {
                let id = id.trim();
                if id.starts_with('@') {
                    format!("youtube:{}", id.to_lowercase())
                } else {
                    format!("youtube:{id}")
                }
            }
        }
    }
}

/// A chat's site, and its name there. People may write the site in
/// capitals.
pub fn split_key(key: &str) -> (Platform, &str) {
    if let Some((site, id)) = key.split_once(':') {
        for platform in [Platform::YouTube, Platform::Kick] {
            if site.eq_ignore_ascii_case(platform.id()) {
                return (platform, id);
            }
        }
    }
    (Platform::Twitch, key)
}

/// Whether this key names a channel on Twitch, open or not: no special
/// channel (`/mentions`), and no other site's chat.
pub fn is_twitch_name(key: &str) -> bool {
    !key.is_empty() && !key.starts_with('/') && Platform::of(key) == Platform::Twitch
}

/// A key as chats are looked up by: trimmed, and in lower case where the
/// site ignores case.
pub fn normalize_key(key: &str) -> String {
    let (platform, id) = split_key(key.trim().trim_start_matches('#'));
    platform.key(id)
}

/// A chat's name without its site.
pub fn short_name(key: &str) -> &str {
    split_key(key).1
}

/// What people may call a chat of another site: its key, which comes first,
/// or its name there, which comes last. A Kick chat goes by its link, which
/// has a "-" for each "_" of the name.
pub fn names_of(key: &str) -> Vec<String> {
    let (platform, name) = split_key(key);
    let mut names = vec![key.to_owned()];
    if platform == Platform::Kick {
        for (from, to) in [("-", "_"), ("_", "-")] {
            if name.contains(from) {
                names.extend([key.replace(from, to), name.replace(from, to)]);
            }
        }
    }
    names.push(name.to_owned());
    names
}

/// How chat lines name the chat they are from: `#forsen`, or without the
/// `#` on sites that don't write it.
pub fn tag(key: &str) -> String {
    match split_key(key) {
        (Platform::Twitch, login) => format!("#{login}"),
        (_, id) => id.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        assert_eq!(Platform::Twitch.key(" #Forsen "), "forsen");
        assert_eq!(Platform::Kick.key("Some-Name"), "kick:some-name");
        assert_eq!(Platform::YouTube.key("@Early"), "youtube:@early");
        for key in [
            "forsen",
            "youtube:@early",
            "youtube:channel/UCabcDEF",
            "youtube:watch/aBc-_9",
            "kick:some-name",
        ] {
            let (platform, id) = split_key(key);
            assert_eq!(platform.key(id), key);
            assert_eq!(normalize_key(key), key);
        }
    }

    #[test]
    fn ids_keep_their_case_and_names_do_not() {
        assert_eq!(
            normalize_key("youtube:channel/UCabcDEF"),
            "youtube:channel/UCabcDEF"
        );
        for typed in ["YouTube:channel/UCabcDEF", " #youtube:channel/UCabcDEF"] {
            assert_eq!(normalize_key(typed), "youtube:channel/UCabcDEF");
        }
        assert_eq!(normalize_key("youtube:@Early"), "youtube:@early");
        assert_eq!(normalize_key(" #XQC"), "xqc");
    }

    #[test]
    fn the_same_name_on_two_sites_stays_apart() {
        assert_eq!(Platform::of("xqc"), Platform::Twitch);
        assert_eq!(Platform::of("kick:xqc"), Platform::Kick);
        assert_eq!(Platform::of("/mentions"), Platform::Twitch);
        // A merged split's own name lists keys, but is no site's chat.
        assert_eq!(Platform::of("/multi:kick:xqc,xqc"), Platform::Twitch);
    }

    #[test]
    fn saved_names_read_back() {
        for p in Platform::ALL {
            assert_eq!(Platform::from_id(p.id()), Some(p));
            assert_eq!(Platform::from_name(p.name()), Some(p));
        }
        assert_eq!(Platform::from_id("mentions"), None);
    }

    #[test]
    fn names_on_twitch() {
        assert!(is_twitch_name("forsen"));
        for key in ["", "/mentions", "kick:xqc", "YouTube:@early"] {
            assert!(!is_twitch_name(key), "{key}");
        }
    }

    #[test]
    fn tags() {
        assert_eq!(tag("forsen"), "#forsen");
        assert_eq!(tag("youtube:@early"), "@early");
    }
}
