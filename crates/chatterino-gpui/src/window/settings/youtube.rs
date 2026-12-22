//! The YouTube page: connecting the user's own Google project, signing in,
//! and the day's quota. What it says and does is the shared
//! [`chatterino_session::settings_pages::youtube`]; this draws it.
//!
//! Its buttons act at once, like on the Accounts page. Only the settings at
//! the bottom follow the dialog's Save and Cancel.

use std::rc::Rc;

use chatterino_session::settings_pages::tabs::Tab;
use chatterino_session::settings_pages::view::PageContext;
use chatterino_session::settings_pages::youtube::{self, Action, Button, Effect, PageState, Part};
use chatterino_session::youtube_account::YouTubeAccount;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable, FontWeight, PathPromptOptions,
    Subscription, Window, div, img, prelude::*, px, relative, rgba,
};

use super::SettingsWindow;
use super::widgets::{color, *};
use crate::images::Lookup;
use crate::input::{ChatInput, InputColors, InputEvent, Submit};

/// Lines longer than this are tiring to read.
const TEXT_WIDTH: f32 = 620.0;
const PICTURE_SIZE: f32 = 40.0;
const ERROR: u32 = 0xff6b6b;
/// The meter gets the warning color from here on.
const NEARLY_USED_UP: f32 = 0.9;

const FIELDS: [&str; 2] = ["Client ID", "Client secret"];
const SECRET: usize = 1;

#[derive(Default)]
pub(super) struct YouTubePage {
    state: PageState,
    fields: Option<ClientFields>,
}

/// The fields of [`FIELDS`]. What is typed is only in here, so dropping this
/// forgets it.
struct ClientFields {
    inputs: [Entity<ChatInput>; 2],
    _events: Vec<Subscription>,
}

impl SettingsWindow {
    pub(super) fn youtube_page(
        &mut self,
        page_ctx: &PageContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(chat) = self.chat.upgrade() else {
            return div().into_any_element();
        };
        let (parts, has_project) = {
            let session = &chat.read(cx).session;
            let parts = youtube::parts(
                &session.youtube_account,
                &session.settings,
                &self.youtube.state,
                chrono::Utc::now(),
            );
            (parts, session.youtube_account.client_id().is_some())
        };
        if !parts.contains(&Part::ClientFields) {
            self.youtube.fields = None;
        }
        let mut column = div()
            .w_full()
            .max_w(px(TEXT_WIDTH))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .pr(px(8.0))
            .pb(px(8.0));
        for (n, part) in parts.into_iter().enumerate() {
            column = column.child(self.youtube_part(n, part, window, cx));
        }
        // The dialog's search finds this page as a whole, so it must not
        // filter these rows.
        let query = std::mem::take(&mut self.query);
        let items = Rc::new(youtube::items(has_project));
        let rows = self.rows(Tab::YouTube, &items, false, page_ctx, window, cx);
        self.query = query;
        // `rows` keeps the same space at the right as `column` does.
        column = column.child(div().pt(px(16.0)).mr(px(-8.0)).child(rows));
        div()
            .id("youtube-page")
            .size_full()
            .overflow_y_scroll()
            .child(column)
            .into_any_element()
    }

    fn youtube_part(
        &mut self,
        n: usize,
        part: Part,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        match part {
            Part::Title(text) => div()
                .pt(px(if n == 0 { 0.0 } else { 16.0 }))
                .text_size(px(20.0))
                .text_color(color(TITLE))
                .child(text),
            Part::Text(text) => div().child(rich_text(("youtube-text", n), &text, DESCRIPTION)),
            Part::Note(heading, text) => note(("youtube-text", n), heading, &text),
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
                .child(
                    rich_text(("youtube-text", n), text, TEXT)
                        .flex_1()
                        .min_w_0(),
                ),
            Part::Value(name, value) => labeled(name, div().child(value)),
            Part::ClientFields => {
                let mut fields = div().flex().flex_col().gap(px(6.0));
                for (i, input) in self.client_fields(window, cx).into_iter().enumerate() {
                    fields = fields.child(labeled(
                        FIELDS[i],
                        field_frame(("youtube-field", i), true).child(input),
                    ));
                }
                fields
            }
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
                ("youtube-text", n),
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
            Part::Buttons(buttons) => div()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .children(buttons.into_iter().map(|b| youtube_button(b, cx))),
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

    /// The fields for the client, made the first time they are shown.
    fn client_fields(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Entity<ChatInput>; 2] {
        if let Some(fields) = &self.youtube.fields {
            return fields.inputs.clone();
        }
        let colors = InputColors {
            text: color(TEXT),
            selection: rgba(0x4fc3f766),
            cursor: color(TEXT),
        };
        let inputs: [Entity<ChatInput>; 2] = std::array::from_fn(|i| {
            cx.new(|cx| {
                let mut input = ChatInput::new(colors, cx);
                input.masked = i == SECRET;
                input
            })
        });
        let mut events = Vec::new();
        for (i, input) in inputs.iter().enumerate() {
            // Enter emptied the field: put its text back first, so that it
            // is saved, and still there to correct when it can't be.
            events.push(cx.subscribe(input, |this, input, Submit(text), cx| {
                input.update(cx, |input, cx| {
                    input.set_text_and_cursor(text, usize::MAX, cx);
                });
                this.save_client(cx);
            }));
            let other = inputs[1 - i].focus_handle(cx);
            events.push(cx.subscribe_in(
                input,
                window,
                move |_, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Complete(_)) {
                        window.focus(&other, cx);
                    }
                },
            ));
        }
        self.youtube.fields = Some(ClientFields {
            inputs: inputs.clone(),
            _events: events,
        });
        inputs
    }

    /// Changes the account; the main window shows it right away.
    fn update_youtube<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut PageState, &mut YouTubeAccount) -> R,
    ) -> Option<R> {
        let chat = self.chat.upgrade()?;
        let state = &mut self.youtube.state;
        let result = chat.update(cx, |chat, cx| {
            let result = change(state, &mut chat.session.youtube_account);
            chat.tick(cx);
            result
        });
        cx.notify();
        Some(result)
    }

    /// Does what a button of the page says.
    fn run_youtube(&mut self, action: Action, cx: &mut Context<Self>) {
        let effect = self.update_youtube(cx, |state, account| state.run(account, action));
        match effect.flatten() {
            Some(Effect::ChooseFile) => self.choose_client_file(cx),
            Some(Effect::ReadFields) => self.save_client(cx),
            Some(Effect::Copy(text)) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            None => {}
        }
    }

    fn save_client(&mut self, cx: &mut Context<Self>) {
        self.save_fields(PageState::save, cx);
    }

    /// [`PageState::save_typed`].
    pub(super) fn save_typed_client(&mut self, cx: &mut Context<Self>) -> bool {
        self.save_fields(PageState::save_typed, cx)
    }

    /// Saves the fields, and forgets them when that worked.
    fn save_fields(
        &mut self,
        save: fn(&mut PageState, &mut YouTubeAccount, &str, &str) -> bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(fields) = &self.youtube.fields else {
            return true;
        };
        let [id, secret] = fields
            .inputs
            .each_ref()
            .map(|input| input.read(cx).text().to_owned());
        let saved = self
            .update_youtube(cx, |state, account| save(state, account, &id, &secret))
            .unwrap_or(true);
        if saved {
            self.youtube.fields = None;
        }
        saved
    }

    fn choose_client_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open the file from Google".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(file) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    let saved =
                        this.update_youtube(cx, |state, account| state.load_file(account, &file));
                    if saved == Some(true) {
                        this.youtube.fields = None;
                    }
                });
            }
        })
        .detach();
    }
}

/// A name on the left and what it is for on the right, lined up with the
/// other ones.
fn labeled(name: &'static str, value: impl IntoElement + Styled) -> Div {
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

fn youtube_button(b: Button, cx: &mut Context<SettingsWindow>) -> impl IntoElement + use<> {
    let id = ("youtube-button", b.action as usize);
    let element = if b.primary {
        primary_button(id, b.label)
    } else {
        button(id, b.label, true)
    };
    element
        .when_some(b.tooltip, |e, text| e.tooltip(tip(text)))
        .on_click(cx.listener(move |this, _, _, cx| this.run_youtube(b.action, cx)))
}
