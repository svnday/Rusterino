//! Changing the layout from the GPUI window: new, closed and renamed
//! tabs, new and closed splits, and a split's channel. What the egui
//! renderer does in `app/notebook.rs` and its channel dialog, with a
//! one-line prompt in place of the dialogs.

use chatterino_core::layout::{self, Direction, Split, SplitId, SplitTree, Tab};
use chatterino_core::platform::{Platform, split_key};
use chatterino_core::{notebook as nb, tab_groups};
use chatterino_session::add_chat;
use chatterino_session::room_modes::RoomMode;
use chatterino_session::youtube::Tone;
use gpui::{Context, Div, Focusable, SharedString, Window, div, prelude::*, px, rgba};

use super::ChatWindow;
use super::channel_picker::Target;
use crate::input::{Cancelled, ChatInput, InputEvent, Submit};
use crate::message::theme_color;

/// What the open prompt's text is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PromptKind {
    /// A new tab showing a chat on [`Prompt::site`].
    NewTab,
    /// A new split, to the right of this one.
    AddSplit(Option<SplitId>),
    ChangeChannel(SplitId),
    /// The tab at this index gets the text as its title.
    RenameTab(usize),
    /// The tab group whose strip item has this uid gets the text as its
    /// name.
    RenameGroup(u64),
    /// The tab (by uid) moves to a new group named by the text.
    NewGroup(u64),
    /// Slow or followers only mode for the split's channel, with the
    /// seconds or time typed (`createChatModeMenu`'s `QInputDialog`).
    RoomMode(SplitId, RoomMode),
}

impl PromptKind {
    fn title(self) -> &'static str {
        match self {
            Self::NewTab => "New tab",
            Self::AddSplit(_) => "Add split: channel name",
            Self::ChangeChannel(_) => "Change channel: channel name",
            Self::RenameTab(_) => "Tab title (empty for the default)",
            Self::RenameGroup(_) => "Group name",
            Self::NewGroup(_) => "New group: name",
            Self::RoomMode(_, RoomMode::Slow) => "Seconds:",
            Self::RoomMode(..) => "Time:",
        }
    }
}

pub(super) struct Prompt {
    kind: PromptKind,
    /// The site a new tab's chat is on.
    site: Platform,
    input: gpui::Entity<ChatInput>,
    _events: [gpui::Subscription; 3],
}

/// `channel` as Twitch names it: no `#`, lowercase. A pasted channel
/// link works too, and so does another site's chat by its key. Empty for
/// what can't be a channel name.
pub(super) fn normalize_channel(text: &str) -> String {
    let text = text.trim();
    let (platform, name) = split_key(text.trim_start_matches('#'));
    if platform != Platform::Twitch {
        if name.is_empty() || name.contains(char::is_whitespace) {
            return String::new();
        }
        return platform.key(name);
    }
    let text = text.rsplit_once("twitch.tv/").map_or(text, |(_, rest)| {
        // `twitch.tv/popout/<name>/chat` is a channel's chat too.
        let rest = rest.strip_prefix("popout/").unwrap_or(rest);
        rest.split(['/', '?']).next().unwrap_or(rest)
    });
    let name = text.trim_start_matches('#');
    if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        name.to_lowercase()
    } else {
        String::new()
    }
}

/// Adds a tab showing `channel` to a window and selects it.
pub(super) fn add_tab(window: &mut layout::Window, id: SplitId, channel: &str) {
    let mut splits = SplitTree::default();
    splits.insert(Split::chat(id, channel), None, Direction::Right);
    for tab in &mut window.tabs {
        tab.selected = false;
    }
    let mut tab = Tab::new(splits);
    tab.selected = true;
    window.tabs.push(tab);
}

/// Closes a window's tab at `index`. One tab always stays; the next of the
/// `visible` tabs is selected, else the previous one.
fn close_tab(window: &mut layout::Window, index: usize, visible: &[bool]) {
    if index >= window.tabs.len() {
        return;
    }
    let next = nb::selection_after_remove(visible, index).unwrap_or(0);
    let was_selected = tab_groups::remove_tab(&mut window.tabs, index).selected;
    if window.tabs.is_empty() {
        window.tabs.push(Tab::new(SplitTree::default()));
    }
    if was_selected || !window.tabs.iter().any(|tab| tab.selected) {
        for (i, tab) in window.tabs.iter_mut().enumerate() {
            tab.selected = i == next;
        }
    }
}

impl ChatWindow {
    pub(super) fn open_prompt(&mut self, kind: PromptKind, cx: &mut Context<Self>) {
        // One docked over a browser shows its one split and no tabs.
        let adds = matches!(kind, PromptKind::NewTab | PromptKind::AddSplit(_));
        if adds && self.window().docked.is_some() {
            return;
        }
        self.menu = None;
        // Splits get the full channel picker.
        match kind {
            PromptKind::AddSplit(relative) => {
                return self.open_channel_picker(Target::NewSplit(relative), cx);
            }
            PromptKind::ChangeChannel(id) => {
                return self.open_channel_picker(Target::Change(id), cx);
            }
            PromptKind::NewTab
            | PromptKind::RenameTab(_)
            | PromptKind::RenameGroup(_)
            | PromptKind::NewGroup(_)
            | PromptKind::RoomMode(..) => {}
        }
        self.menu = None;
        let colors = self.input_colors();
        let initial = match kind {
            PromptKind::RenameTab(index) => self
                .window()
                .tabs
                .get(index)
                // Only a title that was typed: Enter on a prefilled
                // automatic one would stop it following its channels.
                .and_then(|tab| tab.custom_title.clone())
                .unwrap_or_default(),
            PromptKind::ChangeChannel(id) => self
                .find_split(id)
                .map(|split| split.channel.clone())
                .unwrap_or_default(),
            PromptKind::RenameGroup(group) => self.group_name(group).unwrap_or_default(),
            PromptKind::NewGroup(_) => {
                chatterino_core::tab_groups::new_group_name(&self.window().tabs)
            }
            PromptKind::RoomMode(_, RoomMode::Slow) => "10".to_owned(),
            PromptKind::RoomMode(..) => "15m".to_owned(),
            PromptKind::NewTab | PromptKind::AddSplit(_) => String::new(),
        };
        let input = cx.new(|cx| {
            let mut input = ChatInput::new(colors, cx);
            input.set_text(&initial);
            input
        });
        let submitted = cx.subscribe(&input, |this, _, Submit(text), cx| {
            let text = text.clone();
            this.finish_prompt(Some(&text), cx);
        });
        let cancelled = cx.subscribe(&input, |this, _, _: &Cancelled, cx| {
            this.finish_prompt(None, cx);
        });
        let edited = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if *event == InputEvent::Edited
                && let Some(prompt) = &mut this.prompt
                && prompt.kind == PromptKind::NewTab
            {
                // A pasted link says which site it is for.
                if let Some(site) = add_chat::linked_site(input.read(cx).text()) {
                    prompt.site = site;
                }
                cx.notify();
            }
        });
        self.prompt = Some(Prompt {
            kind,
            site: Platform::Twitch,
            input,
            _events: [submitted, cancelled, edited],
        });
        self.focus_prompt = true;
        self.prompt_opened();
        cx.notify();
    }

    /// Gives the keys to the prompt that just opened.
    pub(super) fn focus_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = &self.prompt {
            window.focus(&prompt.input.focus_handle(cx), cx);
        }
    }

    pub(super) fn find_split(&self, id: SplitId) -> Option<&Split> {
        self.session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .find(|split| split.id == id)
    }

    /// Enter (`Some`) or Escape (`None`) in the prompt.
    fn finish_prompt(&mut self, text: Option<&str>, cx: &mut Context<Self>) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        if prompt.kind == PromptKind::NewTab
            && let Some(text) = text.filter(|text| !text.trim().is_empty())
        {
            let Some(target) = self.session.add_chat_target(prompt.site, text) else {
                // The line under the field says what is wrong. Enter
                // emptied the field.
                prompt.input.update(cx, |input, cx| {
                    input.set_text_and_cursor(text, usize::MAX, cx);
                });
                self.prompt = Some(prompt);
                cx.notify();
                return;
            };
            self.apply_channel(PromptKind::NewTab, &target.key);
            if let Some(tab) = self.window_mut().tabs.last_mut()
                && let Some(id) = tab.splits.splits().first().map(|split| split.id)
                && let Some(split) = tab.splits.split_mut(id)
            {
                target.show_in(split);
            }
            self.layout_changed(cx);
            return;
        }
        // Afterwards typing goes to the split the prompt was about.
        if let PromptKind::AddSplit(Some(id))
        | PromptKind::ChangeChannel(id)
        | PromptKind::RoomMode(id, _) = prompt.kind
        {
            self.focus_split = Some(id);
        }
        if let Some(text) = text {
            match prompt.kind {
                PromptKind::RenameTab(index) => {
                    let title = text.trim();
                    if let Some(tab) = self.window_mut().tabs.get_mut(index) {
                        tab.custom_title = (!title.is_empty()).then(|| title.to_owned());
                    }
                }
                PromptKind::RenameGroup(group) => self.rename_group(group, text),
                PromptKind::NewGroup(tab) => self.move_to_new_group(tab, text, cx),
                PromptKind::RoomMode(id, mode) => self.room_mode_prompt_done(id, mode, text, cx),
                kind => {
                    let channel = normalize_channel(text);
                    if !channel.is_empty() {
                        self.apply_channel(kind, &channel);
                    }
                }
            }
        }
        self.layout_changed(cx);
    }

    /// `Notebook::jumpToChannel` (C++ `Link::JumpToChannel`): the first
    /// split showing `name`, or a new tab for it.
    pub(super) fn jump_to_channel(&mut self, name: &str, cx: &mut Context<Self>) {
        let found = self
            .window_mut()
            .tabs
            .iter()
            .enumerate()
            .find_map(|(index, tab)| {
                tab.splits
                    .splits()
                    .into_iter()
                    .find(|s| s.shows_chat(name))
                    .map(|s| (index, s.id))
            });
        match found {
            Some((index, split)) => {
                self.focus_split = Some(split);
                self.select_tab(index, cx);
            }
            None => {
                let channel = normalize_channel(name);
                if !channel.is_empty() {
                    self.apply_channel(PromptKind::NewTab, &channel);
                    self.layout_changed(cx);
                }
            }
        }
    }

    pub(super) fn apply_channel(&mut self, kind: PromptKind, channel: &str) {
        match kind {
            PromptKind::NewTab => self.add_channel_tab(channel),
            // An `AttachedWindow` holds one split.
            PromptKind::AddSplit(_) if self.window().docked.is_some() => {}
            PromptKind::AddSplit(relative) => {
                let id = self.session.ids.next_id();
                // Typing goes to the new split.
                self.focus_split = Some(id);
                let selected = self.selected_tab();
                if let Some(tab) = self.window_mut().tabs.get_mut(selected) {
                    tab.splits
                        .insert(Split::chat(id, channel), relative, Direction::Right);
                }
            }
            PromptKind::ChangeChannel(id) => {
                let split = self
                    .session
                    .layout
                    .windows
                    .iter_mut()
                    .flat_map(|window| &mut window.tabs)
                    .find_map(|tab| tab.splits.split_mut(id));
                // Filters and the split's other settings stay.
                if let Some(split) = split
                    && !split.shows_chat(channel)
                {
                    split.set_chat(channel);
                    // The view starts over with the new channel's messages.
                    self.splits.remove(&id);
                }
            }
            PromptKind::RenameTab(_)
            | PromptKind::RenameGroup(_)
            | PromptKind::NewGroup(_)
            | PromptKind::RoomMode(..) => {}
        }
    }

    /// A new tab showing `channel` in the current window. One docked over a
    /// browser has no tabs: the main window gets it.
    pub(super) fn add_channel_tab(&mut self, channel: &str) {
        let id = self.session.ids.next_id();
        let window = match self.window().docked {
            Some(_) => self.session.layout.main_window_mut(),
            None => self.window_mut(),
        };
        add_tab(window, id, channel);
    }

    /// Takes a tab out of the current window. `layout_changed` comes after
    /// the last one.
    pub(super) fn remove_tab(&mut self, index: usize) {
        let visible = self.visible_tabs();
        close_tab(self.window_mut(), index, &visible);
    }

    pub(super) fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        // One docked over a browser keeps its split.
        if self.window().docked.is_some() {
            return;
        }
        self.remove_tab(index);
        self.layout_changed(cx);
    }

    pub(super) fn close_split(&mut self, id: SplitId, cx: &mut Context<Self>) {
        self.session.layout.close_split(id);
        self.layout_changed(cx);
    }

    /// After any change to tabs or splits: joins and leaves channels,
    /// drops what belonged to splits that are gone, and saves.
    pub(super) fn layout_changed(&mut self, cx: &mut Context<Self>) {
        self.layout_changed_moving();
        let alive: std::collections::HashSet<SplitId> = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .map(|split| split.id)
            .collect();
        self.splits.retain(|id, _| alive.contains(id));
        self.inputs.retain(|id, _| alive.contains(id));
        self.last_used.retain(|_, id| alive.contains(id));
        self.session.sync_channels(std::iter::empty());
        self.session.save_layout();
        self.focus_input = true;
        self.sync_views(cx);
        self.emote_picker_layout_changed(cx);
        cx.notify();
    }

    /// The switch between the sites a chat can be on.
    fn site_switch(&self, picked: Platform, cx: &mut Context<Self>) -> Div {
        let splits = &self.theme.splits;
        let on = theme_color(self.theme.tabs.selected.backgrounds.regular);
        let choices = add_chat::SITES.map(|site| {
            div()
                .id(site.id())
                .flex_1()
                .h(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(7.0))
                .rounded(px(3.0))
                .cursor_pointer()
                .when(site == picked, |choice| choice.bg(on))
                .child(
                    gpui::img(super::header::platform_logo(site))
                        .flex_none()
                        .size(px(14.0)),
                )
                .child(site.name())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(prompt) = &mut this.prompt {
                        prompt.site = site;
                    }
                    // The keys stay with the field.
                    this.focus_prompt = true;
                    cx.notify();
                }))
        });
        div()
            .flex()
            .gap(px(3.0))
            .p(px(3.0))
            .rounded(px(4.0))
            .bg(theme_color(splits.input.background))
            .children(choices)
    }

    /// The line under an add-chat field: what the typed name is. Always
    /// one line high, so the dialog doesn't jump.
    pub(super) fn add_chat_line(&self, line: Option<(String, Tone)>) -> Div {
        let quiet = theme_color(self.theme.messages.text_colors.system);
        let row = div().h(px(18.0)).flex().items_center().gap(px(7.0));
        let Some((text, tone)) = line else {
            return row;
        };
        let dot = tone
            .color()
            .map_or(quiet, |[r, g, b]| rgba(u32::from_be_bytes([r, g, b, 0xff])));
        row.child(div().flex_none().size(px(8.0)).rounded_full().bg(dot))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(tone != Tone::Live, |text| text.text_color(dot))
                    .child(SharedString::from(text)),
            )
    }

    /// The open prompt, over everything else.
    pub(super) fn prompt_overlay(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let prompt = self.prompt.as_ref()?;
        let new_tab = (prompt.kind == PromptKind::NewTab).then_some(prompt.site);
        let text = prompt.input.read(cx).text().to_owned();
        let line = new_tab.and_then(|site| self.session.add_chat_line(site, &text));
        let switch = new_tab.map(|site| self.site_switch(site, cx));
        let line = new_tab.map(|_| self.add_chat_line(line));
        let prompt = self.prompt.as_ref()?;
        let splits = &self.theme.splits;
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px(px(10.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(theme_color(splits.header.border))
                .cursor_pointer()
                .child(label)
        };
        let input = prompt.input.clone();
        let panel = div()
            .w(px(320.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(theme_color(splits.header.border))
            .bg(theme_color(splits.header.background))
            .text_size(px(12.0))
            .text_color(theme_color(splits.header.text))
            .child(SharedString::from(prompt.kind.title()))
            .children(switch)
            .child(
                div()
                    .relative()
                    .w_full()
                    .px(px(6.0))
                    .py(px(5.0))
                    .rounded(px(3.0))
                    .bg(theme_color(splits.input.background))
                    .font_family(self.style.font.clone())
                    .text_size(self.style.font_size)
                    .line_height(self.style.font_size * 1.3)
                    .child(prompt.input.clone())
                    .when_some(new_tab.filter(|_| text.is_empty()), |field, site| {
                        field.child(
                            div()
                                .absolute()
                                .left(px(6.0))
                                .top(px(5.0))
                                .text_color(theme_color(self.theme.messages.text_colors.system))
                                .child(add_chat::placeholder(site)),
                        )
                    }),
            )
            .children(line)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.0))
                    .child(button("prompt-ok", "OK").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let text = input.read(cx).text().to_owned();
                            this.finish_prompt(Some(&text), cx);
                        },
                    )))
                    .child(
                        button("prompt-cancel", "Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.finish_prompt(None, cx))),
                    ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0000_0080))
                // Clicks don't reach what is underneath.
                .occlude()
                .child(panel),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_core::layout::{Ids, WindowLayout};

    fn layout() -> (WindowLayout, Ids) {
        let mut ids = Ids::default();
        let layout = WindowLayout::parse(
            r#"{"windows":[{"type":"main","tabs":[
                {"selected":true,"splits2":{"type":"split","data":{"type":"twitch","name":"one"}}},
                {"splits2":{"type":"split","data":{"type":"twitch","name":"two"}}}
            ]}]}"#,
            &mut ids,
        )
        .unwrap();
        (layout, ids)
    }

    fn titles(layout: &mut WindowLayout) -> Vec<(String, bool)> {
        layout
            .main_window_mut()
            .tabs
            .iter()
            .map(|tab| (tab.title(), tab.selected))
            .collect()
    }

    #[test]
    fn channel_names_are_cleaned_up() {
        assert_eq!(normalize_channel("  #Forsen "), "forsen");
        assert_eq!(normalize_channel("https://www.twitch.tv/xQc?x=1"), "xqc");
        assert_eq!(normalize_channel("twitch.tv/some_name/videos"), "some_name");
        assert_eq!(normalize_channel("twitch.tv/popout/forsen/chat"), "forsen");
        assert_eq!(normalize_channel("two words"), "");
        assert_eq!(normalize_channel("Kick:XQC"), "kick:xqc");
        assert_eq!(
            normalize_channel("youtube:watch/aB-c"),
            "youtube:watch/aB-c"
        );
        assert_eq!(normalize_channel("kick:"), "");
        assert_eq!(normalize_channel("   "), "");
    }

    #[test]
    fn a_new_tab_is_selected() {
        let (mut layout, mut ids) = layout();
        add_tab(layout.main_window_mut(), ids.next_id(), "three");
        assert_eq!(
            titles(&mut layout),
            [
                ("one".to_owned(), false),
                ("two".to_owned(), false),
                ("three".to_owned(), true)
            ]
        );
    }

    #[test]
    fn closing_the_selected_tab_selects_its_neighbour() {
        let (mut layout, _) = layout();
        close_tab(layout.main_window_mut(), 0, &[true; 2]);
        assert_eq!(titles(&mut layout), [("two".to_owned(), true)]);
        // The last tab is replaced by an empty one.
        close_tab(layout.main_window_mut(), 0, &[true]);
        let tabs = &layout.main_window_mut().tabs;
        assert_eq!(tabs.len(), 1);
        assert!(tabs[0].selected);
        assert!(tabs[0].splits.splits().is_empty());
    }

    #[test]
    fn closing_another_tab_keeps_the_selection() {
        let (mut layout, _) = layout();
        close_tab(layout.main_window_mut(), 1, &[true; 2]);
        assert_eq!(titles(&mut layout), [("one".to_owned(), true)]);
        close_tab(layout.main_window_mut(), 5, &[true]);
        assert_eq!(layout.main_window_mut().tabs.len(), 1);
    }

    #[test]
    fn closing_the_selected_tab_skips_hidden_ones() {
        let (mut layout, mut ids) = layout();
        add_tab(layout.main_window_mut(), ids.next_id(), "three");
        let window = layout.main_window_mut();
        window.tabs[2].selected = false;
        window.tabs[0].selected = true;
        // "two" is offline and only live tabs show.
        close_tab(window, 0, &[true, false, true]);
        assert_eq!(
            titles(&mut layout),
            [("two".to_owned(), false), ("three".to_owned(), true)]
        );
    }

    #[test]
    fn closing_a_tab_leaves_other_groups() {
        let (mut layout, _) = layout();
        let window = layout.main_window_mut();
        window.tabs[0].group = Some("new".to_owned());
        close_tab(window, 1, &[true; 2]);
        assert_eq!(window.tabs[0].group.as_deref(), Some("new"));
    }
}
