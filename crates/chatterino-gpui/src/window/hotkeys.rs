//! The stored window and split hotkeys (`Window::addShortcuts`,
//! `Split::addShortcuts`), read from the settings so rebinding them works.
//! The message box's own hotkeys go to the box ([`crate::input`]).

use std::rc::Rc;

use chatterino_core::layout::{Rect, SplitId};
use chatterino_core::notebook as nb;
use chatterino_session::hotkeys::{self, PopupHotkeys, SPLIT_ACTIONS, Sequence, WindowAction};
use chatterino_session::split_menu::{change_multichannel_context, split_channel_name};
use chatterino_session::streamer_mode;
use chatterino_settings::hotkeys::{Category, Hotkey, Hotkeys};
use chatterino_settings::keys;
use gpui::{App, Context, Entity, Focusable, FollowMode, KeyDownEvent, ListOffset, Window, px};

use super::ChatWindow;
use super::manage::PromptKind;
use crate::input::ChatInput;
use crate::pressed_key::PressedKey;

/// The hotkeys, and the settings generation they were read at.
#[derive(Default)]
pub(super) struct LoadedHotkeys {
    generation: Option<u64>,
    /// The window's and the splits'.
    hotkeys: Vec<Hotkey>,
    /// The keys of theirs pressed so far.
    sequence: Sequence,
    /// The message boxes'.
    pub(super) input: Rc<[Hotkey]>,
    /// The user cards' and reply windows'.
    pub(super) popup: PopupHotkeys,
}

/// Which of a tab's splits gets the keys: the first of `wanted` that is
/// still in it, else its first split.
fn split_for_keys(splits: &[SplitId], wanted: [Option<SplitId>; 2]) -> Option<SplitId> {
    let mut wanted = wanted.into_iter().flatten();
    wanted
        .find(|id| splits.contains(id))
        .or_else(|| splits.first().copied())
}

impl ChatWindow {
    /// Reads the hotkeys again when the settings changed.
    pub(super) fn load_hotkeys(&mut self, cx: &mut Context<Self>) {
        let generation = self.session.settings.generation();
        if self.hotkeys.generation != Some(generation) {
            let all = Hotkeys::load(&mut self.session.settings);
            self.hotkeys = LoadedHotkeys {
                generation: Some(generation),
                hotkeys: hotkeys::of_categories(&all, &[Category::Window, Category::Split]),
                sequence: Sequence::default(),
                input: hotkeys::of_categories(&all, &[Category::SplitInput]).into(),
                popup: PopupHotkeys::new(&all),
            };
            let threads = self.dialogs.thread_inputs();
            let splits = self.inputs.values().map(|entry| entry.input.clone());
            for input in splits.chain(threads).collect::<Vec<_>>() {
                let hotkeys = self.hotkeys.input.clone();
                input.update(cx, |input, _| input.hotkeys = Some(hotkeys));
            }
        }
    }

    /// Another window has the keys: forgets a hotkey that was begun.
    pub(super) fn end_hotkey(&mut self) {
        self.hotkeys.sequence.reset();
    }

    /// The root's key handler, before the focused input sees the key.
    pub(super) fn hotkey_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What has the keys instead of the hotkeys also ends one that was
        // begun.
        let mut sequence = std::mem::take(&mut self.hotkeys.sequence);
        if self.hotkey_with(&mut sequence, event, window, cx) {
            self.hotkeys.sequence = sequence;
        }
    }

    /// Whether the hotkeys had the key.
    fn hotkey_with(
        &mut self,
        sequence: &mut Sequence,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let keystroke = &event.keystroke;
        // The upload question: Enter says yes, Escape cancels.
        if self.uploads.asking() {
            match keystroke.key.as_str() {
                "enter" => self.upload_answer(Some(false), cx),
                "escape" => self.upload_answer(None, cx),
                _ => return false,
            }
            cx.stop_propagation();
            return false;
        }
        // The login dialog and the account list keep the keys for
        // themselves.
        if self.login.is_some() || self.account_popup {
            return false;
        }
        // The message menu is open: Escape closes it, other keys wait.
        if self.menu.is_some() {
            if keystroke.key == "escape" {
                self.menu = None;
                cx.stop_propagation();
                cx.notify();
            }
            return false;
        }
        // The emote picker's search has the keys (C++ opens the picker as
        // its own window, out of reach of the window's hotkeys).
        if self.picker.is_some()
            && self.focused_box(window, cx).is_none()
            && window.focused(cx).is_some_and(|f| f != self.root_focus)
        {
            return false;
        }
        // A one-line question, the menu or a Streamlink popup is open:
        // like Qt's modal dialogs, they keep hotkeys from the window.
        if !self.streamlink_popups.is_empty() {
            match keystroke.key.as_str() {
                "enter" => self.accept_streamlink_popup(),
                "escape" => {
                    self.streamlink_popups.remove(0);
                }
                _ => return false,
            }
            cx.stop_propagation();
            cx.notify();
            return false;
        }
        if self.split_menu.is_some() {
            match keystroke.key.as_str() {
                "escape" => self.split_menu = None,
                // Not for the message box below it.
                "enter" => {}
                _ => return false,
            }
            cx.stop_propagation();
            cx.notify();
            return false;
        }
        if self.prompt.is_some()
            || self.overlay_open()
            || self.confirm.is_some()
            || self.split_filters.picking()
        {
            // Not for the message box below a question, whatever is held
            // with it.
            if keystroke.key == "enter" && self.asking_here() {
                cx.stop_propagation();
            }
            return false;
        }
        let focused = self.focused_box(window, cx);
        if focused.is_some_and(|input| input.read(cx).wants_next_key()) {
            return true;
        }
        let Some(key) = PressedKey::in_window(event, window, focused.is_some()) else {
            return true;
        };
        // Escape lets go of the Ctrl+click picks.
        if keystroke.key == "escape" && self.multi_picked() {
            cx.stop_propagation();
            self.clear_multi(cx);
            return false;
        }
        let hotkeys = &self.hotkeys.hotkeys;
        let Some(actions) = sequence.press_in_window(hotkeys, key.press(), event.is_held) else {
            return true;
        };
        cx.stop_propagation();
        for action in actions {
            self.window_action(action, cx);
        }
        cx.notify();
        true
    }

    /// The message box that has the keys.
    fn focused_box(&self, window: &Window, cx: &App) -> Option<&Entity<ChatInput>> {
        let mut inputs = self.inputs.values().map(|split| &split.input);
        inputs.find(|input| input.focus_handle(cx).is_focused(window))
    }

    /// OK on the first Streamlink popup: the one that asks for a quality
    /// opens the first (selected) one.
    fn accept_streamlink_popup(&mut self) {
        if self.streamlink_popups.is_empty() {
            return;
        }
        let popup = self.streamlink_popups.remove(0);
        if let chatterino_session::streamlink::Popup::Qualities { url, options } = popup
            && let Some(quality) = options.first()
        {
            chatterino_session::streamlink::open_with_quality(
                &self.session.settings,
                &url,
                quality,
            );
        }
    }

    /// The SEND button, or Enter in a field, while a popup or the menu is
    /// open. Like Qt's modal dialogs, the popup takes it.
    pub(super) fn modal_send(
        &mut self,
        _: &crate::input::Send,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.uploads.asking() {
            self.upload_answer(Some(false), cx);
        } else if !self.streamlink_popups.is_empty() {
            self.accept_streamlink_popup();
        } else if self.split_menu.is_none() {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Escape in a focused input closes the popup or the menu first.
    pub(super) fn modal_cancel(
        &mut self,
        _: &crate::input::Cancel,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.uploads.asking() {
            self.upload_answer(None, cx);
        } else if !self.streamlink_popups.is_empty() {
            self.streamlink_popups.remove(0);
        } else if self.split_menu.take().is_none() && self.menu.take().is_none() {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Keeps `focus_split` on the split whose input has the keys, so
    /// split hotkeys and the header colors follow clicks. A split of the
    /// shown tab that is about to get them keeps its claim.
    pub(super) fn track_focused_split(&mut self, window: &Window, cx: &Context<Self>) {
        let tab = self.window().tabs.get(self.selected_tab());
        let tab_uid = tab.map(|tab| tab.uid.0);
        let shown = |id| tab.is_some_and(|tab| tab.splits.contains(id));
        if self.focus_input && self.focus_split.is_some_and(shown) {
            return;
        }
        let focused = self
            .inputs
            .iter()
            .find(|(_, split)| split.input.focus_handle(cx).is_focused(window))
            .map(|(id, _)| *id)
            .or_else(|| self.searching_emotes_for(window, cx));
        match focused {
            Some(id) if shown(id) => {
                self.focus_split = focused;
                self.last_used.extend(tab_uid.map(|tab| (tab, id)));
            }
            // It was dropped in another window, say. An input that isn't
            // drawn hears no keys, so one that is takes over
            // (`SplitContainer::releaseSplit`).
            Some(_) => self.focus_input = true,
            None => {}
        }
    }

    /// A mouse button went down in `split`: anywhere in it but on a header
    /// button or on what lies over it (`.occlude()`), such as the emote
    /// picker. It gets the keys, as in Chatterino (`ChannelView`'s
    /// `ClickFocus`, `SplitHeader` and `SplitInput::mousePressEvent`).
    pub(super) fn split_pressed(
        &mut self,
        split: SplitId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A drag has the keys until it ends.
        if self.dragged_split().is_some() {
            return;
        }
        // Over a split still waiting for its keys (`focus_input`).
        self.focus_split = Some(split);
        self.focus_split_input(split, window, cx);
        cx.notify();
    }

    /// The split typing goes to in the shown tab, which hotkeys act on.
    pub(super) fn typing_split(&self) -> Option<SplitId> {
        let tab = self.window().tabs.get(self.selected_tab())?;
        let splits: Vec<SplitId> = tab.splits.splits().iter().map(|split| split.id).collect();
        let last = self.last_used.get(&tab.uid.0).copied();
        split_for_keys(&splits, [self.focus_split, last])
    }

    fn window_action(&mut self, action: WindowAction, cx: &mut Context<Self>) {
        let split = self.typing_split();
        match action {
            WindowAction::OpenTab(target) => self.open_tab_by(&target, cx),
            WindowAction::NewTab => self.open_prompt(PromptKind::NewTab, cx),
            WindowAction::RemoveTab => self.close_tab(self.selected_tab(), cx),
            WindowAction::NewSplit => self.open_prompt(PromptKind::AddSplit(None), cx),
            WindowAction::MoveTab(arg) => self.move_selected_tab(arg.as_deref()),
            WindowAction::ToggleLocalR9K => {
                let hide = self.session.settings.get(&keys::HIDE_SIMILAR);
                self.session.settings.set(&keys::HIDE_SIMILAR, !hide);
            }
            WindowAction::SetStreamerMode(arg) => {
                streamer_mode::apply_hotkey(&mut self.session.settings, arg.as_deref());
            }
            WindowAction::ChangeMultichannelContext(arg) => {
                let changed = split
                    .and_then(|id| self.split_mut(id))
                    .is_some_and(|split| change_multichannel_context(split, arg.as_deref()));
                if let (true, Some(id)) = (changed, split) {
                    self.context_changed(id, cx);
                }
            }
            WindowAction::ReloadEmotes(arg) => {
                let channel = split
                    .and_then(|id| self.split_by_id(id))
                    .and_then(split_channel_name);
                if let Some(channel) = channel {
                    self.session.reload_emotes(&channel, arg.as_deref());
                }
            }
            WindowAction::Split(name, args) => {
                if let Some(id) = split {
                    self.split_view_hotkey(id, &name, &args, cx);
                }
            }
            WindowAction::Popup(arg) => match arg.as_deref() {
                Some("split") => {
                    if let Some(id) = split {
                        self.popup_split_window(id);
                    }
                }
                Some("window") => self.popup_tab_window(self.selected_tab()),
                _ => tracing::warn!(r#"Invalid popup target. Use "split" or "window"."#),
            },
            WindowAction::OpenQuickSwitcher => self.open_quick_switcher(cx),
            WindowAction::OpenFollowedChannels => self.open_followed_channels(cx),
            WindowAction::HistoryBack => self.select_tab_history(false, cx),
            WindowAction::HistoryForward => self.select_tab_history(true, cx),
            WindowAction::SetTabVisibility(arg) => self.tab_visibility_hotkey(arg.as_deref(), cx),
            WindowAction::OpenSettings => {
                self.open_settings(
                    chatterino_session::settings_pages::tabs::Preference::None,
                    cx,
                );
            }
            WindowAction::Zoom(arg) => self.zoom_hotkey(arg.as_deref(), cx),
            // In neither renderer yet.
            WindowAction::ReopenSplit => {}
        }
    }

    /// The `openTab` hotkey: `next`, `previous`, `last` or an index.
    fn open_tab_by(&mut self, target: &str, cx: &mut Context<Self>) {
        let index = match target {
            "nextInGroup" | "previousInGroup" => chatterino_core::tab_groups::neighbor_in_group(
                &self.window().tabs,
                self.selected_tab(),
                target == "nextInGroup",
            ),
            _ => nb::hotkey_tab(&self.filter_passes(), self.selected_tab(), target),
        };
        if let Some(index) = index {
            self.select_tab(index, cx);
        }
    }

    /// The `moveTab` hotkey.
    fn move_selected_tab(&mut self, arg: Option<&str>) {
        let Some(arg) = arg else {
            tracing::warn!(
                "moveTab shortcut called without arguments. Takes only one argument: new index (number, \"next\" or \"previous\")"
            );
            return;
        };
        if self.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT) {
            return;
        }
        let selected = self.selected_tab();
        let tabs = &mut self.window_mut().tabs;
        match nb::move_target(selected, tabs.len(), arg) {
            Ok(Some(to)) => {
                nb::move_item(tabs, selected, to);
                self.session.save_layout();
            }
            Ok(None) => {}
            Err(err) => tracing::warn!("{err}"),
        }
    }

    /// A split hotkey: the menu-like ones go through the session, the
    /// rest move the split's view.
    fn split_view_hotkey(
        &mut self,
        id: SplitId,
        name: &str,
        args: &[String],
        cx: &mut Context<Self>,
    ) {
        let arg = args.first().map(String::as_str);
        match name {
            name if SPLIT_ACTIONS.contains(&name) => self.split_hotkey(id, name, args, cx),
            "scrollPage" => {
                if let Some(view) = self.splits.get(&id) {
                    // Glides with smooth scrolling on (wheel.rs).
                    self.glide_split(id, super::wheel::page(&view.list, arg == Some("up")));
                    cx.notify();
                }
            }
            "scrollToBottom" => {
                if let Some(view) = self.splits.get(&id) {
                    view.list.scroll_to_end();
                    view.list.set_follow_mode(FollowMode::Tail);
                }
            }
            "scrollToTop" => {
                if let Some(view) = self.splits.get(&id) {
                    view.list.scroll_to(ListOffset {
                        item_ix: 0,
                        offset_in_item: px(0.0),
                    });
                }
            }
            // `SplitContainer::selectNextSplit`.
            "focus" => {
                if let Some(next) = arg.and_then(|dir| self.split_beside(id, dir)) {
                    self.focus_split = Some(next);
                    self.focus_input = true;
                }
            }
            "showSearch" => self.open_search(Some(id), cx),
            "showGlobalSearch" => self.open_search(None, cx),
            _ => {}
        }
    }

    /// The split next to `id` in `direction` (`left`, `right`, `up`,
    /// `down`), nearest first.
    fn split_beside(&mut self, id: SplitId, direction: &str) -> Option<SplitId> {
        let selected = self.selected_tab();
        let tab = self.window_mut().tabs.get_mut(selected)?;
        let placement = tab.splits.layout(Rect::new(0.0, 0.0, 1000.0, 1000.0), 1.0);
        let center = |r: &Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let (_, from) = placement.splits.iter().find(|(s, _)| *s == id)?;
        let (fx, fy) = center(from);
        placement
            .splits
            .iter()
            .filter(|(s, _)| *s != id)
            .filter_map(|(s, rect)| {
                let (x, y) = center(rect);
                let (dx, dy) = (x - fx, y - fy);
                let ahead = match direction {
                    "left" => dx < 0.0 && rect.x + rect.w <= from.x + 1.0,
                    "right" => dx > 0.0 && rect.x >= from.x + from.w - 1.0,
                    "up" => dy < 0.0 && rect.y + rect.h <= from.y + 1.0,
                    "down" => dy > 0.0 && rect.y >= from.y + from.h - 1.0,
                    _ => false,
                };
                ahead.then_some((*s, dx * dx + dy * dy))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(s, _)| s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_shown_again_gives_the_keys_to_its_last_split() {
        let splits = [1, 2];
        // The keys were in another tab's split since.
        assert_eq!(split_for_keys(&splits, [Some(7), Some(2)]), Some(2));
        // One of its splits is about to get them.
        assert_eq!(split_for_keys(&splits, [Some(1), Some(2)]), Some(1));
        // The last one closed, or none was used yet.
        assert_eq!(split_for_keys(&splits, [None, Some(9)]), Some(1));
        assert_eq!(split_for_keys(&splits, [None, None]), Some(1));
        assert_eq!(split_for_keys(&[], [Some(1), Some(2)]), None);
    }
}
