//! Cut/Copy/Paste shortcuts, translated by us instead of egui-winit.
//!
//! egui-winit swallows Ctrl+V when the clipboard holds neither text nor an
//! image (a file list copied in Explorer), so the image uploader would never
//! see it. With `NativeOptions::clipboard_shortcuts` off, this plugin does
//! what egui-winit did, for every window, and leaves such a paste as a plain
//! key press that [`is_paste_key`] recognizes.

use std::collections::HashMap;

use eframe::egui::{self, Event, Key, Modifiers};

/// `egui_winit::is_cut_command`.
fn is_cut_key(modifiers: Modifiers, key: Key) -> bool {
    key == Key::Cut
        || (modifiers.command_only() && key == Key::X)
        || (cfg!(target_os = "windows") && modifiers.shift && key == Key::Delete)
}

/// `egui_winit::is_copy_command`.
fn is_copy_key(modifiers: Modifiers, key: Key) -> bool {
    key == Key::Copy
        || (modifiers.command_only() && key == Key::C)
        || (cfg!(target_os = "windows") && modifiers.ctrl && key == Key::Insert)
}

/// `egui_winit::is_paste_command`.
pub fn is_paste_key(modifiers: Modifiers, key: Key) -> bool {
    key == Key::Paste
        || (modifiers.command_only() && key == Key::V)
        || (cfg!(target_os = "windows") && modifiers.shift && key == Key::Insert)
}

/// What a paste shortcut turns into.
fn paste_event() -> Option<Event> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    if let Ok(text) = clipboard.get_text() {
        let text = text.replace("\r\n", "\n");
        return (!text.is_empty()).then_some(Event::Paste(text));
    }
    let image = clipboard.get_image().ok()?;
    Some(Event::PasteImage(std::sync::Arc::new(
        egui::ColorImage::from_rgba_unmultiplied([image.width, image.height], &image.bytes),
    )))
}

/// Presses `Key::Copy` or `Key::Paste` in the window being drawn, for a
/// hotkey: all that is in the window hears it in the next frame. egui's own
/// `RequestCopy` and `RequestPaste` only reach the main window. Not Ctrl+C
/// or Ctrl+V, which can be that hotkey's keys.
pub fn press(ctx: &egui::Context, key: Key) {
    let id = pressed_id(ctx.viewport_id());
    ctx.data_mut(|d| d.insert_temp(id, key));
    ctx.request_repaint();
}

fn pressed_id(viewport: egui::ViewportId) -> egui::Id {
    egui::Id::unique(("chatterino.clipboard-key", viewport))
}

#[derive(Default)]
pub struct ClipboardKeys {
    /// The keys that are down, by where they are on the keyboard.
    down: HashMap<(egui::ViewportId, Key), Key>,
}

impl ClipboardKeys {
    /// The key that `event` lets go of besides its own. A key can have
    /// another name when it comes up than when it went down (`?`, then `/`
    /// because Shift came up first); egui would count the first as held
    /// from then on.
    fn also_released(&mut self, viewport: egui::ViewportId, event: &Event) -> Option<Event> {
        let Event::Key {
            key,
            physical_key: Some(place),
            pressed,
            modifiers,
            ..
        } = event
        else {
            return None;
        };
        let before = match pressed {
            true => self.down.insert((viewport, *place), *key),
            false => self.down.remove(&(viewport, *place)),
        };
        before.filter(|before| before != key).map(|key| Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: *modifiers,
        })
    }
}

impl egui::Plugin for ClipboardKeys {
    fn debug_name(&self) -> &'static str {
        "clipboard_keys"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let mut events = std::mem::take(&mut input.events);
        let id = pressed_id(input.viewport_id);
        let key = ctx.data_mut(|d| {
            let key = d.get_temp::<Key>(id);
            d.remove::<Key>(id);
            key
        });
        if let Some(key) = key {
            let pressed = Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            events.insert(0, pressed);
        }
        for event in events {
            input
                .events
                .extend(self.also_released(input.viewport_id, &event));
            let Event::Key {
                key,
                pressed: true,
                modifiers,
                repeat,
                ..
            } = &event
            else {
                input.events.push(event);
                continue;
            };
            if is_cut_key(*modifiers, *key) {
                input.events.push(Event::Cut);
            } else if is_copy_key(*modifiers, *key) {
                input.events.push(Event::Copy);
            } else if is_paste_key(*modifiers, *key) {
                match paste_event() {
                    Some(paste) => input.events.push(paste),
                    // Maybe a file list: the uploader reads it itself.
                    None if !repeat => input.events.push(event),
                    None => {}
                }
            } else {
                input.events.push(event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, place: Key, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: Some(place),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn a_sign_typed_with_shift_works_again_and_again() {
        let ctx = egui::Context::default();
        ctx.add_plugin(ClipboardKeys::default());
        let mut held = Vec::new();
        for _ in 0..2 {
            // Shift comes up before the key does.
            for (sign, pressed) in [(Key::Questionmark, true), (Key::Slash, false)] {
                let input = egui::RawInput {
                    events: vec![key(sign, Key::Slash, pressed)],
                    ..Default::default()
                };
                ctx.run_ui(input, |ui| {
                    held.extend(ui.input(|i| match i.events.first() {
                        Some(Event::Key {
                            pressed: true,
                            repeat,
                            ..
                        }) => Some(*repeat),
                        _ => None,
                    }));
                })
                .drop_without_applying_deltas();
            }
        }
        assert_eq!(held, [false, false]);
    }
}
