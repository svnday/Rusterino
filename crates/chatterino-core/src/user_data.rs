//! Per-user data kept in `user-data.json` next to `settings.json`: a
//! custom name color and notes, by user ID.
//!
//! Ported from `controllers/userdata/UserDataController.cpp` and
//! `UserData.hpp`. The file has the C++ format (`{"users": {"<id>":
//! {"color": "#rrggbb", "notes": "..."}}}`), so one copied from Chatterino
//! works as is.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chatterino_settings::files::{self, Loaded};
use serde::{Deserialize, Serialize};

/// What is stored for one user (`UserData`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserData {
    /// A `#rrggbb` color for the user's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

impl UserData {
    pub fn is_empty(&self) -> bool {
        self.color.is_none() && self.notes.is_empty()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    users: BTreeMap<String, UserData>,
}

/// The users' data, saved on every change (`SaveAllTheTime`).
#[derive(Debug, Default)]
pub struct UserDataStore {
    path: Option<PathBuf>,
    users: BTreeMap<String, UserData>,
}

impl UserDataStore {
    /// Loads `path`, or its newest good backup when it is damaged; without
    /// either there is no data.
    pub fn load(path: PathBuf) -> Self {
        let users = match files::load(&path, parse) {
            Loaded::Found(file) => file.users,
            Loaded::Missing | Loaded::Damaged(_) => BTreeMap::new(),
        };
        Self {
            path: Some(path),
            users,
        }
    }

    /// `getUser`.
    pub fn get(&self, user_id: &str) -> Option<&UserData> {
        if user_id.is_empty() {
            return None;
        }
        self.users.get(user_id)
    }

    /// `setUserNotes`.
    pub fn set_notes(&mut self, user_id: &str, notes: &str) {
        if user_id.is_empty() {
            return;
        }
        self.users.entry(user_id.to_owned()).or_default().notes = notes.to_owned();
        self.update();
    }

    /// Which of `others` have a note or a color that the user has none of
    /// here.
    pub fn missing<'a>(
        &self,
        others: &'a BTreeMap<String, UserData>,
    ) -> Vec<(&'a String, &'a UserData)> {
        others
            .iter()
            .filter(|(id, other)| {
                let mine = self.users.get(*id);
                !id.is_empty()
                    && (!other.notes.is_empty() && mine.is_none_or(|m| m.notes.is_empty())
                        || other.color.is_some() && mine.is_none_or(|m| m.color.is_none()))
            })
            .collect()
    }

    /// Adds the notes and colors of `others` for the users that have none
    /// here. Returns for how many.
    pub fn fill_in(&mut self, others: &BTreeMap<String, UserData>) -> usize {
        let missing = self.missing(others);
        for (id, other) in &missing {
            let mine = self.users.entry((*id).clone()).or_default();
            if mine.notes.is_empty() {
                mine.notes.clone_from(&other.notes);
            }
            if mine.color.is_none() {
                mine.color.clone_from(&other.color);
            }
        }
        let count = missing.len();
        if count > 0 {
            self.update();
        }
        count
    }

    /// Drops empty entries and saves.
    fn update(&mut self) {
        self.users.retain(|_, u| !u.is_empty());
        if let Some(path) = &self.path
            && let Err(err) = self.save(path)
        {
            tracing::warn!("could not save {}: {err}", path.display());
        }
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let file = File {
            users: self.users.clone(),
        };
        let text = serde_json::to_string_pretty(&file).map_err(std::io::Error::other)?;
        files::save(path, &text, |old| parse(old).is_ok())
    }
}

fn parse(text: &str) -> Result<File, String> {
    serde_json::from_str(text).map_err(|err| err.to_string())
}

/// `UserInfoPopup::updateNotes`: what the card shows under its buttons,
/// if anything. Notes that are only whitespace show nothing.
pub fn notes_preview(notes: Option<&str>, hidden_by_streamer_mode: bool) -> Option<&str> {
    let notes = notes.filter(|n| !n.trim().is_empty())?;
    if hidden_by_streamer_mode {
        return Some("Notes hidden in streamer mode.");
    }
    Some(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_cpp_file_format() {
        let dir = std::env::temp_dir().join(format!("user-data-test-{}", std::process::id()));
        let path = dir.join("user-data.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            r##"{"users": {"11": {"color": "#ff0000"}, "22": {"notes": "old"}}}"##,
        )
        .unwrap();

        let mut store = UserDataStore::load(path.clone());
        assert_eq!(store.get("11").unwrap().color.as_deref(), Some("#ff0000"));
        store.set_notes("11", "**friend**");
        store.set_notes("22", "");
        store.set_notes("", "ignored");

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({"users": {"11": {"color": "#ff0000", "notes": "**friend**"}}}),
            "empty entries are dropped"
        );
        assert_eq!(
            UserDataStore::load(path).get("11").unwrap().notes,
            "**friend**"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_kept_and_its_backup_used() {
        let dir = std::env::temp_dir().join(format!("user-data-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("user-data.json");
        std::fs::write(&path, "{\"users\": {").unwrap();
        let mut store = UserDataStore::load(path.clone());
        store.set_notes("1", "one");
        store.set_notes("2", "two");
        let aside = dir.join("user-data.unreadable.json");
        assert_eq!(std::fs::read_to_string(aside).unwrap(), "{\"users\": {");
        std::fs::write(&path, "").unwrap();
        let store = UserDataStore::load(path);
        assert_eq!(store.get("1").unwrap().notes, "one");
        assert_eq!(store.get("2"), None, "that was after the backup");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fills_in_only_what_is_missing() {
        let user = |color: Option<&str>, notes: &str| UserData {
            color: color.map(str::to_owned),
            notes: notes.to_owned(),
        };
        let mut store = UserDataStore::default();
        store.set_notes("1", "mine");
        store.set_notes("2", "mine too");
        let others = BTreeMap::from([
            ("1".to_owned(), user(None, "theirs")),
            ("2".to_owned(), user(Some("#ff0000"), "theirs")),
            ("3".to_owned(), user(None, "theirs")),
            ("4".to_owned(), user(None, "")),
            (String::new(), user(None, "nobody")),
        ]);
        assert_eq!(store.fill_in(&others), 2);
        assert_eq!(store.get("1"), Some(&user(None, "mine")));
        assert_eq!(store.get("2"), Some(&user(Some("#ff0000"), "mine too")));
        assert_eq!(store.get("3"), Some(&user(None, "theirs")));
        assert_eq!(store.get("4"), None);
        assert_eq!(store.fill_in(&others), 0, "nothing is left to fill in");
    }

    #[test]
    fn previews_notes() {
        assert_eq!(notes_preview(None, false), None);
        assert_eq!(notes_preview(Some("  \n "), false), None);
        assert_eq!(notes_preview(Some("hi"), false), Some("hi"));
        assert_eq!(
            notes_preview(Some("hi"), true),
            Some("Notes hidden in streamer mode.")
        );
    }
}
