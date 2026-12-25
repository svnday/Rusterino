//! The window hotkeys (`Window::addShortcuts`) and the hotkeys of the
//! focused split, read from the stored hotkeys so rebinding them in
//! Settings works.

use chatterino_settings::hotkeys::{Category, Hotkey, Hotkeys};
use eframe::egui;

use chatterino_session::hotkeys::{self, Press};
pub use chatterino_session::hotkeys::{SPLIT_ACTIONS, WindowAction};

use crate::settings_dialog::hotkeys::press_of;

/// The window hotkeys that are bound to one key press.
pub fn load(hotkeys: &Hotkeys) -> Vec<Hotkey> {
    hotkeys
        .all()
        .iter()
        .filter(|h| h.key_sequence.0.len() == 1)
        .filter(|h| match h.category {
            Category::Window => matches!(
                h.action.as_str(),
                "openQuickSwitcher"
                    | "openFollowedChannels"
                    | "openTab"
                    | "selectTabHistoryBack"
                    | "selectTabHistoryForward"
                    | "toggleLocalR9K"
                    | "setStreamerMode"
                    | "newTab"
                    | "removeTab"
                    | "newSplit"
                    | "moveTab"
                    | "setTabVisibility"
                    | "popup"
                    | "openSettings"
                    | "zoom"
            ),
            Category::Split => {
                matches!(
                    h.action.as_str(),
                    "changeMultichannelContext"
                        | "reloadEmotes"
                        | "showSearch"
                        | "showGlobalSearch"
                ) || SPLIT_ACTIONS.contains(&h.action.as_str())
            }
            _ => false,
        })
        .cloned()
        .collect()
}

/// The actions whose key was pressed this frame. Zooming goes on while its
/// key is held.
pub fn pressed(ctx: &egui::Context, hotkeys: &[Hotkey]) -> Vec<WindowAction> {
    ctx.input(|i| {
        let mut out = Vec::new();
        for event in &i.events {
            let held = matches!(event, egui::Event::Key { repeat: true, .. });
            if let Some(press) = press_of(event) {
                let mut actions = actions_of(hotkeys, press);
                actions.retain(|action| !held || matches!(action, WindowAction::Zoom(_)));
                out.append(&mut actions);
            }
        }
        out
    })
}

fn actions_of(hotkeys: &[Hotkey], press: Press) -> Vec<WindowAction> {
    let mut actions = hotkeys::pressed(hotkeys, press);
    // Where `+` takes Shift, `Ctrl++` is also typed without it.
    if actions.is_empty() && press.key == "=" {
        actions = hotkeys::pressed(hotkeys, Press { key: "+", ..press });
        actions.retain(|action| matches!(action, WindowAction::Zoom(_)));
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_settings::Settings;
    use chatterino_settings::hotkeys::KeySequence;
    use egui::{Key, Modifiers};

    /// What a key press does with these hotkeys, or a key held since the
    /// frame before.
    fn press(hotkeys: &[Hotkey], key: Key, modifiers: Modifiers, held: bool) -> Vec<WindowAction> {
        let ctx = egui::Context::default();
        let mut actions = Vec::new();
        for _ in 0..=usize::from(held) {
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| actions = pressed(ui.ctx(), hotkeys));
            out.textures_delta.clear();
        }
        actions
    }

    #[test]
    fn search_settings_and_zoom_have_the_keys_from_the_settings() {
        let mut settings = Settings::in_memory();
        let mut saved = Hotkeys::load(&mut settings);
        let split = |name: &str| WindowAction::Split(name.to_owned(), Vec::new());
        let zoom = |arg: &str| WindowAction::Zoom(Some(arg.to_owned()));
        let ctrl = Modifiers::COMMAND | Modifiers::CTRL;
        let ctrl_shift = ctrl | Modifiers::SHIFT;

        let hotkeys = load(&saved);
        let pressed = |key, modifiers| press(&hotkeys, key, modifiers, false);
        assert_eq!(pressed(Key::F, ctrl), [split("showSearch")]);
        assert_eq!(pressed(Key::F, ctrl_shift), [split("showGlobalSearch")]);
        assert_eq!(pressed(Key::P, ctrl), [WindowAction::OpenSettings]);
        for key in [Key::Plus, Key::Equals] {
            assert_eq!(pressed(key, ctrl), [zoom("in")]);
        }
        assert_eq!(pressed(Key::Minus, ctrl), [zoom("out")]);
        assert_eq!(pressed(Key::Num0, ctrl), [zoom("reset")]);
        // Only zooming repeats.
        assert_eq!(press(&hotkeys, Key::Minus, ctrl, true), [zoom("out")]);
        assert_eq!(press(&hotkeys, Key::F, ctrl, true), []);

        for (action, key) in [
            ("showSearch", "Ctrl+J"),
            ("openSettings", "Ctrl+O"),
            ("zoom", "Ctrl+I"),
        ] {
            let hotkey = saved.all().iter().find(|h| h.action == action);
            let mut hotkey = hotkey.unwrap().clone();
            hotkey.key_sequence = KeySequence::parse(key);
            saved.replace(&hotkey.name.clone(), hotkey);
        }
        let hotkeys = load(&saved);
        let pressed = |key, modifiers| press(&hotkeys, key, modifiers, false);
        assert_eq!(pressed(Key::J, ctrl), [split("showSearch")]);
        assert_eq!(pressed(Key::O, ctrl), [WindowAction::OpenSettings]);
        assert_eq!(pressed(Key::I, ctrl), [zoom("in")]);
        for key in [Key::F, Key::P, Key::Plus, Key::Equals] {
            assert_eq!(pressed(key, ctrl), []);
        }
    }
}
