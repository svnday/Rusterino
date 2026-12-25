//! The Hotkeys page: the hotkey table, its Add / Edit dialog and the
//! key recording.
//!
//! Ported from `widgets/settingspages/KeyboardSettingsPage.cpp` and
//! `widgets/dialogs/EditHotkeyDialog.cpp`, like the egui page; the rows,
//! the dialog's state and its checks are shared through
//! `chatterino_session::settings_pages::hotkeys`.
//!
//! Recording a key combination (`QKeySequenceEdit`) takes every key press
//! of the application with `cx.intercept_keystrokes`, which runs before
//! GPUI's key bindings and listeners. Simplified against the Qt page:
//! no Move up / Move down (the list is sorted), and the dialog's
//! arguments are one line, separated by a literal `\n`.

use std::rc::Rc;
use std::time::Duration;

use chatterino_session::settings_pages::hotkeys::{
    COLUMNS, EditDialog, RESET_QUESTION, SEARCHED, deprecated_warning, record_press,
    remove_missing, rows,
};
use chatterino_session::settings_pages::table::{ColumnKind, Row, visible_rows};
use chatterino_settings::hotkeys::{self, Category, Hotkey, Hotkeys, KeyCombo, KeySequence};
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, SharedString, Subscription, Window, div,
    prelude::*, px, rgba,
};

use super::super::hotkeys::PressedKey;
use super::SettingsWindow;
use super::widgets::{color, *};
use crate::input::{Cancelled, ChatInput, InputColors, Submit};

/// What is being recorded into.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// The edit dialog's keybinding.
    Dialog,
    /// The "Search keybind" box.
    Search,
}

struct Recording {
    target: Target,
    /// A key was pressed since recording started (the first one replaces
    /// the old sequence).
    started: bool,
}

/// `EditHotkeyDialog`: the shared state, and the text fields.
pub(super) struct Dialog {
    form: EditDialog,
    name: Entity<ChatInput>,
    arguments: Entity<ChatInput>,
    _events: Vec<Subscription>,
}

/// The page's state that outlives a frame.
#[derive(Default)]
pub(super) struct HotkeysState {
    /// The `HotkeyController`, loaded when the window first draws.
    list: Option<Hotkeys>,
    /// The selected hotkey's name.
    selected: Option<String>,
    search: KeySequence,
    recording: Option<Recording>,
    /// Counts key presses, so only the last one ends the recording.
    presses: u64,
    intercept: Option<Subscription>,
    dialog: Option<Dialog>,
    confirm_reset: bool,
}

/// `arguments` as shown in the one-line field.
fn arguments_line(arguments: &str) -> String {
    arguments.replace('\n', "\\n")
}

/// The one-line field's text as the dialog's arguments.
fn arguments_text(line: &str) -> String {
    line.replace("\\n", "\n")
}

fn form_row(label: &str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(div().flex_none().w(px(110.0)).child(label.to_owned()))
        .child(control)
}

impl SettingsWindow {
    /// Loads the hotkey list once (`HotkeyController()`), adding new
    /// defaults to the settings.
    pub(super) fn ensure_hotkeys(&mut self, cx: &mut Context<Self>) {
        if self.hotkeys.list.is_some() {
            return;
        }
        let Some(chat) = self.chat.upgrade() else {
            return;
        };
        self.hotkeys.list =
            Some(chat.update(cx, |chat, _| Hotkeys::load(&mut chat.session.settings)));
    }

    /// `filterElements`: hotkey names, plus the category headings.
    pub(super) fn hotkeys_match(&self, query: &str) -> bool {
        use chatterino_session::settings_pages::table::filter_search_results;
        match &self.hotkeys.list {
            Some(list) => {
                filter_search_results(&rows(list, &KeySequence::default()), query, &SEARCHED)
            }
            None => true,
        }
    }

    /// Changes the list and stores it in the settings.
    fn edit_hotkeys(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Hotkeys)) {
        let Some(mut list) = self.hotkeys.list.take() else {
            return;
        };
        change(&mut list);
        self.update_settings(cx, |s| list.save(s));
        self.hotkeys.list = Some(list);
        cx.notify();
    }

    fn hotkey_input(
        &self,
        text: &str,
        events: &mut Vec<Subscription>,
        cx: &mut Context<Self>,
    ) -> Entity<ChatInput> {
        let colors = InputColors {
            text: color(TEXT),
            selection: rgba(0x4fc3f766),
            cursor: color(TEXT),
        };
        let input = cx.new(|cx| {
            let mut input = ChatInput::new(colors, cx);
            input.set_text(text);
            input
        });
        // Enter keeps the text (the input clears itself).
        events.push(cx.subscribe(&input, |_, input, Submit(text), cx| {
            input.update(cx, |input, cx| {
                input.set_text_and_cursor(text, usize::MAX, cx)
            });
        }));
        // The input takes Escape: close the open list, else the dialog.
        events.push(cx.subscribe(&input, |this, _, _: &Cancelled, cx| {
            if !this.close_choice(cx) {
                this.close_hotkeys_dialog(cx);
            }
        }));
        input
    }

    fn open_hotkey_dialog(
        &mut self,
        form: EditDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hotkeys.dialog.is_some() {
            return;
        }
        let mut events = Vec::new();
        let name = self.hotkey_input(&form.name, &mut events, cx);
        let arguments = self.hotkey_input(&arguments_line(&form.arguments), &mut events, cx);
        window.focus(&name.focus_handle(cx), cx);
        self.hotkeys.dialog = Some(Dialog {
            form,
            name,
            arguments,
            _events: events,
        });
        cx.notify();
    }

    fn dialog_form(&mut self) -> Option<&mut EditDialog> {
        self.hotkeys.dialog.as_mut().map(|d| &mut d.form)
    }

    /// Escape or Cancel: closes the reset question or the dialog; whether
    /// one was open.
    pub(super) fn close_hotkeys_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        if self.hotkeys.confirm_reset {
            self.hotkeys.confirm_reset = false;
        } else if self.hotkeys.dialog.is_some() {
            self.stop_recording(cx);
            self.hotkeys.dialog = None;
        } else {
            return false;
        }
        cx.notify();
        true
    }

    /// OK: stores the hotkey, or shows the warning that stops it.
    fn finish_hotkey_dialog(&mut self, cx: &mut Context<Self>) {
        let (Some(mut dialog), Some(mut list)) =
            (self.hotkeys.dialog.take(), self.hotkeys.list.take())
        else {
            return;
        };
        dialog.form.name = dialog.name.read(cx).text().to_owned();
        dialog.form.arguments = arguments_text(dialog.arguments.read(cx).text());
        match dialog.form.accept(&list) {
            Some(hotkey) => {
                self.stop_recording(cx);
                self.hotkeys.selected = Some(hotkey.name.clone());
                match &dialog.form.original {
                    Some(o) => {
                        list.replace(&o.name.clone(), hotkey);
                    }
                    None => {
                        list.append(hotkey);
                    }
                }
                self.update_settings(cx, |s| list.save(s));
            }
            None => self.hotkeys.dialog = Some(dialog),
        }
        self.hotkeys.list = Some(list);
        cx.notify();
    }

    // Recording.

    fn recorded(&self, target: Target) -> &KeySequence {
        match (target, &self.hotkeys.dialog) {
            (Target::Dialog, Some(d)) => &d.form.key_sequence,
            _ => &self.hotkeys.search,
        }
    }

    fn start_recording(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_recording(cx);
        let this = cx.weak_entity();
        let id = window.window_handle().window_id();
        self.hotkeys.intercept = Some(cx.intercept_keystrokes(move |event, window, cx| {
            // Only this window's keys, none of which is a hotkey now.
            if window.window_handle().window_id() != id {
                return;
            }
            cx.stop_propagation();
            let Some(key) = PressedKey::of(&event.keystroke, window.modifiers().shift) else {
                return;
            };
            let combo = key.press().combo();
            this.update(cx, |this, cx| this.record_key(combo, cx)).ok();
        }));
        self.hotkeys.recording = Some(Recording {
            target,
            started: false,
        });
        cx.notify();
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        self.hotkeys.intercept = None;
        if self.hotkeys.recording.take().is_some() {
            cx.notify();
        }
    }

    /// A key press while recording; recording ends a second after the
    /// last one, or at the fourth.
    fn record_key(&mut self, combo: KeyCombo, cx: &mut Context<Self>) {
        let Some(Recording { target, started }) =
            self.hotkeys.recording.as_ref().map(|r| Recording {
                target: r.target,
                started: r.started,
            })
        else {
            return;
        };
        let mut sequence = self.recorded(target).clone();
        let mut started = started;
        record_press(&mut sequence, &mut started, combo);
        let sequence = sequence.normalized();
        let full = sequence.0.len() >= 4;
        match (target, self.hotkeys.dialog.as_mut()) {
            (Target::Dialog, Some(d)) => d.form.key_sequence = sequence,
            _ => self.hotkeys.search = sequence,
        }
        if let Some(r) = self.hotkeys.recording.as_mut() {
            r.started = started;
        }
        self.hotkeys.presses += 1;
        let press = self.hotkeys.presses;
        if full {
            self.stop_recording(cx);
        } else {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.hotkeys.presses == press {
                        this.stop_recording(cx);
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// `QKeySequenceEdit`: click, then press the keys.
    fn key_recorder(
        &self,
        id: &'static str,
        target: Target,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let recording = self
            .hotkeys
            .recording
            .as_ref()
            .filter(|r| r.target == target);
        let sequence = self.recorded(target);
        let text = match recording {
            Some(r) if !r.started => "Press shortcut".to_owned(),
            _ => sequence.to_string(),
        };
        let active = recording.is_some();
        let mut b = button(id, text, true).w(px(width)).overflow_hidden();
        if active {
            b = b.border_color(color(NAV_ACTIVE));
        }
        b.on_click(cx.listener(move |this, _, window, cx| {
            if this
                .hotkeys
                .recording
                .as_ref()
                .is_some_and(|r| r.target == target)
            {
                this.stop_recording(cx);
            } else {
                this.start_recording(target, window, cx);
            }
        }))
        .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
            if this
                .hotkeys
                .recording
                .as_ref()
                .is_some_and(|r| r.target == target)
            {
                this.stop_recording(cx);
            }
        }))
    }

    // The page.

    pub(super) fn hotkeys_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_hotkeys(cx);
        let Some(list) = &self.hotkeys.list else {
            return div().into_any_element();
        };
        if self
            .hotkeys
            .selected
            .as_ref()
            .is_some_and(|n| list.by_name(n).is_none())
        {
            self.hotkeys.selected = None;
        }
        let selected = self.hotkeys.selected.clone();
        let table_rows = rows(list, &self.hotkeys.search);
        let warning = deprecated_warning(list);
        let search_empty = self.hotkeys.search.is_empty();
        let query = self.query.clone();

        let buttons =
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .child(button("hk-add", "Add", true).on_click(cx.listener(
                    |this, _, window, cx| this.open_hotkey_dialog(EditDialog::add(), window, cx),
                )))
                .child(
                    button("hk-edit", "Edit...", selected.is_some()).on_click(cx.listener(
                        |this, _, window, cx| {
                            let hotkey = this.selected_hotkey();
                            if let Some(h) = hotkey {
                                this.open_hotkey_dialog(EditDialog::edit(&h), window, cx);
                            }
                        },
                    )),
                )
                .child(
                    button("hk-remove", "Remove", selected.is_some()).on_click(cx.listener(
                        |this, _, _, cx| {
                            let Some(name) = this.hotkeys.selected.take() else {
                                return;
                            };
                            this.edit_hotkeys(cx, |list| {
                                let mut kept = Hotkeys::default();
                                for h in list.all().iter().filter(|h| h.name != name) {
                                    kept.append(h.clone());
                                }
                                remove_missing(list, &kept);
                            });
                        },
                    )),
                )
                .child(div().flex_none().child("Search keybind:"))
                .child(self.key_recorder("hk-search", Target::Search, 140.0, cx))
                .when(!search_empty, |d| {
                    d.child(button("hk-search-clear", "✕", true).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.stop_recording(cx);
                            this.hotkeys.search = KeySequence::default();
                            cx.notify();
                        },
                    )))
                })
                .child(
                    button("hk-reset", "Reset to defaults", true).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.hotkeys.confirm_reset = true;
                            cx.notify();
                        },
                    )),
                );

        let first_width = COLUMNS[0].min_width;
        let mut body = div()
            .id("hk-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for i in visible_rows(&table_rows, &query, &SEARCHED) {
            let row = &table_rows[i];
            let heading = row.is_heading();
            let name = row.text(0);
            let is_selected = !heading && selected.as_deref() == Some(name.as_str());
            let mut line = div()
                .id(("hk-row", i))
                .flex()
                .flex_none()
                .h(px(if heading { 36.0 } else { 26.0 }))
                .when(i % 2 == 1, |r| r.bg(color(0x262626)))
                .when(is_selected, |r| r.bg(color(0x1e5a75)));
            if !heading {
                let click_name = name.clone();
                line = line.on_click(cx.listener(
                    move |this, event: &gpui::ClickEvent, window, cx| {
                        this.hotkeys.selected = Some(click_name.clone());
                        if event.click_count() >= 2
                            && let Some(h) = this.selected_hotkey()
                        {
                            this.open_hotkey_dialog(EditDialog::edit(&h), window, cx);
                        }
                        cx.notify();
                    },
                ));
            }
            for (c, column) in COLUMNS.iter().enumerate() {
                debug_assert!(column.kind == ColumnKind::ReadOnly);
                let cell = div()
                    .h_full()
                    .flex()
                    .items_center()
                    .px(px(4.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(heading, |l| l.text_size(px(20.0)))
                    .when(row.strikethrough(), |l| l.line_through())
                    .child(row.text(c));
                line = line.child(if column.stretch {
                    cell.flex_1().min_w(px(column.min_width))
                } else {
                    cell.flex_none().w(px(first_width))
                });
            }
            body = body.child(line);
        }
        let header = div()
            .flex()
            .flex_none()
            .h(px(34.0))
            .border_b_1()
            .border_color(color(BORDER))
            .text_size(px(12.0))
            .children(COLUMNS.iter().map(|column| {
                let cell = div()
                    .h_full()
                    .flex()
                    .items_center()
                    .px(px(4.0))
                    .child(column.title);
                if column.stretch {
                    cell.flex_1().min_w(px(column.min_width))
                } else {
                    cell.flex_none().w(px(column.min_width))
                }
            }));

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(buttons)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(color(BORDER))
                    .bg(color(PAGE_BG))
                    .child(header)
                    .child(body),
            )
            .when_some(warning, |d, (text, note)| {
                d.child(
                    div()
                        .flex_none()
                        .py(px(4.0))
                        .text_color(color(0xffff00))
                        .child(text)
                        .child(note),
                )
            })
            .into_any_element()
    }

    fn selected_hotkey(&self) -> Option<Hotkey> {
        let name = self.hotkeys.selected.as_ref()?;
        self.hotkeys.list.as_ref()?.by_name(name).cloned()
    }

    // The dialogs.

    /// The Add / Edit dialog or the reset question, over the settings.
    pub(super) fn hotkeys_overlay(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let panel = if self.hotkeys.confirm_reset {
            self.reset_panel(cx)
        } else {
            self.hotkey_dialog_panel(cx)?
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0000_0080))
                .occlude()
                .child(panel),
        )
    }

    fn reset_panel(&mut self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        div()
            .id("hk-reset-dialog")
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(color(BORDER))
            .bg(color(WINDOW_BG))
            .child(
                div()
                    .text_size(px(15.0))
                    .text_color(color(TITLE))
                    .child("Reset hotkeys"),
            )
            .child(RESET_QUESTION)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.0))
                    .child(button("hk-reset-yes", "Yes", true).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.hotkeys.confirm_reset = false;
                            if let Some(mut list) = this.hotkeys.list.take() {
                                this.update_settings(cx, |s| list.reset_to_defaults(s));
                                this.hotkeys.list = Some(list);
                            }
                            cx.notify();
                        },
                    )))
                    .child(button("hk-reset-no", "Cancel", true).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.close_hotkeys_dialog(cx);
                        },
                    ))),
            )
    }

    fn hotkey_dialog_panel(&mut self, cx: &mut Context<Self>) -> Option<gpui::Stateful<Div>> {
        let dialog = self.hotkeys.dialog.as_ref()?;
        let (name_in, args_in) = (dialog.name.clone(), dialog.arguments.clone());
        let form = &dialog.form;
        let title = if form.original.is_some() {
            "Edit Hotkey"
        } else {
            "Add hotkey"
        };
        let category = form.category;
        let action = form.action.clone();
        let easy = form.easy;
        let warning = form.warning.clone();
        let def = hotkeys::find_action(category, &action);
        let name_empty = name_in.read(cx).text().is_empty();
        let args_empty = args_in.read(cx).text().is_empty();

        let hinted =
            |id: &'static str, input: Entity<ChatInput>, empty: bool, hint: &'static str| {
                field_frame(id, true)
                    .w(px(300.0))
                    .child(input)
                    .when(empty, |f| {
                        f.child(
                            div()
                                .absolute()
                                .left(px(6.0))
                                .top(px(2.0))
                                .text_color(color(DESCRIPTION))
                                .child(hint),
                        )
                    })
            };

        let mut panel = div()
            .id("hk-dialog")
            .w(px(480.0))
            .max_h(px(560.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(color(BORDER))
            .bg(color(WINDOW_BG))
            .child(
                div()
                    .text_size(px(15.0))
                    .text_color(color(TITLE))
                    .child(title),
            );
        if let Some(warning) = warning {
            panel = panel.child(div().font_weight(gpui::FontWeight::BOLD).child(warning));
        }

        // Name.
        panel = panel.child(form_row(
            "Name:",
            hinted(
                "hk-d-name",
                name_in,
                name_empty,
                "A description of what the hotkey does.",
            ),
        ));

        // Category.
        let categories: Vec<SharedString> = Category::ALL
            .iter()
            .map(|c| SharedString::from(c.display_name()))
            .collect();
        let category_choice = self.choice(
            "hk-category",
            category.display_name(),
            categories,
            Category::ALL.iter().position(|c| *c == category),
            true,
            Rc::new(|this, i, _, _| {
                if let Some(form) = this.dialog_form() {
                    form.set_category(Category::ALL[i]);
                }
            }),
            cx,
        );
        panel = panel.child(form_row("Category:", category_choice));

        // Action.
        let actions = hotkeys::actions(category);
        let action_choice = self.choice(
            "hk-action",
            def.map_or("", |d| d.display_name),
            actions
                .iter()
                .map(|(_, d)| SharedString::from(d.display_name))
                .collect(),
            actions.iter().position(|(id, _)| *id == action),
            true,
            Rc::new(move |this, i, _, _| {
                let Some(id) = hotkeys::actions(category).get(i).map(|(id, _)| *id) else {
                    return;
                };
                if let Some(form) = this.dialog_form() {
                    form.set_action(id.to_owned());
                }
            }),
            cx,
        );
        panel = panel.child(form_row("Action:", action_choice));

        // Keybinding.
        panel = panel.child(form_row(
            "Keybinding:",
            self.key_recorder("hk-d-keys", Target::Dialog, 300.0, cx),
        ));

        // Arguments: the picker, or the text.
        match (def, easy) {
            (Some(def), Some(index)) => {
                let choice = self.choice(
                    "hk-easy",
                    def.possible_arguments.get(index).map_or("", |a| a.0),
                    def.possible_arguments
                        .iter()
                        .map(|(text, _)| SharedString::from(*text))
                        .collect(),
                    Some(index),
                    true,
                    Rc::new(|this, i, _, _| {
                        if let Some(form) = this.dialog_form() {
                            form.easy = Some(i);
                        }
                    }),
                    cx,
                );
                let mut label = div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(def.arguments_prompt);
                if !def.arguments_prompt_hover.is_empty() {
                    label = label.child(hint("hk-easy-hint", def.arguments_prompt_hover));
                }
                panel = panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(div().flex_none().w(px(110.0)).child(label))
                        .child(choice),
                );
            }
            (Some(def), None) if def.max_count_arguments == 0 => {}
            (def, _) => {
                let hint_text: &'static str = match def {
                    Some(d) if d.max_count_arguments != d.min_count_arguments => {
                        "Arguments wrapped in <> are required; those in [] are optional. Separate arguments with \\n."
                    }
                    Some(_) => "Arguments wrapped in <> are required. Separate arguments with \\n.",
                    None => "Arguments for the action, separated with \\n",
                };
                let mut column = div().flex().flex_col().gap(px(2.0));
                if let Some(d) = def
                    && !d.argument_description.is_empty()
                {
                    column = column.child(
                        div()
                            .w(px(300.0))
                            .text_color(color(DESCRIPTION))
                            .child(d.argument_description),
                    );
                }
                column = column.child(hinted("hk-d-args", args_in, args_empty, hint_text));
                panel = panel.child(form_row("Arguments:", column));
            }
        }

        Some(
            panel.child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.0))
                    .child(
                        button("hk-d-ok", "OK", true)
                            .on_click(cx.listener(|this, _, _, cx| this.finish_hotkey_dialog(cx))),
                    )
                    .child(button("hk-d-cancel", "Cancel", true).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.close_hotkeys_dialog(cx);
                        },
                    ))),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_line_round_trips() {
        assert_eq!(arguments_line("a\nb"), "a\\nb");
        assert_eq!(arguments_text("a\\nb"), "a\nb");
    }
}
