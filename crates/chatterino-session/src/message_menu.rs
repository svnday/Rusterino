//! UI-free parts of a message's right-click menu
//! (`ChannelView::addContextMenuItems`) that both renderers share.

use chatterino_core::platform::Platform;
use chatterino_providers::{Emote, ImageSet};
use chatterino_settings::{Settings, keys};

/// An emote's or badge's images for "Open" and "Copy" in the context menu
/// (`addEmoteContextMenuItems`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageMenu {
    /// Set for each emote of a layered emote, which gets its own submenu.
    pub name: Option<String>,
    /// "emote" or "badge".
    pub kind: &'static str,
    /// The 1x, 2x and 3x image URLs that exist.
    pub urls: Vec<String>,
    pub home_page: Option<String>,
}

impl ImageMenu {
    pub fn new(
        name: Option<String>,
        kind: &'static str,
        set: &ImageSet,
        home_page: Option<String>,
    ) -> Self {
        Self {
            name,
            kind,
            urls: set.images.iter().flatten().map(|i| i.url.clone()).collect(),
            home_page,
        }
    }

    pub fn emote(name: Option<String>, emote: &Emote) -> Self {
        Self::new(name, "emote", &emote.images, emote.home_page.clone())
    }
}

/// `QUrl::toPercentEncoding`: everything but `A-Z a-z 0-9 - . _ ~`.
pub fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// "Search with …" for selected text: the URL to open and the entry's
/// label, while `searchEnabled` is on and `searchEngineUrl` isn't empty.
pub fn search(settings: &Settings, selection: &str) -> Option<(String, String)> {
    let url = settings.get(&keys::SEARCH_ENGINE_URL);
    if !settings.get(&keys::SEARCH_ENABLED) || url.is_empty() {
        return None;
    }
    let name = settings.get(&keys::SEARCH_ENGINE_NAME);
    let mut label = if name.is_empty() {
        "Search".to_owned()
    } else {
        format!("Search with {name}")
    };
    if crate::incognito::search_is_private() {
        label.push_str(" in private mode");
    }
    Some((format!("{url}{}", percent_encode(selection.trim())), label))
}

/// Whether the site of the chat `channel` has pinned messages that
/// Rusterino can set: the ones of [`PIN_ITEMS`] and [`UNPIN_ITEM`].
pub fn has_pins(channel: &str) -> bool {
    Platform::of(channel) == Platform::Twitch
}

/// "Moderate": delete the message, pin it for a while, unpin it; run
/// as moderation actions with the message's variables.
pub const MODERATE_ITEMS: &[(&str, &str)] = &[("Delete message", "/delete {msg.id}")];
pub const PIN_ITEMS: &[(&str, &str)] = &[
    (
        "Until stream ends",
        "/pin --id {msg.id} --duration until-end",
    ),
    ("1 minute", "/pin --id {msg.id} --duration 60"),
    ("10 minutes", "/pin --id {msg.id} --duration 600"),
    ("30 minutes", "/pin --id {msg.id} --duration 1800"),
];
pub const UNPIN_ITEM: (&str, &str) = ("Unpin", "/unpin {msg.id}");

/// The channel a twitch.tv link points to, as in
/// `ChannelView::addTwitchLinkContextMenuItems`.
pub fn twitch_channel_from_url(url: &str) -> Option<String> {
    const IGNORED: [&str; 17] = [
        "directory",
        "downloads",
        "drops",
        "friends",
        "inventory",
        "jobs",
        "login",
        "messages",
        "payments",
        "profile",
        "security",
        "settings",
        "signup",
        "subscriptions",
        "turbo",
        "videos",
        "wallet",
    ];
    // ^(?:https?://)?(?:www\.|go\.)?twitch\.tv/(?:popout/)?([a-z0-9_]{3,}), any case.
    let lower = url.to_ascii_lowercase();
    let mut rest = lower.as_str();
    for p in ["https://", "http://"] {
        if let Some(r) = rest.strip_prefix(p) {
            rest = r;
            break;
        }
    }
    for p in ["www.", "go."] {
        if let Some(r) = rest.strip_prefix(p) {
            rest = r;
            break;
        }
    }
    rest = rest.strip_prefix("twitch.tv/")?;
    rest = rest.strip_prefix("popout/").unwrap_or(rest);
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    // The C++ takes the name from the original URL, in its own case.
    let start = url.len() - rest.len();
    let name = &url[start..start + end];
    (end >= 3 && !IGNORED.contains(&&lower[start..start + end])).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_queries_are_percent_encoded_like_qurl() {
        assert_eq!(percent_encode("a b&c/ü~"), "a%20b%26c%2F%C3%BC~");
    }

    #[test]
    fn finds_twitch_channels_in_links() {
        let f = twitch_channel_from_url;
        assert_eq!(f("https://www.twitch.tv/Forsen").as_deref(), Some("Forsen"));
        assert_eq!(
            f("http://twitch.tv/popout/pajlada/chat").as_deref(),
            Some("pajlada")
        );
        assert_eq!(f("http://go.twitch.tv/xqc?x").as_deref(), Some("xqc"));
        assert_eq!(f("https://twitch.tv/directory"), None);
        assert_eq!(f("https://twitch.tv/ab"), None);
        assert_eq!(f("https://twitch.tv.evil.com/forsen"), None);
        assert_eq!(f("https://youtube.com/forsen"), None);
    }
}
