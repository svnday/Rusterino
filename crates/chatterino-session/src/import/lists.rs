//! Lists that come over entry by entry: what isn't in this app's list yet is
//! added at its end.

use chatterino_settings::nicknames::Nickname;
use chatterino_settings::{Settings, keys};
use serde_json::{Value, json};

use super::Part;
use super::source::{Entry, Source, as_list};

/// Entries for one of this app's lists, in the form it has them.
pub(super) struct List {
    pub part: Part,
    pub path: &'static str,
    pub entries: Vec<Value>,
    /// Two entries with the same identity are the same entry.
    identity: fn(&Value) -> Value,
}

impl List {
    pub fn new(
        part: Part,
        path: &'static str,
        entries: Vec<Value>,
        identity: fn(&Value) -> Value,
    ) -> Self {
        Self {
            part,
            path,
            entries,
            identity,
        }
    }

    /// Adds what's missing. Returns how many entries that was.
    pub fn merge(&self, settings: &mut Settings) -> usize {
        let mut list = as_list(settings.get_raw(self.path)).to_vec();
        let before = list.len();
        let mut have: Vec<Value> = list.iter().map(self.identity).collect();
        for entry in &self.entries {
            let identity = (self.identity)(entry);
            if !have.contains(&identity) {
                have.push(identity);
                list.push(entry.clone());
            }
        }
        let added = list.len() - before;
        if added > 0 {
            settings.set_raw(self.path, Value::Array(list));
        }
        added
    }
}

/// The lists that mean the same in both apps.
pub(super) fn read(source: &Source) -> Vec<List> {
    let lowercase = |value: &Value| json!(value.as_str().map(str::to_lowercase));
    let texts = |path: &str| -> Vec<Value> {
        let list = source.list(path).iter();
        list.filter(|value| value.as_str().is_some_and(|text| !text.is_empty()))
            .cloned()
            .collect()
    };
    let mut live = texts(crate::NOTIFIED_CHANNELS);
    live.retain(|name| {
        let name = name.as_str().unwrap_or_default();
        crate::settings_pages::notifications::is_valid_login(name)
    });
    vec![
        List::new(
            Part::ExcludedUsers,
            "/highlighting/blacklist",
            entries(source, "/highlighting/blacklist", |entry| {
                let pattern = entry.text("pattern");
                (!pattern.is_empty() && pattern != "blacklisted user").then(|| {
                    json!({
                        "pattern": pattern,
                        "regex": entry.flag("regex").unwrap_or(false),
                    })
                })
            }),
            |value| {
                let entry = Entry(value);
                let regex = entry.flag("regex").unwrap_or(false);
                json!([entry.text("pattern").to_lowercase(), regex])
            },
        ),
        List::new(
            Part::IgnoredPhrases,
            keys::IGNORED_MESSAGES,
            entries(source, keys::IGNORED_MESSAGES, |entry| {
                let pattern = entry.text("pattern");
                (!pattern.is_empty() && pattern != "my pattern").then(|| ignored_phrase(entry))
            }),
            |value| ignored_phrase(Entry(value)),
        ),
        List::new(
            Part::Nicknames,
            keys::NICKNAMES,
            entries(source, keys::NICKNAMES, |entry| {
                let nickname: Nickname = serde_json::from_value(entry.0.clone()).ok()?;
                let real = !nickname.name.is_empty() && nickname != Nickname::placeholder();
                real.then(|| serde_json::to_value(nickname).ok())?
            }),
            |value| {
                let entry = Entry(value);
                let flag = |key| entry.flag(key).unwrap_or(false);
                json!([entry.text("name"), flag("isRegex"), flag("isCaseSensitive")])
            },
        ),
        List::new(
            Part::MutedChannels,
            keys::MUTED_CHANNELS.path,
            texts(keys::MUTED_CHANNELS.path),
            lowercase,
        ),
        List::new(
            Part::LiveNotifications,
            crate::NOTIFIED_CHANNELS,
            live,
            lowercase,
        ),
        List::new(
            Part::LoggedChannels,
            keys::LOGGED_CHANNELS,
            entries(source, keys::LOGGED_CHANNELS, |entry| {
                let name = entry.text("channelName");
                (!name.is_empty()).then(|| json!({ "channelName": name }))
            }),
            |value| json!(Entry(value).text("channelName").to_lowercase()),
        ),
        List::new(
            Part::FavouriteEmotes,
            keys::FAVOURITE_EMOTES.path,
            texts(keys::FAVOURITE_EMOTES.path),
            Value::clone,
        ),
    ]
}

fn entries(source: &Source, path: &str, convert: impl Fn(Entry) -> Option<Value>) -> Vec<Value> {
    let entries = source.list(path).iter();
    entries.filter_map(|value| convert(Entry(value))).collect()
}

fn ignored_phrase(entry: Entry) -> Value {
    json!({
        "pattern": entry.text("pattern"),
        "regex": entry.flag("regex").unwrap_or(false),
        "isBlock": entry.flag("isBlock").unwrap_or(false),
        "replaceWith": entry.text("replaceWith"),
        "caseSensitive": entry.flag("caseSensitive").unwrap_or(true),
    })
}

/// Hidden users, which are Twitch logins here and work on every site: hiding
/// someone of another site could hide somebody else on Twitch. Also how many
/// of those there are.
pub(super) fn hidden_users(source: &Source) -> (List, usize) {
    let mut names = Vec::new();
    let mut others = 0;
    for value in source.list(keys::HIDDEN_USERS) {
        // Rusterino's own form, or Moltorino's.
        let entry = Entry(value);
        let login = value.as_str().unwrap_or(entry.text("login"));
        let login = login.trim().trim_start_matches('@').to_lowercase();
        let platform = entry.text("platform").to_lowercase();
        if matches!(platform.as_str(), "kick" | "youtube" | "tiktok") || login.is_empty() {
            others += 1;
        } else {
            names.push(json!(login));
        }
    }
    let list = List::new(Part::HiddenUsers, keys::HIDDEN_USERS, names, Value::clone);
    (list, others)
}
