//! Nicknames: show another name for a user in chat.
//!
//! Ported from `controllers/nicknames/Nickname.hpp` and
//! `Settings::matchNickname` in `singletons/Settings.cpp`. Stored as a list
//! at [`keys::NICKNAMES`] (`/nicknames`), each entry
//! `{"name", "replace", "isRegex", "isCaseSensitive"}`.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use fancy_regex::{Regex, RegexBuilder};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{Settings, keys};

/// One row of the Nicknames page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Nickname {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub replace: String,
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_regex: bool,
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_case_sensitive: bool,
}

impl Nickname {
    pub fn new(name: &str, replace: &str, is_regex: bool, is_case_sensitive: bool) -> Self {
        Self {
            name: name.to_owned(),
            replace: replace.to_owned(),
            is_regex,
            is_case_sensitive,
        }
    }

    /// The row the page's Add button appends.
    pub fn placeholder() -> Self {
        Self::new("Username", "Nickname", false, false)
    }

    /// `Nickname::match` without a cached regex; see [`Nicknames`] for the
    /// fast path used while drawing messages.
    pub fn matches(&self, username: &str) -> Option<String> {
        CompiledNickname::new(self.clone()).matches(username)
    }
}

/// pajlada reads a bool from `true`/`false`, or from an int (1 is true).
fn lenient_bool<'de, D: Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
    let value = serde_json::Value::deserialize(de)?;
    Ok(match value {
        serde_json::Value::Bool(b) => b,
        serde_json::Value::Number(n) => n.as_i64() == Some(1),
        _ => false,
    })
}

#[derive(Debug)]
struct CompiledNickname {
    nickname: Nickname,
    /// `None` when not a regex, `Some(None)` when the regex is invalid.
    regex: Option<Option<Regex>>,
    replacement: String,
}

impl CompiledNickname {
    fn new(nickname: Nickname) -> Self {
        let regex = nickname.is_regex.then(|| {
            RegexBuilder::new(&nickname.name)
                .case_insensitive(!nickname.is_case_sensitive)
                .build()
                .ok()
        });
        let replacement = qt_replacement(&nickname.replace);
        Self {
            nickname,
            regex,
            replacement,
        }
    }

    fn matches(&self, username: &str) -> Option<String> {
        match &self.regex {
            Some(regex) => {
                let regex = regex.as_ref()?;
                if self.nickname.name.is_empty() {
                    return None;
                }
                let replaced = regex.replace_all(username, self.replacement.as_str());
                (replaced != username).then(|| replaced.into_owned())
            }
            None => {
                let equal = if self.nickname.is_case_sensitive {
                    self.nickname.name == username
                } else {
                    self.nickname.name.to_lowercase() == username.to_lowercase()
                };
                equal.then(|| self.nickname.replace.clone())
            }
        }
    }
}

/// Converts a `QString::replace(QRegularExpression, after)` replacement,
/// where `\1`..`\99` are captures and `\\` is a backslash, into the `regex`
/// crate's `$` syntax.
fn qt_replacement(after: &str) -> String {
    let mut out = String::with_capacity(after.len());
    let mut chars = after.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '$' => out.push_str("$$"),
            '\\' => match chars.peek().copied() {
                Some(d) if d.is_ascii_digit() => {
                    let mut digits = String::new();
                    while let Some(d) = chars.peek().copied() {
                        if d.is_ascii_digit() && digits.len() < 2 {
                            digits.push(d);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    out.push_str("${");
                    out.push_str(&digits);
                    out.push('}');
                }
                Some('\\') => {
                    chars.next();
                    out.push('\\');
                }
                _ => out.push('\\'),
            },
            c => out.push(c),
        }
    }
    out
}

/// How many names [`Nicknames`] remembers before it starts over.
const REMEMBERED: usize = 2000;

/// The nickname list, compiled once.
#[derive(Debug, Default)]
pub struct Nicknames {
    rows: Vec<CompiledNickname>,
    /// The names already looked for: chats ask for a name each time they
    /// draw it.
    found: Mutex<HashMap<String, Option<String>>>,
}

impl Nicknames {
    pub fn new(list: Vec<Nickname>) -> Self {
        Self {
            rows: list.into_iter().map(CompiledNickname::new).collect(),
            found: Mutex::default(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Whether this is the list compiled here.
    pub fn is_of(&self, list: &[Nickname]) -> bool {
        self.rows.iter().map(|row| &row.nickname).eq(list)
    }

    /// The nickname for `username`, from the first matching row
    /// (`Settings::matchNickname`).
    pub fn match_nickname(&self, username: &str) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(nickname) = found.get(username) {
            return nickname.clone();
        }
        let nickname = self.rows.iter().find_map(|row| row.matches(username));
        if found.len() >= REMEMBERED {
            found.clear();
        }
        found.insert(username.to_owned(), nickname.clone());
        nickname
    }
}

/// Reads the nickname list.
pub fn load(settings: &Settings) -> Vec<Nickname> {
    settings.get_serde(keys::NICKNAMES)
}

/// Writes the nickname list.
pub fn store(settings: &mut Settings, list: &[Nickname]) {
    settings.set_serde(keys::NICKNAMES, &list);
}
