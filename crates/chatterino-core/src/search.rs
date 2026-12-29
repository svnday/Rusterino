//! Search popup queries: `from:`, `badge:`, `subtier:`, `has:link`, `in:`,
//! `is:`, `regex:` and plain words, each negatable with `!` or `-`.
//!
//! Ported from `widgets/helper/SearchPopup.cpp` (`parsePredicates`,
//! `filter`) and `messages/search/*Predicate.cpp`.

use std::borrow::Borrow;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use crate::message::{Message, MessageKind};
use crate::platform::{Platform, names_of};

static PREDICATE: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new(
        r#"(?<negation>[!\-])?(?:(?<name>[0-9A-Za-z_]+):(?<value>".+?"|[^\s]+))|[^\s]+?(?=$|\s)"#,
    )
    .expect("valid regex")
});

/// `SearchPopup::buildSnapshot`: one channel's messages as they are, or
/// every channel's without duplicates, sorted by time. The messages are
/// shared with their channels, not copied, so several channels' aren't in
/// the order of their seqs: a view of them keys them by position
/// ([`MessageIndex::key_by_position`](crate::message_view::MessageIndex::key_by_position)).
pub fn snapshot<M: Borrow<Arc<Message>>>(sources: &[&[M]]) -> Vec<Arc<Message>> {
    if let [source] = sources {
        return source.iter().map(|m| Arc::clone(m.borrow())).collect();
    }
    let mut all: Vec<Arc<Message>> = Vec::new();
    let mut seen = HashSet::new();
    for source in sources {
        for m in *source {
            let m: &Arc<Message> = m.borrow();
            // deduplicateMessages: the same channel in two splits.
            let key = m.id.clone().unwrap_or_else(|| {
                format!(
                    "{}\u{0}{}\u{0}{}",
                    m.channel,
                    m.time.timestamp_nanos_opt().unwrap_or(0),
                    m.text
                )
                .into()
            });
            if seen.insert(key) {
                all.push(Arc::clone(m));
            }
        }
    }
    all.sort_by_key(|m| m.time);
    all
}

/// `MessageFlag`s that `is:` can ask for.
mod flag {
    pub const DISABLED: u32 = 1 << 0;
    pub const SUBSCRIPTION: u32 = 1 << 1;
    pub const TIMEOUT: u32 = 1 << 2;
    pub const HIGHLIGHTED: u32 = 1 << 3;
    pub const SYSTEM: u32 = 1 << 4;
    pub const FIRST_MESSAGE: u32 = 1 << 5;
    pub const CHEER_MESSAGE: u32 = 1 << 6;
    pub const REDEEMED: u32 = 1 << 7;
    pub const REPLY: u32 = 1 << 8;
    pub const RESTRICTED: u32 = 1 << 9;
    pub const MONITORED: u32 = 1 << 10;
    pub const SHARED: u32 = 1 << 11;
    pub const WATCH_STREAK: u32 = 1 << 12;
    pub const ANNOUNCEMENT: u32 = 1 << 13;
}

fn message_flags(m: &Message) -> u32 {
    let t = &m.traits;
    let mut f = 0;
    let mut set = |on: bool, bit: u32| {
        if on {
            f |= bit;
        }
    };
    set(m.disabled, flag::DISABLED);
    set(t.subscription, flag::SUBSCRIPTION);
    set(m.timeout, flag::TIMEOUT);
    set(m.highlighted, flag::HIGHLIGHTED);
    set(
        m.kind == MessageKind::System && !m.is_redemption_line(),
        flag::SYSTEM,
    );
    set(t.first_message, flag::FIRST_MESSAGE);
    set(m.rare.bits > 0, flag::CHEER_MESSAGE);
    set(t.redeemed || m.rare.reward_id.is_some(), flag::REDEEMED);
    set(m.reply.is_some(), flag::REPLY);
    set(t.restricted, flag::RESTRICTED);
    set(t.low_trust, flag::MONITORED);
    set(t.watch_streak, flag::WATCH_STREAK);
    set(t.announcement, flag::ANNOUNCEMENT);
    f
}

#[derive(Debug)]
enum Kind {
    Author(Vec<String>),
    Badge(Vec<String>),
    Subtier(Vec<String>),
    Link,
    Channel(Vec<String>),
    Flags(u32),
    Regex(Option<fancy_regex::Regex>),
    Substring(String),
}

/// A `MessagePredicate`.
#[derive(Debug)]
pub struct Predicate {
    kind: Kind,
    negated: bool,
}

/// `QString::split(',', Qt::SkipEmptyParts)`.
fn list(value: &str) -> Vec<String> {
    value
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn contains_ci(list: &[String], value: &str) -> bool {
    list.iter()
        .any(|s| s.to_lowercase() == value.to_lowercase())
}

/// `Message::searchText`: for chat, the names then the text, so plain
/// words also find authors, by their nickname too.
fn search_text(m: &Message, nickname: Option<&str>) -> String {
    match (&m.kind, &m.sender.login) {
        (MessageKind::Chat, Some(login)) => {
            let nickname = nickname.unwrap_or_default();
            format!("{nickname} {} {login}: {}", m.sender.display_name, m.text)
        }
        _ => m.text.to_string(),
    }
}

impl Predicate {
    fn applies_impl(&self, m: &Message, nickname: Option<&str>) -> bool {
        match &self.kind {
            Kind::Author(authors) => {
                contains_ci(authors, &m.sender.display_name)
                    || m.sender
                        .login
                        .as_deref()
                        .is_some_and(|l| contains_ci(authors, l))
            }
            Kind::Badge(badges) => m.badges.iter().any(|b| contains_ci(badges, &b.name)),
            Kind::Subtier(tiers) => {
                // Only the first subscriber badge decides.
                m.badges
                    .iter()
                    .find(|b| b.name == "subscriber")
                    .is_some_and(|b| {
                        let tier = if b.version.chars().count() > 3 {
                            b.version
                                .chars()
                                .next()
                                .map(String::from)
                                .unwrap_or_default()
                        } else {
                            "1".to_owned()
                        };
                        tiers.contains(&tier)
                    })
            }
            Kind::Link => m
                .text
                .split(' ')
                .filter(|w| !w.is_empty())
                .any(|w| crate::links::parse(w).is_some()),
            // A chat of another site is found by its name there as well as by
            // its key.
            Kind::Channel(channels) => {
                if Platform::of(&m.channel) == Platform::Twitch {
                    return contains_ci(channels, &m.channel);
                }
                names_of(&m.channel).iter().any(|name| {
                    contains_ci(channels, name)
                        || contains_ci(channels, name.trim_start_matches('@'))
                })
            }
            Kind::Flags(flags) => {
                let have = message_flags(m);
                // Timeouts are system messages too, but `is:system` leaves
                // them out unless `is:timeout` is also asked for.
                if flags & flag::SYSTEM != 0 && flags & flag::TIMEOUT == 0 {
                    have & flags != 0 && !m.timeout
                } else {
                    have & flags != 0
                }
            }
            Kind::Regex(regex) => regex
                .as_ref()
                .is_some_and(|r| r.is_match(&*m.text).unwrap_or(false)),
            Kind::Substring(s) => search_text(m, nickname)
                .to_lowercase()
                .contains(&s.to_lowercase()),
        }
    }

    /// `MessagePredicate::appliesTo`.
    fn applies_to(&self, m: &Message, nickname: Option<&str>) -> bool {
        self.applies_impl(m, nickname) != self.negated
    }
}

fn badge_list(value: &str) -> Vec<String> {
    list(value)
        .into_iter()
        .map(|b| match b.to_lowercase().as_str() {
            "mod" => "moderator".to_owned(),
            "sub" => "subscriber".to_owned(),
            "prime" => "premium".to_owned(),
            _ => b,
        })
        .collect()
}

fn flag_set(value: &str) -> u32 {
    list(value)
        .iter()
        .map(|f| match f.as_str() {
            "deleted" | "disabled" => flag::DISABLED,
            "sub" | "subscription" => flag::SUBSCRIPTION,
            "timeout" | "ban" => flag::TIMEOUT,
            "highlighted" => flag::HIGHLIGHTED,
            "system" => flag::SYSTEM,
            "first-msg" => flag::FIRST_MESSAGE,
            "cheer-msg" => flag::CHEER_MESSAGE,
            "redemption" => flag::REDEEMED,
            "reply" => flag::REPLY,
            "restricted" => flag::RESTRICTED,
            "monitored" => flag::MONITORED,
            "shared" => flag::SHARED,
            "watch-streak" => flag::WATCH_STREAK,
            "announcement" => flag::ANNOUNCEMENT,
            _ => 0,
        })
        .fold(0, |a, b| a | b)
}

/// `SearchPopup::parsePredicates`.
pub fn parse_predicates(input: &str) -> Vec<Predicate> {
    let mut out = Vec::new();
    for caps in PREDICATE.captures_iter(input).filter_map(Result::ok) {
        let whole = caps.get(0).map_or("", |m| m.as_str());
        let name = caps.name("name").map_or("", |m| m.as_str());
        let negated = caps
            .name("negation")
            .is_some_and(|m| !m.as_str().is_empty());
        let raw = caps.name("value").map_or("", |m| m.as_str());
        // `remove(QRegularExpression(R"(^"|"$)"))`
        let value = raw.strip_prefix('"').unwrap_or(raw);
        let value = value.strip_suffix('"').unwrap_or(value);
        let kind = match name {
            "from" => Kind::Author(list(value)),
            "badge" => Kind::Badge(badge_list(value)),
            "subtier" => Kind::Subtier(list(value)),
            "has" if value == "link" => Kind::Link,
            "in" => Kind::Channel(list(value)),
            "is" => Kind::Flags(flag_set(value)),
            "regex" => Kind::Regex(
                fancy_regex::RegexBuilder::new(value)
                    .case_insensitive(true)
                    .build()
                    .ok(),
            ),
            _ => {
                out.push(Predicate {
                    kind: Kind::Substring(whole.to_owned()),
                    negated: false,
                });
                continue;
            }
        };
        out.push(Predicate { kind, negated });
    }
    out
}

/// `SearchPopup::filter`: whether a message passes every predicate.
/// `nickname`: what chat shows in place of the sender's name, if anything.
pub fn matches(predicates: &[Predicate], m: &Message, nickname: Option<&str>) -> bool {
    predicates.iter().all(|p| p.applies_to(m, nickname))
}

/// `SearchPopup::updateWindowTitle`.
pub fn window_title(channels: &[String]) -> String {
    let history = match channels {
        [_, _, ..] => "multiple channels'".to_owned(),
        [] => "<empty>'s".to_owned(),
        [c] => match c.as_str() {
            "/automod" => "automod".to_owned(),
            "/live" => "live".to_owned(),
            "/activity" => "activity".to_owned(),
            "/mentions" => "mentions".to_owned(),
            "/whispers" => "whispers".to_owned(),
            "" => "<empty>'s".to_owned(),
            c => format!("{c}'s"),
        },
    };
    format!("Searching in {history} history")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_twitch::events::Badge;

    fn msg(login: &str, text: &str) -> Message {
        let mut m = Message::system(text);
        m.kind = MessageKind::Chat;
        m.set_sender_login(Some(login));
        m.set_display_name(&login.to_uppercase());
        m.channel = "forsen".to_owned().into();
        m
    }

    fn find(query: &str, m: &Message) -> bool {
        matches(&parse_predicates(query), m, None)
    }

    /// Chats of other sites are found by the name they are shown with, and by
    /// their key.
    #[test]
    fn finds_chats_of_other_sites_by_name() {
        let mut m = msg("someone", "hi");
        m.channel = "kick:xqc".into();
        assert!(find("in:xqc", &m));
        assert!(find("in:forsen,XQC", &m));
        assert!(find("in:kick:xqc", &m));
        assert!(!find("in:forsen", &m));
        assert!(!find("in:youtube:xqc", &m));
        assert!(!find("-in:xqc", &m));
        // The name on Kick is "Some_Name", its link has a "-".
        m.channel = "kick:some-name".into();
        for name in ["Some_Name", "some-name", "kick:some_name"] {
            assert!(find(&format!("in:{name}"), &m), "{name}");
        }
        assert!(!find("in:somename", &m));
        m.channel = "youtube:@some.one".into();
        for name in ["some.one", "@some.one", "youtube:@some.one"] {
            assert!(find(&format!("in:{name}"), &m), "{name}");
        }
        m.channel = "xqc".into();
        assert!(find("in:xqc", &m));
        assert!(!find("in:kick:xqc", &m));
    }

    /// A sender is found by the nickname that chat shows, and still by the
    /// real name.
    #[test]
    fn finds_nicknames() {
        let m = msg("forsen", "hi");
        let find = |query: &str| matches(&parse_predicates(query), &m, Some("Baj"));
        assert!(find("baj"));
        assert!(find("forsen: hi"));
        // `from:` and `regex:` don't know nicknames, as in Chatterino.
        assert!(!find("from:baj"));
        assert!(!find("regex:baj"));
        assert!(!super::matches(&parse_predicates("baj"), &m, None));
    }

    #[test]
    fn parses_like_cpp() {
        let p = parse_predicates(r#"from:a,b -badge:mod regex:"kappa 123" hello in:x"#);
        assert_eq!(p.len(), 5);
        assert!(matches!(&p[0].kind, Kind::Author(a) if a == &["a", "b"]));
        assert!(matches!(&p[1].kind, Kind::Badge(b) if b == &["moderator"]) && p[1].negated);
        assert!(
            matches!(&p[2].kind, Kind::Regex(Some(r)) if r.as_str() == "kappa 123"),
            "{:?}",
            p[2]
        );
        assert!(matches!(&p[3].kind, Kind::Substring(s) if s == "hello"));
        // Unknown names and `-word` are plain substrings.
        let p = parse_predicates("foo:bar -word has:image");
        assert!(matches!(&p[0].kind, Kind::Substring(s) if s == "foo:bar"));
        assert!(matches!(&p[1].kind, Kind::Substring(s) if s == "-word") && !p[1].negated);
        assert!(matches!(&p[2].kind, Kind::Substring(s) if s == "has:image"));
        assert!(parse_predicates("   ").is_empty());
    }

    #[test]
    fn predicates_match_messages() {
        let mut m = msg("pajlada", "check https://chatterino.com out");
        m.badges = vec![
            Badge {
                name: "moderator".into(),
                version: "1".into(),
            },
            Badge {
                name: "subscriber".into(),
                version: "3012".into(),
            },
        ]
        .into();
        assert!(find("", &m));
        assert!(find("from:PAJLADA", &m));
        assert!(!find("!from:pajlada", &m));
        assert!(find("badge:mod", &m));
        assert!(find("subtier:3", &m) && !find("subtier:1", &m));
        assert!(find("has:link", &m) && !find("-has:link", &m));
        assert!(find("in:Forsen", &m) && !find("in:xqc", &m));
        assert!(find("regex:CHATTER.no", &m) && !find("regex:(", &m));
        // Plain words search the names too.
        assert!(find("pajlada: check", &m));
        assert!(find("CHECK out", &m) && !find("nope", &m));
        assert!(!find("is:system", &m));
    }

    #[test]
    fn flags() {
        let mut timeout = Message::system("x has been timed out.");
        timeout.timeout = true;
        let notice = Message::system("Now in slow mode.");
        assert!(find("is:system", &notice));
        assert!(!find("is:system", &timeout));
        assert!(find("is:system,timeout", &timeout));
        assert!(find("is:ban", &timeout));
        let mut first = msg("a", "hi");
        first.traits.first_message = true;
        assert!(find("is:first-msg", &first) && !find("is:reply", &first));
    }

    #[test]
    fn titles() {
        assert_eq!(
            window_title(&["forsen".into()]),
            "Searching in forsen's history"
        );
        assert_eq!(
            window_title(&["/mentions".into()]),
            "Searching in mentions history"
        );
        assert_eq!(
            window_title(&["a".into(), "b".into()]),
            "Searching in multiple channels' history"
        );
    }
}
