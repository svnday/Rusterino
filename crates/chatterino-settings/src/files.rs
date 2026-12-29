//! Reading and writing the files that hold what the user set up
//! (`settings.json`, `window-layout.json`, `commands.json` and
//! `user-data.json`), so that a crash, a full disk or a damaged file
//! doesn't lose it.
//!
//! [`save`] is `pajlada::Settings::Backup::saveWithBackup` with the nine
//! slots C++ gives each of these files. [`load`] does what
//! `backup::loadWithBackups` is for, without its dialog: when the file
//! can't be read, the newest backup that can be takes its place. The file
//! that couldn't be read is kept as `<name>.unreadable.json`, and
//! [`take_unreadable`] tells the user.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use crate::LoadError;

/// `setBackupSlots(9)`.
pub const BACKUP_SLOTS: u8 = 9;

/// What [`load`] found.
#[derive(Debug)]
pub enum Loaded<T> {
    /// What the file says, or its newest copy when it can't be read.
    Found(T),
    /// There is no file: a first start.
    Missing,
    /// The file can't be read, and there is no copy that can be.
    Damaged(LoadError),
}

/// A file that [`load`] couldn't read, for the user to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    pub path: PathBuf,
    pub instead: Instead,
    /// Where it is now. `None` when it is still in its place: the next
    /// [`save`] keeps it aside.
    pub kept: Option<PathBuf>,
}

/// What [`load`] found instead of an unreadable file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instead {
    /// A copy, and when that was saved.
    Copy(Option<SystemTime>),
    Nothing,
}

/// What the user wasn't told yet. Kept here, as the settings are read
/// several times before there is a window, and only the first time finds
/// the damage.
static UNREADABLE: Mutex<Vec<Unreadable>> = Mutex::new(Vec::new());

/// The files that couldn't be read since the last call.
pub fn take_unreadable() -> Vec<Unreadable> {
    std::mem::take(&mut *unreadable())
}

fn unreadable() -> std::sync::MutexGuard<'static, Vec<Unreadable>> {
    UNREADABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Forgets that `path` couldn't be read, unless it was replaced since: then
/// what can be read now is the copy.
fn forget_unreadable(path: &Path) {
    unreadable().retain(|file| file.path != path || file.kept.is_some());
}

fn report_unreadable(path: &Path, instead: Instead, kept: Option<PathBuf>) {
    forget_unreadable(path);
    let path = path.to_owned();
    unreadable().push(Unreadable {
        path,
        instead,
        kept,
    });
}

/// The files that couldn't even be opened, so nobody knows what is in them:
/// [`save`] keeps them aside, also when they can be read again by then.
static UNOPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Reads `path` with `parse`.
///
/// When that fails, the text of a save that was cut off (`.tmp`) or else
/// the newest backup is used, and put in the file's place. The backups don't
/// stand in for a file that isn't there: deleting it starts over.
///
/// Of a link, here and in [`save`], this all goes for the file it leads to:
/// that one may be shared with another app or computer.
pub fn load<T>(path: &Path, mut parse: impl FnMut(&str) -> Result<T, String>) -> Loaded<T> {
    let asked = path;
    let path = match behind_link(path) {
        Ok(path) => {
            // An earlier try may have failed to follow the link.
            mark_unopened(asked, false);
            &{ path }
        }
        Err(err) => {
            tracing::warn!("{}: {err}", asked.display());
            mark_unopened(asked, true);
            report_unreadable(asked, Instead::Nothing, None);
            return Loaded::Damaged(LoadError::Io(err));
        }
    };
    let error = match read_patiently(path).and_then(|text| parse_text(&text, &mut parse)) {
        Ok(value) => {
            mark_unopened(path, false);
            forget_unreadable(asked);
            return Loaded::Found(value);
        }
        Err(err) => err,
    };
    let missing = is_missing(&error);
    mark_unopened(path, matches!(error, LoadError::Io(_)) && !missing);
    let backups = if missing { 0 } else { BACKUP_SLOTS + 1 };
    let copies = std::iter::once(temporary(path)).chain((0..backups).map(|n| backup(path, n)));
    for copy in copies {
        let Ok(text) = read_text(&copy) else {
            continue;
        };
        let Ok(value) = parse_text(&text, &mut parse) else {
            continue;
        };
        tracing::warn!("{}: {error}; using {}", path.display(), copy.display());
        let saved = fs::metadata(&copy).and_then(|copy| copy.modified()).ok();
        let put_in_place = if copy == temporary(path) {
            finish_save(path, missing)
        } else {
            // A copy left there would pass for a newer one next time.
            replace_judged(path, &text, |_| Old::KeepAside)
                .inspect_err(|_| drop(fs::remove_file(temporary(path))))
        };
        match put_in_place {
            // There was no file, or by now it is the same as the copy.
            Ok(None) => {}
            Ok(kept) => report_unreadable(asked, Instead::Copy(saved), kept),
            Err(err) => {
                tracing::warn!("could not replace {}: {err}", path.display());
                report_unreadable(asked, Instead::Copy(saved), None);
            }
        }
        return Loaded::Found(value);
    }
    if missing {
        return Loaded::Missing;
    }
    tracing::warn!("{}: {error}; there is no backup of it", path.display());
    let kept = match error {
        LoadError::Json(_) => copy_aside(path).ok(),
        LoadError::Io(_) => None,
    };
    match kept {
        // An earlier start found it, and told the user.
        Some((_, false)) => {}
        kept => report_unreadable(asked, Instead::Nothing, kept.map(|(kept, _)| kept)),
    }
    Loaded::Damaged(error)
}

/// Writes `text` to `path`, unless that is what it says already. The old
/// file becomes the newest backup (`.bkp-1`), or is kept aside when it isn't
/// a good one (`is_good`) and so no use as a backup.
///
/// The new text is on the disk before the old file is touched, and takes
/// its place in one step. So whenever this stops, there is a file to load.
pub fn save(path: &Path, text: &str, is_good: impl Fn(&str) -> bool) -> io::Result<()> {
    save_over(path, text, |old| {
        if is_good(old) {
            Old::BackUp
        } else {
            Old::KeepAside
        }
    })
}

/// What becomes of the file that a save replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Old {
    /// The newest backup.
    BackUp,
    /// Nothing: a backup of it isn't worth a slot.
    Drop,
    /// It isn't a good one, and is kept aside.
    KeepAside,
}

/// [`save`], where `judge` looks at the old file's text.
pub fn save_over(path: &Path, text: &str, judge: impl Fn(&str) -> Old) -> io::Result<()> {
    let file = behind_link(path)?;
    if file != path && was_unopened(path) {
        // It can be reached again, and nobody has seen what is in it.
        mark_unopened(path, false);
        mark_unopened(&file, true);
    }
    replace_judged(&file, text, judge).map(|_| ())
}

/// Returns where the old file was kept aside, if it was.
fn replace_judged(
    path: &Path,
    text: &str,
    judge: impl Fn(&str) -> Old,
) -> io::Result<Option<PathBuf>> {
    let old = read_text(path);
    if old.as_ref().is_ok_and(|old| old == text) {
        return Ok(None);
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = temporary(path);
    write_synced(&tmp, text.as_bytes())?;
    let judged = match old {
        Err(err) if is_missing(&err) => Old::Drop,
        Ok(old) if !was_unopened(path) => judge(&old),
        _ => Old::KeepAside,
    };
    let mut kept = None;
    match judged {
        Old::BackUp => back_up(path),
        Old::Drop => {}
        Old::KeepAside => kept = Some(keep_aside(path)?),
    }
    rename(&tmp, path)?;
    mark_unopened(path, false);
    Ok(kept)
}

/// Writes `text` to `path` without a backup, for a file whose old contents
/// must not stay behind: who was signed in. A power cut leaves the old file
/// or the new one.
pub fn replace(path: &Path, text: &str) -> io::Result<()> {
    // Not the one that another copy of the app is writing.
    let tmp = with_suffix(path, &format!(".{}.tmp", std::process::id()));
    write_synced(&tmp, text.as_bytes())
        .and_then(|()| rename(&tmp, path))
        .inspect_err(|_| drop(fs::remove_file(&tmp)))
}

/// Puts the text of a save that was cut off (`.tmp`) in the file's place.
/// Writing it again would empty the only good copy first. Returns where the
/// damaged file was kept aside, if there was one.
fn finish_save(path: &Path, missing: bool) -> io::Result<Option<PathBuf>> {
    let tmp = temporary(path);
    // An older version wrote it without waiting for the disk.
    fs::File::options().write(true).open(&tmp)?.sync_all()?;
    let kept = if missing {
        None
    } else {
        Some(keep_aside(path)?)
    };
    rename(&tmp, path)?;
    mark_unopened(path, false);
    Ok(kept)
}

/// The file that `path` leads to when it is a link, else `path` itself.
/// That file may not be there yet. An error means that it can't be reached
/// now, as on a drive that isn't connected: nobody knows what is in it, and
/// a file in the link's place would cut the connection for good.
fn behind_link(path: &Path) -> io::Result<PathBuf> {
    let mut file = path.to_owned();
    // A link can lead to another one, or in the end to itself.
    for _ in 0..32 {
        let is_link = fs::symlink_metadata(&file).is_ok_and(|file| file.is_symlink());
        if !is_link {
            if file != path && !file.parent().is_some_and(Path::is_dir) {
                break;
            }
            return Ok(file);
        }
        if let Ok(file) = fs::canonicalize(&file) {
            return Ok(without_prefix(file));
        }
        let target = fs::read_link(&file)?;
        file = file
            .parent()
            .map_or(target.clone(), |dir| dir.join(&target));
    }
    let gone = format!("{} can't be reached", file.display());
    Err(io::Error::new(io::ErrorKind::NotFound, gone))
}

/// `fs::canonicalize` answers `\\?\C:\file` on Windows, which not every
/// program and no user understands.
fn without_prefix(path: PathBuf) -> PathBuf {
    let plain = path.to_str().and_then(|path| {
        let rest = path.strip_prefix(r"\\?\")?;
        match rest.strip_prefix(r"UNC\") {
            Some(share) => Some(format!(r"\\{share}")),
            None => (rest.get(1..2) == Some(":")).then(|| rest.to_owned()),
        }
    });
    plain.map_or(path, PathBuf::from)
}

/// Reads any file with `parse`, just once.
pub(crate) fn read<T>(
    path: &Path,
    mut parse: impl FnMut(&str) -> Result<T, String>,
) -> Result<T, LoadError> {
    parse_text(&read_text(path)?, &mut parse)
}

fn parse_text<T>(
    text: &str,
    parse: &mut impl FnMut(&str) -> Result<T, String>,
) -> Result<T, LoadError> {
    parse(text).map_err(LoadError::Json)
}

/// Without the byte order mark that some Windows programs put at the start:
/// Chatterino reads such files, a JSON parser doesn't.
fn read_text(path: &Path) -> Result<String, LoadError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(match text.strip_prefix('\u{feff}') {
            Some(rest) => rest.to_owned(),
            None => text,
        }),
        // The bytes are there, but aren't text.
        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
            Err(LoadError::Json(err.to_string()))
        }
        Err(err) => Err(LoadError::Io(err)),
    }
}

/// Waits up to a second for a file that something else holds, like a virus
/// scanner or a backup program.
fn read_patiently(path: &Path) -> Result<String, LoadError> {
    for _ in 0..10 {
        match read_text(path) {
            Err(LoadError::Io(err)) if err.kind() != io::ErrorKind::NotFound => {
                std::thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
    read_text(path)
}

fn is_missing(err: &LoadError) -> bool {
    matches!(err, LoadError::Io(err) if err.kind() == io::ErrorKind::NotFound)
}

/// Where [`save`] writes first.
fn temporary(path: &Path) -> PathBuf {
    with_suffix(path, ".tmp")
}

/// `.bkp-1` is the newest. `.bkp-0` is one that [`back_up`] was cut off
/// with.
fn backup(path: &Path, slot: u8) -> PathBuf {
    with_suffix(path, &format!(".bkp-{slot}"))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Writes a file and waits until it is on the disk. Without that, a file
/// renamed over another can be empty after a power cut.
fn write_synced(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// `fs::rename`, over what is there. Tries a few times, as a virus scanner
/// can hold a file that was just written.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    for _ in 0..4 {
        if fs::rename(from, to).is_ok() {
            return Ok(());
        }
        allow_writing(to);
        std::thread::sleep(Duration::from_millis(25));
    }
    fs::rename(from, to)
}

/// Windows replaces no file that is marked read-only, as those that come from
/// a CD or an archive can be.
fn allow_writing(path: &Path) {
    if !cfg!(windows) {
        return;
    }
    let Ok(mut permissions) = fs::metadata(path).map(|file| file.permissions()) else {
        return;
    };
    if permissions.readonly() {
        // Only takes the mark off, on Windows.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(path, permissions);
    }
}

/// Makes the file as it is now the newest backup, and drops the oldest one
/// if every slot is taken. The file itself stays in place. A save doesn't
/// fail because of its backup.
fn back_up(path: &Path) {
    // A save that couldn't replace the file has done this already. Trying
    // again and again would fill every slot with the same.
    let same = |newest: Vec<u8>| fs::read(path).is_ok_and(|now| now == newest);
    if fs::read(backup(path, 1)).is_ok_and(same) {
        return;
    }
    // First in a slot of its own, so that no backup is dropped when there
    // is no room for the new one.
    let new = backup(path, 0);
    let _ = fs::remove_file(&new);
    // Some file systems have no links.
    let made = fs::hard_link(path, &new).or_else(|_| fs::copy(path, &new).map(|_| ()));
    if let Err(err) = made {
        tracing::warn!("could not back up {}: {err}", path.display());
        let _ = fs::remove_file(&new);
        return;
    }
    let free = (1..BACKUP_SLOTS).find(|n| !backup(path, *n).exists());
    for slot in (0..free.unwrap_or(BACKUP_SLOTS)).rev() {
        let to = backup(path, slot + 1);
        allow_writing(&to);
        if let Err(err) = fs::rename(backup(path, slot), to) {
            tracing::warn!("could not move a backup of {}: {err}", path.display());
            return;
        }
    }
}

/// `<name>.unreadable.json`, then `<name>.unreadable-2.json` and so on.
fn names_aside(path: &Path) -> impl Iterator<Item = PathBuf> {
    std::iter::once("unreadable.json".to_owned())
        .chain((2..).map(|n: u32| format!("unreadable-{n}.json")))
        .map(|name| path.with_extension(name))
}

/// Copies a file that can't be parsed to the next free one of
/// [`names_aside`], unless there is such a copy already. Returns which, and
/// whether it is new.
fn copy_aside(path: &Path) -> io::Result<(PathBuf, bool)> {
    let contents = fs::read(path)?;
    for name in names_aside(path) {
        match fs::read(&name) {
            Ok(kept) if kept == contents => return Ok((name, false)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return write_synced(&name, &contents)
                    .inspect_err(|_| drop(fs::remove_file(&name)))
                    .map(|()| (name, true));
            }
            _ => {}
        }
    }
    unreachable!("there is always another number")
}

/// Keeps a file that can't be read as one of [`names_aside`], before it is
/// replaced. Returns which.
fn keep_aside(path: &Path) -> io::Result<PathBuf> {
    let copy = copy_aside(path).map(|(name, _)| name);
    let kept = copy.or_else(|_: io::Error| {
        // It can't be read at all, or there is no room for a copy.
        let name = names_aside(path)
            .find(|name| !name.exists())
            .unwrap_or_default();
        rename(path, &name).map(|()| name)
    })?;
    tracing::warn!("{} is kept as {}", path.display(), kept.display());
    Ok(kept)
}

fn unopened() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    UNOPENED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn was_unopened(path: &Path) -> bool {
    unopened().iter().any(|other| other == path)
}

fn mark_unopened(path: &Path, unknown: bool) {
    let mut paths = unopened();
    paths.retain(|other| other != path);
    if unknown {
        paths.push(path.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = format!("chatterino-files-test-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(dir);
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> PathBuf {
            self.0.join("file.json")
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.0.join(name), text).unwrap();
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.0.join(name)).unwrap_or_else(|_| "-".to_owned())
        }

        fn names(&self) -> Vec<String> {
            let entries = fs::read_dir(&self.0).unwrap().flatten();
            let mut names: Vec<String> = entries
                .map(|e| e.file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        fn load(&self) -> Loaded<i32> {
            load(&self.path(), number)
        }

        fn save(&self, value: i32) {
            save(&self.path(), &value.to_string(), |old| number(old).is_ok()).unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn number(text: &str) -> Result<i32, String> {
        text.parse().map_err(|_| format!("not a number: {text}"))
    }

    #[test]
    fn a_damaged_file_is_kept_and_the_newest_good_backup_used() {
        let dir = Folder::new("damaged");
        dir.write("file.json", "\0\0\0");
        dir.write("file.json.bkp-1", "4\0");
        dir.write("file.json.bkp-2", "3");
        dir.write("file.json.bkp-3", "2");
        assert!(matches!(dir.load(), Loaded::Found(3)));
        assert_eq!(dir.read("file.unreadable.json"), "\0\0\0");
        assert_eq!(dir.read("file.json"), "3");
        assert_eq!(dir.read("file.json.bkp-3"), "2", "the backups stay");

        // The next start and save know nothing of it.
        assert!(matches!(dir.load(), Loaded::Found(3)));
        dir.save(5);
        assert_eq!(dir.read("file.json"), "5");
        assert_eq!(dir.read("file.json.bkp-1"), "3");
        assert_eq!(dir.read("file.unreadable.json"), "\0\0\0");
    }

    #[test]
    fn a_damaged_file_without_backups_is_kept() {
        let dir = Folder::new("no-backup");
        dir.write("file.json", "{ half");
        for _ in 0..2 {
            assert!(matches!(dir.load(), Loaded::Damaged(LoadError::Json(_))));
            // It isn't a first start next time either.
            assert_eq!(dir.read("file.json"), "{ half");
            assert_eq!(dir.names(), ["file.json", "file.unreadable.json"]);
        }
        dir.save(1);
        assert_eq!(dir.read("file.json"), "1");
        assert_eq!(dir.names(), ["file.json", "file.unreadable.json"]);

        // Another one doesn't push the first out, the same one isn't kept
        // twice.
        for text in ["{ other", "{ half"] {
            dir.write("file.json", text);
            dir.save(2);
        }
        assert_eq!(dir.read("file.unreadable.json"), "{ half");
        assert_eq!(dir.read("file.unreadable-2.json"), "{ other");
        assert_eq!(dir.read("file.unreadable-3.json"), "-");
    }

    #[test]
    fn the_user_hears_once_of_a_file_that_cannot_be_read() {
        let dir = Folder::new("told");
        let told = || {
            let mut files = unreadable();
            let at = files.iter().position(|file| file.path == dir.path())?;
            let file = files.remove(at);
            let kept = file
                .kept
                .map(|kept| kept.strip_prefix(&dir.0).unwrap().to_owned());
            Some((file.instead, kept))
        };
        let aside = |name: &str| Some(PathBuf::from(name));
        let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let was_saved_then = |name: &str| {
            let file = fs::File::options().write(true).open(dir.0.join(name));
            file.unwrap().set_modified(long_ago).unwrap();
        };
        // A first start, then as it should be.
        dir.load();
        dir.save(1);
        dir.load();
        // Only the text of a save that was cut off, which is the newest.
        fs::remove_file(dir.path()).unwrap();
        dir.write("file.json.tmp", "1");
        dir.load();
        assert_eq!(told(), None);

        // The settings are read again before anyone asks.
        dir.write("file.json", "half");
        dir.write("file.json.bkp-1", "1");
        was_saved_then("file.json.bkp-1");
        dir.load();
        dir.load();
        let copy = Instead::Copy(Some(long_ago));
        assert_eq!(told(), Some((copy.clone(), aside("file.unreadable.json"))));
        dir.load();
        assert_eq!(told(), None);

        // Without a copy it stays damaged until something is saved.
        fs::remove_file(dir.0.join("file.json.bkp-1")).unwrap();
        dir.write("file.json", "other");
        dir.load();
        let nothing = Some((Instead::Nothing, aside("file.unreadable-2.json")));
        assert_eq!(told(), nothing);
        dir.load();
        assert_eq!(told(), None);

        // Something holds it.
        fs::remove_file(dir.path()).unwrap();
        fs::create_dir(dir.path()).unwrap();
        dir.load();
        assert_eq!(told(), Some((Instead::Nothing, None)));
        dir.load();
        // And lets it go before the settings are read again.
        fs::remove_dir(dir.path()).unwrap();
        dir.write("file.json", "7");
        dir.load();
        assert_eq!(told(), None);
    }

    /// The settings are read several times at the start.
    #[cfg(unix)]
    #[test]
    fn a_file_that_stays_locked_tells_the_date_of_its_copy() {
        let dir = Folder::new("stays-locked");
        let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        // Neither read nor moved aside, like a locked file: a folder, with
        // no room for "unreadable" in its name.
        let path = dir.0.join(format!("{}.json", "x".repeat(240)));
        fs::create_dir(&path).unwrap();
        fs::write(backup(&path, 1), "1").unwrap();
        let copy = fs::File::options().write(true).open(backup(&path, 1));
        copy.unwrap().set_modified(long_ago).unwrap();
        for _ in 0..3 {
            let loaded = load(&path, |text| text.parse::<u32>().map_err(|e| e.to_string()));
            assert!(matches!(loaded, Loaded::Found(1)));
            let mut told = unreadable();
            let at = told.iter().position(|file| file.path == path);
            let file = told.remove(at.unwrap());
            assert_eq!(file.instead, Instead::Copy(Some(long_ago)));
            assert_eq!(file.kept, None);
        }
    }

    #[test]
    fn a_save_that_was_cut_off_is_finished() {
        let dir = Folder::new("cut-off");
        // Before the file was replaced: the old one is good.
        dir.write("file.json", "1");
        dir.write("file.json.tmp", "2");
        dir.write("file.json.bkp-0", "1");
        assert!(matches!(dir.load(), Loaded::Found(1)));
        // It is damaged, or gone: the new text is newer than any backup.
        for damaged in [true, false] {
            fs::remove_file(dir.path()).unwrap();
            if damaged {
                dir.write("file.json", "");
            }
            dir.write("file.json.tmp", "2");
            assert!(matches!(dir.load(), Loaded::Found(2)));
            assert_eq!(dir.read("file.json"), "2");
            assert_eq!(dir.read("file.json.tmp"), "-");
        }
        // Half a new text.
        dir.write("file.json", "");
        dir.write("file.json.tmp", "");
        assert!(matches!(dir.load(), Loaded::Found(1)), "the backup");
    }

    #[test]
    fn a_missing_file_starts_over() {
        let dir = Folder::new("missing");
        dir.write("file.json.bkp-1", "1");
        assert!(matches!(dir.load(), Loaded::Missing));
        dir.save(2);
        assert_eq!(dir.read("file.json"), "2");
        assert_eq!(dir.read("file.json.bkp-1"), "1");
    }

    #[test]
    fn a_byte_order_mark_is_no_damage() {
        let dir = Folder::new("bom");
        dir.write("file.json", "\u{feff}7");
        assert!(matches!(dir.load(), Loaded::Found(7)));
        dir.save(8);
        assert_eq!(dir.read("file.json.bkp-1"), "\u{feff}7");
    }

    #[test]
    fn only_changes_push_backups_out() {
        let dir = Folder::new("rotate");
        for value in 0..12 {
            dir.save(value);
            dir.save(value);
        }
        assert_eq!(dir.read("file.json"), "11");
        for slot in 1..=9 {
            let name = format!("file.json.bkp-{slot}");
            assert_eq!(dir.read(&name), (11 - slot).to_string());
        }
        assert_eq!(dir.names().len(), 10);
        // A gap is filled before one is dropped.
        fs::remove_file(dir.0.join("file.json.bkp-3")).unwrap();
        dir.save(12);
        assert_eq!(dir.read("file.json.bkp-3"), "9");
        assert_eq!(dir.read("file.json.bkp-9"), "2");
    }

    #[test]
    fn a_file_that_opens_again_later_is_kept_too() {
        // A folder can't be opened as a file, like one that is locked.
        let dir = Folder::new("locked");
        fs::create_dir(dir.path()).unwrap();
        assert!(matches!(dir.load(), Loaded::Damaged(LoadError::Io(_))));
        fs::remove_dir(dir.path()).unwrap();
        dir.write("file.json", "1");
        dir.save(2);
        assert_eq!(dir.read("file.json"), "2");
        assert_eq!(dir.read("file.unreadable.json"), "1", "nobody saw it");
        // From now on the file is this one's own.
        dir.save(3);
        assert_eq!(dir.names().len(), 3);
        assert_eq!(dir.read("file.json.bkp-1"), "2");
    }

    #[test]
    fn a_read_only_file_is_saved_and_backed_up_too() {
        fn protect(path: &Path) {
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        }
        let dir = Folder::new("read-only");
        dir.save(0);
        for value in 1..12 {
            protect(&dir.path());
            dir.save(value);
            assert_eq!(dir.read("file.json"), value.to_string());
            assert_eq!(dir.read("file.json.bkp-1"), (value - 1).to_string());
        }
        assert_eq!(dir.read("file.json.bkp-9"), "2");

        // Backups that came from a CD too, so not links to the file.
        for slot in 1..=BACKUP_SLOTS {
            let path = backup(&dir.path(), slot);
            let text = fs::read(&path).unwrap();
            fs::remove_file(&path).unwrap();
            fs::write(&path, text).unwrap();
            protect(&path);
        }
        dir.save(12);
        assert_eq!(dir.read("file.json.bkp-1"), "11");
        assert_eq!(dir.read("file.json.bkp-9"), "3");
    }

    #[test]
    fn a_save_that_fails_changes_nothing() {
        let dir = Folder::new("full");
        dir.save(1);
        dir.save(2);
        // No room for the new text.
        fs::create_dir(dir.0.join("file.json.tmp")).unwrap();
        save(&dir.path(), "3", |_| true).unwrap_err();
        assert_eq!(dir.read("file.json"), "2");
        assert_eq!(dir.read("file.json.bkp-1"), "1");
    }

    #[test]
    fn saves_that_fail_at_the_end_push_no_backup_out() {
        let dir = Folder::new("held");
        for value in 0..12 {
            dir.save(value);
        }
        // Each try backs the file up, and then can't replace it.
        for _ in 0..12 {
            back_up(&dir.path());
        }
        assert_eq!(dir.read("file.json.bkp-1"), "11");
        for slot in 2..=9 {
            let name = format!("file.json.bkp-{slot}");
            assert_eq!(dir.read(&name), (12 - slot).to_string());
        }
        dir.save(12);
        assert_eq!(dir.read("file.json.bkp-1"), "11");
        assert_eq!(dir.read("file.json.bkp-2"), "10");
    }

    #[test]
    fn a_cut_off_save_takes_the_place_as_it_is() {
        let dir = Folder::new("cut-off-kept");
        let long_ago = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        for damaged in [false, true] {
            let _ = fs::remove_file(dir.path());
            if damaged {
                dir.write("file.json", "half");
            }
            dir.write("file.json.tmp", "2");
            let tmp = fs::File::options().write(true).open(temporary(&dir.path()));
            tmp.unwrap().set_modified(long_ago).unwrap();
            assert!(matches!(dir.load(), Loaded::Found(2)));
            // Writing it again would empty the only good copy first.
            let modified = fs::metadata(dir.path()).unwrap().modified().unwrap();
            assert_eq!(modified, long_ago);
            assert_eq!(dir.read("file.json.tmp"), "-");
        }
        assert_eq!(dir.read("file.unreadable.json"), "half");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_and_its_file_is_changed() {
        let dir = Folder::new("link");
        let shared = dir.0.join("shared");
        fs::create_dir(&shared).unwrap();
        fs::write(shared.join("mine.json"), "1").unwrap();
        std::os::unix::fs::symlink("shared/mine.json", dir.path()).unwrap();
        let is_link = || fs::symlink_metadata(dir.path()).unwrap().is_symlink();
        let read = |name: &str| fs::read_to_string(shared.join(name)).unwrap();
        assert!(matches!(dir.load(), Loaded::Found(1)));
        dir.save(2);
        assert!(is_link());
        assert_eq!(read("mine.json"), "2");
        assert_eq!(read("mine.json.bkp-1"), "1");

        // A backup takes the place of the shared file, too.
        fs::write(shared.join("mine.json"), "").unwrap();
        assert!(matches!(dir.load(), Loaded::Found(1)));
        assert!(is_link());
        assert_eq!(read("mine.json"), "1");
        assert_eq!(dir.names(), ["file.json", "shared"]);

        // A folder that isn't there now, like on a drive that isn't
        // connected: the link stays for when it is.
        fs::remove_dir_all(&shared).unwrap();
        assert!(matches!(dir.load(), Loaded::Damaged(LoadError::Io(_))));
        save(&dir.path(), "3", |_| true).unwrap_err();
        assert!(is_link());
        assert_eq!(dir.names(), ["file.json"]);
        fs::create_dir(&shared).unwrap();
        fs::write(shared.join("mine.json"), "7").unwrap();
        dir.save(4);
        assert!(is_link());
        assert_eq!(read("mine.json"), "4");
        assert_eq!(read("mine.unreadable.json"), "7", "nobody saw it");
        // Once it was read it is known, also when an earlier try failed.
        fs::rename(&shared, dir.0.join("away")).unwrap();
        assert!(matches!(dir.load(), Loaded::Damaged(LoadError::Io(_))));
        fs::rename(dir.0.join("away"), &shared).unwrap();
        fs::remove_file(shared.join("mine.unreadable.json")).unwrap();
        assert!(matches!(dir.load(), Loaded::Found(4)));
        dir.save(6);
        assert_eq!(read("mine.json.bkp-1"), "4");
        assert!(!shared.join("mine.unreadable.json").exists());
        // Only the file is missing.
        fs::remove_file(shared.join("mine.json")).unwrap();
        assert!(matches!(dir.load(), Loaded::Missing));
        dir.save(5);
        assert!(is_link());
        assert_eq!(read("mine.json"), "5");

        // A link to that link.
        let outer = dir.0.join("outer.json");
        std::os::unix::fs::symlink("file.json", &outer).unwrap();
        fs::remove_file(shared.join("mine.json")).unwrap();
        save(&outer, "8", |_| true).unwrap();
        assert!(is_link());
        assert_eq!(read("mine.json"), "8");
        // One in a circle leads nowhere.
        fs::remove_file(dir.path()).unwrap();
        std::os::unix::fs::symlink("outer.json", dir.path()).unwrap();
        save(&outer, "9", |_| true).unwrap_err();
    }

    #[test]
    fn windows_paths_look_like_windows_paths() {
        let plain = |path: &str| without_prefix(path.into()).to_str().unwrap().to_owned();
        assert_eq!(plain(r"\\?\C:\a b\c.json"), r"C:\a b\c.json");
        assert_eq!(plain(r"\\?\UNC\pc\share\c.json"), r"\\pc\share\c.json");
        for path in [
            r"\\?\Volume{1-2}\c.json",
            r"\\?\",
            r"C:\c.json",
            "/home/c.json",
        ] {
            assert_eq!(plain(path), path);
        }
    }

    #[test]
    fn a_file_without_backups_leaves_no_copy() {
        let dir = Folder::new("replace");
        for text in ["signed in", "signed out"] {
            replace(&dir.path(), text).unwrap();
            assert_eq!(dir.read("file.json"), text);
            assert_eq!(dir.names(), ["file.json"]);
        }
        // Nor when it can't take the file's place.
        fs::remove_file(dir.path()).unwrap();
        fs::create_dir(dir.path()).unwrap();
        replace(&dir.path(), "signed in").unwrap_err();
        assert_eq!(dir.names(), ["file.json"]);
    }
}
