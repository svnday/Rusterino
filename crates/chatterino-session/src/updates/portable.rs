//! Updates a portable copy: unpacks the new zip over the folder the app runs
//! from, while it runs.
//!
//! Windows doesn't let anyone write to the exe of a running program, but it
//! can be renamed. So the new files are written next to the old ones first,
//! then the running exe steps aside (`rusterino.exe.old`) and the new one
//! takes its name. Until that last step nothing has changed, and there is a
//! working exe under the old name the whole time but for the moment between
//! two renames: opening the app again in the middle of an update, or losing
//! power, doesn't leave a broken copy.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The exe's name in the zip. The one on disk may have been renamed.
const EXE_NAME: &str = "rusterino.exe";

/// How many exes of earlier updates can be left behind, because a copy of
/// the app still runs from them.
const MAX_OLD: usize = 9;

/// An installed update; the app still runs from `old`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Replaced {
    pub exe: PathBuf,
    old: PathBuf,
}

impl Replaced {
    /// Puts the old exe back, for when the new one doesn't start.
    pub fn undo(&self) -> io::Result<()> {
        retry(|| std::fs::rename(&self.old, &self.exe))
    }
}

/// Installs the portable `zip` over the running `exe` and, unless
/// `exe_only`, over the other files in its folder.
pub(super) fn install(zip: &[u8], exe: &Path, exe_only: bool) -> io::Result<Replaced> {
    let mut staged = Vec::new();
    let result = stage(zip, exe, exe_only, &mut staged).and_then(|()| {
        for file in &staged {
            if file.dest != exe {
                retry(|| std::fs::rename(&file.new, &file.dest))
                    .map_err(|err| at(&file.dest, &err))?;
            }
        }
        // Last: with it the next start is the new version.
        swap_exe(exe)
    });
    if result.is_err() {
        for file in &staged {
            let _ = std::fs::remove_file(&file.new);
        }
    }
    result
}

/// Deletes the exes earlier updates left behind; `false` while one is still
/// in use.
pub(super) fn remove_old(exe: &Path) -> bool {
    old_names(exe).filter(|old| !remove(old)).count() == 0
}

/// A file unpacked beside the one it replaces.
struct Staged {
    new: PathBuf,
    dest: PathBuf,
}

/// Unpacks everything to `<name>.new`, so a full disk, a folder we can't
/// write to or a broken download stops the update before it changes anything.
fn stage(zip: &[u8], exe: &Path, exe_only: bool, staged: &mut Vec<Staged>) -> io::Result<()> {
    let dir = exe.parent().unwrap_or(Path::new(""));
    let mut archive = zip::ZipArchive::new(io::Cursor::new(zip)).map_err(io::Error::from)?;
    let names: Vec<String> = archive.file_names().map(fix_separators).collect();
    let exe_name = exe_entry(&names)
        .ok_or_else(|| io::Error::other("the download has no exe"))?
        .to_owned();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(io::Error::from)?;
        let name = fix_separators(entry.name());
        if name.ends_with('/') {
            continue;
        }
        let dest = if name == exe_name {
            // Whatever the exe is called here, shortcuts keep working.
            exe.to_path_buf()
        } else if exe_only {
            continue;
        } else {
            dir.join(relative(&name).ok_or_else(|| {
                io::Error::other(format!(
                    "the download has a file outside its folder: {name}"
                ))
            })?)
        };
        let new = with_suffix(&dest, ".new");
        staged.push(Staged {
            new: new.clone(),
            dest,
        });
        unpack(&mut entry, &new).map_err(|err| at(&new, &err))?;
    }
    Ok(())
}

fn unpack(entry: &mut impl io::Read, to: &Path) -> io::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::File::create(to)?;
    io::copy(entry, &mut file)?;
    file.sync_all()
}

/// Gives `<exe>.new` the running exe's name.
fn swap_exe(exe: &Path) -> io::Result<Replaced> {
    let new = with_suffix(exe, ".new");
    // A free name: an old exe that is still running can't be deleted.
    let old = old_names(exe)
        .find(|old| remove(old))
        .ok_or_else(|| io::Error::other("too many copies of Rusterino are running"))?;
    let replaced = Replaced {
        exe: exe.to_path_buf(),
        old,
    };
    // Both renames or none, and only then a pause: there is always an exe to
    // start while waiting for whatever has the new one open.
    retry(|| {
        std::fs::rename(exe, &replaced.old)?;
        std::fs::rename(&new, exe).inspect_err(|_| {
            let _ = replaced.undo();
        })
    })
    .map_err(|err| at(exe, &err))?;
    Ok(replaced)
}

/// The app's exe among the zip's files: `rusterino.exe`, or whatever exe is
/// there if a later version is called something else.
fn exe_entry(names: &[String]) -> Option<&str> {
    let mut exes = names
        .iter()
        .map(String::as_str)
        .filter(|name| !name.contains('/') && name.to_ascii_lowercase().ends_with(".exe"));
    let first = exes.next()?;
    let rest: Vec<&str> = exes.collect();
    if rest.is_empty() || first == EXE_NAME {
        Some(first)
    } else {
        rest.into_iter().find(|name| *name == EXE_NAME)
    }
}

/// Windows PowerShell's `Compress-Archive` writes backslashes.
fn fix_separators(name: &str) -> String {
    name.replace('\\', "/")
}

/// `name` as a path that stays inside the folder it is joined to.
fn relative(name: &str) -> Option<PathBuf> {
    name.split('/')
        .map(|part| {
            let inside = !part.is_empty() && part != "." && part != ".." && !part.contains(':');
            inside.then_some(part)
        })
        .collect()
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

/// `rusterino.exe.old`, `rusterino.exe.old2`, ...
fn old_names(exe: &Path) -> impl Iterator<Item = PathBuf> {
    (1..=MAX_OLD).map(move |n| match n {
        1 => with_suffix(exe, ".old"),
        n => with_suffix(exe, &format!(".old{n}")),
    })
}

/// Whether `path` is gone.
fn remove(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(err) => err.kind() == io::ErrorKind::NotFound,
    }
}

/// An antivirus looking at a file that was just written locks it for a
/// moment.
pub(super) fn retry<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..20 {
        if let Ok(done) = action() {
            return Ok(done);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    action()
}

/// `err` with the file it is about, which the user may have to look at.
fn at(path: &Path, err: &io::Error) -> io::Error {
    io::Error::new(err.kind(), format!("{}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    /// A folder that is deleted at the end of the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rusterino-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, name: &str, text: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, text).unwrap();
            path
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.0.join(name)).unwrap()
        }

        fn files(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, text) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn release() -> Vec<u8> {
        zip_of(&[
            ("LICENSE.txt", "new license"),
            ("modes", "portable"),
            ("rusterino.exe", "new exe"),
        ])
    }

    #[test]
    fn replaces_the_files_and_keeps_the_rest() {
        let folder = Folder::new("replace");
        let exe = folder.write("rusterino.exe", "old exe");
        folder.write("modes", "nightly\r\nportable");
        folder.write("notes.txt", "mine");
        let replaced = install(&release(), &exe, false).unwrap();
        assert_eq!(replaced.exe, exe);
        assert_eq!(folder.read("rusterino.exe"), "new exe");
        assert_eq!(folder.read("modes"), "portable");
        assert_eq!(folder.read("LICENSE.txt"), "new license");
        assert_eq!(folder.read("notes.txt"), "mine");
        assert_eq!(folder.read("rusterino.exe.old"), "old exe");
        assert!(remove_old(&exe));
        assert_eq!(
            folder.files(),
            ["LICENSE.txt", "modes", "notes.txt", "rusterino.exe"]
        );
    }

    #[test]
    fn a_renamed_exe_keeps_its_name() {
        let folder = Folder::new("renamed");
        let exe = folder.write("My Chat.exe", "old exe");
        install(&release(), &exe, false).unwrap();
        assert_eq!(folder.read("My Chat.exe"), "new exe");
        assert!(remove_old(&exe));
        assert_eq!(folder.files(), ["LICENSE.txt", "My Chat.exe", "modes"]);
    }

    #[test]
    fn an_exe_on_its_own_stays_on_its_own() {
        let folder = Folder::new("exe-only");
        let exe = folder.write("rusterino.exe", "old exe");
        install(&release(), &exe, true).unwrap();
        assert_eq!(folder.read("rusterino.exe"), "new exe");
        assert!(remove_old(&exe));
        assert_eq!(folder.files(), ["rusterino.exe"]);
    }

    #[test]
    fn a_bad_download_changes_nothing() {
        let folder = Folder::new("bad");
        let exe = folder.write("rusterino.exe", "old exe");
        folder.write("modes", "portable");
        let whole = release();
        for zip in [
            b"not a zip".to_vec(),
            whole[..whole.len() / 2].to_vec(),
            zip_of(&[("modes", "x"), ("readme.txt", "no exe")]),
            zip_of(&[("modes", "x"), ("rusterino.exe", "x"), ("../evil", "x")]),
        ] {
            assert!(install(&zip, &exe, false).is_err());
            assert_eq!(folder.read("rusterino.exe"), "old exe");
            assert_eq!(folder.read("modes"), "portable");
            assert_eq!(folder.files(), ["modes", "rusterino.exe"]);
        }
    }

    #[test]
    fn unpacks_folders_and_backslashes() {
        let folder = Folder::new("folders");
        let exe = folder.write("rusterino.exe", "old exe");
        let zip = zip_of(&[("rusterino.exe", "new exe"), ("Themes\\a\\b.json", "{}")]);
        install(&zip, &exe, false).unwrap();
        assert_eq!(folder.read("Themes/a/b.json"), "{}");
    }

    #[test]
    fn undo_brings_the_old_exe_back() {
        let folder = Folder::new("undo");
        let exe = folder.write("rusterino.exe", "old exe");
        let replaced = install(&release(), &exe, true).unwrap();
        replaced.undo().unwrap();
        assert_eq!(folder.read("rusterino.exe"), "old exe");
        assert_eq!(folder.files(), ["rusterino.exe"]);
    }

    #[test]
    fn finds_the_exe_in_the_zip() {
        let names = |n: &[&str]| n.iter().map(|&n| n.to_owned()).collect::<Vec<_>>();
        let find = |n: &[&str]| exe_entry(&names(n)).map(str::to_owned);
        assert_eq!(find(&["a.exe", "rusterino.exe"]).unwrap(), "rusterino.exe");
        assert_eq!(find(&["rusterino.exe", "a.exe"]).unwrap(), "rusterino.exe");
        // As when the app was still called chatterino.exe.
        assert_eq!(find(&["modes", "Renamed.exe"]).unwrap(), "Renamed.exe");
        assert_eq!(find(&["a.exe", "b.exe"]), None);
        assert_eq!(find(&["tools/a.exe", "modes"]), None);
    }

    #[test]
    fn paths_stay_in_the_folder() {
        assert_eq!(relative("a/b.txt"), Some(PathBuf::from("a").join("b.txt")));
        for bad in ["../a", "a/../b", "/a", "C:/a", "a//b", ""] {
            assert_eq!(relative(bad), None, "{bad}");
        }
    }

    /// Not a test: the copy of this program that
    /// [`replaces_a_running_exe`] starts and updates.
    #[test]
    #[ignore = "started by replaces_a_running_exe"]
    fn stays_open() {
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn replaces_a_running_exe() {
        let folder = Folder::new("running");
        let exe = folder.0.join("rusterino.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let start = |path: &Path| {
            std::process::Command::new(path)
                .args([
                    "--ignored",
                    "--exact",
                    "updates::portable::tests::stays_open",
                ])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        let mut first = start(&exe);
        std::thread::sleep(Duration::from_millis(500));
        assert!(first.try_wait().unwrap().is_none(), "it runs");
        install(&release(), &exe, false).unwrap();
        assert_eq!(folder.read("rusterino.exe"), "new exe");
        assert!(first.try_wait().unwrap().is_none(), "it still runs");
        if cfg!(windows) {
            assert!(!remove_old(&exe), "its exe is in use");
            // The next update has to use another name.
            install(&release(), &exe, false).unwrap();
            assert_eq!(folder.read("rusterino.exe.old2"), "new exe");
        }
        first.kill().unwrap();
        first.wait().unwrap();
        assert!(
            retry(|| remove_old(&exe)
                .then_some(())
                .ok_or(io::ErrorKind::Other.into()))
            .is_ok()
        );
        assert_eq!(folder.files(), ["LICENSE.txt", "modes", "rusterino.exe"]);
    }
}
