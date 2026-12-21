//! The chat font picker the General page's ✏ opens: family, size and
//! weight (the egui app's small stand-in for `QFontDialog`).

use chatterino_session::settings_pages::general;
use chatterino_settings::keys;
use gpui::{Context, Div, Entity, Focusable, Subscription, Window, div, prelude::*, px, rgba};

use super::SettingsWindow;
use super::widgets::{color, *};
use crate::input::{ChatInput, InputColors, Submit};

/// `QFont::Weight` names, as the font dialog lists them.
const WEIGHTS: [(i32, &str); 10] = [
    (100, "Thin"),
    (200, "Extra Light"),
    (300, "Light"),
    // Segoe UI's Semilight: GPUI's unhinted text looks heavier than Qt's,
    // and this sits between Light and Normal.
    (350, "Semi Light"),
    (400, "Normal"),
    (500, "Medium"),
    (600, "Demi Bold"),
    (700, "Bold"),
    (800, "Extra Bold"),
    (900, "Black"),
];

pub(super) struct FontDialog {
    family: Entity<ChatInput>,
    size: Entity<ChatInput>,
    weight: i32,
    _events: Vec<Subscription>,
}

impl SettingsWindow {
    pub(super) fn open_font_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((family, size, weight)) = self.settings(cx).map(|s| {
            (
                s.get(&keys::CHAT_FONT_FAMILY),
                s.get(&keys::CHAT_FONT_SIZE),
                s.get(&keys::CHAT_FONT_WEIGHT),
            )
        }) else {
            return;
        };
        let colors = InputColors {
            text: color(TEXT),
            selection: rgba(0x4fc3f766),
            cursor: color(TEXT),
        };
        let field = |text: String, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = ChatInput::new(colors, cx);
                input.set_text(&text);
                input
            })
        };
        let family = field(family, cx);
        let size = field(size.to_string(), cx);
        // Enter: the input clears itself; keep the text and apply.
        let events = [&family, &size]
            .into_iter()
            .map(|input| {
                cx.subscribe(input, |this, input, Submit(text), cx| {
                    input.update(cx, |input, cx| {
                        input.set_text_and_cursor(text, usize::MAX, cx)
                    });
                    this.apply_font(cx);
                })
            })
            .collect();
        window.focus(&family.focus_handle(cx), cx);
        self.font = Some(FontDialog {
            family,
            size,
            weight,
            _events: events,
        });
        cx.notify();
    }

    fn apply_font(&mut self, cx: &mut Context<Self>) {
        let Some(font) = self.font.take() else { return };
        let family = font.family.read(cx).text().trim().to_owned();
        let size = font
            .size
            .read(cx)
            .text()
            .trim()
            .trim_end_matches("pt")
            .parse::<i32>()
            .unwrap_or(10)
            .clamp(1, 99);
        self.update_settings(cx, |s| {
            general::set_font(s, &family, size, font.weight);
            // A picked saved theme's own font would otherwise win.
            if !family.is_empty() {
                chatterino_session::theme_colors::set_font(s, family.clone());
            }
        });
    }

    /// The font dialog, over the settings.
    pub(super) fn font_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let font = self.font.as_ref()?;
        let label = |text: &'static str| div().w(px(60.0)).flex_none().child(text);
        let mut weights = div().flex().flex_wrap().gap(px(4.0));
        for (i, (weight, name)) in WEIGHTS.iter().enumerate() {
            let weight = *weight;
            let selected = font.weight == weight;
            weights = weights.child(
                button(("font-weight", i), *name, true)
                    .when(selected, |b| b.bg(color(0x1e5a75)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(font) = &mut this.font {
                            font.weight = weight;
                            cx.notify();
                        }
                    })),
            );
        }
        let panel = div()
            .w(px(380.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(color(BORDER))
            .bg(color(WINDOW_BG))
            .child(div().text_size(px(15.0)).child("Font"))
            .child(
                div().flex().items_center().child(label("Family:")).child(
                    field_frame("font-family", true)
                        .flex_1()
                        .child(font.family.clone()),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(label("Size:"))
                    .child(
                        field_frame("font-size", true)
                            .w(px(60.0))
                            .child(font.size.clone()),
                    )
                    .child(div().pl(px(4.0)).child("pt")),
            )
            .child(div().flex().child(label("Weight:")).child(weights))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.0))
                    .child(
                        button("font-ok", "Ok", true)
                            .on_click(cx.listener(|this, _, _, cx| this.apply_font(cx))),
                    )
                    .child(button("font-cancel", "Cancel", true).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.font = None;
                            cx.notify();
                        },
                    ))),
            );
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
}
