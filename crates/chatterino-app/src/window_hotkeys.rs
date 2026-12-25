//! The window hotkeys that switch tabs: `openTab`, `openQuickSwitcher`
//! and `selectTabHistoryBack`/`Forward` (`Window::addShortcuts`), `popup`,
//! plus the
//! split hotkeys `changeMultichannelContext` and `reloadEmotes` for the
//! focused split, read
//! from the stored hotkeys so rebinding them in Settings works.

use chatterino_settings::hotkeys::{Category, Hotkey, Hotkeys};
use eframe::egui;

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
            ),
            Category::Split => {
                matches!(
                    h.action.as_str(),
                    "changeMultichannelContext" | "reloadEmotes"
                ) || SPLIT_ACTIONS.contains(&h.action.as_str())
            }
            _ => false,
        })
        .cloned()
        .collect()
}

/// The actions whose key was pressed this frame.
pub fn pressed(ctx: &egui::Context, hotkeys: &[Hotkey]) -> Vec<WindowAction> {
    ctx.input(|i| {
        let mut out = Vec::new();
        for event in &i.events {
            if matches!(event, egui::Event::Key { repeat: true, .. }) {
                continue;
            }
            if let Some(press) = press_of(event) {
                out.extend(chatterino_session::hotkeys::pressed(hotkeys, press));
            }
        }
        out
    })
}
