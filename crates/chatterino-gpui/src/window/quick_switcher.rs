//! The quick switcher (Ctrl+K, `QuickSwitcherPopup`): jump to a tab or
//! split by its channel or title, or open a channel in a new tab or
//! popup. Drawn over the window it was opened in; its suggestions come
//! from `chatterino_core::quick_switcher`, as in egui.

use chatterino_core::quick_switcher::{Item, TabEntry, suggestions};
use chatterino_session::add_chat::typed_chat;
use chatterino_session::user_card::CardAction;
use gpui::{
    Context, Div, Entity, Focusable, MouseButton, SharedString, Subscription, Window, div,
    prelude::*, px, rgba,
};

use super::ChatWindow;
use crate::input::{Cancelled, ChatInput, InputEvent, Submit};
use crate::message::theme_color;

pub(super) struct QuickSwitcher {
    /// The window (uid) it shows in, whose tabs it lists.
    pub(super) window: u64,
    input: Entity<ChatInput>,
    /// The highlighted row.
    selected: usize,
    /// The text the rows are for; the highlight goes back to the first
    /// row when it changes.
    text: String,
    focus: bool,
    _events: [Subscription; 3],
}

impl ChatWindow {
    /// Opens the quick switcher, or gives it the keys if it is open.
    // Reached from the hotkeys.
    pub fn open_quick_switcher(&mut self, cx: &mut Context<Self>) {
        let window = self.window().uid.0;
        if let Some(switcher) = &mut self.dialogs.switcher
            && switcher.window == window
        {
            switcher.focus = true;
            cx.notify();
            return;
        }
        // One overlay at a time.
        self.prompt = None;
        self.dialogs.picker = None;
        let input = cx.new(|cx| ChatInput::new(self.input_colors(), cx));
        // The field empties itself before it says what it held.
        let submitted = cx.subscribe(&input, |this, _, Submit(text), cx| {
            let selected = this.dialogs.switcher.as_ref().map(|s| s.selected);
            if let Some(selected) = selected {
                let text = text.clone();
                this.choose_switcher_item(&text, selected, cx);
            }
        });
        let cancelled = cx.subscribe(&input, |this, _, _: &Cancelled, cx| {
            this.close_quick_switcher(cx);
        });
        let keys = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            // Up and Shift+Tab go up, Down and Tab down, round the list.
            let step = match *event {
                InputEvent::History(true) | InputEvent::Complete(false) => -1,
                InputEvent::History(false) | InputEvent::Complete(true) => 1,
                _ => return,
            };
            let text = this
                .dialogs
                .switcher
                .as_ref()
                .map(|s| s.input.read(cx).text().to_owned())
                .unwrap_or_default();
            let count = this.switcher_items(&text).len().max(1);
            if let Some(switcher) = &mut this.dialogs.switcher {
                switcher.selected =
                    (switcher.selected as isize + step).rem_euclid(count as isize) as usize;
                cx.notify();
            }
        });
        self.dialogs.switcher = Some(QuickSwitcher {
            window,
            input,
            selected: 0,
            text: String::new(),
            focus: true,
            _events: [submitted, cancelled, keys],
        });
        cx.notify();
    }

    fn close_quick_switcher(&mut self, cx: &mut Context<Self>) {
        if self.dialogs.switcher.take().is_some() {
            self.focus_input = true;
            cx.notify();
        }
    }

    /// The current window's tabs, as the switcher sees them.
    fn switcher_tabs(&self) -> Vec<TabEntry> {
        self.window().tabs.iter().map(TabEntry::from_tab).collect()
    }

    /// Whether the quick switcher or the channel picker has the keys of
    /// the current window.
    pub(super) fn overlay_open(&self) -> bool {
        let here = Some(self.window().uid.0);
        let dialogs = &self.dialogs;
        dialogs.switcher.as_ref().map(|s| s.window) == here
            || dialogs.picker.as_ref().map(|p| p.window) == here
    }

    /// The rows for `text`.
    fn switcher_items(&self, text: &str) -> Vec<Item> {
        let tabs = self.switcher_tabs();
        let history = self.visited_tabs();
        let current = self.window().tabs.get(self.selected_tab()).map(|t| t.uid.0);
        suggestions(&tabs, &history, current, text)
    }

    fn choose_switcher_item(&mut self, text: &str, index: usize, cx: &mut Context<Self>) {
        let Some(item) = self.switcher_items(text).get(index).cloned() else {
            return;
        };
        self.dialogs.switcher = None;
        self.focus_input = true;
        match item {
            Item::Switch { tab, split } => {
                let index = self.window().tabs.iter().position(|t| t.uid.0 == tab);
                if let Some(index) = index {
                    self.select_tab(index, cx);
                    if split.is_some() {
                        self.focus_split = split;
                    }
                }
            }
            Item::NewTab(name) => {
                if let Some(channel) = typed_chat(&name) {
                    self.card_action(CardAction::OpenChannelInTab(channel), cx);
                }
            }
            Item::MoveToGroup { tab, group } => self.set_tab_group(tab, Some(group), cx),
            Item::NewPopup(name) => {
                if let Some(channel) = typed_chat(&name) {
                    self.card_action(CardAction::OpenChannelInPopup(channel), cx);
                }
            }
        }
        cx.notify();
    }

    /// The switcher over the top of the window being drawn, if it is in
    /// it, and the keys to its text field when it just opened.
    pub(super) fn quick_switcher_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let here = self.window().uid.0;
        let switcher = self.dialogs.switcher.as_ref();
        let text = switcher
            .filter(|s| s.window == here)?
            .input
            .read(cx)
            .text()
            .to_owned();
        let items = self.switcher_items(&text);
        let tabs = self.switcher_tabs();
        let switcher = self.dialogs.switcher.as_mut()?;
        if std::mem::take(&mut switcher.focus) {
            window.focus(&switcher.input.focus_handle(cx), cx);
            self.focus_input = false;
        }
        if text != switcher.text {
            switcher.text = text.clone();
            switcher.selected = 0;
        }
        switcher.selected = switcher.selected.min(items.len().saturating_sub(1));
        let selected = switcher.selected;
        let splits = &self.theme.splits;
        let field = div()
            .relative()
            .w_full()
            .px(px(6.0))
            .py(px(5.0))
            .rounded(px(3.0))
            .bg(theme_color(splits.input.background))
            .font_family(self.style.font.clone())
            .text_size(self.style.font_size)
            .line_height(self.style.font_size * 1.3)
            .child(switcher.input.clone())
            .when(text.is_empty(), |field| {
                field.child(
                    div()
                        .absolute()
                        .left(px(8.0))
                        .top(px(5.0))
                        .text_color(theme_color(self.theme.messages.text_colors.system))
                        .child("Jump to a channel or open a new one"),
                )
            });
        let highlight = theme_color(self.theme.messages.selection);
        let rows = items.iter().enumerate().map(|(i, item)| {
            div()
                .id(("switcher-item", i))
                .px(px(6.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .cursor_pointer()
                .whitespace_nowrap()
                .overflow_hidden()
                .when(i == selected, |row| row.bg(highlight))
                .hover(|row| row.bg(highlight))
                .on_click({
                    let text = text.clone();
                    cx.listener(move |this, _, _, cx| this.choose_switcher_item(&text, i, cx))
                })
                .child(SharedString::from(item.label(&tabs)))
        });
        let panel = div()
            .w(px(420.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(8.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(theme_color(splits.header.border))
            .bg(theme_color(splits.header.background))
            .text_size(px(13.0))
            .text_color(theme_color(splits.header.text))
            // A click in the panel doesn't close it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(field)
            .children(rows);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                // Clear of the title bar, which is drawn over it.
                .pt(px(
                    (super::title_bar::title_height(self.style.zoom) + 50.0).max(80.0)
                ))
                .bg(rgba(0x0000_0040))
                .occlude()
                // A click outside closes it, as in egui.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.close_quick_switcher(cx)),
                )
                .child(panel),
        )
    }
}
