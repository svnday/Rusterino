//! Ignores: phrases that hide a message or get replaced, and blocked users.
//!
//! Ported from `src/controllers/ignores/IgnorePhrase.{hpp,cpp}` and
//! `IgnoreController.cpp` (`isIgnoredMessage`, `processIgnorePhrases`,
//! `makeRegexReplacement`). The JSON is the C++ `/ignore/phrases` format.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use chatterino_twitch::EmoteRange;
use fancy_regex::{Captures, Regex};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// `DEFAULT_IGNORE_PHRASE_REPLACE`.
pub const DEFAULT_REPLACE: &str = "***";

/// Regex replacements per phrase before giving up.
const MAX_REPLACEMENTS: usize = 128;

/// One row of the Ignores page's "Messages" tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnorePhrase {
    pub pattern: String,
    pub regex: bool,
    /// Hide the whole message instead of replacing the match.
    pub is_block: bool,
    pub replace_with: String,
    pub case_sensitive: bool,
}

impl Default for IgnorePhrase {
    /// `IgnorePhrase::createEmpty`.
    fn default() -> Self {
        Self {
            pattern: String::new(),
            regex: false,
            is_block: false,
            replace_with: DEFAULT_REPLACE.to_owned(),
            case_sensitive: true,
        }
    }
}

impl IgnorePhrase {
    /// The compiled regex; `None` when invalid.
    pub fn compiled(&self) -> Option<Regex> {
        let pattern = if self.case_sensitive {
            self.pattern.clone()
        } else {
            format!("(?i){}", self.pattern)
        };
        Regex::new(&pattern).ok()
    }

    pub fn is_regex_valid(&self) -> bool {
        self.compiled().is_some()
    }

    /// [`Self::compiled`], compiling a pattern once however many messages
    /// it's run on: building the regex costs far more than matching it.
    fn cached(&self) -> Option<Arc<Regex>> {
        /// By pattern, for case-insensitive and case-sensitive use.
        type Cache = HashMap<String, [Option<Option<Arc<Regex>>>; 2]>;
        /// More patterns than anyone's ignore list holds; past it the
        /// cache starts over rather than grow with every edit.
        const MAX_PATTERNS: usize = 512;
        static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

        let Ok(mut cache) = CACHE.lock() else {
            return self.compiled().map(Arc::new);
        };
        let slot = usize::from(self.case_sensitive);
        if let Some(Some(regex)) = cache.get(&self.pattern).map(|e| &e[slot]) {
            return regex.clone();
        }
        if cache.len() >= MAX_PATTERNS && !cache.contains_key(&self.pattern) {
            cache.clear();
        }
        let regex = self.compiled().map(Arc::new);
        cache.entry(self.pattern.clone()).or_default()[slot] = Some(regex.clone());
        regex
    }

    /// `IgnorePhrase::isMatch`.
    pub fn is_match(&self, subject: &str) -> bool {
        if self.pattern.is_empty() {
            return false;
        }
        if self.regex {
            return self
                .cached()
                .is_some_and(|r| r.is_match(subject).unwrap_or(false));
        }
        if self.case_sensitive {
            subject.contains(&self.pattern)
        } else {
            find_ci(subject, &self.pattern, 0).is_some()
        }
    }
}

impl Serialize for IgnorePhrase {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        serde_json::json!({
            "pattern": self.pattern,
            "regex": self.regex,
            "isBlock": self.is_block,
            "replaceWith": self.replace_with,
            "caseSensitive": self.case_sensitive,
        })
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for IgnorePhrase {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let b = |k: &str| v.get(k).and_then(Value::as_bool);
        Ok(Self {
            pattern: s("pattern").unwrap_or_default(),
            regex: b("regex").unwrap_or(false),
            is_block: b("isBlock").unwrap_or(false),
            replace_with: s("replaceWith").unwrap_or_default(),
            case_sensitive: b("caseSensitive").unwrap_or(true),
        })
    }
}

/// `/ignore/showBlockedUsers` (`ShowIgnoredUsersMessages`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ShowBlockedUsersMessages {
    #[default]
    Never,
    IfModerator,
    IfBroadcaster,
}

impl ShowBlockedUsersMessages {
    pub fn from_setting(value: i64) -> Self {
        match value {
            1 => Self::IfModerator,
            2 => Self::IfBroadcaster,
            _ => Self::Never,
        }
    }
}

/// Everything the Ignores settings page edits, plus the logged-in
/// account's Twitch blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoreSettings {
    /// `/ignore/phrases`
    pub phrases: Vec<IgnorePhrase>,
    /// `/ignore/enableTwitchBlockedUsers`, default on.
    pub enable_twitch_blocked_users: bool,
    /// `/ignore/showBlockedUsers`
    pub show_blocked_users_messages: ShowBlockedUsersMessages,
    /// `TwitchAccount::blockedUserIds`, from Helix.
    pub blocked_user_ids: HashSet<String>,
    /// `TwitchAccount::blockedUserLogins`.
    pub blocked_user_logins: HashSet<String>,
    /// Moltorino's local "hidden users" (lowercase logins): their messages
    /// and messages that tag them are never shown.
    pub hidden_users: HashSet<String>,
}

impl Default for IgnoreSettings {
    fn default() -> Self {
        Self {
            phrases: Vec::new(),
            enable_twitch_blocked_users: true,
            show_blocked_users_messages: ShowBlockedUsersMessages::Never,
            blocked_user_ids: HashSet::new(),
            blocked_user_logins: HashSet::new(),
            hidden_users: HashSet::new(),
        }
    }
}

/// `IgnoredMessageParameters`.
#[derive(Debug, Clone, Copy, Default)]
pub struct IgnoreParams<'a> {
    pub message: &'a str,
    pub user_id: &'a str,
    pub user_login: &'a str,
    pub is_mod: bool,
    pub is_broadcaster: bool,
}

/// Whether `c` can be part of a name, and doesn't just follow a tag.
fn in_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `text` tags `name`, which can be of several words. Both are in
/// lowercase.
fn tags_words(text: &str, name: &str) -> bool {
    text.match_indices('@').any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let rest = text[at + 1..].strip_prefix(name);
        // As with one word: the last may only have punctuation after it.
        let ends = |rest: &str| !rest.chars().take_while(|c| !c.is_whitespace()).any(in_name);
        before.is_none_or(char::is_whitespace) && rest.is_some_and(ends)
    })
}

impl IgnoreSettings {
    /// Whether `login` is hidden, or `text` tags a hidden user (`@name`).
    pub fn hides_user(&self, login: &str, text: &str) -> bool {
        if self.hidden_users.is_empty() {
            return false;
        }
        if self.hidden_users.contains(&login.to_lowercase()) {
            return true;
        }
        if !text.contains('@') {
            return false;
        }
        let tags_one = text.split_whitespace().any(|word| {
            word.strip_prefix('@').is_some_and(|name| {
                let name = name.trim_end_matches(|c| !in_name(c));
                self.hidden_users.contains(&name.to_lowercase())
            })
        });
        // Names on YouTube can have spaces.
        let has_space = |name: &&String| name.contains(char::is_whitespace);
        let mut long = self.hidden_users.iter().filter(has_space);
        tags_one || long.any(|name| tags_words(&text.to_lowercase(), name))
    }

    /// `isIgnoredMessage`: a blocking phrase matches, or the sender is
    /// blocked on Twitch (unless the setting shows them to mods or the
    /// broadcaster).
    pub fn is_ignored(&self, p: &IgnoreParams<'_>) -> bool {
        if !p.message.is_empty()
            && self
                .phrases
                .iter()
                .any(|phrase| phrase.is_block && phrase.is_match(p.message))
        {
            return true;
        }
        if !self.enable_twitch_blocked_users {
            return false;
        }
        let blocked = if !p.user_id.is_empty() {
            self.blocked_user_ids.contains(p.user_id)
        } else if !p.user_login.is_empty() {
            self.blocked_user_logins.contains(p.user_login)
        } else {
            false
        };
        if !blocked {
            return false;
        }
        match self.show_blocked_users_messages {
            ShowBlockedUsersMessages::IfModerator => !(p.is_mod || p.is_broadcaster),
            ShowBlockedUsersMessages::IfBroadcaster => !p.is_broadcaster,
            ShowBlockedUsersMessages::Never => true,
        }
    }

    /// `processIgnorePhrases`: runs every replacing phrase over `content`
    /// and moves Twitch emote positions along. Emotes inside a replaced
    /// part are kept only if their name is still a word nearby.
    pub fn process_phrases(&self, content: &mut String, emotes: &mut Vec<EmoteRange>) {
        for phrase in &self.phrases {
            if phrase.is_block || phrase.pattern.is_empty() {
                continue;
            }
            if phrase.regex {
                let Some(regex) = phrase.cached() else {
                    continue;
                };
                let mut from = 0; // byte offset
                let mut iterations = 0;
                while let Ok(Some(caps)) = regex.captures_from_pos(content.as_str(), from) {
                    let m = caps.get(0).expect("group 0");
                    let replacement = if regex.captures_len() > 1 {
                        regex_replacement(&caps, &phrase.replace_with, regex.captures_len() - 1)
                    } else {
                        phrase.replace_with.clone()
                    };
                    let (start, end) = (m.start(), m.end());
                    drop(caps);
                    replace_at(content, emotes, start, end, &replacement);
                    from = start + replacement.len();
                    if end == start && replacement.is_empty() {
                        // An empty match: step over a character.
                        match content[from..].chars().next() {
                            Some(c) => from += c.len_utf8(),
                            None => break,
                        }
                    }
                    iterations += 1;
                    if iterations >= MAX_REPLACEMENTS {
                        *content = "Too many replacements - check your ignores!".to_owned();
                        emotes.clear();
                        return;
                    }
                    if from > content.len() {
                        break;
                    }
                }
                continue;
            }
            let mut from = 0;
            loop {
                let found = if phrase.case_sensitive {
                    content[from..]
                        .find(&phrase.pattern)
                        .map(|i| (from + i, phrase.pattern.len()))
                } else {
                    find_ci(content, &phrase.pattern, from)
                };
                let Some((start, len)) = found else {
                    break;
                };
                replace_at(content, emotes, start, start + len, &phrase.replace_with);
                from = start + phrase.replace_with.len();
            }
        }
    }
}

/// Case-insensitive `find` from byte `from`: (byte start, byte length).
fn find_ci(haystack: &str, needle: &str, from: usize) -> Option<(usize, usize)> {
    let needle: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    let starts = haystack[from..].char_indices().map(|(i, _)| from + i);
    for start in starts {
        let mut it = haystack[start..].char_indices();
        let mut matched = 0;
        let mut end = start;
        'outer: while matched < needle.len() {
            let Some((i, c)) = it.next() else {
                break;
            };
            for lc in c.to_lowercase() {
                if needle.get(matched) != Some(&lc) {
                    break 'outer;
                }
                matched += 1;
            }
            end = start + i + c.len_utf8();
        }
        if matched == needle.len() {
            return Some((start, end - start));
        }
    }
    None
}

/// `makeRegexReplacement`: `\1`..`\99` in the replacement become the
/// captured groups.
fn regex_replacement(caps: &Captures<'_, str>, replacement: &str, groups: usize) -> String {
    let chars: Vec<char> = replacement.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\'
            && let Some(d) = chars.get(i + 1).and_then(|c| c.to_digit(10))
            && d > 0
            && (d as usize) <= groups
        {
            let mut no = d as usize;
            let mut len = 2;
            if let Some(d2) = chars.get(i + 2).and_then(|c| c.to_digit(10))
                && no * 10 + d2 as usize <= groups
            {
                no = no * 10 + d2 as usize;
                len = 3;
            }
            if let Some(g) = caps.get(no) {
                out.push_str(g.as_str());
            }
            i += len;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn char_index(s: &str, byte: usize) -> usize {
    s[..byte].chars().count()
}

/// `replaceMessageAt`, with byte offsets into `content` and emote ranges
/// in characters.
fn replace_at(
    content: &mut String,
    emotes: &mut Vec<EmoteRange>,
    start: usize,
    end: usize,
    replacement: &str,
) {
    let from = char_index(content, start);
    let len = char_index(content, end) - from;
    // removeSpecialsInRange
    let (inside, outside): (Vec<_>, Vec<_>) = std::mem::take(emotes).into_iter().partition(|e| {
        let e_len = e.end + 1 - e.start;
        if e.start < from {
            e.start + e_len > from
        } else {
            e.start < from + len
        }
    });
    // Only emotes come back; a GIF in the replaced text is dropped, as in
    // C++.
    let names: Vec<(EmoteRange, String)> = inside
        .into_iter()
        .filter(|e| e.gif_id().is_none())
        .filter_map(|e| e.name_in(content).map(|n| (e.clone(), n.to_owned())))
        .collect();
    *emotes = outside;

    content.replace_range(start..end, replacement);
    let repl_len = replacement.chars().count();

    // shiftIndicesAfter
    for e in emotes.iter_mut() {
        if e.start >= from + len {
            e.start = e.start + repl_len - len;
            e.end = e.end + repl_len - len;
        }
    }

    // The words around the replacement.
    let chars: Vec<char> = content.chars().collect();
    let mut word_start = from;
    while word_start > 0 && chars[word_start - 1] != ' ' {
        word_start -= 1;
    }
    let mut word_end = from + repl_len;
    while word_end < chars.len() && chars[word_end] != ' ' {
        word_end += 1;
    }
    let extended: String = chars[word_start..word_end].iter().collect();
    for (mut emote, name) in names {
        let Ok(re) = Regex::new(&format!(r"\b{}\b", fancy_regex::escape(&name))) else {
            continue;
        };
        if let Ok(Some(m)) = re.find(&extended) {
            emote.start = word_start + char_index(&extended, m.start());
            emote.end = emote.start + name.chars().count() - 1;
            emotes.push(emote);
        }
    }
    emotes.sort_by_key(|e| e.start);
    // TODO: addReplEmotes, emotes of the account named in the replacement.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrase(pattern: &str, regex: bool, replace: &str) -> IgnorePhrase {
        IgnorePhrase {
            pattern: pattern.into(),
            regex,
            replace_with: replace.into(),
            ..IgnorePhrase::default()
        }
    }

    fn run(phrases: Vec<IgnorePhrase>, text: &str, emotes: &str) -> (String, Vec<EmoteRange>) {
        let settings = IgnoreSettings {
            phrases,
            ..IgnoreSettings::default()
        };
        let mut content = text.to_owned();
        let mut emotes = EmoteRange::parse_list(emotes);
        settings.process_phrases(&mut content, &mut emotes);
        (content, emotes)
    }

    #[test]
    fn replaces_plain_phrases_and_shifts_emotes() {
        let (text, emotes) = run(
            vec![phrase("bad", false, "***")],
            "a bad word Kappa",
            "25:11-15",
        );
        assert_eq!(text, "a *** word Kappa");
        assert_eq!(emotes[0].name_in(&text), Some("Kappa"));

        let (text, _) = run(vec![phrase("ab", false, "x")], "ababAB", "");
        assert_eq!(text, "xxAB", "case-sensitive by default");
        let mut ci = phrase("ab", false, "x");
        ci.case_sensitive = false;
        let (text, _) = run(vec![ci], "ababAB", "");
        assert_eq!(text, "xxx");
    }

    #[test]
    fn regex_replacements_use_capture_groups() {
        let (text, _) = run(
            vec![phrase(r"(\w+)@(\w+)", true, r"\2 at \1")],
            "mail bob@home now",
            "",
        );
        assert_eq!(text, "mail home at bob now");
    }

    #[test]
    fn emotes_in_replaced_words_survive_if_still_there() {
        // "KappaPride" -> "Kappa": the Kappa emote over the old word is
        // found again; one fully replaced goes away.
        let (text, emotes) = run(
            vec![phrase("Pride", false, "")],
            "KappaPride Kappa",
            "25:11-15",
        );
        assert_eq!(text, "Kappa Kappa");
        assert_eq!(emotes.len(), 1);
        assert_eq!(emotes[0].name_in(&text), Some("Kappa"));
        let (text, emotes) = run(vec![phrase("Kappa", false, "x")], "hi Kappa", "25:3-7");
        assert_eq!(text, "hi x");
        assert!(emotes.is_empty());
    }

    #[test]
    fn too_many_replacements() {
        let (text, _) = run(vec![phrase("a", true, "a")], &"a".repeat(200), "");
        assert_eq!(text, "Too many replacements - check your ignores!");
    }

    #[test]
    fn blocking_phrases_and_blocked_users() {
        let mut s = IgnoreSettings::default();
        s.phrases.push(IgnorePhrase {
            is_block: true,
            ..phrase("spoiler", false, "")
        });
        let p = |message, user_id| IgnoreParams {
            message,
            user_id,
            ..IgnoreParams::default()
        };
        assert!(s.is_ignored(&p("big spoiler here", "")));
        assert!(!s.is_ignored(&p("Spoiler", "")), "case-sensitive");
        s.blocked_user_ids.insert("42".into());
        assert!(s.is_ignored(&p("hi", "42")));
        s.show_blocked_users_messages = ShowBlockedUsersMessages::IfModerator;
        let mut mod_view = p("hi", "42");
        mod_view.is_mod = true;
        assert!(!s.is_ignored(&mod_view));
        s.enable_twitch_blocked_users = false;
        assert!(!s.is_ignored(&p("hi", "42")));
    }

    #[test]
    fn reads_the_cpp_json() {
        let p: IgnorePhrase = serde_json::from_str(
            r#"{"pattern":"x","regex":true,"isBlock":false,"replaceWith":"y"}"#,
        )
        .unwrap();
        assert!(p.case_sensitive, "missing caseSensitive means true");
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({"pattern":"x","regex":true,"isBlock":false,"replaceWith":"y","caseSensitive":true})
        );
    }
}

#[cfg(test)]
mod hidden_tests {
    use super::*;

    #[test]
    fn hidden_users_hide_messages_and_tags() {
        let mut s = IgnoreSettings::default();
        assert!(!s.hides_user("Bob", "hi"));
        s.hidden_users.insert("bob".into());
        assert!(s.hides_user("Bob", "hi"));
        assert!(s.hides_user("alice", "hey @Bob, look"));
        assert!(!s.hides_user("alice", "hey bobby"));
    }

    #[test]
    fn a_name_of_several_words_is_tagged_with_all_of_them() {
        let s = IgnoreSettings {
            hidden_users: ["bob smith".to_owned(), "山田\u{3000}太郎".to_owned()].into(),
            ..Default::default()
        };
        for text in [
            "@Bob Smith",
            "hey @bob smith, look",
            "@al @Bob Smith hi",
            "(hey @bob smith)... hi",
            "@山田\u{3000}太郎 hi",
        ] {
            assert!(s.hides_user("alice", text), "{text}");
        }
        for text in [
            "@bob",
            "@bob smithers",
            "@Bob Smith-Jones hi",
            "@bob smith.jr",
            "@山田 hi",
            "bob smith",
            "a@bob smith",
            "@ bob smith",
        ] {
            assert!(!s.hides_user("alice", text), "{text}");
        }
    }
}
