//! Tells the user which of their files couldn't be read at the start, and
//! what is used instead (`backup::RestoreBackupsDialog`, which asks).

use chatterino_settings::files::{self, Instead, Unreadable};
use chrono::{DateTime, Local};

/// The title and the text to show, once, after every file was loaded.
pub fn take_notice() -> Option<(String, String)> {
    notice(&files::take_unreadable())
}

fn notice(files: &[Unreadable]) -> Option<(String, String)> {
    let title = match files {
        [] => return None,
        [_] => "A file could not be read",
        _ => "Some files could not be read",
    };
    let text: Vec<String> = files.iter().map(about).collect();
    Some((format!("Rusterino - {title}"), text.join("\n\n")))
}

fn about(file: &Unreadable) -> String {
    let name = file.path.file_name().unwrap_or_default().to_string_lossy();
    let holds = match &*name {
        chatterino_settings::FILE_NAME => " (your settings and accounts)",
        crate::WINDOW_LAYOUT_FILENAME => " (your tabs)",
        crate::commands::FILE_NAME => " (your commands)",
        crate::import::USER_DATA => " (your notes about users)",
        _ => "",
    };
    let instead = match &file.instead {
        Instead::Copy(saved) => {
            let from = saved.map_or_else(String::new, |saved| {
                let saved = DateTime::<Local>::from(saved);
                saved.format(" from %Y-%m-%d %H:%M").to_string()
            });
            format!(
                "could not be read. Rusterino uses its last good copy{from}. What was changed \
                 after that is missing."
            )
        }
        Instead::Nothing => {
            "could not be read, and there is no copy of it. Rusterino starts without it.".to_owned()
        }
    };
    let kept = match &file.kept {
        Some(kept) => format!("The unreadable file is kept as {}", kept.display()),
        None => "Another program may be using it. It is still in its place, and gets \
                 \"unreadable\" in its name when Rusterino saves a new one."
            .to_owned(),
    };
    format!("{name}{holds} {instead}\n{kept}")
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    #[test]
    fn says_what_is_used_and_where_the_file_is() {
        assert_eq!(notice(&[]), None);
        let saved = Local.with_ymd_and_hms(2026, 12, 24, 18, 3, 0).unwrap();
        let commands = Unreadable {
            path: "/s/commands.json".into(),
            instead: Instead::Copy(Some(saved.into())),
            kept: Some("/s/commands.unreadable.json".into()),
        };
        let (title, text) = notice(std::slice::from_ref(&commands)).unwrap();
        assert_eq!(title, "Rusterino - A file could not be read");
        assert_eq!(
            text,
            "commands.json (your commands) could not be read. Rusterino uses its last good copy \
             from 2026-12-24 18:03. What was changed after that is missing.\n\
             The unreadable file is kept as /s/commands.unreadable.json"
        );
        let settings = Unreadable {
            path: "/s/settings.json".into(),
            instead: Instead::Nothing,
            kept: None,
        };
        let (title, text) = notice(&[commands, settings]).unwrap();
        assert_eq!(title, "Rusterino - Some files could not be read");
        let (_, second) = text.split_once("\n\n").unwrap();
        assert!(second.starts_with(
            "settings.json (your settings and accounts) could not be read, and there is no copy"
        ));
        assert!(second.contains("\nAnother program may be using it."));
    }
}
