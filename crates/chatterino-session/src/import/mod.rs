//! Brings over what someone set up in another Chatterino: Moltorino,
//! Chatterino7 and Chatterino itself all keep their settings in one place
//! and nearly one format.
//!
//! It only ever adds. A setting that was set here stays as it is, and so
//! does every entry of a list; what the other app has on top is added. On
//! the very first start nothing is set here yet, so everything comes over
//! by itself ([`on_first_start`]); later there is a button for it in
//! Settings ([`Session::find_import`], [`Session::import`]).
//!
//! The other app's files are only read. Accounts, tokens and other secrets
//! are never looked at: every setting that is copied is one this app has
//! itself (`values.rs`), and the settings themselves are never logged.

mod commands;
mod highlights;
mod hotkeys;
mod lists;
mod source;
#[cfg(test)]
mod tests;
mod themes;
mod values;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chatterino_core::commands::Command;
use chatterino_core::filters::FILTERS_PATH;
use chatterino_core::layout::{moltorino_groups, moltorino_muted_channels};
use chatterino_core::paths::Paths;
use chatterino_core::tab_groups::{self, NO_COLOR, PALETTE};
use chatterino_core::user_data::{UserData, UserDataStore};
use chatterino_settings::{SaveResult, Settings, keys};
use serde_json::{Value, json};

use crate::Session;
use crate::commands::Commands;
pub use highlights::update_imported;
use lists::List;
pub use source::OpenError;
use source::{Entry, Source, as_list};
use values::{Group, Values};

/// What can come over, in the order it's told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    TimeoutButtons,
    ModerationButtons,
    Commands,
    Hotkeys,
    Highlights,
    ExcludedUsers,
    IgnoredPhrases,
    HiddenUsers,
    Filters,
    Nicknames,
    MutedChannels,
    LiveNotifications,
    LoggedChannels,
    FavouriteEmotes,
    Notes,
    Themes,
    Settings,
}

impl Part {
    fn count(self, n: usize) -> String {
        let (one, many) = match self {
            Self::TimeoutButtons => ("timeout button", "timeout buttons"),
            Self::ModerationButtons => ("moderation button", "moderation buttons"),
            Self::Commands => ("command", "commands"),
            Self::Hotkeys => ("hotkey change", "hotkey changes"),
            Self::Highlights => ("highlight", "highlights"),
            Self::ExcludedUsers => (
                "user excluded from highlights",
                "users excluded from highlights",
            ),
            Self::IgnoredPhrases => ("ignored phrase", "ignored phrases"),
            Self::HiddenUsers => ("hidden user", "hidden users"),
            Self::Filters => ("filter", "filters"),
            Self::Nicknames => ("nickname", "nicknames"),
            Self::MutedChannels => ("muted channel", "muted channels"),
            Self::LiveNotifications => ("live notification", "live notifications"),
            Self::LoggedChannels => ("logged channel", "logged channels"),
            Self::FavouriteEmotes => ("favourite emote", "favourite emotes"),
            Self::Notes => ("note about a user", "notes about users"),
            Self::Themes => ("theme", "themes"),
            Self::Settings => ("setting", "settings"),
        };
        format!("{n} {}", if n == 1 { one } else { many })
    }
}

/// What an import adds, or would add.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// How many of each came over; never 0.
    pub added: BTreeMap<Part, usize>,
    /// How many things are set differently here, and stay so.
    pub kept: usize,
    /// What this app has no place for, worded for the user.
    pub left_out: Vec<String>,
    /// What isn't copied because it can hold passwords, besides accounts.
    pub private: Vec<&'static str>,
}

impl Report {
    fn add(&mut self, part: Part, count: usize) {
        if count > 0 {
            *self.added.entry(part).or_default() += count;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
    }

    /// "8 timeout buttons, 1 command and 12 settings".
    pub fn added_text(&self) -> String {
        let parts: Vec<_> = self.added.iter().map(|(part, n)| part.count(*n)).collect();
        enumerate(&parts)
    }

    /// What the user should know before they agree, or when there's nothing
    /// to add. `app`: [`Import::app`].
    pub fn text(&self, app: &str) -> String {
        /// More than this is a wall of text.
        const SHOWN: usize = 8;
        let mut lines = Vec::new();
        if self.is_empty() {
            lines.push(format!(
                "There is nothing to add: what {app} has and Rusterino can use is already \
                 here, or set up differently here."
            ));
        } else {
            lines.push(format!("This adds {}.", self.added_text()));
        }
        lines.push(match self.kept {
            0 if self.is_empty() => String::new(),
            0 => "What you've already set up in Rusterino stays as it is.".to_owned(),
            1 => "1 thing is set up differently in Rusterino and stays as it is.".to_owned(),
            n => format!("{n} things are set up differently in Rusterino and stay as they are."),
        });
        if !self.left_out.is_empty() {
            let mut names = self.left_out.clone();
            let more = names.len().saturating_sub(SHOWN);
            // "and 1 more" takes as much room as the one.
            if more > 1 {
                names.truncate(SHOWN);
                names.push(format!("{more} more"));
            }
            lines.push(format!("Rusterino can't use {}.", enumerate(&names)));
        }
        lines.push(if self.private.is_empty() {
            "Accounts aren't copied: sign in to them here.".to_owned()
        } else {
            let mut names = vec!["Accounts".to_owned()];
            names.extend(self.private.iter().map(|name| (*name).to_owned()));
            format!(
                "{} aren't copied, because they can hold passwords. Set them up here.",
                enumerate(&names)
            )
        });
        lines.retain(|line| !line.is_empty());
        lines.join("\n\n")
    }
}

/// "a, b and c".
fn enumerate(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Something of the user's in quotes, cut if it's long.
fn quoted(text: &str) -> String {
    const LONGEST: usize = 40;
    let mut short: String = text.chars().take(LONGEST).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    format!("\"{short}\"")
}

/// What another Chatterino has, in the form this app keeps it.
pub struct Import {
    is_moltorino: bool,
    single: Values,
    groups: Vec<Group>,
    timeout_buttons: Option<Value>,
    lists: Vec<List>,
    highlights: highlights::Highlights,
    hotkeys: hotkeys::HotkeyChanges,
    commands: Vec<Command>,
    notes: BTreeMap<String, UserData>,
    themes: themes::Themes,
    /// The colors picked for the tab groups, which come over with the tabs.
    tab_group_colors: Vec<(String, &'static str)>,
    /// The channels only open in tab groups that are muted.
    muted_channels: Vec<String>,
    /// The ones of [`PRIVATE`] the user has.
    private: Vec<(&'static str, &'static str)>,
    left_out: Vec<String>,
}

/// What people put passwords in, by the setting that says it's used.
const PRIVATE: [(&str, &str); 2] = [
    (keys::IMAGE_UPLOADER_URL.path, "the image uploader"),
    (keys::STREAMLINK_OPTS.path, "Streamlink's options"),
];

impl std::fmt::Debug for Import {
    /// Without the settings, which can hold secrets.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Import")
            .field("app", &self.app())
            .finish_non_exhaustive()
    }
}

/// Where the other Chatterinos keep their files, unless they are portable.
fn default_folder() -> Option<PathBuf> {
    Paths::cpp_root()
}

impl Import {
    /// Reads the Chatterino in `folder`. `own` is where this app has its
    /// files.
    fn open(folder: &Path, own: Option<&Paths>) -> Result<Self, OpenError> {
        let source = Source::open(folder, own.map(|own| own.settings.as_path()))?;
        let converter = commands::Converter::new(&source);
        let mut highlights = highlights::read(&source);
        let mut hotkeys = hotkeys::read(&source, &converter);
        let mut themes = themes::read(&source, own.map(|own| own.themes.as_path()));
        let (buttons, mut left_out) = converter.buttons(&source);
        let (commands, commands_left_out) = converter.commands(&source);
        let (filters, filters_left_out) = highlights::filters(&source);
        let (hidden_users, hidden_elsewhere) = lists::hidden_users(&source);
        left_out.extend(commands_left_out);
        left_out.append(&mut hotkeys.left_out);
        left_out.append(&mut highlights.left_out);
        left_out.extend(filters_left_out);
        left_out.append(&mut themes.left_out);
        left_out.extend(without_counterpart(&source, hidden_elsewhere));

        let mut lists = lists::read(&source);
        lists.push(hidden_users);
        lists.push(List::new(
            Part::ModerationButtons,
            keys::MODERATION_ACTIONS,
            buttons,
            |button| json!(Entry(button).text("pattern").trim()),
        ));
        lists.push(List::new(Part::Filters, FILTERS_PATH, filters, |filter| {
            let id = Entry(filter).text("id").to_lowercase();
            json!(id.trim_matches(['{', '}']))
        }));
        let layout = source.file(crate::WINDOW_LAYOUT_FILENAME);
        let windows = as_list(layout.get("windows"));
        Ok(Self {
            is_moltorino: source.is_moltorino(),
            single: values::single(&source),
            groups: values::groups(&source),
            timeout_buttons: values::timeout_buttons(&source),
            lists,
            highlights,
            hotkeys,
            commands,
            notes: notes(&source),
            themes,
            tab_group_colors: tab_group_colors(windows),
            muted_channels: moltorino_muted_channels(windows),
            private: PRIVATE
                .into_iter()
                .filter(|(path, _)| source.get(path).is_some())
                .collect(),
            left_out,
        })
    }

    /// The other app's name.
    pub fn app(&self) -> &'static str {
        if self.is_moltorino {
            "Moltorino"
        } else {
            "Chatterino"
        }
    }

    /// Adds to `settings` what isn't there yet. `is_new`: this app has never
    /// been used.
    fn merge_settings(&self, settings: &mut Settings, is_new: bool) -> Report {
        let private = self.private.iter();
        let mut report = Report {
            left_out: self.left_out.clone(),
            private: private
                .filter(|(path, _)| !settings.is_set(path))
                .map(|(_, name)| *name)
                .collect(),
            ..Report::default()
        };
        // Another theme under the user's own colors could make the text
        // unreadable.
        let recolored = !crate::theme_colors::load(settings).is_empty();
        for (path, value) in &self.single {
            if !settings.is_set(path) {
                settings.set_raw(path, value.clone());
                report.add(Part::Settings, 1);
            } else if normalized(settings, path).as_ref() != Some(value) {
                report.kept += 1;
            }
        }
        let groups = self.groups.iter().map(|group| (group, false));
        for (group, taken) in groups.chain([(&self.themes.chosen, recolored)]) {
            if !taken && group.paths.iter().all(|path| !settings.is_set(path)) {
                for (path, value) in &group.values {
                    settings.set_raw(path, value.clone());
                }
                report.add(Part::Settings, group.values.len());
            } else if (group.values.iter())
                .any(|(path, value)| normalized(settings, path).as_ref() != Some(value))
            {
                report.kept += 1;
            }
        }
        if let Some(buttons) = &self.timeout_buttons {
            let path = keys::TIMEOUT_BUTTONS.path;
            if !settings.is_set(path) {
                settings.set_raw(path, buttons.clone());
                report.add(Part::TimeoutButtons, as_list(Some(buttons)).len());
            } else if normalized(settings, path).as_ref() != Some(buttons) {
                report.kept += 1;
            }
        }
        for list in &self.lists {
            report.add(list.part, list.merge(settings));
        }
        let highlights = self.highlights.merge(settings);
        report.add(Part::Highlights, highlights.added);
        report.add(Part::Settings, highlights.filled);
        let (hotkeys, kept) = self.hotkeys.merge(settings, is_new);
        report.add(Part::Hotkeys, hotkeys);
        report.kept += highlights.kept + kept;
        report
    }

    /// What adding this to an app with all these would change.
    fn preview(&self, settings: &Settings, commands: &[Command], notes: &UserDataStore) -> Report {
        let mut report = self.merge_settings(&mut settings.scratch_copy(), false);
        report.add(Part::Commands, self.missing_commands(commands).len());
        report.add(Part::Notes, notes.missing(&self.notes).len());
        report.add(Part::Themes, self.themes.files.len());
        report
    }

    /// The commands whose names aren't taken yet.
    fn missing_commands(&self, have: &[Command]) -> Vec<Command> {
        let is_new = |command: &&Command| have.iter().all(|mine| mine.name != command.name);
        self.commands.iter().filter(is_new).cloned().collect()
    }

    fn copy_themes(&self, own: &Path) {
        for theme in &self.themes.files {
            if let Err(err) = theme.copy_to(own) {
                tracing::warn!(%err, "could not copy a theme");
            }
        }
    }

    /// Everything, into a new app's folder.
    fn start_with(&self, own: &Paths, settings: &mut Settings) {
        self.copy_themes(&own.themes);
        let mut report = self.merge_settings(settings, true);
        let colors = settings.get(&keys::TAB_GROUP_COLORS);
        let all = self.tab_group_colors.iter();
        let colors = all.fold(colors, |colors, (name, color)| {
            tab_groups::with_group_color(&colors, name, Some(color))
        });
        settings.set(&keys::TAB_GROUP_COLORS, colors);
        for channel in &self.muted_channels {
            chatterino_settings::mute_channel(settings, channel);
        }
        report.add(Part::Commands, self.commands.len());
        crate::commands::write(&own.settings, &self.commands);
        let mut notes = UserDataStore::load(own.settings.join(USER_DATA));
        report.add(Part::Notes, notes.fill_in(&self.notes));
        report.add(Part::Themes, self.themes.files.len());
        if settings.save() == SaveResult::Failed {
            tracing::warn!("could not save the settings brought over");
        }
        tracing::info!(
            "brought over {} from {}; {} left out",
            report.added_text(),
            self.app(),
            report.left_out.len()
        );
    }
}

/// `user-data.json`: the notes about users.
pub(crate) const USER_DATA: &str = "user-data.json";

/// A setting as this app reads it.
fn normalized(settings: &Settings, path: &str) -> Option<Value> {
    keys::normalized(path, settings.get_raw(path)?)
}

/// Brings everything over when this app has never been used: `own` has no
/// settings, tabs or commands yet, nor backups of them.
pub(crate) fn on_first_start(own: &Paths, settings: &mut Settings) {
    if let Some(folder) = default_folder() {
        first_start_from(&folder, own, settings);
    }
}

fn first_start_from(folder: &Path, own: &Paths, settings: &mut Settings) {
    const USED: [&str; 4] = [
        chatterino_settings::FILE_NAME,
        crate::WINDOW_LAYOUT_FILENAME,
        crate::commands::FILE_NAME,
        USER_DATA,
    ];
    let files = std::fs::read_dir(&own.settings).into_iter().flatten();
    let was_used = files.flatten().any(|file| {
        let name = file.file_name();
        USED.iter()
            .any(|used| name.to_string_lossy().starts_with(used))
    });
    if was_used {
        return;
    }
    match Import::open(folder, Some(own)) {
        Ok(import) => import.start_with(own, settings),
        Err(OpenError::NotFound) => {}
        Err(err) => tracing::warn!(%err, "could not bring over the settings of another Chatterino"),
    }
}

impl Session {
    /// Another Chatterino's settings, from `folder` or from where it usually
    /// has them, and what [`Self::import`] would add. Changes nothing.
    pub fn find_import(
        &self,
        folder: Option<&Path>,
        commands: &Commands,
    ) -> Result<(Import, Report), OpenError> {
        let own = Paths::new(None).ok();
        let import = match folder {
            Some(folder) => Import::open(folder, own.as_ref())?,
            None => {
                let folder = default_folder().ok_or(OpenError::NotInstalled)?;
                Import::open(&folder, own.as_ref()).map_err(|err| match err {
                    OpenError::NotFound => OpenError::NotInstalled,
                    err => err,
                })?
            }
        };
        let report = import.preview(&self.settings, commands.custom_commands(), &self.user_data);
        Ok((import, report))
    }

    /// Adds what's missing here, and saves it. An open settings dialog's
    /// Cancel doesn't take it back.
    pub fn import(&mut self, import: &Import, commands: &mut Commands) {
        if let Ok(own) = Paths::new(None) {
            import.copy_themes(&own.themes);
        }
        self.settings
            .change_for_good(|settings| import.merge_settings(settings, false));
        let add_missing = |commands: &mut Commands| {
            let mut all = commands.custom_commands().to_vec();
            let missing = import.missing_commands(&all);
            if missing.is_empty() {
                return false;
            }
            all.extend(missing);
            commands.set_custom_commands(all);
            true
        };
        add_missing(commands);
        // The settings dialog may be open, with changes to the commands that
        // aren't saved yet and may never be.
        let mut saved = crate::commands::load();
        if add_missing(&mut saved) {
            crate::commands::save(&saved);
        }
        self.user_data.fill_in(&import.notes);
        if self.settings.save() == SaveResult::Failed {
            tracing::warn!("could not save the imported settings");
        }
    }
}

/// The notes about users of the sites this app has.
fn notes(source: &Source) -> BTreeMap<String, UserData> {
    let file = source.file(USER_DATA);
    let users = file.get("users").and_then(Value::as_object);
    users
        .into_iter()
        .flatten()
        .filter(|(id, _)| !id.starts_with("tiktok:"))
        .filter_map(|(id, user)| {
            let user = Entry(user);
            let color = Some(user.text("color")).filter(|color| !color.is_empty());
            let user = UserData {
                color: color.map(str::to_owned),
                notes: user.text("notes").to_owned(),
            };
            (!user.is_empty()).then(|| (id.clone(), user))
        })
        .collect()
}

/// The closest of this app's group colors to each one picked in Moltorino.
fn tab_group_colors(windows: &[Value]) -> Vec<(String, &'static str)> {
    (windows.iter())
        .filter_map(Value::as_object)
        .flat_map(moltorino_groups)
        .filter_map(|group| {
            if group.no_color {
                return Some((group.name, NO_COLOR));
            }
            let color = group.color?;
            let distance = |other: [u8; 4]| -> u32 {
                let channels = color.iter().zip(other).take(3);
                channels.map(|(a, b)| u32::from(a.abs_diff(b)).pow(2)).sum()
            };
            let (name, _) = PALETTE.iter().min_by_key(|(_, rgba)| distance(*rgba))?;
            Some((group.name, *name))
        })
        .collect()
}

/// Things the user set up in the other app that this one doesn't have.
fn without_counterpart(source: &Source, hidden_elsewhere: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut some = |n: usize, one: &str, many: &str| match n {
        0 => {}
        1 => out.push(format!("1 {one}")),
        n => out.push(format!("{n} {many}")),
    };
    let reasons = source.list("/timeouts/timeoutButtonReasons").iter();
    let reasons = reasons.filter(|r| r.as_str().is_some_and(|r| !r.trim().is_empty()));
    let ban_reason = source.text("/timeouts/banReason");
    some(
        reasons.count() + usize::from(ban_reason.is_some()),
        "saved timeout or ban reason",
        "saved timeout and ban reasons",
    );
    let commands = source.file(crate::commands::FILE_NAME);
    let on_cards = as_list(commands.get("commands")).iter();
    let on_cards = on_cards.filter(|c| !Entry(c).text("usercardLabel").trim().is_empty());
    some(
        on_cards.count(),
        "command as a button on user cards",
        "commands as buttons on user cards",
    );
    some(
        hidden_elsewhere,
        "hidden user of another site",
        "hidden users of other sites",
    );
    some(
        source.list("/moltorino/notifications/youtube").len(),
        "live notification for a YouTube channel",
        "live notifications for YouTube channels",
    );
    some(
        source.list(keys::FAVOURITE_EMOJIS.path).len(),
        "favourite emoji",
        "favourite emojis",
    );
    some(
        anonymous(&source.file(crate::WINDOW_LAYOUT_FILENAME)),
        "chat that is joined anonymously",
        "chats that are joined anonymously",
    );
    let automations = source.file("chat-automations.json");
    some(
        as_list(automations.get("rules")).len(),
        "chat automation",
        "chat automations",
    );
    out
}

/// How many chats in a saved layout are joined without the account.
fn anonymous(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.iter().map(anonymous).sum(),
        Value::Object(fields) => {
            let this = Entry(value).flag("anonymous") == Some(true);
            usize::from(this) + fields.values().map(anonymous).sum::<usize>()
        }
        _ => 0,
    }
}
