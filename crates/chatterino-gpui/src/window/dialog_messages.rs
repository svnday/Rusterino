//! Messages inside dialogs (the reply thread, search results, a user
//! card's history) behave like a split's chat: dragging selects text,
//! Ctrl+C copies it, and a right click opens the message's menu. egui
//! draws all of them with the same `ChatView`; here each dialog's list
//! shares these helpers instead.

use std::ops::Range;
use std::sync::Arc;

use chatterino_core::Message;
use chatterino_core::layout::SplitId;
use chatterino_core::multi_channel::Marks;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, Stateful, Window, prelude::*,
};

use super::ChatWindow;
use super::dialogs::Dialog;
use super::selection::LocalSelection;
use crate::message::{Assets, ChatAction, OnAction, message_row};

/// What a dialog's message list needs: where its messages are, who
/// they belong to, and its selection.
pub(super) struct Messages<'a> {
    pub(super) selection: &'a LocalSelection,
    pub(super) list: &'a ListState,
    pub(super) shown: &'a [Arc<Message>],
    /// The split clicks act in.
    pub(super) split: Option<SplitId>,
    /// The channel the rows are drawn for; a message's own when `None`.
    pub(super) channel: Option<&'a str>,
    /// How the rows say which chat they are from, where they are from
    /// several.
    pub(super) marks: Option<Marks>,
    /// A thread's replies don't say what they reply to.
    pub(super) hide_reply_context: bool,
}

impl Dialog {
    pub(super) fn messages(&self) -> Option<Messages<'_>> {
        match self {
            Self::Thread(thread) => Some(thread.messages()),
            Self::Search(search) => Some(search.messages()),
            Self::UserCard(card) => Some(card.messages()),
            Self::ChatterList(_) | Self::Followed(_) => None,
        }
    }

    /// Whether its messages can be answered: not in a search or a reply
    /// thread (`ChannelView::canReplyToMessages`).
    pub(super) fn can_reply(&self) -> bool {
        matches!(self, Self::UserCard(_))
    }

    pub(super) fn selection_mut(&mut self) -> Option<&mut LocalSelection> {
        match self {
            Self::Thread(thread) => Some(thread.selection_mut()),
            Self::Search(search) => Some(search.selection_mut()),
            Self::UserCard(card) => Some(card.selection_mut()),
            Self::ChatterList(_) | Self::Followed(_) => None,
        }
    }
}

impl ChatWindow {
    /// The selected items of dialog `id`'s row at `index`.
    fn dialog_selected_items(&self, id: u64, index: usize) -> Option<Range<usize>> {
        let dialog = self.dialogs.open.get(&id).map(|o| &o.dialog)?;
        let messages = dialog.messages()?;
        messages.selection.items(messages.shown, index)
    }

    /// Dialog `id`'s message at `index`, drawn like a split's row, with
    /// its clicks, selection and layout reporting.
    pub(super) fn dialog_row(
        &mut self,
        id: u64,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(dialog) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return gpui::div().into_any_element();
        };
        let Some(messages) = dialog.messages() else {
            return gpui::div().into_any_element();
        };
        let Some(message) = messages.shown.get(index).cloned() else {
            return gpui::div().into_any_element();
        };
        let channel = messages
            .channel
            .map_or_else(|| message.channel.to_string(), str::to_owned);
        let hide_reply_context = messages.hide_reply_context;
        let marks = messages.marks;
        let split = messages.split;
        let on_layout = messages.selection.on_layout();
        let selection = self.dialog_selected_items(id, index);
        let on_action = Self::dialog_on_action(id, split, cx);
        let mut assets = Assets {
            on_action: &on_action,
            on_layout: Some(&on_layout),
            selection,
            can_reply: false,
            images: &mut self.images,
            badges: &self.session.emotes.badges,
            channel: &channel,
            marks,
            shown_items: None,
        };
        let reply_context =
            hide_reply_context.then(|| std::mem::replace(&mut self.style.reply_context, false));
        let row = message_row(message.seq, &message, &self.style, &mut assets);
        if let Some(reply_context) = reply_context {
            self.style.reply_context = reply_context;
        }
        row
    }

    /// The rows' heights changed.
    pub(super) fn remeasure_dialogs(&self) {
        for open in self.dialogs.open.values() {
            if let Some(messages) = open.dialog.messages() {
                messages.list.remeasure();
            }
        }
    }

    /// Wraps a dialog's message list, each time it is drawn: dragging
    /// over it selects.
    pub(super) fn selectable_messages(
        &self,
        id: u64,
        list: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let dialog = self.dialogs.open.get(&id).map(|o| &o.dialog);
        if let Some(messages) = dialog.and_then(Dialog::messages) {
            messages.selection.forget_rows();
        }
        list.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if let Some(selection) = this.dialogs.get_mut(id).and_then(Dialog::selection_mut) {
                    selection.press(event.position, event.click_count);
                    cx.notify();
                }
            }),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            let held = event.pressed_button == Some(MouseButton::Left);
            if let Some(selection) = this.dialogs.get_mut(id).and_then(Dialog::selection_mut)
                && selection.drag(event.position, held)
            {
                cx.notify();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| this.dialog_selection_end(id, cx)),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| this.dialog_selection_end(id, cx)),
        )
    }

    fn dialog_selection_end(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(selection) = self.dialogs.get_mut(id).and_then(Dialog::selection_mut) {
            selection.release();
            cx.notify();
        }
    }

    /// Whether dialog `id` has text selected: a click that ends a drag
    /// selects and does nothing else.
    pub(super) fn dialog_has_selection(&self, id: u64) -> bool {
        self.dialogs
            .open
            .get(&id)
            .and_then(|o| o.dialog.messages())
            .is_some_and(|m| m.selection.blocks_click())
    }

    /// Dialog `id`'s selected text, one message per line.
    pub(super) fn dialog_selected_text(
        &mut self,
        id: u64,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let dialog = self.dialogs.open.get(&id).map(|o| &o.dialog)?;
        let messages = dialog.messages()?;
        if messages.selection.is_empty() {
            return None;
        }
        let channel = messages
            .channel
            .or_else(|| messages.shown.first().map(|m| &*m.channel))
            .unwrap_or_default()
            .to_owned();
        let hide_reply_context = messages.hide_reply_context;
        let marks = messages.marks;
        let split = messages.split;
        let on_action: OnAction = Self::dialog_on_action(id, split, cx);
        let mut assets = Assets {
            on_action: &on_action,
            on_layout: None,
            selection: None,
            can_reply: false,
            images: &mut self.images,
            badges: &self.session.emotes.badges,
            channel: &channel,
            marks,
            shown_items: None,
        };
        let reply_context =
            hide_reply_context.then(|| std::mem::replace(&mut self.style.reply_context, false));
        let dialog = self.dialogs.open.get(&id).map(|o| &o.dialog)?;
        let messages = dialog.messages()?;
        let text = messages
            .selection
            .text(messages.shown, &self.style, &mut assets);
        if let Some(reply_context) = reply_context {
            self.style.reply_context = reply_context;
        }
        text
    }

    /// Ctrl+C in a dialog: its selected messages.
    pub(super) fn copy_dialog_selection(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(text) = self.dialog_selected_text(id, cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Where clicks in dialog `id`'s messages go. Links, names and
    /// threads act in `split` (else the selected split); a right click
    /// opens the message's menu in the dialog's own window; the rest
    /// (replies, mentions, jumps) goes to the split's window.
    pub(super) fn dialog_on_action(
        id: u64,
        split: Option<SplitId>,
        cx: &mut Context<Self>,
    ) -> OnAction {
        let this = cx.weak_entity();
        std::rc::Rc::new(move |action, window, cx| {
            if matches!(action, ChatAction::Expand(_)) {
                return;
            }
            if let Some(this) = this.upgrade() {
                this.update(cx, |this, cx| {
                    this.dialog_chat_action(id, split, action, window, cx);
                });
            }
        })
    }

    fn dialog_chat_action(
        &mut self,
        id: u64,
        split: Option<SplitId>,
        action: ChatAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use chatterino_session::commands::CommandHost;
        let menu = matches!(action, ChatAction::Menu { .. });
        // The click that ends a drag selects and does nothing else.
        if !menu && self.dialog_has_selection(id) {
            return;
        }
        let Some(split) = split.or_else(|| CommandHost::main_selected_split(self)) else {
            return;
        };
        if let ChatAction::Menu { seq, link, images } = action {
            self.open_dialog_menu(id, split, seq, link, &images, window, cx);
            return;
        }
        self.run_chat_action(split, action, window, cx);
    }
}
