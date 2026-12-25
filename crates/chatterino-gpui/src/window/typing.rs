//! Tab completion and the input history of a split's input
//! (`SplitInput.cpp`'s Tab and Up / Down handling, `TabCompletionModel.cpp`).

use chatterino_core::completion::{
    self, CompletionKind, CompletionSources, PopupItem, TabCompletion,
};
use chatterino_core::input_history::InputHistory;
use chatterino_core::layout::SplitId;
use chatterino_session::commands;
use gpui::{
    Context, Div, Entity, Focusable, ListOffset, ScrollEvent, SharedString, Subscription, Window,
    div, img, prelude::*, px,
};

use super::dialogs::Dialog;
use super::{ChatWindow, merged, split_channel_name};
use crate::images::{Loaded, Lookup};
use crate::input::{ChatInput, InputEvent};
use crate::message::theme_color;

/// A split's input and what it remembers between keys.
pub(super) struct SplitInput {
    pub(super) input: Entity<ChatInput>,
    _subscriptions: [Subscription; 3],
    /// The completion Tab is cycling through, until the text changes.
    tab: Option<TabCompletion>,
    history: InputHistory,
    /// The message the next send replies to (`SplitInput::replyTarget_`).
    pub(super) reply: Option<ReplyTo>,
    /// The open `:emote` / `@user` list (`InputCompletionPopup`).
    popup: Option<Popup>,
    /// The chat followed the newest messages when Ctrl+Up/Down began to
    /// scroll it: it goes back there once that reply ends
    /// (`updateReplyNavigationScrollState`).
    return_to_latest: bool,
}

/// The `:emote` / `@user` list above the input.
struct Popup {
    kind: CompletionKind,
    items: Vec<PopupItem>,
    selected: usize,
    /// How far the list is scrolled, in rows. A touchpad stops anywhere;
    /// what shows starts at the nearest row.
    scroll: f32,
    /// The rows on screen and their emote images, found before drawing.
    shown: Vec<(usize, Option<Loaded>)>,
}

/// How many rows of the list show at once, and how tall each is.
const POPUP_ROWS: usize = 8;
const POPUP_ROW_HEIGHT: f32 = 28.0;

impl Popup {
    /// The first of the `POPUP_ROWS` rows shown.
    fn first_row(&self) -> usize {
        self.scroll.round() as usize
    }

    /// Picks the row above or below, going round at the ends, and
    /// scrolls no further than it takes to show it.
    fn pick_next(&mut self, up: bool) {
        let n = self.items.len();
        self.selected = if up {
            (self.selected + n - 1) % n
        } else {
            (self.selected + 1) % n
        };
        let first = self.first_row();
        if self.selected < first {
            self.scroll = self.selected as f32;
        } else if self.selected >= first + POPUP_ROWS {
            self.scroll = (self.selected + 1 - POPUP_ROWS) as f32;
        }
    }

    /// The wheel moves the list and leaves the picked row alone
    /// (issue 227).
    fn scroll_by(&mut self, rows: f32) {
        let last = self.items.len().saturating_sub(POPUP_ROWS);
        self.scroll = (self.scroll + rows).clamp(0.0, last as f32);
    }
}

/// The target of an inline reply.
#[derive(Clone)]
pub(super) struct ReplyTo {
    pub(super) id: String,
    display_name: String,
    /// The message answered, shown above the input.
    text: String,
    color: chatterino_core::Rgb,
    /// Picked with Ctrl+Up/Down (`replyNavigationTarget_`), so the chat
    /// outlines it.
    navigated: bool,
}

impl ReplyTo {
    /// The `@name` the input starts with while replying.
    fn prefix(&self) -> String {
        format!("@{}", self.display_name)
    }

    /// The text to send: what was typed without `@name` and one space.
    pub(super) fn message(&self, text: &str) -> String {
        let skip = self.display_name.chars().count() + 1;
        let at = text.char_indices().nth(skip).map_or(text.len(), |(i, _)| i);
        let text = &text[at..];
        text.strip_prefix(' ').unwrap_or(text).to_owned()
    }

    /// Whether `text` still starts with `@name` followed by a space or
    /// nothing; otherwise the reply ends (`SplitInput::updateUi`).
    pub(super) fn kept_by(&self, text: &str) -> bool {
        text.strip_prefix(&self.prefix())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    }
}

/// `SplitInput::setReply`'s text: the old reply's `@name` goes, the new
/// one's comes first.
fn reply_text(text: &str, old: Option<&str>, new: Option<&str>) -> String {
    let mut plain = text.trim().to_owned();
    if let Some(old) = old {
        if plain.starts_with(old) {
            plain.drain(..old.len());
        }
        plain = plain.trim().to_owned();
    }
    let Some(new) = new else {
        return plain;
    };
    // "@StreamerFan" stays when replying to "@Streamer".
    if let Some(rest) = plain.strip_prefix(new) {
        match rest.chars().next() {
            None => plain.clear(),
            Some(',' | ' ') => plain = rest[1..].to_owned(),
            Some(_) => {}
        }
    }
    let gap = if !plain.is_empty() && !plain.starts_with(' ') {
        " "
    } else {
        ""
    };
    format!("{new}{gap}{plain} ")
}

impl SplitInput {
    pub(super) fn new(input: Entity<ChatInput>, subscriptions: [Subscription; 3]) -> Self {
        Self {
            input,
            _subscriptions: subscriptions,
            tab: None,
            history: InputHistory::default(),
            reply: None,
            popup: None,
            return_to_latest: false,
        }
    }

    /// Ends the reply once the text no longer starts with its `@name`.
    fn check_reply(&mut self, text: &str) {
        if self.reply.as_ref().is_some_and(|r| !r.kept_by(text)) {
            self.reply = None;
        }
    }

    /// The reply the send that is under way answers; it ends with it.
    pub(super) fn take_reply(&mut self) -> Option<ReplyTo> {
        self.reply.take()
    }
}

impl ChatWindow {
    pub(super) fn input_event(
        &mut self,
        split: SplitId,
        event: InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Edited => {
                if let Some(entry) = self.inputs.get_mut(&split) {
                    entry.tab = None;
                    let text = entry.input.read(cx).text().to_owned();
                    entry.check_reply(&text);
                    cx.notify();
                }
                self.update_popup(split, cx);
            }
            // The list sees the keys first
            // (`InputCompletionPopup::eventFilter`): Up and Down pick a
            // row, Tab and Enter take it.
            InputEvent::History(up) if self.popup_open(split) => {
                if let Some(popup) = self.inputs.get_mut(&split).and_then(|e| e.popup.as_mut()) {
                    popup.pick_next(up);
                    cx.notify();
                }
            }
            InputEvent::Accept if self.popup_open(split) => {
                self.accept_popup(split, cx);
            }
            InputEvent::Accept => {}
            InputEvent::Complete(forward) => self.tab_complete(split, forward, cx),
            InputEvent::EmotePicker => self.toggle_emote_picker(split, cx),
            // The emote picker closes before the reply ends.
            InputEvent::CancelReply if self.close_picker_of(split, cx) => {}
            InputEvent::CancelReply => self.set_reply(split, None, cx),
            InputEvent::SendAndKeep => self.send_and_keep(split, cx),
            InputEvent::ReplyTarget(older) => self.navigate_reply_target(split, older, cx),
            InputEvent::Copy => self.copy_selection(cx),
            InputEvent::History(up) => {
                let Some(entry) = self.inputs.get_mut(&split) else {
                    return;
                };
                let text = entry.input.read(cx).text().to_owned();
                let step = if up {
                    entry.history.previous(&text)
                } else {
                    entry.history.next(&text)
                };
                let Some(step) = step else {
                    return;
                };
                let Some(text) = step.text else {
                    return;
                };
                entry.tab = None;
                entry.check_reply(&text);
                entry.input.update(cx, |input, cx| {
                    let cursor = if step.cursor_to_end {
                        usize::MAX
                    } else {
                        input.cursor_chars()
                    };
                    input.set_text_and_cursor(&text, cursor, cx);
                });
            }
        }
    }

    /// `sendMessage` with `keepInput`: the text and what it answers stay.
    fn send_and_keep(&mut self, split: SplitId, cx: &mut Context<Self>) {
        let Some(entry) = self.inputs.get(&split) else {
            return;
        };
        let text = entry.input.read(cx).text().to_owned();
        let reply = entry.reply.clone();
        let sent = self.send(split, &text, cx);
        if let Some(entry) = self.inputs.get_mut(&split) {
            entry.reply = reply;
            if let Some(sent) = sent {
                entry.history.push(&sent);
            }
        }
    }

    fn tab_complete(&mut self, split: SplitId, forward: bool, cx: &mut Context<Self>) {
        let channel = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .find(|s| s.id == split)
            .and_then(split_channel_name);
        let Some(channel) = channel.and_then(|name| self.session.state.channel(&name)) else {
            return;
        };
        let Some(entry) = self.inputs.get_mut(&split) else {
            return;
        };
        let (text, cursor) = {
            let input = entry.input.read(cx);
            (input.text().to_owned(), input.cursor_chars())
        };
        let sources = CompletionSources {
            channel,
            commands: &commands::completion_items(&self.commands),
            settings: chatterino_session::completion_settings(&self.session.settings),
        };
        // A reply's `@name ` doesn't count as the first word.
        let prefix = entry
            .reply
            .as_ref()
            .map(|reply| format!("{} ", reply.prefix()))
            .unwrap_or_default();
        let tab = &mut entry.tab;
        let done = completion::press_tab(&text, cursor, tab, forward, &prefix, &sources);
        if let Some((text, cursor)) = done {
            entry.input.update(cx, |input, cx| {
                input.set_text_and_cursor(&text, cursor, cx);
            });
            entry.check_reply(&text);
            cx.notify();
        }
    }

    /// Whether `split`'s `:emote` / `@user` list shows rows.
    pub(super) fn popup_open(&self, split: SplitId) -> bool {
        self.inputs
            .get(&split)
            .and_then(|entry| entry.popup.as_ref())
            .is_some_and(|popup| !popup.items.is_empty())
    }

    /// Closes `split`'s list; whether there was one.
    pub(super) fn close_popup(&mut self, split: SplitId, cx: &mut Context<Self>) -> bool {
        let open = self.popup_open(split);
        self.set_popup(split, None, cx);
        open
    }

    fn set_popup(&mut self, split: SplitId, popup: Option<Popup>, cx: &mut Context<Self>) {
        let Some(entry) = self.inputs.get_mut(&split) else {
            return;
        };
        let open = popup.as_ref().is_some_and(|popup| !popup.items.is_empty());
        entry.popup = popup;
        entry
            .input
            .update(cx, |input, _| input.enter_accepts = open);
        cx.notify();
    }

    /// `SplitInput::updateCompletionPopup`: the list for the `:word` or
    /// `@word` at the cursor, or none.
    pub(super) fn update_popup(&mut self, split: SplitId, cx: &mut Context<Self>) {
        let settings = chatterino_session::completion_settings(&self.session.settings);
        let popup = (|| {
            let entry = self.inputs.get(&split)?;
            let input = entry.input.read(cx);
            let (kind, query) =
                completion::popup_query(input.text(), input.cursor_chars(), &settings)?;
            let channel = self.split_channel(split)?;
            Some(Popup {
                kind,
                items: completion::popup_completions(kind, &query, channel, &settings),
                selected: 0,
                scroll: 0.0,
                shown: Vec::new(),
            })
        })();
        self.set_popup(split, popup, cx);
    }

    /// Inserts the selected row, then lets Tab keep cycling through the
    /// list's rows (`SplitInput::showCompletionPopup`'s input action).
    fn accept_popup(&mut self, split: SplitId, cx: &mut Context<Self>) {
        let settings = chatterino_session::completion_settings(&self.session.settings);
        let comma = settings.mention_users_with_comma;
        let Some(entry) = self.inputs.get_mut(&split) else {
            return;
        };
        let Some(popup) = entry.popup.take() else {
            return;
        };
        let (text, cursor) = {
            let input = entry.input.read(cx);
            (input.text().to_owned(), input.cursor_chars())
        };
        // A reply's `@name ` doesn't count as the first word.
        let prefix = entry
            .reply
            .as_ref()
            .map(|reply| format!("{} ", reply.prefix()))
            .unwrap_or_default();
        let first = completion::is_first_word(&text, cursor, &prefix);
        if let Some(item) = popup.items.get(popup.selected) {
            let continued = completion::popup_as_tab_completions(
                popup.kind,
                &popup.items,
                popup.selected,
                first,
                comma,
            );
            let inserted =
                completion::insert_popup_completion(&text, cursor, &item.insertion, first, comma);
            if let Some((text, cursor)) = inserted {
                entry.input.update(cx, |input, cx| {
                    input.set_text_and_cursor(&text, cursor, cx);
                });
                entry.check_reply(&text);
            }
            entry.tab = continued.map(|(completions, row)| TabCompletion { completions, row });
        }
        entry
            .input
            .update(cx, |input, _| input.enter_accepts = false);
        cx.notify();
    }

    /// Finds the rows each open list shows and their images, before
    /// the splits are drawn.
    pub(super) fn prepare_popups(&mut self, window: &Window, cx: &mut Context<Self>) {
        // The list belongs to the focused input (egui drops it too).
        let blurred: Vec<SplitId> = self
            .inputs
            .iter()
            .filter(|(_, entry)| {
                entry.popup.is_some() && !entry.input.read(cx).focus_handle(cx).is_focused(window)
            })
            .map(|(id, _)| *id)
            .collect();
        for split in blurred {
            self.set_popup(split, None, cx);
        }
        let scale = self.style.pixels_per_point;
        for entry in self.inputs.values_mut() {
            let Some(popup) = &mut entry.popup else {
                continue;
            };
            let first = popup.first_row();
            popup.shown = popup
                .items
                .iter()
                .enumerate()
                .skip(first)
                .take(POPUP_ROWS)
                .map(|(i, item)| {
                    let loaded = item
                        .emote
                        .as_ref()
                        .and_then(|emote| emote.images.best_for(scale))
                        .and_then(|image| match self.images.get(&image.url) {
                            Lookup::Ready(loaded) => Some(loaded),
                            Lookup::Loading | Lookup::Failed => None,
                        });
                    (i, loaded)
                })
                .collect();
        }
    }

    /// `split`'s list, drawn over the bottom of its chat, centered above
    /// the input as the C++ popup is.
    pub(super) fn completion_popup(
        &self,
        split: SplitId,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let popup = self.inputs.get(&split)?.popup.as_ref()?;
        if popup.items.is_empty() {
            return None;
        }
        let splits = &self.theme.splits;
        let selected_bg = theme_color(splits.input.background);
        let size = POPUP_ROW_HEIGHT - 6.0;
        let mut panel = div()
            .id(("completion-popup", split))
            .w(px(width.min(300.0)))
            .flex()
            .flex_col()
            .p(px(4.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(theme_color(splits.header.border))
            .bg(theme_color(splits.header.background))
            .text_size(px(12.0))
            .text_color(theme_color(splits.header.text))
            .occlude()
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let row = px(POPUP_ROW_HEIGHT);
                let rows = -(event.delta.pixel_delta(row).y / row);
                if let Some(popup) = this.inputs.get_mut(&split).and_then(|e| e.popup.as_mut()) {
                    popup.scroll_by(rows);
                    cx.notify();
                }
            }));
        for (i, loaded) in &popup.shown {
            let Some(item) = popup.items.get(*i) else {
                continue;
            };
            let i = *i;
            let mut row = div()
                .id(("completion", i))
                .h(px(POPUP_ROW_HEIGHT))
                .w_full()
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(4.0))
                .rounded(px(3.0))
                .cursor_pointer()
                .when(i == popup.selected, |row| row.bg(selected_bg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(popup) = this.inputs.get_mut(&split).and_then(|e| e.popup.as_mut())
                    {
                        popup.selected = i;
                    }
                    this.accept_popup(split, cx);
                }));
            if item.emote.is_some() {
                let mut holder = div().flex_none().h(px(size)).w(px(size));
                if let Some(loaded) = loaded {
                    let aspect = loaded.size[0] / loaded.size[1].max(1.0);
                    holder = holder
                        .w(px(size * aspect))
                        .child(img(loaded.image.clone()).id(("image", i)).size_full());
                }
                row = row.child(holder);
            }
            panel = panel.child(
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(item.text.clone())),
                ),
            );
        }
        Some(
            div()
                .absolute()
                .bottom(px(4.0))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(panel),
        )
    }

    /// `ChannelView::setInputReply`: the next message from `split`
    /// answers the message with this id.
    pub(super) fn set_input_reply(
        &mut self,
        split: SplitId,
        message_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // In a multi-channel split the message's chat becomes the one it
        // sends to, so the reply goes where its parent is.
        let name = self.message_channel(split, message_id);
        if let (Some(name), Some(split)) = (&name, self.split_mut(split))
            && merged::set_context(split, name)
        {
            self.session.save_layout();
            self.sync_views(cx);
        }
        let message = self
            .split_by_id(split)
            .and_then(|split| self.merged.message(split, &self.session.state, message_id));
        let Some(message) = message else {
            return;
        };
        let target = ReplyTo {
            id: message_id.to_owned(),
            display_name: message.sender.display_name.to_string(),
            text: message.text.trim().to_owned(),
            color: message.name_color,
            navigated: false,
        };
        // From a dialog, its tab may not have been shown yet.
        self.show_split(split, cx);
        self.set_reply(split, Some(target), cx);
        self.focus_split_input(split, window, cx);
    }

    /// Puts the keys in `split`'s input, `window` being the one it is in or
    /// a dialog's.
    pub(super) fn focus_split_input(
        &mut self,
        split: SplitId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.inputs.get(&split) else {
            return;
        };
        let handle = entry.input.read(cx).focus_handle(cx);
        let here = window.window_handle();
        if !self.dialogs.open.values().any(|o| o.window == Some(here)) {
            window.focus(&handle, cx);
            return;
        }
        self.focus_split_window(split, cx);
    }

    /// Whether a reply is being written in `window`, whose box then keeps the
    /// keys: a click on a message there takes them away.
    pub(super) fn stay_in_reply(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let here = Some(window.window_handle());
        let mut open = self.dialogs.open.values_mut();
        let Some(open) = open.find(|open| open.window == here) else {
            return false;
        };
        let Dialog::Thread(thread) = &mut open.dialog else {
            return false;
        };
        let writing = thread.is_writing(cx);
        if writing {
            thread.focus_input();
            cx.notify();
        }
        writing
    }

    /// Puts the keys in `split`'s input from a dialog's window: the window
    /// the split is in comes to the front and takes them on its next draw.
    pub(super) fn focus_split_window(&mut self, split: SplitId, cx: &mut Context<Self>) {
        // With its tab, or the split shown there would get what is typed
        // next and send it to another chat.
        let Some(window) = self.show_split(split, cx) else {
            return;
        };
        self.focus_split = Some(split);
        self.focus_input = true;
        self.raise_window(window, cx);
        cx.notify();
    }

    /// The id of the message `split`'s reply was walked to with
    /// Ctrl+Up/Down, which its chat outlines.
    pub(super) fn navigated_reply(&self, split: SplitId) -> Option<&str> {
        let reply = self.inputs.get(&split)?.reply.as_ref()?;
        reply.navigated.then_some(reply.id.as_str())
    }

    /// `selectReplyTarget`: Ctrl+Up / Ctrl+Down walk the replyable
    /// messages (`ChannelView::navigateReplyTarget`). Past the newest
    /// one the reply ends.
    fn navigate_reply_target(&mut self, split: SplitId, older: bool, cx: &mut Context<Self>) {
        let current = self
            .inputs
            .get(&split)
            .and_then(|entry| entry.reply.as_ref())
            .map(|reply| reply.id.clone());
        let Some((messages, channel)) = self
            .split_by_id(split)
            .and_then(|split| self.merged.repliable(split, &self.session.state))
        else {
            return;
        };
        let target = chatterino_core::threads::find_reply_target(
            messages.into_iter(),
            current.as_deref(),
            older,
            |m| channel.thread_of(m).map(|t| &*t.root),
        )
        .and_then(|message| {
            Some((
                message.seq,
                ReplyTo {
                    id: message.id.as_ref()?.to_string(),
                    display_name: message.sender.display_name.to_string(),
                    text: message.text.trim().to_owned(),
                    color: message.name_color,
                    navigated: true,
                },
            ))
        });
        match target {
            Some((seq, target)) => {
                // The chat shows the message picked, unless it already
                // does.
                if let Some(view) = self.splits.get(&split)
                    && let Some(row) = view.index.find(seq)
                {
                    let viewport = view.list.viewport_bounds();
                    let visible = view.list.bounds_for_item(row).is_some_and(|bounds| {
                        bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom()
                    });
                    if !visible {
                        let following = view.list.is_following_tail();
                        // A list that follows its tail would scroll
                        // right back.
                        view.list.pause_following_tail();
                        view.list.scroll_to_reveal_item(row);
                        if following && let Some(entry) = self.inputs.get_mut(&split) {
                            entry.return_to_latest = true;
                        }
                    }
                }
                self.set_reply(split, Some(target), cx);
            }
            None if !older && current.is_some() => self.set_reply(split, None, cx),
            None => {}
        }
    }

    /// Once a reply picked with Ctrl+Up/Down has ended, however it did,
    /// a chat that left the newest messages for it goes back to them.
    pub(super) fn settle_reply_scroll(&mut self) {
        for (split, entry) in &mut self.inputs {
            let navigating = entry.reply.as_ref().is_some_and(|reply| reply.navigated);
            if navigating || !std::mem::take(&mut entry.return_to_latest) {
                continue;
            }
            if let Some(view) = self.splits.get(split) {
                // Past the end: the list clamps it and follows again.
                view.list.scroll_to(ListOffset {
                    item_ix: usize::MAX,
                    offset_in_item: px(0.0),
                });
            }
        }
    }

    /// `SplitInput::setReply`; `None` ends the reply.
    pub(super) fn set_reply(
        &mut self,
        split: SplitId,
        target: Option<ReplyTo>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.inputs.get_mut(&split) else {
            return;
        };
        let old = entry.reply.take().map(|r| r.prefix());
        let new = target.as_ref().map(ReplyTo::prefix);
        if old.is_some() || new.is_some() {
            entry.input.update(cx, |input, cx| {
                let text = reply_text(input.text(), old.as_deref(), new.as_deref());
                input.set_text_and_cursor(&text, usize::MAX, cx);
            });
            entry.tab = None;
        }
        entry.reply = target;
        cx.notify();
        // The text changed without a key.
        self.update_popup(split, cx);
    }

    /// The "Replying to @name" line above the input and its cancel
    /// button (`SplitInput`'s `replyWrapper`).
    pub(super) fn reply_bar(&self, split: SplitId, cx: &mut Context<Self>) -> Option<Div> {
        let reply = self.inputs.get(&split)?.reply.as_ref()?;
        let splits = &self.theme.splits;
        let [r, g, b] = reply.color;
        let name_color = gpui::rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b));
        let quote = div()
            .w_full()
            .flex()
            .gap_x(px(4.0))
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .text_color(name_color)
                    .child(SharedString::from(format!("{}:", reply.display_name))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(reply.text.clone())),
            );
        let cancel = div()
            .id(("cancel-reply", split))
            .px(px(4.0))
            .cursor_pointer()
            .child("\u{00d7}")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_reply(split, None, cx);
            }));
        let top = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .child(SharedString::from(format!(
                "Replying to @{}",
                reply.display_name
            )))
            .child(cancel);
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .flex_none()
                .px(px(8.0))
                .pt(px(4.0))
                .text_size(px(11.0))
                .text_color(theme_color(splits.header.text))
                .bg(theme_color(splits.input.background))
                .child(top)
                .child(quote),
        )
    }

    /// `SplitInput::postMessageSend`: the sent line joins the history.
    pub(super) fn sent(&mut self, split: SplitId, text: &str) {
        if let Some(entry) = self.inputs.get_mut(&split) {
            entry.history.push(text);
            entry.history.clear_draft();
            entry.tab = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_prefix_comes_and_goes() {
        assert_eq!(reply_text("", None, Some("@Bob")), "@Bob ");
        assert_eq!(reply_text("hi", None, Some("@Bob")), "@Bob hi ");
        // Already mentioned: not doubled.
        assert_eq!(reply_text("@Bob, hi", None, Some("@Bob")), "@Bob hi ");
        assert_eq!(
            reply_text("@Bobby hi", None, Some("@Bob")),
            "@Bob @Bobby hi "
        );
        // A new target replaces the old one's name.
        assert_eq!(reply_text("@Bob hi", Some("@Bob"), Some("@Al")), "@Al hi ");
        assert_eq!(reply_text("@Bob hi", Some("@Bob"), None), "hi");
    }

    #[test]
    fn reply_ends_when_its_prefix_is_edited_away() {
        let reply = ReplyTo {
            id: "1".to_owned(),
            display_name: "Bob".to_owned(),
            text: String::new(),
            color: [0; 3],
            navigated: false,
        };
        assert!(reply.kept_by("@Bob"));
        assert!(reply.kept_by("@Bob hi"));
        assert!(!reply.kept_by("@Bobby hi"));
        assert!(!reply.kept_by("Bob hi"));
        assert_eq!(reply.message("@Bob hi there"), "hi there");
        assert_eq!(reply.message("@Bob"), "");
    }

    fn list(rows: usize) -> Popup {
        let item = PopupItem {
            text: String::new(),
            insertion: String::new(),
            emote: None,
        };
        Popup {
            kind: CompletionKind::Emote,
            items: vec![item; rows],
            selected: 0,
            scroll: 0.0,
            shown: Vec::new(),
        }
    }

    #[test]
    fn the_list_scrolls_with_its_selection() {
        let mut popup = list(20);
        for _ in 0..7 {
            popup.pick_next(false);
        }
        assert_eq!((popup.selected, popup.first_row()), (7, 0));
        popup.pick_next(false);
        assert_eq!((popup.selected, popup.first_row()), (8, 1));
        // Going back up, it stays until the picked row would leave it.
        for _ in 0..7 {
            popup.pick_next(true);
        }
        assert_eq!((popup.selected, popup.first_row()), (1, 1));
        popup.pick_next(true);
        assert_eq!((popup.selected, popup.first_row()), (0, 0));
        // Round to the last row and back to the first.
        popup.pick_next(true);
        assert_eq!((popup.selected, popup.first_row()), (19, 12));
        popup.pick_next(false);
        assert_eq!((popup.selected, popup.first_row()), (0, 0));
    }

    /// Issue 227: the list went back to the picked row.
    #[test]
    fn the_wheel_scrolls_the_list_without_picking() {
        let mut popup = list(20);
        popup.scroll_by(3.0);
        assert_eq!((popup.selected, popup.first_row()), (0, 3));
        popup.scroll_by(0.4);
        assert_eq!(popup.first_row(), 3);
        popup.scroll_by(0.4);
        assert_eq!(popup.first_row(), 4);
        popup.scroll_by(100.0);
        assert_eq!(popup.first_row(), 12);
        popup.scroll_by(-100.0);
        assert_eq!(popup.first_row(), 0);
        // The keys go on from the picked row and show it again.
        popup.scroll_by(100.0);
        popup.pick_next(false);
        assert_eq!((popup.selected, popup.first_row()), (1, 1));
        // Fewer rows than fit: nothing to scroll.
        let mut short = list(3);
        short.scroll_by(5.0);
        assert_eq!(short.first_row(), 0);
    }
}
