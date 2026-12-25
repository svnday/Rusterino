//! The chosen theme, and theme files.

use std::path::{Path, PathBuf};

use chatterino_core::theme::{BUILT_IN, parse_color};
use chatterino_settings::keys;
use serde_json::{Value, json};

use super::source::{Source, without_bom};
use super::values::{Group, Values};

/// Where Moltorino keeps the chosen theme.
pub(super) const MOLTORINO_THEME: &str = "/appearance/theme/moltorinoSelection";

/// Moltorino's own themes. They are part of the app, so there is no file
/// that could be copied. The first is what everyone gets who doesn't choose.
const MOLTORINO_DEFAULT: &str = "Moltorino Midnight";
const MOLTORINO: [(&str, &str); 4] = [
    ("Sakura Dream", "Sakura"),
    ("Aurora Calm", "Garden"),
    ("Ember Arcade", "Arcade"),
    ("Violet Dusk", "Afterhours"),
];

/// Moltorino's limit for a theme file.
const MAX_SIZE: u64 = 32 << 20;

/// A theme file, with the contents it gets here.
pub(super) struct ThemeFile {
    pub name: String,
    contents: String,
}

pub(super) struct Themes {
    /// The files that aren't in this app's folder yet.
    pub files: Vec<ThemeFile>,
    /// The theme settings, with the names the files get here.
    pub chosen: Group,
    /// Themes that were chosen and can't come over.
    pub left_out: Vec<String>,
}

/// Reads the themes. `own` is this app's `Themes` folder.
pub(super) fn read(source: &Source, own: Option<&Path>) -> Themes {
    let mut themes = Themes {
        files: Vec::new(),
        chosen: Group {
            paths: vec![
                keys::THEME_NAME.path,
                keys::LIGHT_SYSTEM_THEME_NAME.path,
                keys::DARK_SYSTEM_THEME_NAME.path,
            ],
            values: Values::new(),
        },
        left_out: Vec::new(),
    };
    let mut names: Vec<(String, String)> = Vec::new();
    for path in theme_files(source) {
        let (Some(file_name), Some(contents)) = (
            path.file_name().and_then(|name| name.to_str()),
            contents(&path),
        ) else {
            continue;
        };
        let given = |name: &str| (themes.files.iter()).any(|f| f.name.eq_ignore_ascii_case(name));
        let name = own.and_then(|own| free_name(own, file_name, &contents, given));
        let Some((name, is_new)) = name else {
            continue;
        };
        names.push((file_name.to_owned(), name.clone()));
        if is_new {
            themes.files.push(ThemeFile { name, contents });
        }
    }
    let chosen = source
        .text(MOLTORINO_THEME)
        .or_else(|| source.text(keys::THEME_NAME.path));
    for (path, theme) in [
        (keys::THEME_NAME.path, chosen),
        (
            keys::LIGHT_SYSTEM_THEME_NAME.path,
            source.text(keys::LIGHT_SYSTEM_THEME_NAME.path),
        ),
        (
            keys::DARK_SYSTEM_THEME_NAME.path,
            source.text(keys::DARK_SYSTEM_THEME_NAME.path),
        ),
    ] {
        let Some(theme) = theme.filter(|theme| *theme != MOLTORINO_DEFAULT) else {
            continue;
        };
        let name = if theme == "System" || BUILT_IN.iter().any(|(key, _)| *key == theme) {
            Some(theme)
        } else {
            let copied = names.iter().find(|(from, _)| from == theme);
            copied.map(|(_, to)| to.as_str())
        };
        match name {
            Some(name) if keys::default_value(path) != Some(json!(name)) => {
                themes.chosen.values.insert(path, json!(name));
            }
            Some(_) => {}
            None => {
                let shown = MOLTORINO.iter().find(|(key, _)| *key == theme);
                let left_out = format!("the theme {}", shown.map_or(theme, |(_, shown)| shown));
                if !themes.left_out.contains(&left_out) {
                    themes.left_out.push(left_out);
                }
            }
        }
    }
    themes
}

impl ThemeFile {
    /// Adds the file to this app's `Themes` folder.
    pub fn copy_to(&self, own: &Path) -> std::io::Result<()> {
        use std::io::Write;
        std::fs::create_dir_all(own)?;
        // Never over a file that's there.
        std::fs::File::create_new(own.join(&self.name))?.write_all(self.contents.as_bytes())
    }
}

fn theme_files(source: &Source) -> Vec<PathBuf> {
    let Some(dir) = source.themes().and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return Vec::new();
    };
    let mut files: Vec<_> = dir
        .flatten()
        .filter(|file| {
            file.metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= MAX_SIZE)
        })
        .map(|file| file.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    files.sort();
    files
}

/// A theme file as this app needs it; `None` when it isn't a theme.
fn contents(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = without_bom(&text);
    let mut theme: Value = serde_json::from_str(text).ok()?;
    theme.get("colors")?.as_object()?;
    if !fill_background(&mut theme) {
        return Some(text.to_owned());
    }
    serde_json::to_string_pretty(&theme).ok()
}

/// Moltorino can show a picture behind the chat; the message colors are
/// see-through then. Without the picture they get the color it lies on.
/// Returns whether anything changed.
fn fill_background(theme: &mut Value) -> bool {
    let color = |theme: &Value, path: &str| parse_color(theme.pointer(path)?.as_str()?);
    let Some(under @ [.., 255]) = color(theme, "/colors/splits/background") else {
        return false;
    };
    let mut changed = false;
    for path in [
        "/colors/messages/backgrounds/regular",
        "/colors/messages/backgrounds/alternate",
    ] {
        let Some([r, g, b, alpha @ 0..=254]) = color(theme, path) else {
            continue;
        };
        let mix = |over: u8, under: u8| {
            let alpha = u32::from(alpha);
            ((u32::from(over) * alpha + u32::from(under) * (255 - alpha)) / 255) as u8
        };
        let [r, g, b] = [mix(r, under[0]), mix(g, under[1]), mix(b, under[2])];
        if let Some(value) = theme.pointer_mut(path) {
            *value = json!(format!("#{r:02x}{g:02x}{b:02x}"));
            changed = true;
        }
    }
    changed
}

/// The name a theme file gets in `own`, and whether it still has to be
/// copied. A file of that name with something else in it stays as it is.
/// `given`: whether another file gets a name.
fn free_name(
    own: &Path,
    file_name: &str,
    contents: &str,
    given: impl Fn(&str) -> bool,
) -> Option<(String, bool)> {
    let stem = &file_name[..file_name.len() - ".json".len()];
    (1..100).find_map(|n| {
        let name = if n == 1 {
            format!("{stem}.json")
        } else {
            format!("{stem}-{n}.json")
        };
        if given(&name) {
            return None;
        }
        match std::fs::read_to_string(own.join(&name)) {
            Ok(there) => (there == contents).then_some((name, false)),
            Err(err) => (err.kind() == std::io::ErrorKind::NotFound).then_some((name, true)),
        }
    })
}
