//! The channel picker (`SelectChannelDialog`) for a new split or a
//! split's "Change channel": a Twitch channel, whispers, mentions, live,
//! AutoMod, or several channels in one split (chatterino7's "Multi").
//! Drawn over the window it was opened in; what it edits is
//! `chatterino_core::channel_pick`, as in egui.

use chatterino_core::channel_pick::{self, ChannelPick};
use chatterino_core::layout::{Direction, Split, SplitId, Tab};
use chatterino_core::multi_channel::IndicatorMode;
use chatterino_session::add_chat;
use chatterino_session::split_menu::sends_elsewhere;
use gpui::{
    Context, Div, Entity, Focusable, MouseButton, SharedString, Subscription, Window, div,
    prelude::*, px, rgba,
};

use super::ChatWindow;
use crate::input::{Cancelled, ChatInput, InputEvent, Submit};
use crate::message::theme_color;

/// Which split the picked channel goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    /// A new split, right of this one (or the tab's first).
    NewSplit(Option<SplitId>),
    Change(SplitId),
}

pub(super) struct ChannelPicker {
    /// The window (uid) it shows in.
    pub(super) window: u64,
    /// The tab (uid) that was shown then, where a new split goes.
    tab: Option<u64>,
    target: Target,
    pick: ChannelPick,
    /// The sites' pages' field and the Multi page's.
    text: Entity<ChatInput>,
    multi_text: Entity<ChatInput>,
    /// Which field gets the keys next frame.
    focus: Option<bool>,
    _events: [Subscription; 6],
}

impl ChatWindow {
    pub(super) fn open_channel_picker(&mut self, target: Target, cx: &mut Context<Self>) {
        // One overlay at a time.
        self.prompt = None;
        self.dialogs.switcher = None;
        let current = match target {
            Target::Change(id) => self.find_split(id),
            Target::NewSplit(_) => None,
        };
        let pick = ChannelPick::new(current);
        let colors = self.input_colors();
        let initial = pick.text.clone();
        let text = cx.new(|cx| {
            let mut input = ChatInput::new(colors, cx);
            input.set_text(&initial);
            input
        });
        let multi_text = cx.new(|cx| ChatInput::new(colors, cx));
        let submitted = cx.subscribe(&text, |this, _, Submit(text), cx| {
            if let Some(picker) = &mut this.dialogs.picker {
                // The field empties itself before it says so.
                picker.pick.text.clone_from(text);
            }
            this.finish_channel_picker(true, cx);
        });
        let added = cx.subscribe(&multi_text, |this, _, Submit(text), cx| {
            this.add_multi(text, cx);
        });
        // The line under the field follows what is typed.
        let multi_edited = cx.subscribe(&multi_text, |_, _, event: &InputEvent, cx| {
            if *event == InputEvent::Edited {
                cx.notify();
            }
        });
        let edited = cx.subscribe(&text, |this, input, event: &InputEvent, cx| {
            if *event == InputEvent::Edited
                && let Some(picker) = &mut this.dialogs.picker
            {
                picker.pick.text = input.read(cx).text().to_owned();
                // A pasted link says which site it is for.
                if let Some(site) = add_chat::linked_site(&picker.pick.text) {
                    picker.pick.set_site(site);
                }
                cx.notify();
            }
        });
        let cancelled = cx.subscribe(&text, |this, _, _: &Cancelled, cx| {
            this.finish_channel_picker(false, cx);
        });
        let multi_cancelled = cx.subscribe(&multi_text, |this, _, _: &Cancelled, cx| {
            this.finish_channel_picker(false, cx);
        });
        let focus_multi = pick.kind == "multi";
        let tab = self.window().tabs.get(self.selected_tab());
        let tab = tab.map(|tab| tab.uid.0);
        self.dialogs.picker = Some(ChannelPicker {
            window: self.window().uid.0,
            tab,
            target,
            pick,
            text,
            multi_text,
            focus: Some(focus_multi),
            _events: [
                submitted,
                added,
                edited,
                multi_edited,
                cancelled,
                multi_cancelled,
            ],
        });
        cx.notify();
    }

    /// Adds the chat meant by `text` to the Multi page's list. What can't
    /// be one stays in the field.
    fn add_multi(&mut self, text: &str, cx: &mut Context<Self>) {
        let chat = self.session.multi_chat(text);
        let Some(picker) = &mut self.dialogs.picker else {
            return;
        };
        text.clone_into(&mut picker.pick.multi_text);
        picker.pick.add_multi(chat);
        let left = picker.pick.multi_text.clone();
        picker.multi_text.update(cx, |input, cx| {
            input.set_text_and_cursor(&left, usize::MAX, cx);
        });
        cx.notify();
    }

    /// OK (`true`) or Cancel.
    fn finish_channel_picker(&mut self, ok: bool, cx: &mut Context<Self>) {
        let Some(mut picker) = self.dialogs.picker.take() else {
            return;
        };
        let target = match picker.pick.site() {
            Some(site) if ok => {
                let target = self.session.add_chat_target(site, &picker.pick.text);
                if target.is_none() && !picker.pick.text.trim().is_empty() {
                    // The line under the field says what is wrong. Enter
                    // emptied the field.
                    picker.text.update(cx, |input, cx| {
                        input.set_text_and_cursor(&picker.pick.text, usize::MAX, cx);
                    });
                    self.dialogs.picker = Some(picker);
                    cx.notify();
                    return;
                }
                target
            }
            _ => None,
        };
        if ok && picker.pick.kind == "multi" {
            // A channel typed but not added yet counts.
            let text = picker.multi_text.read(cx).text().to_owned();
            let chat = self.session.multi_chat(&text);
            if chat.is_none() && !text.trim().is_empty() {
                self.dialogs.picker = Some(picker);
                cx.notify();
                return;
            }
            picker.pick.add_multi(chat);
        }
        self.focus_input = true;
        // Afterwards typing goes to the split the picker was about.
        match picker.target {
            Target::Change(id) | Target::NewSplit(Some(id)) => self.focus_split = Some(id),
            Target::NewSplit(None) => {}
        }
        if !ok {
            cx.notify();
            return;
        }
        match picker.target {
            Target::NewSplit(relative) => {
                let id = self.session.ids.next_id();
                let mut split = Split::chat(id, "");
                if picker.pick.apply(&mut split, target.as_ref()) {
                    self.focus_split = Some(id);
                    self.with_window(picker.window, |this| {
                        let tabs = &mut this.window_mut().tabs;
                        if let Some(tab) = tab_for_new_split(tabs, picker.tab) {
                            tab.splits.insert(split, relative, Direction::Right);
                        }
                    });
                    // Another tab may be shown by now, and would get what
                    // is typed for the new chat.
                    self.show_split(id, cx);
                }
            }
            Target::Change(id) => {
                let split = self
                    .session
                    .layout
                    .windows
                    .iter_mut()
                    .flat_map(|window| &mut window.tabs)
                    .find_map(|tab| tab.splits.split_mut(id));
                if let Some(split) = split {
                    let before = split.clone();
                    if picker.pick.apply(split, target.as_ref()) && *split != before {
                        // The view starts over with the new channel's messages.
                        self.splits.remove(&id);
                        if sends_elsewhere(&before, split) {
                            self.set_reply(id, None, cx);
                        }
                    }
                }
            }
        }
        self.layout_changed(cx);
    }

    /// The picker, if it is in the window being drawn, with the keys in
    /// its field when it just opened.
    pub(super) fn channel_picker_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let here = self.window().uid.0;
        let picker = self.dialogs.picker.as_mut().filter(|p| p.window == here)?;
        if let Some(multi) = picker.focus.take() {
            let field = if multi {
                &picker.multi_text
            } else {
                &picker.text
            };
            window.focus(&field.focus_handle(cx), cx);
            self.focus_input = false;
        }
        let line = match picker.pick.site() {
            Some(site) => self.session.add_chat_line(site, &picker.pick.text),
            None if picker.pick.kind == "multi" => {
                let text = picker.multi_text.read(cx).text().to_owned();
                self.session.multi_line(&text)
            }
            None => None,
        };
        let line = self.add_chat_line(line).ml(px(22.0));
        let mut line = Some(line);
        let picker = self.dialogs.picker.as_ref()?;
        let pick = &picker.pick;
        let splits = &self.theme.splits;
        let border = theme_color(splits.header.border);
        let weak = theme_color(self.theme.messages.text_colors.system);
        let field_bg = theme_color(splits.input.background);
        let field = |input: &Entity<ChatInput>, placeholder: Option<&'static str>| {
            div()
                .relative()
                .w(px(250.0))
                .ml(px(22.0))
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(3.0))
                .bg(field_bg)
                .font_family(self.style.font.clone())
                .text_size(self.style.font_size)
                .line_height(self.style.font_size * 1.3)
                .child(input.clone())
                .when_some(placeholder, |d, placeholder| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(6.0))
                            .top(px(4.0))
                            .text_color(weak)
                            .child(placeholder),
                    )
                })
        };
        let button = |id: SharedString, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .px(px(10.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(border)
                .cursor_pointer()
                .child(label)
        };
        let title = match picker.target {
            Target::NewSplit(_) => "Open channel",
            Target::Change(_) => "Change channel",
        };
        let mut panel = div()
            .w(px(320.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(border)
            .bg(theme_color(splits.header.background))
            .text_size(px(13.0))
            .text_color(theme_color(splits.header.text))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().pb(px(4.0)).child(title));
        for (kind, label, tip) in channel_pick::KINDS {
            let mark = if pick.kind == kind { "◉" } else { "○" };
            let radio = div()
                .id(SharedString::from(format!("picker-{kind}")))
                .cursor_pointer()
                .child(format!("{mark}  {label}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(picker) = &mut this.dialogs.picker {
                        picker.pick.kind = kind;
                        picker.focus = match kind {
                            "multi" => Some(true),
                            _ => picker.pick.site().map(|_| false),
                        };
                        cx.notify();
                    }
                }))
                .when(!tip.is_empty(), |radio| radio.tooltip(self.tip(tip)));
            panel = panel.child(radio);
            // The picked site's page is a field, with what the typed name
            // turns out to be under it.
            if let Some(site) = pick.site().filter(|site| kind == site.id()) {
                let placeholder = pick.text.is_empty().then(|| add_chat::placeholder(site));
                panel = panel
                    .child(field(&picker.text, placeholder))
                    .children(line.take());
            }
        }
        if pick.kind == "multi" {
            panel = panel.child(self.multi_page(picker, line.take(), cx));
        }
        let panel =
            panel.child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.0))
                    .pt(px(6.0))
                    .child(button("picker-ok".into(), "OK").on_click(
                        cx.listener(|this, _, _, cx| this.finish_channel_picker(true, cx)),
                    ))
                    .child(button("picker-cancel".into(), "Cancel").on_click(
                        cx.listener(|this, _, _, cx| this.finish_channel_picker(false, cx)),
                    )),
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
                .child(panel),
        )
    }

    /// `SelectChannelDialog`'s "Multi" page.
    fn multi_page(&self, picker: &ChannelPicker, line: Option<Div>, cx: &mut Context<Self>) -> Div {
        let pick = &picker.pick;
        let border = theme_color(self.theme.splits.header.border);
        let selected_bg = theme_color(self.theme.messages.selection);
        let small = |id: SharedString, label: &'static str, enabled: bool| {
            div()
                .id(id)
                .flex_none()
                .px(px(6.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(border)
                .when(enabled, |d| d.cursor_pointer())
                .when(!enabled, |d| d.opacity(0.4))
                .child(label)
        };
        let typed_empty = picker.multi_text.read(cx).text().is_empty();
        let add = cx.listener(|this, _, _, cx| {
            if let Some(picker) = &this.dialogs.picker {
                let text = picker.multi_text.read(cx).text().to_owned();
                this.add_multi(&text, cx);
            }
        });
        let input_row = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .relative()
                    .w(px(150.0))
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(3.0))
                    .bg(theme_color(self.theme.splits.input.background))
                    .font_family(self.style.font.clone())
                    .text_size(self.style.font_size)
                    .line_height(self.style.font_size * 1.3)
                    .child(picker.multi_text.clone())
                    .when(typed_empty, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(6.0))
                                .top(px(4.0))
                                .text_color(theme_color(self.theme.messages.text_colors.system))
                                .child(add_chat::MULTI_PLACEHOLDER),
                        )
                    }),
            )
            .child(small("multi-add".into(), "Add", true).on_click(add))
            .child(
                small(
                    "multi-remove".into(),
                    "Remove",
                    pick.multi_selected.is_some(),
                )
                .on_click(edit_pick(cx, ChannelPick::remove_multi)),
            );
        let count = pick.multi.len();
        let mut rows = Vec::new();
        for (i, child) in pick.multi.iter().enumerate() {
            let pick_row = edit_pick(cx, move |pick| pick.multi_selected = Some(i));
            let up = small(SharedString::from(format!("multi-up-{i}")), "↑", i > 0);
            let up = if i > 0 {
                up.on_click(edit_pick(cx, move |pick| pick.swap_multi(i - 1, i)))
            } else {
                up
            };
            let down = small(
                SharedString::from(format!("multi-down-{i}")),
                "↓",
                i + 1 < count,
            );
            let down = if i + 1 < count {
                down.on_click(edit_pick(cx, move |pick| pick.swap_multi(i, i + 1)))
            } else {
                down
            };
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id(SharedString::from(format!("multi-row-{i}")))
                            .flex_1()
                            .px(px(4.0))
                            .rounded(px(3.0))
                            .cursor_pointer()
                            .when(pick.multi_selected == Some(i), |d| d.bg(selected_bg))
                            .child(channel_pick::multi_label(child))
                            .on_click(pick_row),
                    )
                    .child(up)
                    .child(down),
            );
        }
        let mut indicators = Vec::new();
        for mode in IndicatorMode::ALL {
            let mark = if pick.indicator == mode { "◉" } else { "○" };
            indicators.push(
                div()
                    .id(SharedString::from(format!("indicator-{}", mode.name())))
                    .ml(px(8.0))
                    .cursor_pointer()
                    .child(format!("{mark}  {}", mode.label()))
                    .on_click(edit_pick(cx, move |pick| pick.indicator = mode)),
            );
        }
        div()
            .ml(px(22.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme_color(self.theme.messages.text_colors.system))
                    .child(channel_pick::MULTI_NOTE),
            )
            .child(input_row)
            .children(line.map(|line| line.ml(px(0.0))))
            .children(rows)
            .child("Channel indicator:")
            .children(indicators)
    }
}

/// The tab a new split goes in: the one it was asked for in, or the shown
/// one when that is gone.
fn tab_for_new_split(tabs: &mut [Tab], asked: Option<u64>) -> Option<&mut Tab> {
    let asked = tabs.iter().position(|tab| Some(tab.uid.0) == asked);
    let index = asked.or_else(|| tabs.iter().position(|tab| tab.selected));
    tabs.get_mut(index.unwrap_or(0))
}

/// A click that changes the open picker's choice.
fn edit_pick(
    cx: &mut Context<ChatWindow>,
    f: impl Fn(&mut ChannelPick) + 'static,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |this, _, _, cx| {
        if let Some(picker) = &mut this.dialogs.picker {
            f(&mut picker.pick);
            cx.notify();
        }
    })
}

#[cfg(test)]
mod tests {
    use chatterino_core::layout::SplitTree;

    use super::*;

    #[test]
    fn a_new_split_goes_in_the_tab_it_was_asked_for_in() {
        let mut tabs = [(); 3].map(|()| Tab::new(SplitTree::default()));
        let [first, second, _] = [0, 1, 2].map(|i| Some(tabs[i].uid.0));
        // Another tab was selected since.
        tabs[1].selected = true;
        let mut goes_in = |asked| tab_for_new_split(&mut tabs, asked).map(|tab| tab.uid.0);
        assert_eq!(goes_in(first), first);
        assert_eq!(goes_in(second), second);
        // It was closed.
        assert_eq!(goes_in(Some(0)), second);
        assert_eq!(goes_in(None), second);
    }
}
