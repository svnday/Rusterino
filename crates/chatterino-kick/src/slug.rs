//! Channel names: `kick.com/<slug>`.

/// Longer names than any Kick channel has. Kick documents 25 characters;
/// this leaves room for older channels, while still telling a name from a
/// pasted sentence.
const MAX_LEN: usize = 64;

/// First path segments of `kick.com` links that are pages, not channels.
const PAGES: &[&str] = &[
    "about",
    "api",
    "auth",
    "browse",
    "categories",
    "category",
    "clips",
    "community-guidelines",
    "dashboard",
    "dmca-policy",
    "emotes",
    "following",
    "login",
    "popout",
    "privacy-policy",
    "search",
    "settings",
    "signup",
    "subscriptions",
    "terms-of-service",
    "video",
    "videos",
];

/// The channel in what someone typed or pasted: a bare name (`xqc`,
/// `@xqc`) or a link to the channel, its chat or its popout chat. Names
/// are lowercase, as in Kick's own links.
pub fn parse(input: &str) -> Option<String> {
    let input = input.trim();
    from_link(input).or_else(|| valid(input.strip_prefix('@').unwrap_or(input)))
}

/// The channel in a link to Kick, or `None` if `input` isn't one. The
/// `https://` and `www.` may be missing.
pub fn from_link(input: &str) -> Option<String> {
    let input = input.trim();
    let rest = strip_prefix_ci(input, "https://")
        .or_else(|| strip_prefix_ci(input, "http://"))
        .unwrap_or(input);
    let rest = strip_prefix_ci(rest, "www.").unwrap_or(rest);
    let path =
        strip_prefix_ci(rest, "kick.com/").or_else(|| strip_prefix_ci(rest, "player.kick.com/"))?;
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let mut segments = path.split('/').filter(|s| !s.is_empty());
    let mut first = segments.next()?;
    if first.eq_ignore_ascii_case("popout") {
        first = segments.next()?;
    }
    let slug = valid(first)?;
    (!PAGES.contains(&slug.as_str())).then_some(slug)
}

/// `slug` in lowercase, if it could be a channel name.
fn valid(slug: &str) -> Option<String> {
    let ok = !slug.is_empty()
        && slug.len() <= MAX_LEN
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    ok.then(|| slug.to_ascii_lowercase())
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(parse(" xQc "), Some("xqc".into()));
        assert_eq!(parse("@some_one-2"), Some("some_one-2".into()));
        assert_eq!(parse(""), None);
        assert_eq!(parse("two words"), None);
        assert_eq!(parse("ünïcode"), None);
        assert_eq!(parse(&"a".repeat(65)), None);
    }

    #[test]
    fn links() {
        for link in [
            "https://kick.com/xqc",
            "HTTPS://www.Kick.com/XQC/",
            "kick.com/xqc/chatroom",
            "http://kick.com/popout/xqc/chat?theme=dark",
            "https://kick.com/xqc/videos/123#t",
            "https://player.kick.com/xqc?autoplay=true",
        ] {
            assert_eq!(from_link(link), Some("xqc".into()), "{link}");
            assert_eq!(parse(link), Some("xqc".into()), "{link}");
        }
    }

    #[test]
    fn other_pages_are_not_channels() {
        for link in [
            "https://kick.com/",
            "https://kick.com/browse",
            "https://kick.com/category/irl",
            "https://kick.com/popout",
            "https://notkick.com/xqc",
            "https://kick.com.evil.example/xqc",
            "https://twitch.tv/xqc",
            "xqc",
        ] {
            assert_eq!(from_link(link), None, "{link}");
        }
    }
}
