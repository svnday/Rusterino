//! The text box under a split's chat.
//!
//! Ported from `widgets/splits/SplitInput.cpp`, the completion parts of
//! `widgets/helper/ResizingTextEdit.cpp`,
//! `widgets/splits/InputCompletionPopup.cpp`. All but Tab are the "Split
//! input box" hotkeys of the settings, by default:
//!
//! | Keys                              | Action                        |
//! | --------------------------------- | ----------------------------- |
//! | Enter, Shift+Enter                | send message                  |
//! | Ctrl+Enter, Ctrl+Shift+Enter      | send message and keep text    |
//! | Up / Down                         | previous / next sent message  |
//! | Tab / Shift+Tab                   | complete emote, user, command |
//! | Ctrl+E                            | open the emote picker         |
//! | Escape                            | cancel the reply              |
//! | Ctrl+Up / Ctrl+Down               | reply to an older / newer one |
//!
//! Replying (`setReply`) puts `@name ` in front of the text and shows
//! "Replying to @name" above the box; deleting the `@name` ends the reply.
//! In a reply thread popup the box replies without the prefix.
//!
//! While the `:emote` / `@user` popup is open, Up/Down pick a row,
//! Enter/Tab insert it and Escape closes it. Pasted newlines are kept while
//! editing and become spaces on send.

use chatterino_core::completion::{
    self, CommandItem, CompletionKind, CompletionSettings, CompletionSources, PopupItem,
    TabCompletion,
};
use chatterino_core::input_history::{HistorySearch, InputHistory, SearchStatus};
use chatterino_core::{Channel, Message};
use chatterino_session::hotkeys::{InputHotkey, Pressed, Sequence, input_hotkey};
use chatterino_session::settings_pages::tabs::Preference;
use chatterino_session::{Placeholder, message_limit};
use chatterino_settings::enums::MessageOverflow;
use chatterino_settings::hotkeys::Hotkey;
use eframe::egui::{self, Key, Modifiers, vec2};

use crate::emote_popup::EmotePopup;
use crate::images::ImageStore;

/// How the box looks, from the settings (`showMessageLength`,
/// `showSendButton`, `messageOverflow`) and the theme.
#[derive(Clone, Copy)]
pub struct InputStyle {
    /// The most characters a message can have (`TWITCH_MESSAGE_LIMIT`).
    pub limit: usize,
    pub show_length: bool,
    pub show_send_button: bool,
    pub overflow: MessageOverflow,
    /// The `@name ` of an inline reply (`messages.textColors.chatPlaceholder`).
    pub reply_prefix: egui::Color32,
    /// `splits.input.searchHighlightBackground`.
    pub search_highlight: egui::Color32,
    /// `splits.input.searchFailText`.
    pub search_fail: egui::Color32,
    /// `showSendWaitTimer`.
    pub show_send_wait: bool,
    /// `splits.input.backgroundPulse`, flashed when our own message
    /// arrives (`pulseTextInputOnSelfMessage`).
    pub pulse: egui::Color32,
}

impl Default for InputStyle {
    fn default() -> Self {
        Self {
            limit: message_limit(""),
            show_length: false,
            show_send_button: false,
            overflow: MessageOverflow::Highlight,
            reply_prefix: egui::Color32::GRAY,
            search_highlight: egui::Color32::from_rgba_unmultiplied(255, 255, 0, 60),
            search_fail: egui::Color32::RED,
            show_send_wait: false,
            pulse: egui::Color32::from_rgb(0x40, 0x40, 0x40),
        }
    }
}

/// Character ranges of `text` that get their own color: the greyed reply
/// prefix and, in "highlight" mode, everything past the message limit
/// (`SplitInput::updateTextEditPalette`'s extra selections).
fn color_spans(
    text: &str,
    reply_prefix: Option<&str>,
    overflow: MessageOverflow,
    limit: usize,
) -> Vec<(std::ops::Range<usize>, SpanKind)> {
    let mut spans = Vec::new();
    let chars = text.chars().count();
    let mut prefix_end = 0;
    if let Some(prefix) = reply_prefix
        && (text == prefix || text.starts_with(&format!("{prefix} ")))
    {
        prefix_end = chars.min(prefix.chars().count() + 1);
        spans.push((0..prefix_end, SpanKind::ReplyPrefix));
    }
    if overflow == MessageOverflow::Highlight && chars > limit {
        spans.push((limit.max(prefix_end)..chars, SpanKind::Overflow));
    }
    spans
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpanKind {
    ReplyPrefix,
    Overflow,
}

/// What the user asked the input box to do this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    /// Send the text; with `keep_input` the text stays in the box.
    Send { keep_input: bool },
    /// `selectReplyTarget`: reply to the next older (or newer) message.
    SelectReplyTarget { older: bool },
    /// The link in the empty box's text was clicked: to this page.
    OpenSettings(Preference),
}

/// A text for the empty box without a link.
pub fn plain_hint(text: impl Into<String>) -> Placeholder {
    Placeholder {
        text: text.into(),
        link: None,
    }
}

/// `hint` with its link drawn as one.
fn hint_job(ui: &egui::Ui, hint: &Placeholder) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let normal = egui::TextFormat::simple(font.clone(), ui.visuals().weak_text_color());
    let color = ui.visuals().hyperlink_color;
    let link = egui::TextFormat {
        underline: egui::Stroke::new(1.0, color),
        ..egui::TextFormat::simple(font, color)
    };
    let (before, words, after) = hint.parts();
    let mut job = egui::text::LayoutJob::default();
    for (text, format) in [(before, normal.clone()), (words, link), (after, normal)] {
        if !text.is_empty() {
            job.append(text, 0.0, format);
        }
    }
    job
}

/// Where the characters `range` of `galley` are, one rect for each row.
fn char_rects(galley: &egui::Galley, range: &std::ops::Range<usize>) -> Vec<egui::Rect> {
    let mut at = 0;
    let mut rects = Vec::new();
    for row in &galley.rows {
        let glyphs = row.glyphs.iter().enumerate();
        let rect = glyphs
            .filter(|(i, _)| range.contains(&(at + i)))
            .map(|(_, glyph)| glyph.logical_rect().translate(row.pos.to_vec2()))
            .reduce(egui::Rect::union);
        rects.extend(rect);
        at += row.glyphs.len();
    }
    rects
}

/// The clickable link of `hint`, drawn in `area` by the text box `id`.
fn hint_link_clicked(ui: &egui::Ui, id: egui::Id, hint: &Placeholder, area: egui::Rect) -> bool {
    let (before, words, _) = hint.parts();
    if words.is_empty() {
        return false;
    }
    let mut job = hint_job(ui, hint);
    // It wrapped in the box at this width.
    job.wrap.max_width = area.width() + 0.5;
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let start = before.chars().count();
    let rects = char_rects(&galley, &(start..start + words.chars().count()));
    let mut clicked = false;
    for (row, rect) in rects.into_iter().enumerate() {
        let rect = rect.translate(area.min.to_vec2());
        let response = ui
            .interact(rect, id.with(("hint-link", row)), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, ui.is_enabled(), words));
        clicked |= response.clicked();
    }
    clicked
}

/// The message a reply goes to (`replyTarget_`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReplyTarget {
    pub id: String,
    pub display_name: String,
    /// Shown above the box.
    pub message: Message,
}

impl ReplyTarget {
    pub fn new(message: &Message) -> Option<Self> {
        Some(Self {
            id: message.id.clone()?.to_string(),
            display_name: message.sender.display_name.to_string(),
            message: message.clone(),
        })
    }

    pub fn prefix(&self) -> String {
        format!("@{}", self.display_name)
    }
}

/// What completion can draw from, for the split's channel.
pub struct CompletionInput<'a> {
    pub channel: &'a Channel,
    pub commands: &'a [CommandItem],
    pub settings: CompletionSettings,
    pub images: &'a mut ImageStore,
    /// `/emotes/favouriteEmotes`, for the emote picker.
    pub favourites: &'a mut Vec<String>,
}

/// The open `:emote` / `@user` popup.
struct Popup {
    kind: CompletionKind,
    items: Vec<PopupItem>,
    selected: usize,
    /// The picked row the list last scrolled to.
    revealed: Option<usize>,
}

/// The tallest the input's text gets before it scrolls
/// (`SplitInput::scaledMaxHeight`, less the space around the text).
pub const MAX_TEXT_HEIGHT: f32 = 144.0;

#[derive(Default)]
pub struct SplitInput {
    pub text: String,
    /// How tall the text was when last drawn; it wraps, and the box
    /// around it grows (`ResizingTextEdit::heightForWidth`).
    pub text_height: f32,
    history: InputHistory,
    /// A running Tab completion (`completionInProgress_`).
    tab: Option<TabCompletion>,
    popup: Option<Popup>,
    /// Text and cursor at the end of the last frame, to notice edits.
    last: Option<(String, usize)>,
    emote_popup: EmotePopup,
    reply: Option<ReplyTarget>,
    /// The text box's id, from the last frame.
    id: Option<egui::Id>,
    /// A reply thread popup's box (`enableInlineReplying_` off): no `@name`
    /// prefix, no reply bar, and Escape doesn't cancel the reply.
    in_thread_popup: bool,
    /// Set by the app before each frame.
    pub style: InputStyle,
    /// The running history search (`inHistorySearch`), its status label
    /// and whether it found nothing (`historySearchFailed`).
    search: Option<HistorySearch>,
    search_label: String,
    search_failed: bool,
    /// Ask for focus on the search box next frame.
    search_focus: bool,
    /// The message box hotkeys from the settings; set by the app.
    pub hotkeys: std::sync::Arc<[Hotkey]>,
    /// Their keys pressed so far.
    sequence: Sequence,
    /// The cursor was moved: scroll to it.
    show_cursor: bool,
    /// The reply was picked with Ctrl+Up/Down (`replyNavigationTarget_`),
    /// so the chat outlines it.
    navigated: bool,
    /// `sendWaitStatus`: slow mode or a timeout's time left; set by the app.
    pub send_wait: Option<String>,
    /// When the background pulse started (`triggerSelfMessageReceived`).
    pulse_start: Option<std::time::Instant>,
    /// The channel and its own-message count last frame, to notice our
    /// own messages arriving; kept by the app.
    pub own_seen: Option<(String, u64)>,
}

/// How long the pulse takes (`backgroundColorAnimation`).
const PULSE: std::time::Duration = std::time::Duration::from_millis(500);

/// `highlightEasingFunction`: 1 is the normal background, 0 the pulse
/// color. It drops to the pulse color quickly, then fades back.
fn pulse_easing(progress: f32) -> f32 {
    if progress <= 0.1 {
        1.0 - (10.0 * progress).powi(3)
    } else {
        1.0 + ((20.0 / 9.0) * (0.5 * progress - 0.5)).powi(3)
    }
}

impl SplitInput {
    /// A reply thread popup's box (`enableInlineReplying` off).
    pub fn for_thread_popup() -> Self {
        Self {
            in_thread_popup: true,
            ..Self::default()
        }
    }

    /// `startHistorySearch`: opens the search box, or cycles when it's open.
    fn start_history_search(&mut self, backwards: bool, loop_around: bool) {
        if let Some(search) = &mut self.search {
            let status = search.cycle(&mut self.history, backwards, loop_around);
            self.apply_search_status(status);
            return;
        }
        let mut search = HistorySearch::start(&self.history, backwards, loop_around);
        let status = search.refresh(&mut self.history);
        self.search = Some(search);
        self.search_focus = true;
        self.apply_search_status(status);
    }

    /// `updateSelectedHistorySearchMatch` / `updateHistorySearchStatus`.
    fn apply_search_status(&mut self, status: SearchStatus) {
        match status {
            SearchStatus::Empty => {
                self.search_label.clear();
                self.search_failed = false;
            }
            SearchStatus::NoMatch => {
                self.search_label = "no match".to_owned();
                self.search_failed = true;
            }
            SearchStatus::Match { text, label } => {
                self.text = text;
                self.tab = None;
                self.search_label = label;
                self.search_failed = false;
            }
        }
    }

    /// The search line above the box (`historySearchWrap`); Escape, Enter
    /// or leaving it ends the search (`stopHistorySearchIfNecessary`).
    fn history_search_bar(&mut self, ui: &mut egui::Ui, id: egui::Id, search_id: egui::Id) {
        let Some(search) = &mut self.search else {
            return;
        };
        let style = self.style;
        let (failed, label) = (self.search_failed, self.search_label.clone());
        let mut changed = false;
        let mut stop = false;
        ui.horizontal(|ui| {
            let mut query = egui::RichText::new(&label).small();
            if failed {
                query = query.color(style.search_fail);
            }
            let label_width = if label.is_empty() { 0.0 } else { 60.0 };
            let mut edit = egui::TextEdit::singleline(&mut search.query)
                .id(search_id)
                .hint_text("Search input history...")
                .frame(egui::Frame::NONE)
                .desired_width(ui.available_width() - label_width);
            if failed {
                edit = edit.text_color(style.search_fail);
            }
            let response = ui.add(edit);
            changed = response.changed();
            if self.search_focus {
                response.request_focus();
                self.search_focus = false;
            } else if response.lost_focus() || !response.has_focus() {
                stop = true;
            }
            if !label.is_empty() {
                ui.label(query);
            }
        });
        let ended_by_key = ui.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::Escape)
                || i.consume_key(Modifiers::NONE, Key::Enter)
        });
        stop |= ended_by_key;
        if changed && !stop {
            let status = search.refresh(&mut self.history);
            self.apply_search_status(status);
        }
        if stop {
            self.search = None;
            self.search_label.clear();
            self.search_failed = false;
            // Back to the box, unless the user clicked somewhere else.
            let focused = ui.ctx().memory(|m| m.focused());
            if ended_by_key || focused.is_none() {
                ui.ctx().memory_mut(|m| m.request_focus(id));
            }
            // A click in the box has put the cursor already.
            let clicked = focused == Some(id)
                && ui
                    .ctx()
                    .read_response(id)
                    .is_some_and(|r| r.contains_pointer());
            if !clicked {
                let end = self.text.chars().count();
                self.set_text_cursor(ui.ctx(), id, end);
            }
        }
    }

    /// Whether the history search line shows above the box.
    pub fn has_search_bar(&self) -> bool {
        self.search.is_some()
    }

    /// Puts the keyboard focus in the box.
    pub fn focus(&self, ctx: &egui::Context) {
        if let Some(id) = self.id {
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    /// Selects nothing in the box; the cursor stays where it is.
    pub fn clear_selection(&self, ctx: &egui::Context) {
        if let Some(id) = self.id
            && let Some(at) = cursor(ctx, id)
        {
            set_cursor(ctx, id, at);
        }
    }

    /// Inserts `insert` at the text cursor (`QTextEdit::insertPlainText`),
    /// or at the end when the box has no cursor yet.
    pub fn insert_text(&mut self, ctx: &egui::Context, insert: &str) {
        let len = self.text.chars().count();
        let at = self
            .id
            .and_then(|id| cursor(ctx, id))
            .unwrap_or(len)
            .min(len);
        let byte = self
            .text
            .char_indices()
            .nth(at)
            .map_or(self.text.len(), |(b, _)| b);
        self.text.insert_str(byte, insert);
        if let Some(id) = self.id {
            self.set_text_cursor(ctx, id, at + insert.chars().count());
        }
    }

    /// Adds to the end of the text, with the cursor after it.
    pub fn append(&mut self, ctx: &egui::Context, add: &str) {
        self.text.push_str(add);
        // This counts as an edit: it ends a completion.
        if let Some(id) = self.id {
            set_cursor(ctx, id, self.text.chars().count());
        }
    }

    /// `triggerSelfMessageReceived`: flashes the box's background.
    pub fn pulse(&mut self) {
        self.pulse_start = Some(std::time::Instant::now());
    }

    /// The box's background this frame, mid-pulse.
    fn background(&mut self, ctx: &egui::Context, normal: egui::Color32) -> Option<egui::Color32> {
        let start = self.pulse_start?;
        let t = start.elapsed().as_secs_f32() / PULSE.as_secs_f32();
        if t >= 1.0 {
            self.pulse_start = None;
            return None;
        }
        ctx.request_repaint();
        Some(
            self.style
                .pulse
                .lerp_to_gamma(normal, pulse_easing(t).clamp(0.0, 1.0)),
        )
    }

    /// Draws the text box and handles its hotkeys.
    /// The emote picker is open.
    pub fn emote_picker_open(&self) -> bool {
        self.emote_popup.is_open()
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        id: egui::Id,
        hint: &Placeholder,
        mut completion: Option<CompletionInput<'_>>,
    ) -> Option<InputAction> {
        let ctx = ui.ctx().clone();
        self.id = Some(id);
        let focused = ctx.memory(|m| m.has_focus(id));
        let search_id = id.with("history-search");
        let search_focused = ctx.memory(|m| m.has_focus(search_id));
        let mut action = None;
        if focused {
            action = self.handle_keys(ui, id, completion.as_mut());
        } else {
            self.popup = None;
            if !search_focused {
                self.sequence.reset();
            }
        }
        if search_focused {
            self.search_keys(ui);
        }
        self.history_search_bar(ui, id, search_id);
        if self.reply_bar(ui) {
            self.set_reply(&ctx, None);
        }

        let mut open_picker = false;
        let mut link_clicked = false;
        let style = self.style;
        let reply_prefix = self
            .reply
            .as_ref()
            .filter(|_| !self.in_thread_popup)
            .map(ReplyTarget::prefix);
        let mut send_clicked = false;
        let background = self.background(&ctx, ui.visuals().text_edit_bg_color());
        let send_wait = self.send_wait.clone().filter(|_| style.show_send_wait);
        let search_match = self
            .search
            .as_ref()
            .filter(|s| !s.query.is_empty() && !self.search_failed)
            .and_then(|s| {
                let at = chatterino_core::input_history::find_ignoring_case(&self.text, &s.query)?;
                Some(at..at + s.query.chars().count())
            });
        let response = ui
            .horizontal(|ui| {
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
                    let text = text.as_str();
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let normal = ui.visuals().text_color();
                    let spans =
                        color_spans(text, reply_prefix.as_deref(), style.overflow, style.limit);
                    let mut job = egui::text::LayoutJob::default();
                    job.wrap.max_width = wrap;
                    let format = |(color, found): (egui::Color32, bool)| {
                        let mut f = egui::TextFormat::simple(font.clone(), color);
                        if found {
                            // The history search's match (`searchHighlightBackground`,
                            // underlined).
                            f.background = style.search_highlight;
                            f.underline = egui::Stroke::new(1.0, color);
                        }
                        f
                    };
                    // Runs of characters that look the same.
                    let mut run: Option<(usize, (egui::Color32, bool))> = None;
                    for (ci, (b, _)) in text.char_indices().enumerate() {
                        let color = spans.iter().find(|(r, _)| r.contains(&ci)).map_or(
                            normal,
                            |(_, kind)| match kind {
                                SpanKind::ReplyPrefix => style.reply_prefix,
                                SpanKind::Overflow => egui::Color32::RED,
                            },
                        );
                        let found = search_match.as_ref().is_some_and(|r| r.contains(&ci));
                        let look = (color, found);
                        match run {
                            Some((_, prev)) if prev == look => {}
                            Some((start, prev)) => {
                                job.append(&text[start..b], 0.0, format(prev));
                                run = Some((b, look));
                            }
                            None => run = Some((b, look)),
                        }
                    }
                    if let Some((start, look)) = run {
                        job.append(&text[start..], 0.0, format(look));
                    }
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                let reserved = 4.0
                    + if style.show_send_button { 48.0 } else { 0.0 }
                    + if style.show_length { 36.0 } else { 0.0 }
                    + if send_wait.is_some() { 48.0 } else { 0.0 };
                let width = ui.available_width() - reserved;
                let scrolls = self.text_height >= MAX_TEXT_HEIGHT;
                let empty = self.text.is_empty();
                let hint_text = match hint.link {
                    Some(_) => egui::WidgetText::from(hint_job(ui, hint)),
                    None => hint.text.as_str().into(),
                };
                let edit = egui::TextEdit::multiline(&mut self.text)
                    .id(id)
                    .hint_text(hint_text)
                    .desired_rows(1)
                    // A roomier box than egui's default.
                    .margin(egui::Margin {
                        left: 6,
                        // Room for the emote button inside the box.
                        right: 30,
                        top: 7,
                        bottom: 7,
                    })
                    .desired_width(width)
                    .layouter(&mut layouter)
                    // Escape is a hotkey here: the box keeps the keys.
                    .event_filter(egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    })
                    .return_key(None);
                let edit = match background {
                    Some(color) => edit.background_color(color),
                    None => edit,
                };
                // Past the tallest the box gets, the text scrolls.
                let show_cursor = std::mem::take(&mut self.show_cursor);
                let response = if scrolls {
                    egui::ScrollArea::vertical()
                        .id_salt(id.with("scroll"))
                        .max_height(MAX_TEXT_HEIGHT)
                        .min_scrolled_height(MAX_TEXT_HEIGHT)
                        .max_width(width)
                        .show(ui, |ui| {
                            let shown = edit.show(ui);
                            if show_cursor && let Some(range) = shown.cursor_range {
                                let at = shown.galley.pos_from_cursor(range.primary);
                                let at = at.translate(shown.galley_pos.to_vec2());
                                ui.scroll_to_rect(at.expand(7.0), None);
                            }
                            shown.response.response
                        })
                        .inner
                } else {
                    let shown = edit.show(ui);
                    if empty {
                        link_clicked = hint_link_clicked(ui, id, hint, shown.text_clip_rect);
                    }
                    shown.response.response
                };
                let text_height = response.rect.height().min(MAX_TEXT_HEIGHT);
                if text_height != self.text_height {
                    // The box around the text is sized from this next frame.
                    self.text_height = text_height;
                    ui.ctx().request_repaint();
                }
                // `ui_.textEditLength`: red past the limit.
                let length = self.text.trim().chars().count();
                if style.show_length && length > 0 {
                    let mut label = egui::RichText::new(length.to_string()).small();
                    label = if length > style.limit {
                        label.color(egui::Color32::RED)
                    } else {
                        label.weak()
                    };
                    ui.label(label);
                }
                // `ui_.sendWaitStatus`: slow mode's countdown.
                if let Some(wait) = &send_wait {
                    ui.label(egui::RichText::new(wait).small().weak())
                        .on_hover_text("Time until you can chat again");
                }
                // `ui_.sendButton`.
                if style.show_send_button && ui.button("SEND").clicked() {
                    send_clicked = true;
                }
                // The emote button (`ui_.emoteButton`).
                // `SvgButton` with `emote.svg`, 24x18, flat until hovered.
                let icon =
                    egui::Image::new(egui::include_image!("../../../resources/buttons/emote.svg"))
                        .fit_to_exact_size(egui::vec2(16.0, 16.0))
                        .tint(ui.visuals().text_color());
                // Inside the box, at its right edge, centred on the first
                // line like the C++ button.
                let button_rect = egui::Rect::from_center_size(
                    egui::pos2(
                        response.rect.right() - 17.0,
                        response.rect.top() + 7.0 + 8.0,
                    ),
                    vec2(24.0, 20.0),
                );
                if ui
                    .put(
                        button_rect,
                        egui::Button::image(icon).frame_when_inactive(false),
                    )
                    .on_hover_text("Emotes (Ctrl+E)")
                    .clicked()
                {
                    open_picker = true;
                }
                response
            })
            .inner;
        if open_picker {
            self.emote_popup.open();
        }
        if send_clicked {
            action = Some(InputAction::Send { keep_input: false });
        }
        if link_clicked && let Some((_, page)) = hint.link {
            action = Some(InputAction::OpenSettings(page));
        }

        // Typing or moving the cursor ends a Tab completion and updates the
        // popup (`onTextChanged`, `onCursorPositionChanged`).
        let cursor_now = cursor(&ctx, id).unwrap_or_else(|| self.text.chars().count());
        let now = (self.text.clone(), cursor_now);
        // Changing the context of a merged split can lower the limit, but
        // only typing cuts what is already there.
        let edited = self
            .last
            .as_ref()
            .is_none_or(|(text, _)| *text != self.text);
        if self.last.as_ref() != Some(&now) {
            self.tab = None;
            self.last = Some(now);
            self.check_reply_prefix();
            if let Some(c) = completion.as_ref() {
                self.update_popup(c);
            }
        }

        if focused && let (Some(c), Some(_)) = (completion.as_mut(), self.popup.as_ref()) {
            self.draw_popup(ui, id, response.rect, c);
        }

        if let Some(c) = completion.as_mut()
            && let Some(name) = self.emote_popup.show(
                &ctx,
                id.with("emote-popup"),
                c.channel,
                c.favourites,
                c.images,
            )
        {
            let at = cursor(&ctx, id).unwrap_or_else(|| self.text.chars().count());
            let (text, new_cursor) =
                chatterino_core::emote_popup::insert_emote(&self.text, at, &name);
            self.text = text;
            self.set_text_cursor(&ctx, id, new_cursor);
        }
        // `shouldPreventInput` (`editTextChanged`): text past the limit is
        // cut off and the cursor moves to the end.
        if edited
            && style.overflow == MessageOverflow::Prevent
            && self.text.chars().count() > style.limit
        {
            self.text = self.text.chars().take(style.limit).collect();
            self.set_text_cursor(&ctx, id, style.limit);
        }
        action
    }

    fn handle_keys(
        &mut self,
        ui: &mut egui::Ui,
        id: egui::Id,
        completion: Option<&mut CompletionInput<'_>>,
    ) -> Option<InputAction> {
        let ctx = ui.ctx().clone();
        let mut action = None;

        // The popup sees keys first (`InputCompletionPopup::eventFilter`).
        if let Some(popup) = self.popup.as_mut().filter(|p| !p.items.is_empty()) {
            let n = popup.items.len();
            let (up, down, accept, close) = ui.input_mut(|i| take_list_keys(&mut i.events));
            if up {
                popup.selected = (popup.selected + n - 1) % n;
            }
            if down {
                popup.selected = (popup.selected + 1) % n;
            }
            if close {
                self.popup = None;
            } else if accept && let Some(c) = completion.as_deref() {
                self.accept_popup(&ctx, id, c.settings);
            }
            // Hotkeys wait until it closes (`SplitInput::eventFilter`).
            if !close {
                self.sequence.reset();
                return None;
            }
        }

        // Tab / Shift+Tab without Ctrl (`ResizingTextEdit::keyPressEvent`).
        let (tab, backtab) = ui.input_mut(|i| {
            let backtab = i.consume_key(Modifiers::SHIFT, Key::Tab);
            (i.consume_key(Modifiers::NONE, Key::Tab), backtab)
        });
        if (tab || backtab)
            && let Some(c) = completion
        {
            self.tab_complete(&ctx, id, c, tab);
        }

        for (hotkey, repeat) in self.take_hotkeys(ui, |_| true) {
            match hotkey {
                // Holding the key would send the text over and over.
                InputHotkey::Send { keep_input: true } if repeat => {}
                InputHotkey::Send { keep_input } => {
                    action = Some(InputAction::Send { keep_input });
                }
                InputHotkey::SelectReplyTarget { older } => {
                    action = Some(InputAction::SelectReplyTarget { older });
                }
                hotkey => self.run_hotkey(ui, id, hotkey),
            }
        }
        action
    }

    /// The hotkeys pressed this frame and whether the key was held. Their
    /// keys are gone for the text box then.
    fn take_hotkeys(
        &mut self,
        ui: &egui::Ui,
        wanted: impl Fn(InputHotkey) -> bool,
    ) -> Vec<(InputHotkey, bool)> {
        // The reply is what a thread popup's box is for, and Escape closes
        // that popup.
        let (replying, in_thread) = (self.reply.is_some(), self.in_thread_popup);
        let useful = |hotkey| {
            wanted(hotkey)
                && match hotkey {
                    InputHotkey::CancelReply => replying && !in_thread,
                    InputHotkey::SelectReplyTarget { .. } => !in_thread,
                    _ => true,
                }
        };
        let Self {
            hotkeys, sequence, ..
        } = self;
        let mut taken = Vec::new();
        ui.input_mut(|i| {
            // The next key of a hotkey goes to another window.
            if !i.focused {
                sequence.reset();
            }
            crate::settings_dialog::hotkeys::take_presses(&mut i.events, |press, held| {
                match sequence.press_in_box(hotkeys, press) {
                    Pressed::Hotkeys(found) => {
                        let hotkey = found.iter().filter_map(input_hotkey).find(|h| useful(*h));
                        taken.extend(hotkey.map(|hotkey| (hotkey, held)));
                        hotkey.is_some()
                    }
                    Pressed::Part => true,
                    Pressed::Nothing => false,
                }
            });
        });
        taken
    }

    /// Whether Escape closes something of the box's: the completion list
    /// or the history search.
    pub fn has_list_open(&self) -> bool {
        self.search.is_some() || self.popup.as_ref().is_some_and(|p| !p.items.is_empty())
    }

    /// Whether no hotkey of the window's may take the next key: it ends or
    /// goes on with one of the box's, or is for the completion list
    /// (`SplitInput::eventFilter`).
    pub fn wants_next_key(&self) -> bool {
        let list = self.popup.as_ref();
        self.sequence.has_begun() || list.is_some_and(|p| !p.items.is_empty())
    }

    fn run_hotkey(&mut self, ui: &egui::Ui, id: egui::Id, hotkey: InputHotkey) {
        let ctx = ui.ctx();
        let end = self.text.chars().count();
        match hotkey {
            InputHotkey::OpenEmotes => self.emote_popup.open(),
            InputHotkey::CancelReply => self.set_reply(ctx, None),
            InputHotkey::PreviousMessage => {
                let step = self.history.previous(&self.text);
                self.show_from_history(ctx, id, step);
            }
            InputHotkey::NextMessage => {
                let step = self.history.next(&self.text);
                self.show_from_history(ctx, id, step);
            }
            InputHotkey::CursorToStart { select } => {
                move_cursor(ctx, id, 0, select);
                self.show_cursor = true;
            }
            InputHotkey::CursorToEnd { select } => {
                move_cursor(ctx, id, end, select);
                self.show_cursor = true;
            }
            // The selected messages may be drawn already.
            InputHotkey::Copy | InputHotkey::CopyFromChat => {
                crate::clipboard_keys::press(ctx, Key::Copy);
            }
            InputHotkey::Paste => crate::clipboard_keys::press(ctx, Key::Paste),
            InputHotkey::Undo => press_in_text(ui, Key::Z),
            InputHotkey::Redo => press_in_text(ui, Key::Y),
            InputHotkey::Clear => {
                self.clear();
                self.set_text_cursor(ctx, id, 0);
            }
            InputHotkey::SelectAll => {
                set_cursor(ctx, id, 0);
                move_cursor(ctx, id, end, true);
            }
            InputHotkey::SelectWord => {
                let at = cursor(ctx, id).unwrap_or(end);
                let word = word_at(&self.text, at);
                set_cursor(ctx, id, word.start);
                move_cursor(ctx, id, word.end, true);
            }
            InputHotkey::SearchHistory {
                backwards,
                loop_around,
            } => self.start_history_search(backwards, loop_around),
            // The app does these.
            InputHotkey::Send { .. } | InputHotkey::SelectReplyTarget { .. } => {}
        }
    }

    /// `incremental-search-history` while searching: the next match.
    fn search_keys(&mut self, ui: &egui::Ui) {
        let search = |hotkey| matches!(hotkey, InputHotkey::SearchHistory { .. });
        for (hotkey, _) in self.take_hotkeys(ui, search) {
            if let InputHotkey::SearchHistory {
                backwards,
                loop_around,
            } = hotkey
            {
                self.start_history_search(backwards, loop_around);
            }
        }
    }

    fn show_from_history(
        &mut self,
        ctx: &egui::Context,
        id: egui::Id,
        step: Option<chatterino_core::input_history::HistoryStep>,
    ) {
        let Some(step) = step else {
            return;
        };
        if let Some(text) = step.text {
            self.text = text;
            self.tab = None;
        }
        if step.cursor_to_end {
            self.popup = None;
            self.set_text_cursor(ctx, id, self.text.chars().count());
        }
    }

    fn tab_complete(
        &mut self,
        ctx: &egui::Context,
        id: egui::Id,
        c: &mut CompletionInput<'_>,
        forward: bool,
    ) {
        let cursor = cursor(ctx, id).unwrap_or_else(|| self.text.chars().count());
        let sources = CompletionSources {
            channel: c.channel,
            commands: c.commands,
            settings: c.settings,
        };
        let prefix = self.ignored_prefix();
        let tab = &mut self.tab;
        let Some((text, new_cursor)) =
            completion::press_tab(&self.text, cursor, tab, forward, &prefix, &sources)
        else {
            return;
        };
        self.text = text;
        self.popup = None;
        self.set_text_cursor(ctx, id, new_cursor);
    }

    /// Inserts the selected popup row, then lets Tab keep cycling through
    /// the popup's rows (`SplitInput::showCompletionPopup`'s input action).
    fn accept_popup(&mut self, ctx: &egui::Context, id: egui::Id, settings: CompletionSettings) {
        let Some(popup) = self.popup.take() else {
            return;
        };
        let Some(item) = popup.items.get(popup.selected) else {
            return;
        };
        let cursor = cursor(ctx, id).unwrap_or_else(|| self.text.chars().count());
        let first = completion::is_first_word(&self.text, cursor, &self.ignored_prefix());
        let continued = completion::popup_as_tab_completions(
            popup.kind,
            &popup.items,
            popup.selected,
            first,
            settings.mention_users_with_comma,
        );
        if let Some((text, new_cursor)) = completion::insert_popup_completion(
            &self.text,
            cursor,
            &item.insertion,
            first,
            settings.mention_users_with_comma,
        ) {
            self.text = text;
            self.set_text_cursor(ctx, id, new_cursor);
        }
        self.tab = continued.map(|(completions, row)| TabCompletion { completions, row });
    }

    /// `SplitInput::updateCompletionPopup`.
    fn update_popup(&mut self, c: &CompletionInput<'_>) {
        if self.tab.is_some() {
            self.popup = None;
            return;
        }
        let cursor = self.last.as_ref().map_or(0, |(_, c)| *c);
        let Some((kind, query)) = completion::popup_query(&self.text, cursor, &c.settings) else {
            self.popup = None;
            return;
        };
        let items = completion::popup_completions(kind, &query, c.channel, &c.settings);
        self.popup = Some(Popup {
            kind,
            items,
            selected: 0,
            revealed: None,
        });
    }

    fn draw_popup(
        &mut self,
        ui: &egui::Ui,
        id: egui::Id,
        input_rect: egui::Rect,
        c: &mut CompletionInput<'_>,
    ) {
        let Some(popup) = self.popup.as_mut() else {
            return;
        };
        if popup.items.is_empty() {
            return;
        }
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        // Animated emotes in the list wake it when their next frame is due.
        let mut animation = c.images.animation();
        let width = input_rect.width().min(300.0);
        let row_height = 28.0;
        let height = (popup.items.len() as f32 * row_height).min(row_height * 8.0) + 8.0;
        // Centered above the input box, like the C++ popup.
        let pos = egui::pos2(
            input_rect.center().x - width / 2.0,
            input_rect.min.y - height - 4.0,
        );
        let mut clicked = None;
        egui::Area::new(id.with("completion-popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(width - 12.0);
                    egui::ScrollArea::vertical()
                        .max_height(height - 8.0)
                        .show(ui, |ui| {
                            for (i, item) in popup.items.iter().enumerate() {
                                let selected = i == popup.selected;
                                let response = ui
                                    .horizontal(|ui| {
                                        ui.set_min_height(row_height - 4.0);
                                        if let Some(emote) = &item.emote {
                                            let size = vec2(row_height - 6.0, row_height - 6.0);
                                            match emote
                                                .images
                                                .best_for(ppp)
                                                .and_then(|img| c.images.get(&img.url))
                                            {
                                                Some(img) => {
                                                    let aspect = img.size[0] as f32
                                                        / img.size[1].max(1) as f32;
                                                    let size = vec2(size.y * aspect, size.y);
                                                    let (rect, _) = ui.allocate_exact_size(
                                                        size,
                                                        egui::Sense::hover(),
                                                    );
                                                    if ui.is_rect_visible(rect) {
                                                        animation
                                                            .frame(img)
                                                            .image(size)
                                                            .paint_at(ui, rect);
                                                    }
                                                }
                                                None => {
                                                    ui.allocate_space(size);
                                                }
                                            }
                                        }
                                        ui.selectable_label(selected, &item.text)
                                    })
                                    .inner;
                                // Only a new pick: the wheel moves the
                                // list away from it (issue 227).
                                if selected && popup.revealed != Some(i) {
                                    response.scroll_to_me(None);
                                }
                                if response.clicked() {
                                    clicked = Some(i);
                                }
                            }
                        });
                });
            });
        popup.revealed = Some(popup.selected);
        if let Some(i) = clicked {
            popup.selected = i;
            self.accept_popup(&ctx, id, c.settings);
            ctx.memory_mut(|m| m.request_focus(id));
        }
        animation.schedule(&ctx);
    }

    /// The text to send: newlines become spaces, like `handleSendMessage`,
    /// and a reply's `@name ` prefix is left out.
    pub fn message(&self) -> String {
        let mut text = self.text.as_str();
        if let Some(reply) = self.reply.as_ref().filter(|_| !self.in_thread_popup) {
            // Removes "@name" (as many characters), then one space.
            let skip = reply.display_name.chars().count() + 1;
            let at = text.char_indices().nth(skip).map_or(text.len(), |(i, _)| i);
            text = &text[at..];
            text = text.strip_prefix(' ').unwrap_or(text);
        }
        text.replace('\n', " ")
    }

    /// Whether the "Replying to" bar is shown above the box.
    pub fn has_reply_bar(&self) -> bool {
        self.reply.is_some() && !self.in_thread_popup
    }

    /// The message a send replies to.
    pub fn reply_target(&self) -> Option<&ReplyTarget> {
        self.reply.as_ref()
    }

    /// The reply target picked with the reply navigation hotkeys.
    pub fn navigation_target(&self) -> Option<&ReplyTarget> {
        self.reply.as_ref().filter(|_| self.navigated)
    }

    /// `setReply` from `selectReplyTarget`: the chat outlines it.
    pub fn set_navigated_reply(&mut self, ctx: &egui::Context, target: Option<ReplyTarget>) {
        self.set_reply(ctx, target);
        self.navigated = self.reply.is_some();
    }

    /// `setIgnoredCompletionPrefix`: `@name ` while replying inline.
    fn ignored_prefix(&self) -> String {
        match &self.reply {
            Some(reply) if !self.in_thread_popup => format!("{} ", reply.prefix()),
            _ => String::new(),
        }
    }

    /// The text box's id, once it has been drawn.
    pub fn text_id(&self) -> Option<egui::Id> {
        self.id
    }

    /// `SplitInput::setReply`: replaces the old reply's `@name` with the new
    /// one's, or removes it when `target` is `None`.
    pub fn set_reply(&mut self, ctx: &egui::Context, target: Option<ReplyTarget>) {
        self.navigated = false;
        let inline = !self.in_thread_popup;
        let id = self.id.unwrap_or(egui::Id::NULL);
        if inline && let Some(old) = &self.reply {
            let prefix = old.prefix();
            let mut plain = self.text.trim().to_owned();
            if plain.starts_with(&prefix) {
                plain.drain(..prefix.len());
            }
            self.text = plain.trim().to_owned();
            self.tab = None;
            let end = self.text.chars().count();
            self.set_text_cursor(ctx, id, end);
        }
        let Some(target) = target else {
            self.reply = None;
            return;
        };
        if inline {
            let mut prefix = target.prefix();
            let mut plain = self.text.trim().to_owned();
            // "@StreamerFan" stays when replying to "@Streamer".
            if let Some(rest) = plain.strip_prefix(&prefix) {
                match rest.chars().next() {
                    None => plain.clear(),
                    Some(',' | ' ') => plain = rest[1..].to_owned(),
                    Some(_) => {}
                }
            }
            if !plain.is_empty() && !plain.starts_with(' ') {
                prefix.push(' ');
            }
            self.text = format!("{prefix}{plain} ");
            self.tab = None;
            let end = self.text.chars().count();
            self.set_text_cursor(ctx, id, end);
        }
        self.reply = Some(target);
    }

    /// Ends an inline reply once the text no longer starts with `@name`
    /// followed by a space or nothing (`SplitInput::updateUi`).
    fn check_reply_prefix(&mut self) {
        if self.in_thread_popup {
            return;
        }
        if let Some(reply) = &self.reply {
            let prefix = reply.prefix();
            let keep = self
                .text
                .strip_prefix(&prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '));
            if !keep {
                self.reply = None;
            }
        }
    }

    /// The "Replying to @name" bar with the message and a cancel button,
    /// above the box. Returns whether cancel was clicked.
    fn reply_bar(&self, ui: &mut egui::Ui) -> bool {
        let Some(reply) = self.reply.as_ref().filter(|_| !self.in_thread_popup) else {
            return false;
        };
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("Replying to @{}", reply.display_name))
                    .small()
                    .weak(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                cancel = ui
                    .add(egui::Button::new("✕").frame(false).small())
                    .on_hover_text("Cancel reply")
                    .clicked();
            });
        });
        let m = &reply.message;
        let [r, g, b] = m.name_color;
        let mut job = egui::text::LayoutJob::default();
        let font = egui::TextStyle::Small.resolve(ui.style());
        let sep = if m.is_action { " " } else { ": " };
        job.append(
            &format!("{}{sep}", m.sender.display_name),
            0.0,
            egui::TextFormat::simple(font.clone(), egui::Color32::from_rgb(r, g, b)),
        );
        job.append(
            &m.text,
            0.0,
            egui::TextFormat::simple(font, ui.visuals().text_color()),
        );
        job.wrap = egui::text::TextWrapping {
            max_width: ui.available_width(),
            max_rows: 2,
            break_anywhere: false,
            overflow_character: Some('…'),
        };
        ui.label(job);
        cancel
    }

    /// `postMessageSend`: remembers the message and clears the box unless
    /// the text should be kept.
    pub fn post_message_send(&mut self, message: &str, keep_input: bool) {
        self.history.push(message);
        if !keep_input {
            self.clear();
        }
    }

    /// `clearInput`; an inline reply ends too.
    pub fn clear(&mut self) {
        self.history.clear_draft();
        self.text.clear();
        self.tab = None;
        self.popup = None;
        if !self.in_thread_popup {
            self.reply = None;
        }
    }

    /// Moves the cursor after changing the text ourselves, without that
    /// counting as an edit that ends the completion.
    fn set_text_cursor(&mut self, ctx: &egui::Context, id: egui::Id, char_index: usize) {
        set_cursor(ctx, id, char_index);
        self.last = Some((self.text.clone(), char_index));
    }
}

/// The text cursor of the text box `id`, as a character index.
fn cursor(ctx: &egui::Context, id: egui::Id) -> Option<usize> {
    egui::TextEdit::load_state(ctx, id)
        .and_then(|s| s.cursor.char_range())
        .map(|r| r.primary.index.0)
}

/// Puts the text cursor of the text box `id` at a character index.
pub fn set_cursor(ctx: &egui::Context, id: egui::Id, char_index: usize) {
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let cursor = egui::text::CCursor::new(char_index);
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
    state.store(ctx, id);
}

/// The keys of the completion list, whatever is held with them
/// (`GenericListView::eventFilter`): up, down, accept and close.
fn take_list_keys(events: &mut Vec<egui::Event>) -> (bool, bool, bool, bool) {
    let (mut up, mut down, mut accept, mut close) = (false, false, false, false);
    events.retain(|event| {
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return true;
        };
        match key {
            Key::ArrowUp => up = true,
            Key::ArrowDown => down = true,
            Key::Enter => accept = true,
            // Shift+Tab is another key for Qt.
            Key::Tab if !modifiers.shift => accept = true,
            Key::Escape => close = true,
            _ => return true,
        }
        false
    });
    (up, down, accept, close)
}

/// Ctrl and `key`, for the text box about to be drawn.
fn press_in_text(ui: &egui::Ui, key: Key) {
    let event = egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL | Modifiers::COMMAND,
    };
    ui.input_mut(|i| i.events.push(event));
}

/// Moves the text cursor of the text box `id`; with `select` the other end
/// of the selection stays.
fn move_cursor(ctx: &egui::Context, id: egui::Id, char_index: usize, select: bool) {
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let to = egui::text::CCursor::new(char_index);
    let mut range = egui::text::CCursorRange::one(to);
    if select && let Some(old) = state.cursor.char_range() {
        range.secondary = old.secondary;
    }
    state.cursor.set_char_range(Some(range));
    state.store(ctx, id);
}

/// The characters of the word at a character index
/// (`QTextCursor::WordUnderCursor`).
fn word_at(text: &str, at: usize) -> std::ops::Range<usize> {
    let chars: Vec<char> = text.chars().collect();
    let at = at.min(chars.len());
    let in_word = |c: &char| c.is_alphanumeric() || *c == '_';
    let before = chars[..at].iter().rev().take_while(|c| in_word(c)).count();
    let after = chars[at..].iter().take_while(|c| in_word(c)).count();
    at - before..at + after
}

#[cfg(test)]
mod hotkey_tests {
    use super::*;
    use chatterino_settings::hotkeys::Category;

    /// What the box does with `keys`, one frame each, with these hotkeys.
    fn press(input: &mut SplitInput, keys: &[(Key, Modifiers)]) -> Vec<Option<InputAction>> {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("box");
        let hint = plain_hint("");
        let mut frame = |events: Vec<egui::Event>| {
            let mut action = None;
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                ui.memory_mut(|m| m.request_focus(id));
                action = input.show(ui, id, &hint, None);
            });
            out.textures_delta.clear();
            action
        };
        frame(Vec::new());
        keys.iter()
            .map(|(key, modifiers)| {
                frame(vec![egui::Event::Key {
                    key: *key,
                    physical_key: Some(*key),
                    pressed: true,
                    repeat: false,
                    modifiers: *modifiers,
                }])
            })
            .collect()
    }

    fn with_hotkeys(hotkeys: &[(&str, &str, &[&str])]) -> SplitInput {
        let hotkeys: Vec<_> = hotkeys
            .iter()
            .map(|(keys, action, args)| Hotkey::new(Category::SplitInput, keys, action, args, keys))
            .collect();
        SplitInput {
            hotkeys: hotkeys.into(),
            ..SplitInput::default()
        }
    }

    #[test]
    fn the_box_follows_changed_hotkeys() {
        let mut input = with_hotkeys(&[
            ("Ctrl+Return", "sendMessage", &[]),
            ("F2", "openEmotesPopup", &[]),
            ("F3", "clear", &[]),
        ]);
        input.text = "hello".to_owned();
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let sent = press(
            &mut input,
            &[
                (Key::Enter, Modifiers::NONE),
                (Key::Enter, ctrl),
                (Key::E, ctrl),
            ],
        );
        // Enter and Ctrl+E lost their hotkeys.
        assert_eq!(
            sent,
            [None, Some(InputAction::Send { keep_input: false }), None]
        );
        assert!(!input.emote_picker_open());
        press(&mut input, &[(Key::F2, Modifiers::NONE)]);
        assert!(input.emote_picker_open());
        assert_eq!(input.text, "hello");
        press(&mut input, &[(Key::F3, Modifiers::NONE)]);
        assert_eq!(input.text, "");
    }

    #[test]
    fn the_next_key_of_a_hotkey_is_the_boxs() {
        let mut input = with_hotkeys(&[("Ctrl+K, Ctrl+W", "clear", &[])]);
        input.text = "hello".to_owned();
        press(&mut input, &[(Key::K, Modifiers::CTRL)]);
        assert!(input.wants_next_key());
        input = with_hotkeys(&[("Ctrl+K, Ctrl+W", "clear", &[])]);
        input.text = "hello".to_owned();
        let keys = [(Key::K, Modifiers::CTRL), (Key::W, Modifiers::CTRL)];
        press(&mut input, &keys);
        assert!(!input.wants_next_key());
        assert_eq!(input.text, "");
    }

    #[test]
    fn the_completion_list_has_its_keys_whatever_is_held() {
        let taken = |key, modifiers| {
            let mut events = vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }];
            (take_list_keys(&mut events), events.is_empty())
        };
        for held in [Modifiers::NONE, Modifiers::CTRL, Modifiers::ALT] {
            assert_eq!(taken(Key::ArrowUp, held).0, (true, false, false, false));
            assert_eq!(taken(Key::ArrowDown, held).0, (false, true, false, false));
            assert_eq!(taken(Key::Enter, held).0, (false, false, true, false));
            assert_eq!(taken(Key::Tab, held).0, (false, false, true, false));
            assert_eq!(taken(Key::Escape, held).0, (false, false, false, true));
        }
        let none = (false, false, false, false);
        assert_eq!(taken(Key::Tab, Modifiers::SHIFT), (none, false));
        assert_eq!(taken(Key::W, Modifiers::CTRL), (none, false));
    }

    #[test]
    fn the_word_at_the_cursor() {
        assert_eq!(word_at("hi there", 5), 3..8);
        assert_eq!(word_at("hi there", 8), 3..8);
        assert_eq!(word_at("a  b", 2), 2..2);
        assert_eq!(word_at("", 0), 0..0);
    }
}

#[cfg(test)]
mod style_tests {
    use super::*;

    #[test]
    fn pulse_dips_to_the_pulse_color_and_back() {
        assert!((pulse_easing(0.0) - 1.0).abs() < 1e-6);
        assert!(pulse_easing(0.1).abs() < 1e-6);
        assert!((pulse_easing(1.0) - 1.0).abs() < 1e-6);
        assert!(pulse_easing(0.5) < 1.0);
    }

    #[test]
    fn greys_the_reply_prefix_and_marks_overflow() {
        let limit = message_limit("forsen");
        let color_spans = |text: &str, prefix, overflow| color_spans(text, prefix, overflow, limit);
        let spans = color_spans("@bob hi", Some("@bob"), MessageOverflow::Highlight);
        assert_eq!(spans, [(0..5, SpanKind::ReplyPrefix)]);
        // Only a prefix followed by a space (or alone) counts.
        assert!(color_spans("@bobby hi", Some("@bob"), MessageOverflow::Highlight).is_empty());
        let long = "a".repeat(limit + 3);
        assert_eq!(
            color_spans(&long, None, MessageOverflow::Highlight),
            [(limit..limit + 3, SpanKind::Overflow)]
        );
        assert!(color_spans(&long, None, MessageOverflow::Allow).is_empty());
    }

    #[test]
    fn the_link_in_an_empty_box_can_be_clicked() {
        let hint = Placeholder {
            text: "Read-only. Set up YouTube in Settings > YouTube to chat".to_owned(),
            link: Some(("Settings > YouTube", Preference::YouTube)),
        };
        // Wide, and so narrow that the text wraps.
        for width in [600.0, 130.0] {
            let ctx = egui::Context::default();
            let mut input = SplitInput::default();
            let id = egui::Id::unique("box");
            let mut frame = |events: Vec<egui::Event>| {
                let mut action = None;
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 300.0));
                let raw = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(raw, |ui| {
                    action = input.show(ui, id, &hint, None);
                });
                out.textures_delta.clear();
                action
            };
            let mut click = |at: egui::Pos2| {
                let button = |pressed| egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                frame(vec![egui::Event::PointerMoved(at)]);
                frame(vec![button(true)]);
                frame(vec![button(false)])
            };
            click(egui::Pos2::ZERO);
            let rect = |n: usize| ctx.read_response(id.with(("hint-link", n))).map(|r| r.rect);
            let link = rect(0).unwrap();
            assert_eq!(rect(1).is_some(), width < 200.0);
            let page = InputAction::OpenSettings(Preference::YouTube);
            assert_eq!(click(link.center()), Some(page));
            assert!(!ctx.memory(|m| m.has_focus(id)));
            // Next to it, the box takes the click.
            let row = ctx.read_response(id).unwrap().rect.left_top() + vec2(10.0, 12.0);
            assert_eq!(click(row), None);
            assert!(ctx.memory(|m| m.has_focus(id)));
        }
    }
}
