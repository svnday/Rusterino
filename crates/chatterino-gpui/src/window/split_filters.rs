//! Split filters (`FilterSet`) and "hide similar messages" in the chat,
//! and the split menu's "Set filters" picker (`SelectChannelFiltersDialog`).

use chatterino_core::filters::{FilterRecord, records_from_json};
use chatterino_core::layout::{Split, SplitId};
use chatterino_session::split_filters::SplitFilter;
use chatterino_settings::{Settings, keys};
use gpui::{Context, Div, SharedString, Subscription, div, prelude::*, px, rgba};

use super::ChatWindow;
use crate::message::theme_color;

#[derive(Default)]
pub(super) struct SplitFilters {
    /// The saved filters (Settings > Filters).
    records: Vec<FilterRecord>,
    picker: Option<Picker>,
}

/// The open "Select filters" box.
struct Picker {
    split: SplitId,
    /// The window (uid) it shows in.
    window: u64,
    /// The ticked filter ids.
    selection: Vec<String>,
    _keys: Subscription,
}

/// What `split` filters with. A free function so the caller can keep
/// other fields of the window borrowed mutably.
pub(super) fn split_filter<'a>(
    filters: &'a SplitFilters,
    settings: &Settings,
    me: Option<&'a str>,
    settings_generation: u64,
    split: &'a Split,
    live: bool,
    connection: chatterino_core::connection_messages::ConnectionHiding,
) -> SplitFilter<'a> {
    SplitFilter {
        records: &filters.records,
        filters: &split.filters,
        exclude_self: settings.get(&keys::EXCLUDE_USER_MESSAGES_FROM_FILTER),
        me,
        live,
        hide_similar: settings.get(&keys::HIDE_SIMILAR),
        settings_generation,
        connection,
    }
}

impl ChatWindow {
    /// Reads the saved filters again, after any settings change.
    pub(super) fn load_split_filters(&mut self) {
        self.split_filters.records =
            records_from_json(self.session.settings.get_raw(keys::FILTER_RECORDS));
    }

    /// "Set filters" in the split menu.
    pub(super) fn open_filter_picker(&mut self, split: SplitId, cx: &mut Context<Self>) {
        let Some(found) = self.split_by_id(split) else {
            return;
        };
        let selection = found.filters.clone();
        let this = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let key = &event.keystroke;
            if key.modifiers.modified() {
                return;
            }
            let ok = match key.key.as_str() {
                "escape" => false,
                "enter" => true,
                _ => return,
            };
            let mine = this
                .update(cx, |this, _| {
                    this.split_filters
                        .picker
                        .as_ref()
                        .is_some_and(|p| p.window == this.window().uid.0)
                })
                .unwrap_or(false);
            if mine {
                cx.stop_propagation();
                this.update(cx, |this, cx| this.close_filter_picker(ok, cx))
                    .ok();
            }
        });
        self.close_menu(cx);
        self.split_filters.picker = Some(Picker {
            split,
            window: self.window().uid.0,
            selection,
            _keys: keys,
        });
        cx.notify();
    }

    /// Closes the picker; with `ok`, the split gets the ticked filters.
    fn close_filter_picker(&mut self, ok: bool, cx: &mut Context<Self>) {
        let Some(picker) = self.split_filters.picker.take() else {
            return;
        };
        if ok && let Some(split) = self.split_mut(picker.split) {
            split.filters = picker.selection;
            self.session.save_layout();
            self.sync_views(cx);
        }
        cx.notify();
    }

    fn toggle_picked_filter(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.split_filters.picker {
            if picker.selection.iter().any(|s| s.eq_ignore_ascii_case(id)) {
                picker.selection.retain(|s| !s.eq_ignore_ascii_case(id));
            } else {
                picker.selection.push(id.to_owned());
            }
        }
        cx.notify();
    }

    /// The picker, if it is in the window being drawn.
    pub(super) fn filter_picker_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let picker = self.split_filters.picker.as_ref()?;
        if picker.window != self.window().uid.0 {
            return None;
        }
        let splits = &self.theme.splits;
        let border = theme_color(splits.header.border);
        let hover = theme_color(splits.input.background);
        let text = theme_color(splits.header.text);
        let button = |id: &'static str, label: &'static str, ok: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .px(px(10.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(border)
                .hover(move |s| s.bg(hover))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.close_filter_picker(ok, cx)))
                .child(label)
        };
        let mut list = div()
            .id("filter-picker-list")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .max_h(px(300.0))
            .overflow_y_scroll();
        if self.split_filters.records.is_empty() {
            list = list.child("No filters defined");
        }
        for (i, record) in self.split_filters.records.iter().enumerate() {
            let on = picker
                .selection
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&record.id));
            let id = record.id.clone();
            list = list.child(
                div()
                    .id(("filter-picker-row", i))
                    .flex()
                    .gap(px(6.0))
                    .px(px(4.0))
                    .py(px(2.0))
                    .rounded(px(3.0))
                    .hover(move |s| s.bg(hover))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_picked_filter(&id, cx)))
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(14.0))
                            .flex_none()
                            .border_1()
                            .border_color(border)
                            .rounded(px(2.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .when(on, |b| b.child("✓")),
                    )
                    .child(SharedString::from(record.name.clone())),
            );
        }
        let panel = div()
            .w(px(320.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(border)
            .bg(theme_color(splits.header.background))
            .text_size(px(12.0))
            .text_color(text)
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Select filters"),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.0))
                    .child(button("filter-picker-ok", "Ok", true, cx))
                    .child(button("filter-picker-cancel", "Cancel", false, cx)),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0000_0080))
                .occlude()
                .on_any_mouse_down(
                    cx.listener(|this, _, _, cx| this.close_filter_picker(false, cx)),
                )
                .child(panel),
        )
    }
}
