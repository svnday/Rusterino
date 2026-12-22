//! What the pages of the sites other than Twitch look like: draws the
//! [`Part`]s of [`chatterino_session::settings_pages::parts`].

use chatterino_session::settings_pages::parts::Part;
use gpui::{Context, Div, FontWeight, div, img, prelude::*, px, relative};

use super::SettingsWindow;
use super::widgets::{color, *};
use crate::images::Lookup;

/// Lines longer than this are tiring to read.
const TEXT_WIDTH: f32 = 620.0;
const PICTURE_SIZE: f32 = 40.0;
const ERROR: u32 = 0xff6b6b;
/// The meter gets the warning color from here on.
const NEARLY_USED_UP: f32 = 0.9;

/// What the parts go in.
pub(super) fn column() -> Div {
    div()
        .w_full()
        .max_w(px(TEXT_WIDTH))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .pr(px(8.0))
        .pb(px(8.0))
}

impl SettingsWindow {
    /// Draws the page's part number `n`. `run` does what a button says.
    pub(super) fn site_part<A: Copy + 'static>(
        &self,
        site: &'static str,
        n: usize,
        part: Part<A>,
        run: fn(&mut Self, A, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        match part {
            Part::Title(text) => div()
                .pt(px(if n == 0 { 0.0 } else { 16.0 }))
                .text_size(px(20.0))
                .text_color(color(TITLE))
                .child(text),
            Part::Text(text) => div().child(rich_text((site, n), &text, DESCRIPTION)),
            Part::Note(heading, text) => note((site, n), heading, &text),
            Part::Step(number, text) => div()
                .flex()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(16.0))
                        .flex_none()
                        .text_right()
                        .text_color(color(TITLE))
                        .child(format!("{number}.")),
                )
                .child(rich_text((site, n), text, TEXT).flex_1().min_w_0()),
            Part::Value(name, value) => labeled(name, div().child(value)),
            // Only YouTube has them, and draws them itself.
            Part::ClientFields => div(),
            Part::Channel {
                title,
                handle,
                picture,
            } => div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .children(picture.map(|url| self.channel_picture(&url, cx)))
                .child(
                    div()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::BOLD)
                                .child(title),
                        )
                        .children(
                            handle.map(|handle| div().text_color(color(DESCRIPTION)).child(handle)),
                        ),
                ),
            Part::Notice { text, is_error } => div().child(rich_text(
                (site, n),
                &text,
                if is_error { ERROR } else { TEXT },
            )),
            Part::Meter(used) => div()
                .h(px(6.0))
                .rounded_full()
                .overflow_hidden()
                .bg(color(CONTROL_BG))
                .child(div().h_full().w(relative(used)).rounded_full().bg(color(
                    if used > NEARLY_USED_UP {
                        WARNING
                    } else {
                        TITLE
                    },
                ))),
            Part::Buttons(buttons) => {
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .children(buttons.into_iter().map(|b| {
                        let element = if b.primary {
                            primary_button(b.label, b.label)
                        } else {
                            button(b.label, b.label, true)
                        };
                        element
                            .when_some(b.tooltip, |e, text| e.tooltip(tip(text)))
                            .on_click(cx.listener(move |this, _, _, cx| run(this, b.action, cx)))
                    }))
            }
        }
    }

    /// The signed-in channel's picture; an empty circle until it is loaded.
    fn channel_picture(&self, url: &str, cx: &mut Context<Self>) -> Div {
        let picture = self.chat.upgrade().and_then(|chat| {
            chat.update(cx, |chat, _| match chat.images.get(url) {
                Lookup::Ready(loaded) => Some(loaded.image),
                Lookup::Loading | Lookup::Failed => None,
            })
        });
        div()
            .size(px(PICTURE_SIZE))
            .flex_none()
            .rounded_full()
            .bg(color(CONTROL_BG))
            .children(picture.map(|image| img(image).size_full().rounded_full()))
    }
}

/// A name on the left and what it is for on the right, lined up with the
/// other ones.
pub(super) fn labeled(name: &'static str, value: impl IntoElement + Styled) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .w(px(150.0))
                .flex_none()
                .text_color(color(DESCRIPTION))
                .child(name),
        )
        .child(value.flex_1().min_w_0())
}
