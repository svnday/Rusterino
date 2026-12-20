//! The top of the "GPUI Customization" page: save the look, colors and
//! font in use as a named theme (it then shows, with a ★, in Settings >
//! GPUI > Look), and delete the picked one. Model:
//! `chatterino_session::theme_colors` (`save_as`, `delete_saved`).

use std::rc::Rc;

use chatterino_session::settings_pages::gpui as gpui_page;
use chatterino_session::theme_colors as model;
use gpui::{Context, Div, Entity, Subscription, div, prelude::*, px, rgba};

use super::SettingsWindow;
use super::widgets::{color, *};
use crate::input::{ChatInput, InputColors, InputEvent, Submit};

#[derive(Default)]
pub(super) struct SavedLooksRow {
    name: Option<Entity<ChatInput>>,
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

    fn delete_theme(&mut self, name: String, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| model::delete_saved(s, &name));
        self.refresh_look_list(cx);
    }

    /// The GPUI page's Look dropdown lists the saved themes as they are.
    fn refresh_look_list(&mut self, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings(cx) {
            self.gpui_items = Rc::new(gpui_page::layout_for(settings));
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
                "Editing your saved theme \"{name}\" (based on {base_label}). Changes below are saved into it."
            ),
            None => format!(
                "Look: {base_label}. Save your colors and font as a theme to pick it again from Settings > GPUI > Look."
            ),
        };
        let save_label = if active.as_deref() == Some(typed.as_str()) {
            "Update theme"
        } else {
            "Save as theme"
        };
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
            .when_some(active.clone(), |row, name| {
                row.child(
                    button("theme-delete", format!("Delete \"{name}\""), true).on_click(
                        cx.listener(move |this, _, _, cx| this.delete_theme(name.clone(), cx)),
                    ),
                )
            });

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(div().text_color(color(TITLE)).child("Saved themes"))
            .child(div().text_color(color(DESCRIPTION)).child(status))
            .child(controls)
    }
}
