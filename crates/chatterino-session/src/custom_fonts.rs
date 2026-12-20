//! Fonts the user imported (Rusterino's own, GPUI renderer): font files
//! copied into the app-data `Fonts` folder and loaded at start, so they
//! can be picked as the chat font without installing them in Windows.

use std::io;
use std::path::{Path, PathBuf};

/// The folder imported fonts are kept in.
pub fn fonts_dir() -> Option<PathBuf> {
    chatterino_core::paths::Paths::new(None)
        .ok()
        .map(|p| p.root.join("Fonts"))
}

/// Whether `path` names a font file the renderer can load.
pub fn is_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["ttf", "otf", "ttc", "otc"].contains(&e.to_ascii_lowercase().as_str()))
}

/// The font files in `dir`, by name.
pub fn font_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_font_file(p))
        .collect();
    files.sort();
    files
}

/// Copies the font file `src` into `dir` (made if missing) and returns the
/// copy's path. A file of the same name is replaced.
pub fn import(src: &Path, dir: &Path) -> io::Result<PathBuf> {
    if !is_font_file(src) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a .ttf, .otf or .ttc font file",
        ));
    }
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    std::fs::create_dir_all(dir)?;
    let dest = dir.join(name);
    if dest != src {
        std::fs::copy(src, &dest)?;
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_only_font_files() {
        let tmp = std::env::temp_dir().join(format!("rusterino-fonts-{}", std::process::id()));
        let src_dir = tmp.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let font = src_dir.join("My Font.TTF");
        std::fs::write(&font, b"font").unwrap();
        let text = src_dir.join("notes.txt");
        std::fs::write(&text, b"text").unwrap();

        let dir = tmp.join("Fonts");
        let copied = import(&font, &dir).unwrap();
        assert_eq!(copied, dir.join("My Font.TTF"));
        assert!(import(&text, &dir).is_err());
        assert_eq!(font_files(&dir), vec![copied]);
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
