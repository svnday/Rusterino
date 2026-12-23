//! What a user types to open a YouTube chat.

use std::borrow::Cow;
use std::fmt;

/// Whose or which stream's chat to read.
///
/// [`fmt::Display`] gives a short form that [`Source::parse`] reads back,
/// for saving in the window layout.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    /// `@handle`, without the `@`, in lower case (handles ignore case).
    Handle(String),
    /// A channel ID, `UC…`.
    Channel(String),
    /// An old channel link: `c/name` or `user/name`.
    Legacy(String),
    /// One stream, by video ID.
    Video(String),
}

impl Source {
    /// Reads "@handle", "handle", a channel ID, a video ID, or a link to a
    /// channel or stream.
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        if let Some(path) = youtube_path(input) {
            return Self::from_path(&path);
        }
        if let Some(handle) = input.strip_prefix('@') {
            return handle_source(handle);
        }
        // The short forms `Display` writes.
        if let Some((kind, _)) = input.split_once('/') {
            return matches!(kind, "watch" | "channel" | "c" | "user")
                .then(|| Self::from_path(input))
                .flatten();
        }
        if is_channel_id(input) {
            return Some(Self::Channel(input.to_owned()));
        }
        if looks_like_video_id(input) {
            return Some(Self::Video(input.to_owned()));
        }
        handle_source(input)
    }

    /// Whether `input` is a link to YouTube, whatever it links to there.
    pub fn is_link(input: &str) -> bool {
        youtube_path(input.trim()).is_some()
    }

    fn from_path(path: &str) -> Option<Self> {
        let (path, query) = path
            .split_once(['?', '#'])
            .map_or((path, ""), |(path, query)| (path, query));
        let mut parts = path.split('/').filter(|part| !part.is_empty());
        let first = parts.next()?;
        if let Some(handle) = first.strip_prefix('@') {
            return handle_source(&percent_decode(handle));
        }
        let second = parts.next();
        match first {
            "watch" | "live_chat" if second.is_none() => {
                let id = query
                    .split(['&', '#'])
                    .find_map(|pair| pair.strip_prefix("v="))?;
                video_source(id)
            }
            "watch" | "live" | "shorts" | "embed" | "v" | "video" => video_source(second?),
            "channel" => second
                .filter(|id| is_channel_id(id))
                .map(|id| Self::Channel(id.to_owned())),
            "c" | "user" => {
                let name = percent_decode(second?);
                is_name(&name).then(|| Self::Legacy(format!("{first}/{name}")))
            }
            _ => None,
        }
    }

    /// The path on youtube.com of the page that tells whether this is live.
    pub(crate) fn live_path(&self) -> String {
        match self {
            Self::Handle(handle) => format!("/@{}/live", percent_encode(handle)),
            Self::Channel(id) => format!("/channel/{id}/live"),
            Self::Legacy(path) => {
                let (kind, name) = path.split_once('/').unwrap_or(("c", path));
                format!("/{kind}/{}/live", percent_encode(name))
            }
            // The same page as `/watch?v=`, which more often answers
            // with "are you a robot?".
            Self::Video(id) => format!("/live/{id}"),
        }
    }

    /// The page to open in a browser.
    pub fn url(&self) -> String {
        if let Self::Video(id) = self {
            return format!("https://www.youtube.com/watch?v={id}");
        }
        let path = self.live_path();
        let path = path.strip_suffix("/live").unwrap_or(&path);
        format!("https://www.youtube.com{path}")
    }

    /// Whether this is a single stream instead of whatever a channel is
    /// streaming.
    pub fn is_video(&self) -> bool {
        matches!(self, Self::Video(_))
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Handle(handle) => write!(f, "@{handle}"),
            Self::Channel(id) => write!(f, "channel/{id}"),
            Self::Legacy(path) => f.write_str(path),
            Self::Video(id) => write!(f, "watch/{id}"),
        }
    }
}

/// What follows the host in a YouTube link, or `None` for anything else.
fn youtube_path(input: &str) -> Option<Cow<'_, str>> {
    let rest = strip_prefix_ignore_case(input, "https://")
        .or_else(|| strip_prefix_ignore_case(input, "http://"))
        .unwrap_or(input);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    let path = path.trim_start_matches('/');
    match host.to_ascii_lowercase().as_str() {
        "youtube.com"
        | "www.youtube.com"
        | "m.youtube.com"
        | "music.youtube.com"
        | "gaming.youtube.com"
        | "studio.youtube.com"
        | "www.youtube-nocookie.com" => Some(Cow::Borrowed(path)),
        // `youtu.be/ID` is short for `youtube.com/v/ID`.
        "youtu.be" | "www.youtu.be" => Some(Cow::Owned(format!("v/{path}"))),
        _ => None,
    }
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn handle_source(handle: &str) -> Option<Source> {
    is_name(handle).then(|| Source::Handle(handle.to_lowercase()))
}

fn video_source(id: &str) -> Option<Source> {
    is_video_id(id).then(|| Source::Video(id.to_owned()))
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 100
        && name.chars().any(char::is_alphanumeric)
        && name.chars().all(is_name_char)
}

/// Whether a handle can have `c`: they can be in any script, with `_`, `-`,
/// `.` and `·`. No path, query or quote can hide in one.
pub fn is_name_char(c: char) -> bool {
    // Combining marks, which some scripts' letters need.
    let mark = matches!(c, '\u{300}'..='\u{36f}' | '\u{900}'..='\u{dff}' | '\u{e00}'..='\u{eff}');
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '·') || mark
}

fn is_id_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')
}

pub(crate) fn is_channel_id(id: &str) -> bool {
    id.len() == 24 && id.starts_with("UC") && id.bytes().all(is_id_char)
}

pub(crate) fn is_video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(is_id_char)
}

/// Whether a bare word is a video ID rather than a handle typed without
/// its `@`: of the right length, and jumping between capitals, small
/// letters and digits like nobody's name does (`DarkKnight7` does so four
/// times). An ID that looks tamer has to be given as a link.
fn looks_like_video_id(word: &str) -> bool {
    let class = |c: u8| match c {
        b'a'..=b'z' => 0,
        b'A'..=b'Z' => 1,
        b'0'..=b'9' => 2,
        _ => 3,
    };
    let jumps = word
        .as_bytes()
        .windows(2)
        .filter(|w| class(w[0]) != class(w[1]))
        .count();
    is_video_id(word) && jumps >= 6
}

pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()))
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        if let Some(byte) = hex {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(text: &str) -> String {
    use fmt::Write;
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if is_id_char(byte) || byte == b'.' {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANNEL: &str = "UCuAXFkgsw1L7xaCfnd5JJOw";
    const VIDEO: &str = "jfKfPfyJRdk";

    fn parse(text: &str) -> Option<String> {
        Source::parse(text).map(|s| s.to_string())
    }

    #[test]
    fn reads_handles() {
        for text in [
            "@Early_Bird",
            " early_bird ",
            "youtube.com/@Early_Bird",
            "https://www.youtube.com/@early_bird/live",
            "https://m.youtube.com/@early_bird?si=abc",
            "HTTPS://YouTube.com/@early_bird/streams#x",
        ] {
            assert_eq!(parse(text).as_deref(), Some("@early_bird"), "{text}");
        }
        assert_eq!(
            parse("https://www.youtube.com/@%ED%95%9C%EA%B5%AD").as_deref(),
            Some("@한국")
        );
        assert_eq!(
            Source::parse("@한국").unwrap().url(),
            "https://www.youtube.com/@%ED%95%9C%EA%B5%AD"
        );
    }

    #[test]
    fn reads_channels_and_old_links() {
        let expected = format!("channel/{CHANNEL}");
        for text in [
            CHANNEL.to_owned(),
            format!("https://www.youtube.com/channel/{CHANNEL}"),
            format!("youtube.com/channel/{CHANNEL}/live"),
        ] {
            assert_eq!(parse(&text), Some(expected.clone()), "{text}");
        }
        assert_eq!(parse("youtube.com/c/Name").as_deref(), Some("c/Name"));
        assert_eq!(parse("youtube.com/user/n").as_deref(), Some("user/n"));
    }

    #[test]
    fn reads_streams() {
        let expected = format!("watch/{VIDEO}");
        for text in [
            VIDEO.to_owned(),
            format!("https://www.youtube.com/watch?v={VIDEO}"),
            format!("https://www.youtube.com/watch?t=5&v={VIDEO}&list=x"),
            format!("https://youtu.be/{VIDEO}?t=1"),
            format!("youtu.be/{VIDEO}"),
            format!("https://www.youtube.com/live/{VIDEO}?si=x"),
            format!("https://www.youtube.com/live_chat?is_popout=1&v={VIDEO}"),
            format!("https://studio.youtube.com/video/{VIDEO}/livestreaming"),
        ] {
            assert_eq!(parse(&text), Some(expected.clone()), "{text}");
        }
    }

    #[test]
    fn saved_forms_read_back() {
        for text in ["@early_bird", "c/Name", "user/n", "@한국"] {
            assert_eq!(parse(text).as_deref(), Some(text));
        }
        for text in [format!("channel/{CHANNEL}"), format!("watch/{VIDEO}")] {
            assert_eq!(parse(&text), Some(text));
        }
    }

    #[test]
    fn refuses_the_rest() {
        for text in [
            "",
            "  ",
            "@",
            "two words",
            "@two words",
            "https://www.youtube.com/",
            "https://www.youtube.com/feed/subscriptions",
            "https://www.youtube.com/playlist?list=PL1",
            "https://www.youtube.com/watch?v=short",
            "https://www.youtube.com/channel/nope",
            "https://www.twitch.tv/forsen",
            "https://example.com/youtube.com/@x",
            "https://youtube.com.example.com/@x",
            "@a/../b",
            "@a?b",
            "@..",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_name_as_long_as_a_video_id_is_a_name() {
        assert_eq!(parse("ninjagaming").as_deref(), Some("@ninjagaming"));
        assert_eq!(parse("Ninja_Games").as_deref(), Some("@ninja_games"));
        for name in ["EarlyBirdTV", "DarkKnight7", "TechTips101", "MrBeast2024"] {
            assert_eq!(parse(name), Some(format!("@{}", name.to_lowercase())));
        }
    }

    #[test]
    fn links() {
        assert!(Source::is_link("https://youtu.be/x"));
        assert!(Source::is_link("www.youtube.com/feed"));
        assert!(!Source::is_link("https://www.twitch.tv/youtube"));
        assert!(!Source::is_link("@name"));
    }
}
