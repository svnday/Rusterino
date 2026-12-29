//! Pasted and dropped files going to the user's image host
//! (`SplitInput::handleImagePaste`, `Split::dropEvent`), with the
//! "Image upload" question. The uploader is `chatterino_session::uploads`.

use chatterino_core::Message;
use chatterino_core::layout::SplitId;
use chatterino_session::Repaint;
use chatterino_session::split_menu::split_channel_name;
use chatterino_session::uploads::{self, Clipboard, ImageUploader, UploadEvent, UploadFile};
use chatterino_settings::keys;
use gpui::{Context, Div, ExternalPaths, Focusable, MouseButton, Window, div, prelude::*, px};
use tokio::runtime::Handle;

use super::ChatWindow;
use crate::message::theme_color;

/// Files waiting for the upload question.
struct Pending {
    split: SplitId,
    channel: String,
    files: Vec<UploadFile>,
}

/// The uploader and the question it may be waiting on.
pub(super) struct Uploads {
    uploader: ImageUploader,
    prompt: Option<Pending>,
}

impl Uploads {
    pub(super) fn new(runtime: Handle, http: reqwest::Client, repaint: Repaint) -> Self {
        Self {
            uploader: ImageUploader::new(runtime, http, repaint),
            prompt: None,
        }
    }

    /// The question is open: it takes Enter and Escape.
    pub(super) fn asking(&self) -> bool {
        self.prompt.is_some()
    }
}

impl ChatWindow {
    fn uploads_on(&self) -> bool {
        self.session.settings.get(&keys::IMAGE_UPLOADER_ENABLED) && !self.uploads.asking()
    }

    /// `ResizingTextEdit::insertFromMimeData`: with the uploader on, a
    /// paste of image files or an image into a split's input uploads it
    /// instead of pasting text. Runs before the input sees the paste.
    pub(super) fn paste_upload(
        &mut self,
        _: &crate::input::Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.uploads_on() {
            return;
        }
        let Some(split) = self
            .inputs
            .iter()
            .find(|(_, entry)| entry.input.focus_handle(cx).is_focused(window))
            .map(|(id, _)| *id)
        else {
            return;
        };
        if let Clipboard::Files(files) = uploads::read_clipboard() {
            cx.stop_propagation();
            self.start_upload(split, files, cx);
        }
    }

    /// `Split::dropEvent`: files dropped on a split.
    pub(super) fn files_dropped(
        &mut self,
        split: SplitId,
        paths: &ExternalPaths,
        cx: &mut Context<Self>,
    ) {
        let paths: Vec<_> = paths
            .paths()
            .iter()
            .filter(|p| !p.as_os_str().is_empty())
            .cloned()
            .collect();
        if !self.uploads_on() || paths.is_empty() {
            return;
        }
        self.start_upload(split, uploads::files_from_paths(&paths), cx);
    }

    /// Reports a bad file, asks first with `askOnImageUpload`, then
    /// uploads.
    fn start_upload(
        &mut self,
        split: SplitId,
        files: Result<Vec<UploadFile>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(channel) = self.split_by_id(split).and_then(split_channel_name) else {
            return;
        };
        let files = match files {
            Ok(files) => files,
            Err(err) => {
                self.upload_notice(
                    &channel,
                    &format!("An error occurred trying to process your image: {err}"),
                    false,
                );
                cx.notify();
                return;
            }
        };
        let pending = Pending {
            split,
            channel,
            files,
        };
        if self.session.settings.get(&keys::ASK_ON_IMAGE_UPLOAD) {
            self.uploads.prompt = Some(pending);
        } else {
            self.run_upload(pending);
        }
        cx.notify();
    }

    fn run_upload(&mut self, pending: Pending) {
        let settings = uploads::uploader_settings(&self.session.settings);
        self.uploads
            .uploader
            .upload(pending.files, pending.split, pending.channel, settings);
    }

    /// The question's answer: `None` cancels, `Some(true)` also stops
    /// asking.
    pub(super) fn upload_answer(&mut self, answer: Option<bool>, cx: &mut Context<Self>) {
        let Some(pending) = self.uploads.prompt.take() else {
            return;
        };
        self.focus_split = Some(pending.split);
        self.focus_input = true;
        if let Some(dont_ask) = answer {
            if dont_ask {
                self.session
                    .settings
                    .set_for_good(&keys::ASK_ON_IMAGE_UPLOAD, false);
            }
            self.run_upload(pending);
        }
        cx.notify();
    }

    fn upload_notice(&mut self, channel: &str, text: &str, quiet: bool) {
        if let Some(channel) = self.session.state.channel_mut(channel) {
            let mut message = Message::system(text);
            message.no_notification = quiet;
            channel.push(message);
        }
    }

    /// Upload results: system messages, and each link typed into the
    /// input of the split it came from. Called every tick.
    pub(super) fn poll_uploads(&mut self, cx: &mut Context<Self>) {
        for event in self.uploads.uploader.poll() {
            match event {
                UploadEvent::System { channel, text } => self.upload_notice(&channel, &text, false),
                UploadEvent::Uploaded {
                    split,
                    channel,
                    link,
                    text,
                } => {
                    // `textEdit->insertPlainText(link + " ")`.
                    if let Some(entry) = self.inputs.get(&split) {
                        entry.input.update(cx, |input, cx| {
                            let at = input.cursor_chars();
                            let mut text: Vec<char> = input.text().chars().collect();
                            let at = at.min(text.len());
                            let inserted: Vec<char> = format!("{link} ").chars().collect();
                            let cursor = at + inserted.len();
                            text.splice(at..at, inserted);
                            let text: String = text.into_iter().collect();
                            input.set_text_and_cursor(&text, cursor, cx);
                        });
                    }
                    self.upload_notice(&channel, &text, true);
                }
            }
        }
    }

    /// "Image upload": Cancel, Yes, or Yes and don't ask again.
    pub(super) fn upload_prompt_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.uploads.prompt.as_ref()?;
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
        let dialog = div()
            .w(px(380.0))
            .p(px(14.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(theme_color(header.border))
            .bg(theme_color(header.background))
            .text_color(theme_color(header.text))
            .text_size(px(13.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().text_size(px(15.0)).child("Image upload"))
            .child(uploads::CONFIRM_TEXT)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.0))
                    .child(
                        button("upload-cancel", "Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.upload_answer(None, cx))),
                    )
                    .child(button("upload-yes", "Yes").on_click(
                        cx.listener(|this, _, _, cx| this.upload_answer(Some(false), cx)),
                    ))
                    .child(
                        button("upload-yes-always", "Yes, don't ask again").on_click(
                            cx.listener(|this, _, _, cx| this.upload_answer(Some(true), cx)),
                        ),
                    ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgba(0x0000_0080))
                .occlude()
                .child(dialog),
        )
    }
}
