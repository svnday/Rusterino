//! Reading another Chatterino's files. Nothing here writes to its folder.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chatterino_settings::{FILE_NAME, LoadError, Settings};
use serde_json::Value;

/// Why a folder can't be imported from, worded for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error(
        "There are no Chatterino settings in that folder. Choose the folder \
         that has Chatterino's \"Settings\" folder in it."
    )]
    NotFound,
    /// None where one usually is.
    #[error(
        "There is no Chatterino or Moltorino on this computer. If yours is in a \
         folder of its own, use \"Import from another folder\"."
    )]
    NotInstalled,
    #[error("That is the folder Rusterino keeps its own settings in.")]
    Own,
    #[error("Chatterino's settings couldn't be read. Close Chatterino, then try again.")]
    Unreadable,
}

/// The other Chatterino's files.
pub(super) struct Source {
    /// Its `Settings` folder.
    pub dir: PathBuf,
    pub settings: Settings,
}

impl Source {
    /// Opens `folder`: the one with all of a Chatterino's files, or the
    /// `Settings` folder in it. `own` is the settings folder of this app.
    pub fn open(folder: &Path, own: Option<&Path>) -> Result<Self, OpenError> {
        let dir = [folder.join("Settings"), folder.to_owned()]
            .into_iter()
            .find(|dir| files(dir).iter().any(|file| file.is_file()))
            .ok_or(OpenError::NotFound)?;
        let real = |path: &Path| std::fs::canonicalize(path).ok();
        if own.is_some_and(|own| real(own).is_some_and(|own| real(&dir) == Some(own))) {
            return Err(OpenError::Own);
        }
        let settings = read_settings(&dir).ok_or(OpenError::Unreadable)?;
        Ok(Self { dir, settings })
    }

    /// Whether it's Moltorino. This app keeps a few settings where Moltorino
    /// does, so another folder of its own can look like one.
    pub fn is_moltorino(&self) -> bool {
        let own = self.get("/moltorino").and_then(Value::as_object);
        let shared = ["hiddenUsers", "activityFeed"];
        own.is_some_and(|own| own.keys().any(|key| !shared.contains(&key.as_str())))
    }

    /// The value at `path` in its settings. An empty text means the same as
    /// nothing at all: the other app's own default.
    pub fn get(&self, path: &str) -> Option<&Value> {
        let value = self.settings.get_raw(path)?;
        (!value.is_null() && value.as_str() != Some("")).then_some(value)
    }

    pub fn text(&self, path: &str) -> Option<&str> {
        self.get(path)?.as_str()
    }

    pub fn flag(&self, path: &str) -> Option<bool> {
        as_flag(self.get(path)?)
    }

    pub fn list(&self, path: &str) -> &[Value] {
        as_list(self.get(path))
    }

    /// Another JSON file in its `Settings` folder; null without one.
    pub fn file(&self, name: &str) -> Value {
        std::fs::read_to_string(self.dir.join(name))
            .ok()
            .and_then(|text| serde_json::from_str(without_bom(&text)).ok())
            .unwrap_or_default()
    }

    /// Its `Themes` folder.
    pub fn themes(&self) -> Option<PathBuf> {
        Some(self.dir.parent()?.join("Themes"))
    }
}

/// The text of a file without the mark some Windows programs put at its
/// start. Chatterino reads such files; a JSON parser doesn't.
pub(super) fn without_bom(text: &str) -> &str {
    text.trim_start_matches('\u{feff}')
}

/// `settings.json`, and what can stand in for it: Chatterino moves it away
/// for a moment to save, and keeps nine backups.
fn files(dir: &Path) -> Vec<PathBuf> {
    let suffixes = std::iter::once(".tmp".to_owned()).chain((1..=9).map(|n| format!(".bkp-{n}")));
    std::iter::once(String::new())
        .chain(suffixes)
        .map(|suffix| dir.join(format!("{FILE_NAME}{suffix}")))
        .collect()
}

fn read_settings(dir: &Path) -> Option<Settings> {
    let files = files(dir);
    for _ in 0..3 {
        match Settings::read_foreign(&files[0]) {
            Ok(settings) => return Some(settings),
            // The text of a JSON error can quote the file.
            Err(LoadError::Json(_)) => tracing::warn!("the other settings.json isn't valid JSON"),
            Err(LoadError::Io(err)) => tracing::warn!(%err, "could not read the other settings"),
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    files[1..]
        .iter()
        .find_map(|file| Settings::read_foreign(file).ok())
}

/// Any value as a list; one that isn't has nothing in it.
pub(super) fn as_list(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// A bool, which Chatterino also reads from a 1.
pub(super) fn as_flag(value: &Value) -> Option<bool> {
    value
        .as_bool()
        .or_else(|| value.as_i64().map(|number| number == 1))
}

/// One entry of a list: its fields.
#[derive(Clone, Copy)]
pub(super) struct Entry<'a>(pub &'a Value);

impl<'a> Entry<'a> {
    pub fn text(self, key: &str) -> &'a str {
        self.0.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    pub fn flag(self, key: &str) -> Option<bool> {
        as_flag(self.0.get(key)?)
    }

    pub fn list(self, key: &str) -> &'a [Value] {
        as_list(self.0.get(key))
    }

    /// The texts in a list.
    pub fn texts(self, key: &str) -> impl Iterator<Item = &'a str> {
        self.list(key)
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    }
}
