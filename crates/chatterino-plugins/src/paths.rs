//! Paths plugins may use: canonical ones that still work as ordinary ones,
//! and names that are really files.

use std::path::{Path, PathBuf};

/// `QDir::canonicalPath`: the path with links resolved.
///
/// On Windows `std` answers with a verbatim path (`\\?\C:\...`). In those a
/// `/` is part of a file name instead of a separator, so a plugin opening
/// `sub/file.txt` in its data directory would fail. This gives the
/// ordinary form back.
pub(crate) fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    path.canonicalize().map(|path| simplify(&path))
}

#[cfg(windows)]
fn simplify(path: &Path) -> PathBuf {
    use std::path::{Component, Prefix};

    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path.to_owned();
    };
    let mut out = match prefix.kind() {
        Prefix::VerbatimDisk(letter) => PathBuf::from(format!("{}:", char::from(letter))),
        Prefix::VerbatimUNC(server, share) => PathBuf::from(format!(
            r"\\{}\{}",
            server.to_string_lossy(),
            share.to_string_lossy()
        )),
        _ => return path.to_owned(),
    };
    // The rest starts at the root, which keeps the prefix when pushed.
    out.push(components.as_path());
    out
}

#[cfg(not(windows))]
fn simplify(path: &Path) -> PathBuf {
    path.to_owned()
}

/// Whether every part of `path` names an ordinary file or folder on
/// Windows. Not so are drives and alternate streams (`a.txt:x`), devices
/// (`CON`, also as `con.txt`; reading that would wait for a key), and names
/// Windows changes by dropping dots and blanks at the end. They are refused
/// everywhere, so that a plugin made on Linux works on Windows.
pub(crate) fn names_files(path: &str) -> bool {
    path.split(['/', '\\'])
        .filter(|part| !matches!(*part, "" | "." | ".."))
        .all(|part| !part.contains(':') && !part.ends_with(['.', ' ']) && !is_device(part))
}

fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default();
    let stem = stem.trim_end_matches(' ').to_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let number = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    number.is_some_and(|number| {
        let mut chars = number.chars();
        matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_of_files() {
        for fine in [
            "a.txt",
            "sub/a.txt",
            "sub\\a.txt",
            "../data/a",
            "./a",
            ".hidden",
            "console.txt",
            "com10",
            "comet",
            "ü ö.json",
        ] {
            assert!(names_files(fine), "{fine}");
        }
        for not in [
            "CON",
            "con.txt",
            "sub/nul",
            "sub\\Aux.tar.gz",
            "COM1",
            "com¹.txt",
            "lpt9",
            "CONIN$",
            "conout$.x",
            "nul .txt",
            "a.txt:stream",
            "C:x",
            "C:\\x",
            "a.txt.",
            "a.txt ",
            "sub./a",
            "...",
        ] {
            assert!(!names_files(not), "{not}");
        }
    }

    #[test]
    fn canonical_paths_are_ordinary() {
        let dir = canonicalize(&std::env::temp_dir()).unwrap();
        assert!(dir.is_absolute());
        assert!(!dir.to_string_lossy().starts_with(r"\\?\"));
        // A `/` separates components.
        assert_eq!(
            dir.join("a/b").components().count(),
            dir.components().count() + 2
        );
        assert!(canonicalize(&dir.join("does-not-exist-chatterino")).is_err());
    }
}
