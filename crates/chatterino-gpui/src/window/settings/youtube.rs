//! The YouTube page: connecting the user's own Google project, signing in,
//! and the day's quota. What it says and does is the shared
//! [`chatterino_session::settings_pages::youtube`]; this draws it.
//!
//! Its buttons act at once, like on the Accounts page. Only the settings at
//! the bottom follow the dialog's Save and Cancel.

use std::rc::Rc;

use chatterino_session::settings_pages::tabs::Tab;
use chatterino_session::settings_pages::view::PageContext;
use chatterino_session::settings_pages::youtube::{self, Action, Effect, PageState, Part};
use chatterino_session::youtube_account::YouTubeAccount;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable, PathPromptOptions, Subscription,
    Window, div, prelude::*, px, rgba,
};

use super::SettingsWindow;
use super::site_page::{column, labeled};
use super::widgets::{color, *};
use crate::input::{ChatInput, InputColors, InputEvent, Submit};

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
        let mut column = column();
        for (n, part) in parts.into_iter().enumerate() {
            column = column.child(match part {
                Part::ClientFields => self.client_fields_part(window, cx),
                part => self.site_part("youtube", n, part, Self::run_youtube, cx),
            });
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

    fn client_fields_part(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut fields = div().flex().flex_col().gap(px(6.0));
        for (i, input) in self.client_fields(window, cx).into_iter().enumerate() {
            fields = fields.child(labeled(
                FIELDS[i],
                field_frame(("youtube-field", i), true).child(input),
            ));
        }
        fields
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
