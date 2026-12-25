//! The Hotkeys page and its Add / Edit hotkey dialog.
//!
//! Ported from `widgets/settingspages/KeyboardSettingsPage.cpp`,
//! `controllers/hotkeys/HotkeyModel.cpp` (category heading rows, struck
//! out invalid actions), `widgets/dialogs/EditHotkeyDialog.{cpp,ui}` and
//! the key recording of `QKeySequenceEdit`. The list itself lives in
//! [`chatterino_settings::hotkeys`].

use chatterino_session::hotkeys::Press;
use chatterino_session::settings_pages::hotkeys::{
    COLUMNS, EditDialog, HotkeyRow, RESET_QUESTION, SEARCHED, deprecated_warning, record_press,
    remove_missing, rows,
};
use chatterino_settings::Settings;
use chatterino_settings::hotkeys::{self, Category, Hotkeys, KeyCombo, KeySequence, find_action};
use eframe::egui;

use super::table::{EditableTable, TableOptions, filter_search_results};

/// `QKeySequenceEdit`: click, then press up to four key combinations;
/// recording ends a second after the last one.
#[derive(Default)]
pub struct KeyRecorder {
    recording: bool,
    /// Whether a key was pressed since recording started (the first one
    /// replaces the old sequence).
    started: bool,
    last_press: f64,
}

impl KeyRecorder {
    /// Returns whether the sequence changed.
    pub fn show(&mut self, ui: &mut egui::Ui, sequence: &mut KeySequence, width: f32) -> bool {
        let mut changed = false;
        let now = ui.input(|i| i.time);
        if self.recording {
            let presses: Vec<KeyCombo> = ui.input_mut(|i| {
                let mut presses = Vec::new();
                i.events.retain(|e| match e {
                    egui::Event::Key { .. } => {
                        presses.extend(press_of(e).map(|press| press.combo()));
                        false
                    }
                    // The keys typed while recording aren't text.
                    egui::Event::Text(_) => false,
                    _ => true,
                });
                presses
            });
            for combo in presses {
                changed |= record_press(sequence, &mut self.started, combo);
                self.last_press = now;
            }
            if self.started && now - self.last_press > 1.0 || sequence.0.len() >= 4 {
                self.recording = false;
            }
            ui.ctx().request_repaint();
        }

        let text = if self.recording && !self.started {
            egui::RichText::new("Press shortcut").weak()
        } else if sequence.is_empty() {
            egui::RichText::new("")
        } else {
            egui::RichText::new(sequence.to_string())
        };
        let response = ui.add_sized(
            [width, ui.spacing().interact_size.y],
            egui::Button::new(text).selected(self.recording),
        );
        if response.clicked() {
            self.recording = true;
            self.started = false;
            self.last_press = now;
        } else if self.recording && ui.input(|i| i.pointer.any_click()) && !response.hovered() {
            self.recording = false;
        }
        changed
    }
}

/// The hotkey press a key event is, if it is one: Shift, Ctrl and the like
/// are part of the press that follows them.
pub fn press_of(event: &egui::Event) -> Option<Press<'static>> {
    let egui::Event::Key {
        key,
        physical_key,
        pressed: true,
        modifiers: m,
        ..
    } = event
    else {
        return None;
    };
    let name = qt_key_name(*key)?;
    Some(Press {
        key: name,
        ctrl: m.ctrl || m.mac_cmd,
        alt: m.alt,
        shift: m.shift,
        // Signs egui has no key for come as the key they are on.
        shifted_sign: m.shift && hotkeys::is_sign(name) && *physical_key != Some(*key),
    })
}

/// Hands the key presses in `events` to `take`, with whether the key is
/// held. Those it takes are gone, and so is what they type, which egui
/// gives as an event of its own right after the key's.
pub fn take_presses(events: &mut Vec<egui::Event>, mut take: impl FnMut(Press, bool) -> bool) {
    let mut taken = false;
    events.retain(|event| {
        if std::mem::take(&mut taken) && matches!(event, egui::Event::Text(_)) {
            return false;
        }
        let held = matches!(event, egui::Event::Key { repeat: true, .. });
        taken = press_of(event).is_some_and(|press| take(press, held));
        !taken
    });
}

/// The Qt key name for an egui key (`QKeySequence` portable text).
fn qt_key_name(key: egui::Key) -> Option<&'static str> {
    use egui::Key;
    Some(match key {
        Key::Escape => "Esc",
        Key::Enter => "Return",
        Key::Insert => "Ins",
        Key::Delete => "Del",
        Key::PageUp => "PgUp",
        Key::PageDown => "PgDown",
        Key::Plus => "+",
        Key::Minus => "-",
        Key::Equals => "=",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Slash => "/",
        Key::Backslash => "\\",
        Key::Semicolon => ";",
        Key::Colon => ":",
        Key::Quote => "'",
        Key::Backtick => "`",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::OpenCurlyBracket => "{",
        Key::CloseCurlyBracket => "}",
        Key::Pipe => "|",
        Key::Questionmark => "?",
        Key::Exclamationmark => "!",
        // Letters, digits, arrows, F keys, Tab, Backspace, Space, Home,
        // End: egui's names are Qt's. Shift, Ctrl and other keys of their
        // own can't be a hotkey.
        other => return Some(other.name()).filter(|name| hotkeys::is_key(name)),
    })
}

fn form(this: &mut EditDialog, recorder: &mut KeyRecorder, ui: &mut egui::Ui) {
    egui::Grid::new("edit-hotkey-form")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.label("Name:")
                .on_hover_text("Set a name for the hotkey so you will be able to identify it later");
            ui.add(
                egui::TextEdit::singleline(&mut this.name)
                    .hint_text("A description of what the hotkey does.")
                    .desired_width(260.0),
            );
            ui.end_row();

            ui.label("Category:");
            let mut category = this.category;
            egui::ComboBox::from_id_salt("hotkey-category")
                .width(260.0)
                .selected_text(category.display_name())
                .show_ui(ui, |ui| {
                    for c in Category::ALL {
                        ui.selectable_value(&mut category, c, c.display_name());
                    }
                });
            if category != this.category {
                this.set_category(category);
            }
            ui.end_row();

            ui.label("Action:");
            let mut action = this.action.clone();
            let shown = find_action(this.category, &action).map_or("", |d| d.display_name);
            egui::ComboBox::from_id_salt("hotkey-action")
                .width(260.0)
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for (id, def) in hotkeys::actions(this.category) {
                        ui.selectable_value(&mut action, (*id).to_owned(), def.display_name);
                    }
                });
            if action != this.action {
                this.set_action(action);
            }
            ui.end_row();

            ui.label("Keybinding:")
                .on_hover_text("Pressing this keybinding will invoke the hotkey");
            if recorder.show(ui, &mut this.key_sequence, 260.0) {
                this.key_sequence = std::mem::take(&mut this.key_sequence).normalized();
            }
            ui.end_row();

            let def = find_action(this.category, &this.action);
            match (def, this.easy) {
                (Some(def), Some(index)) => {
                    let label = ui.label(def.arguments_prompt);
                    if !def.arguments_prompt_hover.is_empty() {
                        label.on_hover_text(def.arguments_prompt_hover);
                    }
                    let mut index = index;
                    egui::ComboBox::from_id_salt("hotkey-easy-args")
                        .width(260.0)
                        .selected_text(def.possible_arguments.get(index).map_or("", |a| a.0))
                        .show_ui(ui, |ui| {
                            for (i, (text, _)) in def.possible_arguments.iter().enumerate() {
                                ui.selectable_value(&mut index, i, *text);
                            }
                        });
                    this.easy = Some(index);
                    ui.end_row();
                }
                (Some(def), None) if def.max_count_arguments == 0 => {}
                (def, None) | (def, Some(_)) => {
                    ui.label("Arguments:");
                    ui.vertical(|ui| {
                        if let Some(d) = def
                            && !d.argument_description.is_empty()
                        {
                            ui.label(d.argument_description);
                        }
                        let hint = match def {
                            Some(d) => {
                                let mut text =
                                    "Arguments wrapped in <> are required.".to_owned();
                                if d.max_count_arguments != d.min_count_arguments {
                                    text.push_str("\nArguments wrapped in [] are optional.");
                                }
                                text.push_str("\nArguments are separated by a newline.");
                                text
                            }
                            None => format!(
                                "Newline separated arguments for the action\n - Unable to find action named \"{}\"",
                                this.action
                            ),
                        };
                        ui.add(
                            egui::TextEdit::multiline(&mut this.arguments)
                                .hint_text(hint)
                                .desired_rows(4)
                                .desired_width(260.0),
                        );
                    });
                    ui.end_row();
                }
            }
        });
}

#[derive(Default)]
pub struct HotkeysPage {
    hotkeys: Option<Hotkeys>,
    table: EditableTable,
    search: KeySequence,
    search_recorder: KeyRecorder,
    confirm_reset: bool,
    dialog: Option<EditDialog>,
    dialog_recorder: KeyRecorder,
}

impl HotkeysPage {
    /// The `HotkeyController`, loaded on first use like the C++ one at
    /// startup (adding new defaults to the settings).
    fn list(&mut self, settings: &mut Settings) -> &mut Hotkeys {
        self.hotkeys.get_or_insert_with(|| Hotkeys::load(settings))
    }

    /// `filterElements`: hotkey names, plus the category headings.
    pub fn filter(&mut self, settings: &mut Settings, query: &str) -> bool {
        let rows = rows(self.list(settings), &KeySequence::default());
        filter_search_results(&rows, query, &SEARCHED)
    }

    pub fn show(&mut self, ui: &mut egui::Ui, settings: &mut Settings, query: &str) {
        self.list(settings);
        let list = self.hotkeys.as_mut().expect("loaded above");

        // The deprecated-actions warning sits under the table.
        if let Some((text, note)) = deprecated_warning(list) {
            egui::Panel::bottom("hotkeys-deprecated")
                .show_separator_line(false)
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 4)))
                .show(ui, |ui| {
                    ui.add(egui::Label::new(
                        egui::RichText::new(text).color(egui::Color32::YELLOW),
                    ));
                    ui.label(egui::RichText::new(note).color(egui::Color32::YELLOW));
                });
        }

        let mut rows = rows(list, &self.search);
        let mut reset = false;
        let search = &mut self.search;
        let recorder = &mut self.search_recorder;
        let mut extra = |ui: &mut egui::Ui| {
            ui.label("Search keybind:");
            if recorder.show(ui, search, 140.0) {
                *search = std::mem::take(search).normalized();
            }
            // `setClearButtonEnabled`
            if !search.is_empty() && ui.small_button("✕").clicked() {
                search.0.clear();
            }
            if ui.button("Reset to defaults").clicked() {
                reset = true;
            }
        };
        let response = self.table.show(
            ui,
            &mut rows,
            TableOptions {
                id: "hotkeys",
                columns: &COLUMNS,
                movable: true,
                show_header: true,
                search: (query, &SEARCHED),
                extra_buttons: Some(&mut extra),
            },
        );
        if reset {
            self.confirm_reset = true;
        }
        if response.changed {
            // Removed (or moved, which the sorted list undoes).
            let mut kept = Hotkeys::default();
            for row in rows.iter() {
                if let HotkeyRow::Hotkey { hotkey, .. } = row {
                    kept.append(hotkey.clone());
                }
            }
            let list = self.hotkeys.as_mut().expect("loaded");
            remove_missing(list, &kept);
            list.save(settings);
        }
        if response.add_pressed && self.dialog.is_none() {
            self.dialog = Some(EditDialog::add());
        }
        // `tableCellClicked`: headings have no hotkey.
        if let Some((row, _)) = response.double_clicked
            && let Some(HotkeyRow::Hotkey { hotkey, .. }) = rows.get(row)
            && self.dialog.is_none()
        {
            self.dialog = Some(EditDialog::edit(hotkey));
        }

        self.dialog_window(ui.ctx(), settings);
        self.reset_window(ui.ctx(), settings);
    }

    fn dialog_window(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let title = if dialog.original.is_some() {
            "Edit Hotkey"
        } else {
            "Add hotkey"
        };
        let mut open = true;
        let mut done = None;
        egui::Window::new(title)
            .id(egui::Id::unique("edit-hotkey-dialog"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(400.0)
            .show(ctx, |ui| {
                if let Some(warning) = &dialog.warning {
                    ui.label(egui::RichText::new(warning).strong());
                    ui.add_space(4.0);
                }
                form(dialog, &mut self.dialog_recorder, ui);
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                    if ui.button("OK").clicked() {
                        done = Some(true);
                    }
                });
            });
        if !open {
            done = Some(false);
        }
        match done {
            Some(true) => {
                let list = self.hotkeys.as_mut().expect("loaded");
                let dialog = self.dialog.as_mut().expect("open");
                if let Some(hotkey) = dialog.accept(list) {
                    match &dialog.original {
                        Some(o) => {
                            list.replace(&o.name.clone(), hotkey);
                        }
                        None => {
                            list.append(hotkey);
                        }
                    }
                    list.save(settings);
                    self.dialog = None;
                }
            }
            Some(false) => self.dialog = None,
            None => {}
        }
    }

    fn reset_window(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        if !self.confirm_reset {
            return;
        }
        let mut answer = None;
        egui::Window::new("Reset hotkeys")
            .id(egui::Id::unique("reset-hotkeys"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(RESET_QUESTION);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        answer = Some(false);
                    }
                    if ui.button("Yes").clicked() {
                        answer = Some(true);
                    }
                });
            });
        if let Some(yes) = answer {
            self.confirm_reset = false;
            if yes {
                self.list(settings).reset_to_defaults(settings);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egui_keys_map_to_qt_names() {
        assert_eq!(qt_key_name(egui::Key::Escape), Some("Esc"));
        assert_eq!(qt_key_name(egui::Key::Enter), Some("Return"));
        assert_eq!(qt_key_name(egui::Key::ArrowLeft), Some("Left"));
        assert_eq!(qt_key_name(egui::Key::PageDown), Some("PgDown"));
        assert_eq!(qt_key_name(egui::Key::Num0), Some("0"));
        assert_eq!(qt_key_name(egui::Key::F5), Some("F5"));
        assert_eq!(qt_key_name(egui::Key::Plus), Some("+"));
        assert_eq!(qt_key_name(egui::Key::Space), Some("Space"));
        assert_eq!(qt_key_name(egui::Key::ShiftRight), None);
        assert_eq!(qt_key_name(egui::Key::ControlLeft), None);
        assert_eq!(qt_key_name(egui::Key::CapsLock), None);
    }

    /// Issue 229: the Shift press was recorded as a key of its own.
    #[test]
    fn shift_is_part_of_the_press_after_it() {
        let shift = egui::Modifiers::SHIFT;
        let press = |key, physical_key| {
            press_of(&egui::Event::Key {
                key,
                physical_key: Some(physical_key),
                pressed: true,
                repeat: false,
                modifiers: shift,
            })
        };
        assert_eq!(press(egui::Key::ShiftRight, egui::Key::ShiftRight), None);
        let pipe = press(egui::Key::Pipe, egui::Key::Backslash).unwrap();
        assert_eq!(pipe.combo().to_string(), "Shift+|");
        assert!(pipe.shifted_sign);
        // `_` isn't an egui key, so its press comes as `-`.
        let minus = press(egui::Key::Minus, egui::Key::Minus).unwrap();
        assert_eq!(minus.combo().to_string(), "Shift+-");
        assert!(!minus.shifted_sign);
    }
}
