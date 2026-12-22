//! The input box's extras (`SplitInput`): the placeholder, the message
//! length, the send button, and `showEmptyInputBox`.

use chatterino_core::layout::Split;
use chatterino_session::settings_pages::tabs::Preference;
use chatterino_session::{Placeholder, message_limit};
use chatterino_settings::enums::MessageOverflow;
use chatterino_settings::{Settings, keys};
use gpui::{App, Context, Div, Entity, Focusable, SharedString, div, prelude::*, px};

use super::{ChatWindow, split_channel_name};
use crate::input::ChatInput;
use crate::message::theme_color;

/// The characters a message sent from `split` can have.
fn limit(split: &Split) -> usize {
    message_limit(&split_channel_name(split).unwrap_or_default())
}

/// `messageOverflow` for the input box of `split`, which can be another
/// chat's than before.
pub(super) fn apply_input_limit(
    settings: &Settings,
    split: &Split,
    input: &Entity<ChatInput>,
    cx: &mut App,
) {
    let overflow = settings.get(&keys::MESSAGE_OVERFLOW);
    let prevent = overflow == MessageOverflow::Prevent;
    let limit = (overflow != MessageOverflow::Allow).then(|| (limit(split), gpui::rgb(0xff0000)));
    let now = input.read(cx);
    if (now.limit, now.prevent_overflow) != (limit, prevent) {
        input.update(cx, |input, _| {
            input.limit = limit;
            input.prevent_overflow = prevent;
        });
    }
}

impl ChatWindow {
    /// The text in `split`'s input box.
    fn input_text(&self, split: &Split, cx: &Context<Self>) -> String {
        self.inputs
            .get(&split.id)
            .map(|entry| entry.input.read(cx).text().to_owned())
            .unwrap_or_default()
    }

    /// `Split::refreshInputState`: with `showEmptyInputBox` off, the box
    /// hides while it's empty, but keeps the focus so typing shows it.
    pub(super) fn input_hidden(&self, split: &Split, cx: &Context<Self>) -> bool {
        !self.session.settings.get(&keys::SHOW_EMPTY_INPUT)
            && self.input_text(split, cx).is_empty()
            && self
                .inputs
                .get(&split.id)
                .is_none_or(|entry| entry.reply.is_none())
    }

    /// `Split::updateInputPlaceholder`, with Technorino's channel name:
    /// shown over the empty box.
    /// Rusterino: while we're timed out or banned, that and the time left
    /// take its place.
    pub(super) fn input_placeholder(&self, split: &Split, cx: &mut Context<Self>) -> Option<Div> {
        let name = split_channel_name(split)?;
        if name.starts_with('/') || !self.input_text(split, cx).is_empty() {
            return None;
        }
        let channel = (split.kind != "multi"
            && self.session.settings.get(&keys::SHOW_TIMEOUT_IN_INPUT))
        .then(|| self.session.state.channel(&name))
        .flatten();
        let blocked = channel.and_then(|c| c.chat_block_text(std::time::Instant::now()));
        if blocked.is_some() {
            // Count the timeout down.
            if matches!(
                channel.and_then(|c| c.chat_block),
                Some(chatterino_core::ChatBlock::TimedOut { .. })
            ) {
                self.redraw_in_a_second(cx);
            }
        } else if !self
            .session
            .settings
            .get(&keys::SHOW_TEXT_INPUT_PLACEHOLDER)
        {
            return None;
        }
        let placeholder = match blocked {
            Some(text) => Placeholder { text, link: None },
            None => self.session.input_placeholder(&name, split),
        };
        let (before, link, after) = placeholder.parts();
        let page = placeholder.link.map_or(Preference::None, |(_, page)| page);
        let text = |text: &str| SharedString::from(text.to_owned());
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_color(theme_color(
                    self.theme.messages.text_colors.chat_placeholder,
                ))
                .flex()
                .child(text(before))
                .children((!link.is_empty()).then(|| {
                    div()
                        .id(("placeholder-link", split.id))
                        .text_color(theme_color(self.theme.messages.text_colors.link))
                        .cursor_pointer()
                        .hover(|style| style.underline())
                        // Clicks go to the box otherwise.
                        .occlude()
                        .child(text(link))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_settings(page, cx);
                        }))
                }))
                .child(text(after)),
        )
    }

    /// `ui_.textEditLength` (`showMessageLength`), red past the limit,
    /// and `ui_.sendButton` (`showSendButton`).
    pub(super) fn input_extras(&self, split: &Split, cx: &mut Context<Self>) -> Vec<Div> {
        let mut out = Vec::new();
        let settings = &self.session.settings;
        let length = self.input_text(split, cx).trim().chars().count();
        if settings.get(&keys::SHOW_MESSAGE_LENGTH) && length > 0 {
            let color = if length > limit(split) {
                gpui::rgb(0xff0000)
            } else {
                theme_color(self.theme.messages.text_colors.system)
            };
            out.push(
                div()
                    .flex_none()
                    .pl(px(6.0))
                    .text_size(px(11.0))
                    .text_color(color)
                    .child(SharedString::from(length.to_string())),
            );
        }
        if let Some(wait) = split_channel_name(split).and_then(|name| self.send_wait(&name, cx)) {
            out.push(wait);
        }
        if settings.get(&keys::SHOW_SEND_BUTTON) {
            let id = split.id;
            let splits = &self.theme.splits;
            out.push(
                div().flex_none().pl(px(6.0)).child(
                    div()
                        .id(("send-button", id))
                        .px(px(6.0))
                        .rounded(px(3.0))
                        .border_1()
                        .border_color(theme_color(splits.header.border))
                        .text_size(px(11.0))
                        .text_color(theme_color(splits.input.text))
                        .cursor_pointer()
                        .child("SEND")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(entry) = this.inputs.get(&id) {
                                let handle = entry.input.read(cx).focus_handle(cx);
                                window.focus(&handle, cx);
                            }
                            window.dispatch_action(Box::new(crate::input::Send), cx);
                        })),
                ),
            );
        }
        out
    }
}
