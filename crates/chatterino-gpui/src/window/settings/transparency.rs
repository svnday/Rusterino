//! The "Transparency" section of the GPUI Customization page: a
//! see-through window for any look (Prism always is), how see-through,
//! and whether the desktop behind is blurred. Saved in the picked saved theme, if any,
//! and in share codes. Model: `theme_colors::transparency`.

use std::cell::Cell;
use std::rc::Rc;

use chatterino_session::theme_colors::{self as model, MAX_TRANSPARENCY, Transparency};
use gpui::{
    Bounds, Context, Div, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, canvas, div,
    prelude::*, px,
};

use chatterino_settings::keys;

use super::SettingsWindow;
use super::widgets::{color, *};

/// A slider bar's width.
const BAR_W: f32 = 220.0;
const BAR_H: f32 = 14.0;

/// The section's sliders.
#[derive(Clone, Copy)]
enum Slider {
    Amount,
}

impl Slider {
    fn max(self) -> i32 {
        match self {
            Slider::Amount => MAX_TRANSPARENCY,
        }
    }
}

#[derive(Default)]
pub(super) struct TransparencyRow {
    amount_bar: Rc<Cell<Bounds<Pixels>>>,
}

impl SettingsWindow {
    fn change_transparency(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Transparency)) {
        self.update_settings(cx, |s| {
            let mut t = model::transparency(s);
            f(&mut t);
            if t != model::transparency(s) {
                model::set_transparency(s, t);
            }
        });
    }

    fn slide_to(&mut self, slider: Slider, position: Point<Pixels>, cx: &mut Context<Self>) {
        let b = match slider {
            Slider::Amount => self.transparency.amount_bar.get(),
        };
        let x = ((position.x - b.origin.x).as_f32() / b.size.width.as_f32()).clamp(0.0, 1.0);
        // Steps of 5 %.
        let value = ((x * slider.max() as f32 / 5.0).round() * 5.0) as i32;
        self.change_transparency(cx, |t| match slider {
            Slider::Amount => t.amount = value,
        });
    }

    fn slider(&self, slider: Slider, value: i32, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let fraction = value as f32 / slider.max() as f32;
        let (id, bounds) = match slider {
            Slider::Amount => ("transparency-amount", self.transparency.amount_bar.clone()),
        };
        div()
            .id(id)
            .relative()
            .w(px(BAR_W))
            .h(px(BAR_H))
            .rounded(px(BAR_H / 2.0))
            .border_1()
            .border_color(color(BORDER))
            .bg(color(CONTROL_BG))
            .cursor_pointer()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .h_full()
                    .w(px(BAR_W * fraction))
                    .rounded(px(BAR_H / 2.0))
                    .bg(color(0x1e5a75)),
            )
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, (), _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(-3.0))
                    .left(px(BAR_W * fraction - 5.0))
                    .w(px(10.0))
                    .h(px(BAR_H + 4.0))
                    .rounded(px(3.0))
                    .border_2()
                    .border_color(gpui::white()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.slide_to(slider, e.position, cx)
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    this.slide_to(slider, e.position, cx);
                }
            }))
    }

    pub(super) fn transparency_section(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(settings) = self.settings(cx) else {
            return div();
        };
        let t = model::transparency(settings);
        let prism = model::base_look(settings) == "glass";
        let on = t.on || prism;
        let label = if prism {
            "See-through window (always on with Prism)"
        } else {
            "See-through window"
        };
        let check = checkbox("transparency-on", label, on, !prism).on_click(cx.listener(
            move |this, _, _, cx| {
                if !prism {
                    this.change_transparency(cx, |t| t.on = !t.on);
                }
            },
        ));

        let amount = self.slider(Slider::Amount, t.amount, cx);
        let blur = t.blur();
        let blur_check = checkbox("transparency-blur", "Blur what's behind", blur, on).on_click(
            cx.listener(move |this, _, _, cx| {
                this.change_transparency(cx, |t| {
                    t.backdrop = if blur { "clear" } else { "blur" }.to_owned();
                });
            }),
        );
        let row = |name: &'static str, bar, value: i32| {
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .when(!on, |row| row.opacity(0.5))
                .child(div().w(px(70.0)).child(name))
                .child(bar)
                .child(format!("{value}%"))
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(div().text_color(color(TITLE)).child("Transparency"))
            .child(check)
            .child(row("Amount", amount, t.amount))
            .child(blur_check)
            .child(div().text_color(color(DESCRIPTION)).child(
                "Amount: how see-through the window is. Blur: Windows blurs the desktop behind at one fixed strength (it has no setting for how much); turn it off to see the desktop clearly. Windows 11 only; it changes the main window at once. If the window stays solid, turn on \"Transparency effects\" in Windows Settings > Personalization > Colors, and turn off Energy saver (Settings > System > Power & battery).",
            ))
    }

    /// "Shape": the optional rounded message box and separated tabs
    /// (every look has Classic's by default).
    pub(super) fn shape_section(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(settings) = self.settings(cx) else {
            return div();
        };
        let rounded = settings.get(&keys::GPUI_ROUNDED_INPUT);
        let separated = settings.get(&keys::GPUI_SEPARATED_TABS);
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(div().text_color(color(TITLE)).child("Shape"))
            .child(
                checkbox("shape-rounded-input", "Rounded message box", rounded, true).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.update_settings(cx, |s| s.set(&keys::GPUI_ROUNDED_INPUT, !rounded));
                    }),
                ),
            )
            .child(
                checkbox("shape-separated-tabs", "Separated tabs", separated, true).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.update_settings(cx, |s| s.set(&keys::GPUI_SEPARATED_TABS, !separated));
                    }),
                ),
            )
    }
}
