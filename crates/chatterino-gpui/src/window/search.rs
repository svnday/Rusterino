//! The search popup (`SearchPopup`), in a window of its own: a snapshot
//! of one split's messages (Ctrl+F, "Search…") or of every split of the
//! main window (Ctrl+Shift+F), filtered as the query is typed. The query
//! language (`from:`, `in:`, `has:link`, `is:sub`, `regex:` …) is
//! `chatterino_core::search`, as in the egui renderer.

use std::sync::Arc;

use chatterino_core::layout::SplitId;
use chatterino_core::{Message, search};
use chatterino_settings::keys;
use gpui::{
    AnyElement, Context, Entity, Focusable, ListAlignment, ListState, SharedString, Subscription,
    Window, div, list, prelude::*, px,
};

use super::ChatWindow;
use super::dialogs::Dialog;
use super::selection::LocalSelection;
use crate::input::{Cancelled, ChatInput, InputEvent};
use crate::message::theme_color;

const SEARCH_SIZE: (f32, f32) = (400.0, 600.0);

pub(super) struct SearchDialog {
    title: String,
    /// The split it searches, if one.
    split: Option<SplitId>,
    /// What was searched: the sources' messages when it opened, oldest
    /// first, shared with their channels.
    snapshot: Vec<Arc<Message>>,
    /// Whether they came from more than one channel.
    multi: bool,
    /// The messages that match the query.
    results: Vec<Arc<Message>>,
    list: ListState,
    query: Entity<ChatInput>,
    /// The query the results are for.
    searched: Option<String>,
    focus: bool,
    selection: LocalSelection,
    _events: [Subscription; 2],
}

impl SearchDialog {
    pub(super) fn messages(&self) -> super::dialog_messages::Messages<'_> {
        super::dialog_messages::Messages {
            selection: &self.selection,
            shown: &self.results,
            split: self.split,
            channel: None,
            hide_reply_context: false,
        }
    }

    pub(super) fn selection_mut(&mut self) -> &mut LocalSelection {
        &mut self.selection
    }

    pub(super) fn title(&self) -> String {
        self.title.clone()
    }
}

impl ChatWindow {
    /// `Split::showSearch`: `Some(split)` searches that split, `None`
    /// every split of the main window except AutoMod ones.
    // Reached from the hotkeys and the split menu.
    pub fn open_search(&mut self, split: Option<SplitId>, cx: &mut Context<Self>) {
        let channels: Vec<String> = self
            .session
            .layout
            .windows
            .iter()
            .filter(|window| split.is_some() || window.main)
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .filter(|s| match split {
                Some(id) => s.id == id,
                None => s.kind != "automod" && s.kind != "activity",
            })
            .flat_map(super::notebook::split_channels)
            .collect();
        let mut names: Vec<String> = Vec::new();
        let mut sources: Vec<Vec<Arc<Message>>> = Vec::new();
        for name in channels {
            if names.contains(&name) {
                continue;
            }
            let Some(channel) = self.session.state.channel(&name) else {
                continue;
            };
            // Including what the channel keeps on disk.
            let mut all = Vec::new();
            channel.for_each_message(&mut |m| all.push(Arc::clone(m)));
            sources.push(all);
            names.push(name);
        }
        if names.is_empty() {
            return;
        }
        let slices: Vec<&[Arc<Message>]> = sources.iter().map(Vec::as_slice).collect();
        let snapshot = search::snapshot(&slices);
        let id = self.dialogs.next_id();
        let colors = self.input_colors();
        let query = cx.new(|cx| ChatInput::new(colors, cx));
        // Typing redraws the results.
        let edited = cx.subscribe(&query, move |this, _, event: &InputEvent, cx| match event {
            InputEvent::Edited => cx.notify(),
            // Nothing selected in the box: the results' selection.
            InputEvent::Copy => this.copy_dialog_selection(id, cx),
            _ => {}
        });
        // The "delete" popup hotkey (Escape) closes it.
        let cancelled = cx.subscribe(&query, move |this, _, _: &Cancelled, cx| {
            this.close_dialog(id, cx);
        });
        let list = ListState::new(0, ListAlignment::Bottom, px(200.0));
        list.set_follow_mode(gpui::FollowMode::Tail);
        let dialog = SearchDialog {
            title: search::window_title(&names),
            multi: names.len() > 1,
            snapshot,
            results: Vec::new(),
            list,
            query,
            searched: None,
            split,
            focus: true,
            selection: LocalSelection::default(),
            _events: [edited, cancelled],
        };
        self.open_dialog(id, Dialog::Search(Box::new(dialog)), SEARCH_SIZE, cx);
    }

    pub(super) fn render_search(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.style.pixels_per_point = window.scale_factor();
        let hide_similar = self.session.settings.get(&keys::HIDE_SIMILAR);
        let Some(Dialog::Search(dialog)) = self.dialogs.get_mut(id) else {
            return div().into_any_element();
        };
        // `SearchPopup::search`: the results follow the query.
        let query = dialog.query.read(cx).text().trim().to_owned();
        if dialog.searched.as_deref() != Some(query.as_str()) {
            let predicates = search::parse_predicates(&query);
            let multi = dialog.multi;
            dialog.results = dialog
                .snapshot
                .iter()
                .filter(|m| !(hide_similar && m.similar) && search::matches(&predicates, m))
                .enumerate()
                .map(|(n, m)| {
                    // Several channels' messages share numbers: number
                    // them by place.
                    if multi {
                        let mut renumbered = (**m).clone();
                        renumbered.seq = n as u64;
                        Arc::new(renumbered)
                    } else {
                        Arc::clone(m)
                    }
                })
                .collect();
            dialog.selection = LocalSelection::default();
            dialog.list.reset(dialog.results.len());
            dialog.searched = Some(query);
        }
        if std::mem::take(&mut dialog.focus) {
            window.focus(&dialog.query.focus_handle(cx), cx);
        }
        let Some(Dialog::Search(dialog)) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return div().into_any_element();
        };
        let border = theme_color(self.theme.splits.header.border);
        let empty = dialog.results.is_empty();
        let query_empty = dialog.searched.as_deref().is_none_or(str::is_empty);
        let input = div()
            .flex_none()
            .relative()
            .m(px(6.0))
            .px(px(6.0))
            .py(px(4.0))
            .border_1()
            .border_color(border)
            .bg(theme_color(self.theme.splits.input.background))
            .font_family(self.style.font.clone())
            .text_size(self.style.font_size)
            .child(dialog.query.clone())
            .when(query_empty, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(6.0))
                        .top(px(4.0))
                        .text_color(theme_color(
                            self.theme.messages.text_colors.chat_placeholder,
                        ))
                        .child("Type to search"),
                )
            });
        let this = cx.weak_entity();
        let results = if empty {
            div()
                .flex_1()
                .flex()
                .justify_center()
                .pt(px(8.0))
                .text_color(theme_color(self.theme.messages.text_colors.system))
                .child(SharedString::from("No messages found"))
                .into_any_element()
        } else {
            self.selectable_messages(
                id,
                div().id(("search-results", id)).flex_1().overflow_hidden(),
                cx,
            )
            .font_family(self.style.font.clone())
            .text_size(self.style.font_size)
            .child(
                list(dialog.list.clone(), move |index, _, cx| {
                    this.upgrade().map_or_else(
                        || div().into_any_element(),
                        |this| this.update(cx, |this, cx| this.dialog_row(id, index, cx)),
                    )
                })
                .size_full(),
            )
            .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme_color(self.theme.messages.backgrounds.regular))
            .text_color(theme_color(self.theme.messages.text_colors.regular))
            .child(input)
            .child(results)
            .into_any_element()
    }
}
