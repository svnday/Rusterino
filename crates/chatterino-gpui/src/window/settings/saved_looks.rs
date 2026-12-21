//! The top of the "GPUI Customization" page: save the look, colors and
//! font in use as a named theme (it then shows, with a ★, in the Theme
//! dropdown), rename or delete the picked one, and share themes as codes. Model:
//! `chatterino_session::theme_colors` (`save_as`, `delete_saved`).

use std::rc::Rc;

use chatterino_session::settings_pages::gpui as gpui_page;
use chatterino_session::theme_colors as model;
use gpui::{ClipboardItem, Context, Div, Entity, Subscription, div, prelude::*, px, rgba};

use super::SettingsWindow;
use super::widgets::{color, *};
use crate::input::{ChatInput, InputColors, InputEvent, Submit};

#[derive(Default)]
pub(super) struct SavedLooksRow {
    name: Option<Entity<ChatInput>>,
    /// The "paste a theme code" field.
    code: Option<Entity<ChatInput>>,
    /// What the last copy or import did.
    notice: Option<String>,
    _events: Vec<Subscription>,
}

impl SettingsWindow {
    fn ensure_theme_name(&mut self, cx: &mut Context<Self>) -> Entity<ChatInput> {
        if let Some(field) = &self.saved_looks.name {
            return field.clone();
        }
        let colors = InputColors {
            text: color(TEXT),
            selection: rgba(0x4fc3f766),
            cursor: color(TEXT),
        };
        let field = cx.new(|cx| ChatInput::new(colors, cx));
        self.saved_looks._events = vec![
            cx.subscribe(&field, |this, _, Submit(text), cx| {
                this.save_theme(text.clone(), cx);
            }),
            cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
                if *event == InputEvent::Edited {
                    cx.notify();
                }
            }),
        ];
        self.saved_looks.name = Some(field.clone());
        field
    }

    fn ensure_code_field(&mut self, cx: &mut Context<Self>) -> Entity<ChatInput> {
        if let Some(field) = &self.saved_looks.code {
            return field.clone();
        }
        let colors = InputColors {
            text: color(TEXT),
            selection: rgba(0x4fc3f766),
            cursor: color(TEXT),
        };
        let field = cx.new(|cx| ChatInput::new(colors, cx));
        self.saved_looks
            ._events
            .push(cx.subscribe(&field, |this, _, Submit(text), cx| {
                this.import_theme(text.clone(), cx);
            }));
        self.saved_looks
            ._events
            .push(cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
                if *event == InputEvent::Edited {
                    cx.notify();
                }
            }));
        self.saved_looks.code = Some(field.clone());
        field
    }

    /// Copies the theme in use as a share code. A theme must have a name
    /// first: an unsaved one is saved under the typed name.
    fn copy_theme_code(&mut self, cx: &mut Context<Self>) {
        let named = self
            .settings(cx)
            .is_some_and(|s| model::active_saved(s).is_some());
        if !named {
            let typed = self
                .saved_looks
                .name
                .as_ref()
                .map(|f| f.read(cx).text().trim().to_owned())
                .unwrap_or_default();
            if typed.is_empty() {
                self.saved_looks.notice =
                    Some("Give your theme a name first, then copy its share code.".to_owned());
                cx.notify();
                return;
            }
            self.save_theme(typed, cx);
        }
        let Some(code) = self.settings(cx).map(model::share_code) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(code));
        self.saved_looks.notice =
            Some("Share code copied. Anyone can paste it here to get this theme.".to_owned());
        cx.notify();
    }

    /// Adds the theme in a pasted share code and picks it.
    fn import_theme(&mut self, code: String, cx: &mut Context<Self>) {
        let mut result = Err("");
        self.update_settings(cx, |s| result = model::import_code(s, &code));
        self.saved_looks.notice = Some(match result {
            Ok(name) => {
                if let Some(field) = &self.saved_looks.code {
                    field.update(cx, |f, cx| f.set_text_and_cursor("", 0, cx));
                }
                self.refresh_look_list(cx);
                let mut notice =
                    format!("Imported \"{name}\". It's now your theme and in the Theme dropdown.");
                // The code carries the font's name, not the font itself.
                let font = self
                    .settings(cx)
                    .and_then(|s| model::saved_looks(s).remove(&name).and_then(|l| l.font));
                if let Some(font) = font.filter(|f| !f.trim().is_empty()) {
                    let installed = cx
                        .text_system()
                        .all_font_names()
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(&font));
                    if !installed {
                        notice.push_str(&format!(
                            " This theme uses the font \"{font}\", which isn't installed, \
                             so chat uses a fallback font. Everything else applied."
                        ));
                    }
                }
                notice
            }
            Err(error) => error.to_owned(),
        });
        cx.notify();
    }

    /// Saves under `name`, picks it, and lists it in the Look dropdown.
    fn save_theme(&mut self, name: String, cx: &mut Context<Self>) {
        let mut saved = false;
        self.update_settings(cx, |s| saved = model::save_as(s, &name));
        if saved {
            if let Some(field) = &self.saved_looks.name {
                field.update(cx, |f, cx| f.set_text_and_cursor("", 0, cx));
            }
            self.refresh_look_list(cx);
        }
    }

    /// Renames the picked saved theme to the typed name.
    fn rename_theme(&mut self, old: String, cx: &mut Context<Self>) {
        let Some(field) = self.saved_looks.name.clone() else {
            return;
        };
        let new = field.read(cx).text().trim().to_owned();
        let mut renamed = false;
        self.update_settings(cx, |s| renamed = model::rename_saved(s, &old, &new));
        self.saved_looks.notice = Some(if renamed {
            field.update(cx, |f, cx| f.set_text_and_cursor("", 0, cx));
            format!("Renamed \"{old}\" to \"{new}\".")
        } else {
            format!("A theme named \"{new}\" already exists.")
        });
        self.refresh_look_list(cx);
    }

    fn delete_theme(&mut self, name: String, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| model::delete_saved(s, &name));
        self.refresh_look_list(cx);
    }

    /// The Theme dropdown lists the saved themes as they are.
    fn refresh_look_list(&mut self, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings(cx) {
            self.theme_items = Rc::new(gpui_page::theme_layout_for(settings));
        }
        cx.notify();
    }

    pub(super) fn saved_looks_section(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(settings) = self.settings(cx) else {
            return div();
        };
        let active = model::active_saved(settings).map(|(name, _)| name);
        let base = model::base_look(settings);
        let base_label = gpui_page::LOOKS
            .iter()
            .find(|(value, _)| *value == base)
            .map_or(base.clone(), |(_, label)| (*label).to_owned());
        let field = self.ensure_theme_name(cx);
        let typed = field.read(cx).text().trim().to_owned();

        let status = match &active {
            Some(name) => format!(
                "Editing your saved theme \"{name}\" (based on {base_label}). Changes below are saved into it. Type a new name to rename it or save a copy."
            ),
            None => format!(
                "Theme: {base_label}. Name and save your colors, font and transparency as a theme to pick it again from the Theme dropdown or share it."
            ),
        };
        let save_label = if active.as_deref() == Some(typed.as_str()) {
            "Update theme"
        } else if active.is_some() {
            "Save as copy"
        } else {
            "Save as theme"
        };
        let can_share = active.is_some() || !typed.is_empty();
        let controls = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                field_frame("theme-name", true)
                    .w(px(220.0))
                    .child(field)
                    .when(typed.is_empty(), |f| {
                        f.child(
                            div()
                                .absolute()
                                .left(px(6.0))
                                .top(px(2.0))
                                .text_color(color(DESCRIPTION))
                                .child("Theme name"),
                        )
                    }),
            )
            .child(
                button("theme-save", save_label, !typed.is_empty()).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let Some(field) = &this.saved_looks.name else {
                            return;
                        };
                        let name = field.read(cx).text().to_owned();
                        this.save_theme(name, cx);
                    },
                )),
            )
            .when_some(
                active
                    .clone()
                    .filter(|name| !typed.is_empty() && typed != *name),
                |row, name| {
                    row.child(button("theme-rename", "Rename", true).on_click(
                        cx.listener(move |this, _, _, cx| this.rename_theme(name.clone(), cx)),
                    ))
                },
            )
            .when_some(active.clone(), |row, name| {
                row.child(
                    button("theme-delete", format!("Delete \"{name}\""), true).on_click(
                        cx.listener(move |this, _, _, cx| this.delete_theme(name.clone(), cx)),
                    ),
                )
            });

        let code_field = self.ensure_code_field(cx);
        let pasted = code_field.read(cx).text().trim().to_owned();
        let sharing = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                button("theme-copy-code", "Copy share code", can_share)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_theme_code(cx))),
            )
            .child(
                field_frame("theme-code", true)
                    .w(px(260.0))
                    .child(code_field)
                    .when(pasted.is_empty(), |f| {
                        f.child(
                            div()
                                .absolute()
                                .left(px(6.0))
                                .top(px(2.0))
                                .text_color(color(DESCRIPTION))
                                .child("Paste a theme code"),
                        )
                    }),
            )
            .child(
                button("theme-import-code", "Import", !pasted.is_empty()).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let Some(field) = &this.saved_looks.code else {
                            return;
                        };
                        let code = field.read(cx).text().to_owned();
                        this.import_theme(code, cx);
                    },
                )),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(div().text_color(color(TITLE)).child("Saved themes"))
            .child(div().text_color(color(DESCRIPTION)).child(status))
            .child(controls)
            .child(sharing)
            .when_some(self.saved_looks.notice.clone(), |col, notice| {
                col.child(div().text_color(color(DESCRIPTION)).child(notice))
            })
    }
}
