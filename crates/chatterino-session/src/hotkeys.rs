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

/// Whether a key press is `combo`: `key` is Qt's name for the key
/// (`A`, `F5`, `Return`, `PgUp`), compared ignoring case.
pub fn combo_matches(combo: &KeyCombo, key: &str, ctrl: bool, alt: bool, shift: bool) -> bool {
    combo.key.eq_ignore_ascii_case(key)
        && combo.ctrl == ctrl
        && combo.alt == alt
        && combo.shift == shift
        && !combo.meta
}

/// The actions of the hotkeys a key press is.
pub fn pressed(
    hotkeys: &[Hotkey],
    key: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> Vec<WindowAction> {
    hotkeys
        .iter()
        .filter(|h| {
            h.key_sequence
                .0
                .first()
                .is_some_and(|combo| combo_matches(combo, key, ctrl, alt, shift))
        })
        .filter_map(action_of)
        .collect()
}

/// The popup window hotkeys (`HotkeyCategory::PopupWindow`) bound to one
/// key press that a key press is: each one's action and arguments.
pub fn popup_pressed<'a>(
    hotkeys: &'a [Hotkey],
    key: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> Vec<(&'a str, &'a [String])> {
    hotkeys
        .iter()
        .filter(|h| h.category == Category::PopupWindow && h.key_sequence.0.len() == 1)
        .filter(|h| combo_matches(&h.key_sequence.0[0], key, ctrl, alt, shift))
        .map(|h| (h.action.as_str(), h.arguments.as_slice()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_hotkeys_match_their_key() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let hotkeys = Hotkeys::load(&mut settings).all().to_vec();
        let pressed = popup_pressed(&hotkeys, "Esc", false, false, false);
        assert!(pressed.iter().any(|(action, _)| *action == "delete"));
        assert!(popup_pressed(&hotkeys, "Esc", true, false, false).is_empty());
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
            pressed(&hotkeys, "t", true, false, true),
            [WindowAction::NewTab]
        );
        assert_eq!(
            pressed(&hotkeys, "1", true, false, false),
            [WindowAction::OpenTab("0".to_owned())]
        );
        assert_eq!(
            pressed(&hotkeys, "PgUp", false, false, false),
            [WindowAction::Split(
                "scrollPage".to_owned(),
                vec!["up".to_owned()]
            )]
        );
        assert_eq!(
            pressed(&hotkeys, "F5", false, false, false),
            [WindowAction::ReloadEmotes(None)]
        );
        assert!(pressed(&hotkeys, "t", false, false, false).is_empty());
    }
}
