//! The stored window and split hotkeys as actions, for any renderer:
//! which hotkey a key press is, and what it asks for. Each renderer
//! turns its key events into Qt key names and carries the actions out.

use std::collections::HashMap;

use chatterino_core::commands::{Command, CommandEnv, exec_custom_command};
use chatterino_settings::hotkeys::{Category, Hotkey, Hotkeys, KeyCombo};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowAction {
    OpenQuickSwitcher,
    /// `openFollowedChannels`.
    OpenFollowedChannels,
    /// `last`, `next`, `previous` or an index.
    OpenTab(String),
    HistoryBack,
    HistoryForward,
    /// `newTab`.
    NewTab,
    /// `removeTab`: closes the selected tab.
    RemoveTab,
    /// `newSplit`: a new split in the selected tab.
    NewSplit,
    /// `moveTab`: `next`, `previous` or an index.
    MoveTab(Option<String>),
    /// `setTabVisibility`: `on`, `off`, `toggle` or `liveOnly`.
    SetTabVisibility(Option<String>),
    /// `toggleLocalR9K`: show or hide similar messages.
    ToggleLocalR9K,
    /// `popup`: `split` or `window` (`None` without an argument).
    Popup(Option<String>),
    /// `changeMultichannelContext`: `next`, `prev` or an index; `None`
    /// when the hotkey has no argument.
    ChangeMultichannelContext(Option<String>),
    /// `setStreamerMode`: `on`, `off`, `toggle` or `auto`; `None` when
    /// the hotkey has no argument (toggle).
    SetStreamerMode(Option<String>),
    /// `reloadEmotes`: `channel`, `subscriber` or `None` for everything.
    ReloadEmotes(Option<String>),
    /// `openSettings`.
    OpenSettings,
    /// `zoom`: `in`, `out` or `reset`.
    Zoom(Option<String>),
    /// `reopenSplit`: the split closed last comes back.
    ReopenSplit,
    /// Any other split hotkey (`Split::addShortcuts`) for the focused
    /// split, with its arguments: the ones in [`SPLIT_ACTIONS`], and
    /// `showSearch`, `scrollPage`, `focus` and the like.
    Split(String, Vec<String>),
}

/// The split hotkeys that act like the split header's menu entries
/// (`Session::split_hotkey`).
pub const SPLIT_ACTIONS: &[&str] = &[
    "delete",
    "changeChannel",
    "reconnect",
    "pickFilters",
    "openInBrowser",
    "openInCustomPlayer",
    "openPlayerInBrowser",
    "openInStreamlink",
    "openViewerList",
    "clearMessages",
    "setChannelNotification",
    "setHighlightSounds",
    "openSubscriptionPage",
    "openModView",
    "createClip",
    "setModerationMode",
    "popupOverlay",
    "toggleOverlayInertia",
    "runCommand",
];

/// The window and split hotkeys bound to one key press.
pub fn single_key(hotkeys: &Hotkeys) -> Vec<Hotkey> {
    hotkeys
        .all()
        .iter()
        .filter(|h| h.key_sequence.0.len() == 1)
        .filter(|h| matches!(h.category, Category::Window | Category::Split))
        .cloned()
        .collect()
}

/// What a window or split hotkey asks for.
pub fn action_of(hotkey: &Hotkey) -> Option<WindowAction> {
    let arg = || hotkey.arguments.first().cloned();
    match (hotkey.category, hotkey.action.as_str()) {
        (Category::Window, action) => Some(match action {
            "openQuickSwitcher" => WindowAction::OpenQuickSwitcher,
            "openFollowedChannels" => WindowAction::OpenFollowedChannels,
            "openTab" => WindowAction::OpenTab(arg()?),
            "selectTabHistoryBack" => WindowAction::HistoryBack,
            "selectTabHistoryForward" => WindowAction::HistoryForward,
            "toggleLocalR9K" => WindowAction::ToggleLocalR9K,
            "setStreamerMode" => WindowAction::SetStreamerMode(arg()),
            "popup" => WindowAction::Popup(arg()),
            "newTab" => WindowAction::NewTab,
            "setTabVisibility" => WindowAction::SetTabVisibility(arg()),
            "removeTab" => WindowAction::RemoveTab,
            "newSplit" => WindowAction::NewSplit,
            "moveTab" => WindowAction::MoveTab(arg()),
            "openSettings" => WindowAction::OpenSettings,
            "zoom" => WindowAction::Zoom(arg()),
            "reopenSplit" => WindowAction::ReopenSplit,
            _ => return None,
        }),
        (Category::Split, "changeMultichannelContext") => {
            Some(WindowAction::ChangeMultichannelContext(arg()))
        }
        (Category::Split, "reloadEmotes") => Some(WindowAction::ReloadEmotes(arg())),
        (Category::Split, name) => Some(WindowAction::Split(
            name.to_owned(),
            hotkey.arguments.clone(),
        )),
        _ => None,
    }
}

/// The text a `runCommand` hotkey runs as if it was typed, with its
/// variables filled in. `input` is what's in the split's input box.
pub fn command_line(arguments: &[String], env: &CommandEnv, input: &str) -> Option<String> {
    let text = arguments.first()?.replace('\n', " ");
    let words: Vec<_> = text.split(' ').map(str::to_owned).collect();
    let typed = HashMap::from([("input.text".to_owned(), input.to_owned())]);
    let command = Command::new("(hotkey)", &text);
    Some(exec_custom_command(&words, &command, env, &typed))
}

/// A key press, with the key's name as Qt writes it (`A`, `F5`,
/// `Return`, `PgUp`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Press<'a> {
    pub key: &'a str,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// `key` is the sign that Shift made of the key: `|`, not `\\`.
    pub shifted_sign: bool,
}

impl Press<'_> {
    /// The press as a hotkey records it.
    pub fn combo(&self) -> KeyCombo {
        KeyCombo {
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            meta: false,
            key: self.key.to_owned(),
        }
    }
}

/// Whether `key` is a sign (`|`, `+`), not a letter, digit or named key.
pub fn is_sign(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| !c.is_alphanumeric()) && chars.next().is_none()
}

/// Whether a key press is `combo`. A sign typed with Shift is meant with
/// and without the Shift written down, as Qt has it: Chatterino saves
/// `Shift+|` or `|`, and zooming in is `Ctrl++`.
pub fn combo_matches(combo: &KeyCombo, press: Press) -> bool {
    combo.key.eq_ignore_ascii_case(press.key)
        && combo.ctrl == press.ctrl
        && combo.alt == press.alt
        && (combo.shift == press.shift || press.shifted_sign && !combo.shift)
        && !combo.meta
}

/// The actions of the hotkeys a key press is.
pub fn pressed(hotkeys: &[Hotkey], press: Press) -> Vec<WindowAction> {
    hotkeys
        .iter()
        .filter(|h| {
            h.key_sequence
                .0
                .first()
                .is_some_and(|combo| combo_matches(combo, press))
        })
        .filter_map(action_of)
        .collect()
}

/// The popup window hotkeys (`HotkeyCategory::PopupWindow`) bound to one
/// key press that a key press is: each one's action and arguments.
pub fn popup_pressed<'a>(hotkeys: &'a [Hotkey], press: Press) -> Vec<(&'a str, &'a [String])> {
    hotkeys
        .iter()
        .filter(|h| h.category == Category::PopupWindow && h.key_sequence.0.len() == 1)
        .filter(|h| combo_matches(&h.key_sequence.0[0], press))
        .map(|h| (h.action.as_str(), h.arguments.as_slice()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_settings::hotkeys::KeySequence;

    fn press(key: &str, ctrl: bool, shift: bool) -> Press<'_> {
        Press {
            key,
            ctrl,
            shift,
            ..Press::default()
        }
    }

    /// Issue 229: `Shift+|` was recorded or imported, and never ran.
    #[test]
    fn a_sign_typed_with_shift_matches_with_and_without_it() {
        let is = |saved: &str, press| combo_matches(&KeySequence::parse(saved).0[0], press);
        let pipe = Press {
            shifted_sign: true,
            ..press("|", false, true)
        };
        assert!(is("Shift+|", pipe));
        assert!(is("|", pipe));
        assert!(!is("Ctrl+|", pipe));
        // US and German keyboards type `+` with and without Shift.
        let plus = Press {
            shifted_sign: true,
            ..press("+", true, true)
        };
        assert!(is("Ctrl++", plus));
        assert!(is("Ctrl+Shift++", plus));
        assert!(is("Ctrl++", press("+", true, false)));
        assert!(!is("Ctrl+Shift++", press("+", true, false)));
        // Shift with a key that types no sign is a press of its own.
        assert!(!is("Ctrl+-", press("-", true, true)));
        assert!(!is("Ctrl+T", press("T", true, true)));
    }

    #[test]
    fn popup_hotkeys_match_their_key() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let hotkeys = Hotkeys::load(&mut settings).all().to_vec();
        let escape = press("Esc", false, false);
        let pressed = popup_pressed(&hotkeys, escape);
        assert!(pressed.iter().any(|(action, _)| *action == "delete"));
        assert!(popup_pressed(&hotkeys, press("Esc", true, false)).is_empty());
    }

    #[test]
    fn a_command_hotkey_types_its_line() {
        let env = CommandEnv {
            channel_name: "forsen".to_owned(),
            ..CommandEnv::default()
        };
        let line = |text: &str| command_line(&[text.to_owned()], &env, "typed so far");
        assert_eq!(
            line("/shoutout\n{channel.name}").as_deref(),
            Some("/shoutout forsen")
        );
        assert_eq!(
            line("say {input.text}!").as_deref(),
            Some("say typed so far!")
        );
        assert_eq!(command_line(&[], &env, ""), None);
    }

    #[test]
    fn default_hotkeys_become_actions() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let hotkeys = single_key(&Hotkeys::load(&mut settings));
        assert_eq!(
            pressed(&hotkeys, press("t", true, true)),
            [WindowAction::NewTab]
        );
        assert_eq!(
            pressed(&hotkeys, press("1", true, false)),
            [WindowAction::OpenTab("0".to_owned())]
        );
        assert_eq!(
            pressed(&hotkeys, press("PgUp", false, false)),
            [WindowAction::Split(
                "scrollPage".to_owned(),
                vec!["up".to_owned()]
            )]
        );
        assert_eq!(
            pressed(&hotkeys, press("F5", false, false)),
            [WindowAction::ReloadEmotes(None)]
        );
        assert!(pressed(&hotkeys, press("t", false, false)).is_empty());
    }
}
