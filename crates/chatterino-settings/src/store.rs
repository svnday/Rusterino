//! The settings document and its file, ported from pajlada/settings'
//! `SettingManager` and `Backup::saveWithBackup` together with
//! `singletons/Settings.cpp` (snapshots, migrations, save on request).
//!
//! The whole `settings.json` is kept as one JSON tree. A setting's path such
//! as `/appearance/messages/showTimestamps` addresses nested objects, exactly
//! like pajlada does, so keys this port doesn't know yet (highlights written
//! by the C++ app, hotkeys, ...) survive a load and save untouched.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Map, Value};

use crate::Setting;
use crate::value::SettingValue;

/// File name inside the settings directory.
/// Top-level key of the accounts, which snapshots leave alone.
/// Values kept by their own controllers in C++ rather than as
/// `ChatterinoSetting`s, so a settings snapshot doesn't cover them: the
/// accounts (`TwitchAccountManager`) and the hotkeys (`HotkeyController`).
const UNSNAPSHOTTED_KEYS: [&str; 2] = ["accounts", "hotkeys"];

pub const FILE_NAME: &str = "settings.json";

/// `settingsInstance->setBackupSlots(9)` in `Settings.cpp`.
pub const BACKUP_SLOTS: u8 = 9;

/// Why `settings.json` couldn't be loaded (`SettingManager::LoadError`).
#[derive(Debug)]
pub enum LoadError {
    /// The file couldn't be opened or read.
    Io(io::Error),
    /// The file isn't valid JSON, or its root isn't an object.
    Json(String),
}

impl std::fmt::Display for LoadError {
    // Same messages as the lambda in the `Settings` constructor.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "Failed to read file: {err}"),
            Self::Json(_) => f.write_str("File contained malformed JSON"),
        }
    }
}

impl std::error::Error for LoadError {}

/// `SettingManager::SaveResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveResult {
    Success,
    Failed,
    /// Nothing changed since the last save, or saving is disabled.
    Skipped,
}

/// A backup next to the settings file (`settings.json.bkp-N`), as listed by
/// `backup::findBackupsFor` for the restore-backups dialog.
#[derive(Debug, Clone)]
pub struct BackupFile {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    pub size: u64,
    pub state: BackupState,
}

/// `backup::BackupState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupState {
    Ok,
    UnableToRead,
    BadContents,
}

/// All settings. Read a value with [`Settings::get`], change it with
/// [`Settings::set`], and write the file with [`Settings::save`].
pub struct Settings {
    doc: Map<String, Value>,
    file: Option<PathBuf>,
    unsaved: bool,
    save_disabled: bool,
    snapshot: Option<Map<String, Value>>,
    generation: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl Settings {
    /// Settings that are never written to disk, for tests and `--safe-mode`
    /// style runs.
    pub fn in_memory() -> Self {
        Self {
            doc: Map::new(),
            file: None,
            unsaved: false,
            save_disabled: false,
            snapshot: None,
            generation: 0,
        }
    }

    /// Loads `<dir>/settings.json`, then runs the C++ migrations.
    ///
    /// Like `SettingManager::loadFrom` with `attemptLoadFromTemporaryFile`,
    /// a broken or missing `settings.json` is recovered from
    /// `settings.json.tmp` (left behind by a save that crashed halfway).
    /// A missing file is not an error: it's a first launch.
    ///
    /// On any other error the returned settings are empty but still point at
    /// the file, so the caller can offer the backups from
    /// [`find_backups`] and call [`Settings::reload`]. Saving over a broken
    /// file only happens after a setting changes, the same as in C++.
    pub fn load(dir: &Path) -> (Self, Option<LoadError>) {
        let mut settings = Self::in_memory();
        settings.file = Some(dir.join(FILE_NAME));
        let err = settings.reload().err();
        settings.migrate();
        (settings, err)
    }

    /// Another app's `settings.json`, to copy values from. It has no file
    /// to save to, so nothing done with it can change that app's file.
    pub fn read_foreign(path: &Path) -> Result<Self, LoadError> {
        let mut settings = Self::in_memory();
        settings.doc = read_document(path)?;
        Ok(settings)
    }

    /// Every value, unsaved and without a file: to try a change out.
    pub fn scratch_copy(&self) -> Self {
        let mut copy = Self::in_memory();
        copy.doc = self.doc.clone();
        copy
    }

    /// Makes a change that the settings dialog's Cancel doesn't undo: it is
    /// made to the values Cancel puts back too.
    pub fn change_for_good<T>(&mut self, change: impl Fn(&mut Self) -> T) -> T {
        if let Some(snapshot) = self.snapshot.take() {
            let mut before = Self::in_memory();
            before.doc = snapshot;
            change(&mut before);
            self.snapshot = Some(before.doc);
        }
        change(self)
    }

    /// Reads the settings file again, replacing every value.
    pub fn reload(&mut self) -> Result<(), LoadError> {
        let Some(path) = self.file.clone() else {
            return Ok(());
        };
        let result = match read_document(&path) {
            Ok(doc) => Ok(doc),
            Err(err) => {
                let tmp = with_suffix(&path, ".tmp");
                match read_document(&tmp) {
                    Ok(doc) => {
                        tracing::warn!(
                            "{}: {err}; recovered from {}",
                            path.display(),
                            tmp.display()
                        );
                        // Save the recovered contents as the real file, then
                        // drop the temporary one.
                        if let Err(e) = write_document(&path, &doc) {
                            tracing::warn!("could not save recovered settings: {e}");
                        } else {
                            let _ = fs::remove_file(&tmp);
                        }
                        Ok(doc)
                    }
                    Err(_) => Err(err),
                }
            }
        };
        match result {
            Ok(doc) => {
                self.doc = doc;
                self.unsaved = false;
                self.generation += 1;
                Ok(())
            }
            Err(LoadError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
                self.doc = Map::new();
                Ok(())
            }
            Err(err) => {
                tracing::warn!("Settings failed to load: {err}");
                self.doc = Map::new();
                Err(err)
            }
        }
    }

    /// The file this store saves to, if any.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Increases every time any value changes. Code that caches something
    /// derived from settings compares it to know when to recompute.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether there are changes that haven't been saved.
    pub fn has_unsaved_changes(&self) -> bool {
        self.unsaved
    }

    /// The setting's value, or its default when it was never set or its
    /// stored value has the wrong type.
    pub fn get<T: SettingValue>(&self, setting: &Setting<T>) -> T {
        self.get_raw(setting.path)
            .and_then(T::from_json)
            .unwrap_or_else(|| setting.default())
    }

    /// Changes a setting. Like pajlada, setting a value that equals the
    /// stored one is not a change, but setting the default value of a
    /// setting that was never set does write it.
    pub fn set<T: SettingValue>(&mut self, setting: &Setting<T>, value: T) {
        self.set_raw(setting.path, value.to_json());
    }

    /// `Setting::resetToDefaultValue`.
    pub fn reset<T: SettingValue>(&mut self, setting: &Setting<T>) {
        self.set(setting, setting.default());
    }

    /// `Setting::hasValueBeenSet`: whether the file has a value for the path.
    pub fn is_set(&self, path: &str) -> bool {
        self.get_raw(path).is_some()
    }

    /// The JSON stored at a path, for settings with structured values
    /// (highlights, filters, nicknames, ...) that their owners deserialize
    /// with serde.
    pub fn get_raw(&self, path: &str) -> Option<&Value> {
        let mut parts = split_path(path);
        let first = parts.next()?;
        let mut value = self.doc.get(first)?;
        for part in parts {
            value = value.as_object()?.get(part)?;
        }
        Some(value)
    }

    /// Stores JSON at a path, creating parent objects as needed.
    pub fn set_raw(&mut self, path: &str, value: Value) {
        let parts: Vec<&str> = split_path(path).collect();
        let Some((last, parents)) = parts.split_last() else {
            return;
        };
        let mut obj = &mut self.doc;
        for part in parents {
            let entry = obj
                .entry((*part).to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            obj = entry.as_object_mut().expect("just made an object");
        }
        if obj.get(*last) == Some(&value) {
            return;
        }
        obj.insert((*last).to_owned(), value);
        self.unsaved = true;
        self.generation += 1;
    }

    /// `SettingManager::gRemoveSetting`: deletes the value (or the whole
    /// object) at a path.
    pub fn remove_raw(&mut self, path: &str) {
        let parts: Vec<&str> = split_path(path).collect();
        let Some((last, parents)) = parts.split_last() else {
            return;
        };
        let mut obj = &mut self.doc;
        for part in parents {
            match obj.get_mut(*part).and_then(Value::as_object_mut) {
                Some(next) => obj = next,
                None => return,
            }
        }
        if obj.remove(*last).is_some() {
            self.unsaved = true;
            self.generation += 1;
        }
    }

    /// `SettingManager::getObjectKeys`: the keys of the object at a path.
    pub fn object_keys(&self, path: &str) -> Vec<String> {
        self.get_raw(path)
            .and_then(Value::as_object)
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Reads a structured setting with serde; an empty `Vec` (or the
    /// type's default) when it's missing or malformed.
    pub fn get_serde<T: serde::de::DeserializeOwned + Default>(&self, path: &str) -> T {
        self.get_raw(path)
            .and_then(|v| match serde_json::from_value(v.clone()) {
                Ok(v) => Some(v),
                Err(err) => {
                    tracing::warn!("setting {path} is malformed: {err}");
                    None
                }
            })
            .unwrap_or_default()
    }

    /// Writes a structured setting with serde.
    pub fn set_serde<T: serde::Serialize>(&mut self, path: &str, value: &T) {
        match serde_json::to_value(value) {
            Ok(v) => self.set_raw(path, v),
            Err(err) => tracing::warn!("could not serialize setting {path}: {err}"),
        }
    }

    /// `Settings::requestSave`: writes the file if anything changed.
    ///
    /// The file is first written to `settings.json.tmp`; then the backups
    /// are shifted (`.bkp-1` to `.bkp-2`, ..., dropping `.bkp-9`), the
    /// current file becomes `.bkp-1`, and the temporary file is renamed
    /// over it, exactly like `pajlada::Settings::Backup::saveWithBackup`.
    pub fn save(&mut self) -> SaveResult {
        if self.save_disabled || !self.unsaved {
            return SaveResult::Skipped;
        }
        let Some(path) = self.file.clone() else {
            return SaveResult::Skipped;
        };
        match save_with_backup(&path, BACKUP_SLOTS, &self.doc) {
            Ok(()) => {
                self.unsaved = false;
                SaveResult::Success
            }
            Err(err) => {
                tracing::warn!("Failed to save settings to {}: {err}", path.display());
                SaveResult::Failed
            }
        }
    }

    /// `Settings::disableSave`: used after the final save on quit.
    pub fn disable_save(&mut self) {
        self.save_disabled = true;
    }

    /// `Settings::saveSnapshot`: remembers every value, taken when the
    /// settings dialog opens so Cancel can undo its changes.
    pub fn save_snapshot(&mut self) {
        self.snapshot = Some(self.doc.clone());
    }

    /// `Settings::restoreSnapshot`: puts back the values from the last
    /// snapshot. Like the C++, which only snapshots `ChatterinoSetting`s,
    /// the accounts (`/accounts`, kept by `TwitchAccountManager`) and the
    /// hotkeys (`/hotkeys`, kept by `HotkeyController`) are left as they
    /// are, so an account or hotkey added or removed meanwhile stays so.
    pub fn restore_snapshot(&mut self) {
        if let Some(mut snapshot) = self.snapshot.clone() {
            for key in UNSNAPSHOTTED_KEYS {
                match self.doc.get(key) {
                    Some(value) => {
                        snapshot.insert(key.to_owned(), value.clone());
                    }
                    None => {
                        snapshot.remove(key);
                    }
                }
            }
            if snapshot == self.doc {
                return;
            }
            self.doc = snapshot;
            self.unsaved = true;
            self.generation += 1;
        }
    }

    /// `Settings::migrate`. Version 0 to 1 converts the old highlight lists
    /// into `/highlighting/highlights2`; that conversion belongs to the
    /// highlights port, which registers it with [`Settings::migrate_with`].
    fn migrate(&mut self) {
        let version = self.get(&crate::keys::SETTINGS_VERSION);
        tracing::debug!("Migrating settings from {version}");
    }

    /// Runs a migration step if the stored `/misc/settingsVersion` is below
    /// `to_version`, then records the new version and saves.
    pub fn migrate_with(&mut self, to_version: i32, step: impl FnOnce(&mut Self)) {
        let current = self.get(&crate::keys::SETTINGS_VERSION);
        if current >= to_version {
            return;
        }
        tracing::info!("Migrating settings from {current} to {to_version}");
        step(self);
        self.set(&crate::keys::SETTINGS_VERSION, to_version);
        self.save();
    }
}

/// Splits `/a/b/c` into `a`, `b`, `c`.
fn split_path(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|p| !p.is_empty())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn read_document(path: &Path) -> Result<Map<String, Value>, LoadError> {
    let text = fs::read_to_string(path).map_err(LoadError::Io)?;
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(doc)) => Ok(doc),
        Ok(_) => Err(LoadError::Json("root is not an object".into())),
        Err(err) => Err(LoadError::Json(err.to_string())),
    }
}

/// Writes JSON the way rapidjson's `PrettyWriter` does (4-space indent),
/// so diffs against a C++-written file stay small.
fn write_document(path: &Path, doc: &Map<String, Value>) -> io::Result<()> {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, formatter);
    serde::Serialize::serialize(doc, &mut ser).map_err(io::Error::other)?;
    fs::write(path, out)
}

fn save_with_backup(path: &Path, slots: u8, doc: &Map<String, Value>) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = with_suffix(path, ".tmp");
    write_document(&tmp, doc)?;

    let bkp = |n: u8| with_suffix(path, &format!(".bkp-{n}"));
    if slots > 1 {
        let _ = fs::remove_file(bkp(slots));
        for n in (1..slots).rev() {
            if bkp(n).exists() {
                fs::rename(bkp(n), bkp(n + 1))?;
            }
        }
    }
    if path.exists() {
        fs::rename(path, bkp(1))?;
    }
    fs::rename(&tmp, path)
}

/// `backup::findBackupsFor`: the `settings.json.bkp-N` files in `dir`,
/// newest first, each checked for whether it loads.
pub fn find_backups(dir: &Path) -> Vec<BackupFile> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let prefix = format!("{FILE_NAME}.bkp-");
    let mut backups: Vec<BackupFile> = entries
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name().to_str().is_some_and(|name| {
                name.strip_prefix(&prefix)
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
        })
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let path = e.path();
            let state = match read_document(&path) {
                Ok(_) => BackupState::Ok,
                Err(LoadError::Io(_)) => BackupState::UnableToRead,
                Err(LoadError::Json(_)) => BackupState::BadContents,
            };
            Some(BackupFile {
                path,
                modified: meta.modified().ok(),
                size: meta.len(),
                state,
            })
        })
        .collect();
    // QDir::Time: newest first.
    backups.sort_by_key(|b| std::cmp::Reverse(b.modified));
    backups
}

/// Replaces the settings file with a backup (the restore-backups dialog's
/// "Restore" button). Reload the settings afterwards.
pub fn restore_backup(backup: &Path, dir: &Path) -> io::Result<()> {
    fs::copy(backup, dir.join(FILE_NAME)).map(|_| ())
}
