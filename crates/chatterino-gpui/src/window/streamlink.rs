//! The Streamlink popups (`QualityPopup`, `StreamLinkErrorPopup`) for
//! what `chatterino_session::streamlink` runs.

use chatterino_core::Message;
use chatterino_session::split_menu::split_channel_name;
use chatterino_session::streamlink::{self, Popup};
use gpui::{Context, Div, SharedString, div, prelude::*, px, rgba};

use super::ChatWindow;
use crate::message::theme_color;

impl ChatWindow {
    /// Starts what was asked for since the last tick; says so in the
    /// selected split and queues the popups Streamlink answered with.
    pub(super) fn poll_streamlink(&mut self) {
        let polled = streamlink::poll(&self.session.settings);
        if !polled.messages.is_empty() {
            let name = self.selected_split_channel();
            for text in polled.messages {
                if let Some(channel) = name
                    .as_deref()
                    .and_then(|name| self.session.state.channel_mut(name))
                {
                    channel.push(Message::system(&text));
                }
            }
        }
        self.streamlink_popups.extend(polled.popups);
    }

    /// The channel of the split typing goes to in the shown tab.
    fn selected_split_channel(&self) -> Option<String> {
        let split = self.split_by_id(self.typing_split()?)?;
        split_channel_name(split)
    }

    fn close_streamlink_popup(&mut self, cx: &mut Context<Self>) {
        if !self.streamlink_popups.is_empty() {
            self.streamlink_popups.remove(0);
        }
        cx.notify();
    }

    /// The oldest popup, over everything else.
    pub(super) fn streamlink_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let popup = self.streamlink_popups.first()?;
        let header = &self.theme.splits.header;
        let hover = theme_color(self.theme.tabs.regular.backgrounds.hover);
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px(px(10.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(theme_color(header.border))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(label)
        };
        let ok = button("streamlink-ok", "OK")
            .on_click(cx.listener(|this, _, _, cx| this.close_streamlink_popup(cx)));
        let (title, body) = match popup {
            Popup::Qualities { url, options } => {
                let mut list = div().flex().flex_col();
                for (i, quality) in options.iter().enumerate() {
                    let (url, quality) = (url.clone(), quality.clone());
                    list = list.child(
                        div()
                            .id(("streamlink-quality", i))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(3.0))
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover))
                            .child(SharedString::from(quality.clone()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                streamlink::open_with_quality(
                                    &this.session.settings,
                                    &url,
                                    &quality,
                                );
                                this.close_streamlink_popup(cx);
                            })),
                    );
                }
                (
                    "Rusterino - select stream quality",
                    div().flex().flex_col().gap(px(8.0)).child(list).child(
                        div().flex().justify_end().child(
                            button("streamlink-cancel", "Cancel").on_click(
                                cx.listener(|this, _, _, cx| this.close_streamlink_popup(cx)),
                            ),
                        ),
                    ),
                )
            }
            Popup::Error { url, output } => (
                "Rusterino - streamlink error",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(SharedString::from(format!(
                        "Streamlink encountered an error while opening {url}"
                    )))
                    .child(
                        div()
                            .id("streamlink-output")
                            .max_h(px(300.0))
                            .overflow_y_scroll()
                            .p(px(6.0))
                            .rounded(px(3.0))
                            .bg(theme_color(self.theme.splits.input.background))
                            .font_family("monospace")
                            .children(
                                output
                                    .lines()
                                    .map(|line| SharedString::from(line.to_owned()))
                                    .collect::<Vec<_>>(),
                            ),
                    )
                    .child(div().flex().justify_end().child(ok)),
            ),
            Popup::NotFound { use_custom_path } => (
                "Rusterino - streamlink not found",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(SharedString::from(streamlink::not_found_message(
                        *use_custom_path,
                    )))
                    .child(div().flex().justify_end().child(ok)),
            ),
        };
        let panel = div()
            .w(px(480.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(theme_color(header.border))
            .bg(theme_color(header.background))
            .text_size(px(12.0))
            .text_color(theme_color(header.text))
            .child(div().font_weight(gpui::FontWeight::BOLD).child(title))
            .child(body);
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
