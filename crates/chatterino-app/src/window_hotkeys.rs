//! The window hotkeys (`Window::addShortcuts`) and the hotkeys of the
//! focused split, read from the stored hotkeys so rebinding them in
//! Settings works.

use chatterino_settings::hotkeys::{Category, Hotkey, Hotkeys};
use eframe::egui;

pub use chatterino_session::hotkeys::{SPLIT_ACTIONS, WindowAction};
use chatterino_session::hotkeys::{Sequence, of_categories};

use crate::settings_dialog::hotkeys::take_presses;

/// The window and split hotkeys this renderer can do.
pub fn load(hotkeys: &Hotkeys) -> Vec<Hotkey> {
    of_categories(hotkeys, &[Category::Window, Category::Split])
        .into_iter()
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
        .collect()
}

/// Takes the hotkeys pressed this frame out of the input. Shortcuts come
/// before the text boxes in Qt, so call it before anything is drawn. The
/// hotkeys of a split only count when there is one for them (`split`).
pub fn take(
    ctx: &egui::Context,
    hotkeys: &[Hotkey],
    sequence: &mut Sequence,
    split: bool,
) -> Vec<WindowAction> {
    let mut actions = Vec::new();
    ctx.input_mut(|i| {
        if !i
            .events
            .iter()
            .any(|e| matches!(e, egui::Event::Key { .. }))
        {
            return;
        }
        let hotkeys: Vec<Hotkey> = hotkeys
            .iter()
            .filter(|h| split || h.category != Category::Split)
            .cloned()
            .collect();
        take_presses(&mut i.events, |press, held| {
            let pressed = sequence.press_in_window(&hotkeys, press, held);
            let taken = pressed.is_some();
            actions.extend(pressed.into_iter().flatten());
            taken
        });
    });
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
            let mut out = ctx.run_ui(input, |ui| {
                actions = take(ui.ctx(), hotkeys, &mut Sequence::default(), true);
            });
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

    #[test]
    fn a_hotkey_types_nothing_and_can_have_two_keys() {
        let mut settings = Settings::in_memory();
        let mut saved = Hotkeys::load(&mut settings);
        let two = Hotkey::new(Category::Window, "Ctrl+J, T", "newTab", &[], "two keys");
        saved.append(two);
        let hotkeys = load(&saved);
        let event = |key, pressed, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        let key = |key, modifiers| event(key, true, modifiers);
        let text = |text: &str| egui::Event::Text(text.to_owned());
        let ctrl = Modifiers::COMMAND | Modifiers::CTRL;
        let mut sequence = Sequence::default();
        let ctx = egui::Context::default();
        let mut frame = |events, split| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let (mut actions, mut left) = (Vec::new(), Vec::new());
            let mut out = ctx.run_ui(input, |ui| {
                actions = take(ui.ctx(), &hotkeys, &mut sequence, split);
                left = ui.input(|i| i.events.clone());
            });
            out.textures_delta.clear();
            let up = egui::RawInput {
                events: [Key::X, Key::J, Key::T]
                    .map(|key| event(key, false, Modifiers::NONE))
                    .to_vec(),
                ..Default::default()
            };
            ctx.run_ui(up, |_| {}).textures_delta.clear();
            (actions, left)
        };
        // Alt+X makes a clip, where a split has the keys.
        let alt_x = vec![key(Key::X, Modifiers::ALT), text("x")];
        let clip = WindowAction::Split("createClip".to_owned(), Vec::new());
        assert_eq!(frame(alt_x.clone(), true), (vec![clip], Vec::new()));
        assert_eq!(frame(alt_x.clone(), false), (Vec::new(), alt_x));

        assert_eq!(frame(vec![key(Key::J, ctrl)], true), Default::default());
        let t = vec![key(Key::T, Modifiers::NONE), text("t")];
        let done = (vec![WindowAction::NewTab], Vec::new());
        assert_eq!(frame(t.clone(), true), done);
        assert_eq!(frame(t.clone(), true), (Vec::new(), t));
    }
}
