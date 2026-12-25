//! Hotkeys. Both apps start with the same ones, so what matters is what the
//! user changed, removed and added.

use chatterino_settings::Settings;
use chatterino_settings::hotkeys::{Category, Hotkey, Hotkeys, KeySequence, defaults};
use serde_json::Value;

use super::commands::Converter;
use super::quoted;
use super::source::{Entry, Source};

#[derive(Default)]
pub(super) struct HotkeyChanges {
    /// The hotkeys that aren't as both apps start with them.
    own: Vec<Hotkey>,
    /// The default ones the user removed.
    removed: Vec<String>,
    /// The default ones the user still has as they were.
    untouched: Vec<String>,
    /// Hotkeys for what this app doesn't do.
    pub left_out: Vec<String>,
}

fn default_named(name: &str) -> Option<Hotkey> {
    // Of two with one name only the first is ever added.
    defaults().into_iter().find(|hotkey| hotkey.name == name)
}

pub(super) fn read(source: &Source, commands: &Converter) -> HotkeyChanges {
    let mut found = HotkeyChanges::default();
    let Some(saved) = source.get("/hotkeys").and_then(Value::as_object) else {
        return found;
    };
    for (name, value) in saved {
        if name == "addedDefaults" || !value.is_object() {
            continue;
        }
        let entry = Entry(value);
        let keys = KeySequence::parse(entry.text("keySequence"));
        let action = entry.text("action");
        // Moltorino's own default, for a menu that isn't here.
        if action.is_empty() || action == "openProfilePictureMenu" {
            continue;
        }
        let hotkey = Category::from_name(entry.text("category")).map(|category| Hotkey {
            category,
            key_sequence: keys,
            action: action.to_owned(),
            arguments: (entry.list("arguments").iter())
                .filter_map(|argument| argument.as_str().map(str::to_owned))
                .collect(),
            name: name.clone(),
        });
        let usable = hotkey
            .filter(|hotkey| !hotkey.key_sequence.is_empty() && hotkey.valid_action())
            .and_then(|mut hotkey| {
                if hotkey.action == "runCommand" {
                    let command = hotkey.arguments.first_mut()?;
                    *command = commands.typed(command)?;
                }
                Some(hotkey)
            });
        match usable {
            Some(hotkey) if default_named(name).as_ref() == Some(&hotkey) => {
                found.untouched.push(name.clone());
            }
            Some(hotkey) => found.own.push(hotkey),
            None => found.left_out.push(format!("the hotkey {}", quoted(name))),
        }
    }
    // Defaults the other app has offered once and that aren't there now.
    if let Some(added) = saved.get("addedDefaults").and_then(Value::as_array) {
        let gone = added.iter().filter_map(Value::as_str);
        let gone = gone.filter(|name| !saved.contains_key(*name) && default_named(name).is_some());
        found.removed.extend(gone.map(str::to_owned));
    }
    found
}

/// Two hotkeys one key press would set off together.
fn clash(a: &Hotkey, b: &Hotkey) -> bool {
    let both = |category| matches!(category, Category::Window | Category::Split);
    let keys = |hotkey: &Hotkey| hotkey.key_sequence.clone().normalized();
    keys(a).same_presses(&keys(b))
        && (a.category == b.category || both(a.category) && both(b.category))
}

impl HotkeyChanges {
    /// Makes the user's changes to the hotkeys that are still as this app
    /// starts with them. Returns how many hotkeys that changed, and how many
    /// stay different because they were changed here too, or because their
    /// keys are taken by one that was. The ones the user removed only go in
    /// a new app: later, someone may use them here.
    pub fn merge(&self, settings: &mut Settings, is_new: bool) -> (usize, usize) {
        if self.own.is_empty() && self.removed.is_empty() {
            return (0, 0);
        }
        let mut hotkeys = Hotkeys::load(settings);
        let (mut changed, mut kept) = (0, 0);
        let is_default = |hotkey: &Hotkey| default_named(&hotkey.name).as_ref() == Some(hotkey);
        let remove = |hotkeys: &mut Hotkeys, name: &str| {
            if let Some(index) = hotkeys.all().iter().position(|h| h.name == name) {
                hotkeys.remove_at(index);
            }
        };
        for name in self.removed.iter().filter(|_| is_new) {
            if hotkeys.by_name(name).is_some_and(is_default) {
                remove(&mut hotkeys, name);
                changed += 1;
            }
        }
        // First all changed ones go, so that one can have the keys another
        // one had.
        let mut new = Vec::new();
        for hotkey in &self.own {
            let here = hotkeys.by_name(&hotkey.name);
            if here == Some(hotkey) {
                continue;
            }
            if here.is_some_and(|here| !is_default(here))
                // Removed here.
                || here.is_none() && default_named(&hotkey.name).is_some()
            {
                kept += 1;
                continue;
            }
            remove(&mut hotkeys, &hotkey.name);
            new.push(hotkey);
        }
        for hotkey in new {
            let clashes: Vec<Hotkey> = hotkeys
                .all()
                .iter()
                .filter(|other| clash(other, hotkey))
                // Both were there in the other app too.
                .filter(|other| !self.untouched.contains(&other.name) || !is_default(other))
                .filter(|other| !self.own.contains(other))
                .cloned()
                .collect();
            if clashes.iter().any(|other| !is_default(other)) {
                // Not when it's the same hotkey by another name.
                let same = |other: &Hotkey| {
                    (&other.action, &other.arguments) == (&hotkey.action, &hotkey.arguments)
                };
                kept += usize::from(!clashes.iter().any(same));
                // It may have had a default's place.
                if let Some(default) = default_named(&hotkey.name) {
                    hotkeys.append(default);
                }
                continue;
            }
            for other in clashes {
                remove(&mut hotkeys, &other.name);
            }
            hotkeys.append(hotkey.clone());
            changed += 1;
        }
        if changed > 0 {
            hotkeys.save(settings);
        }
        (changed, kept)
    }
}
