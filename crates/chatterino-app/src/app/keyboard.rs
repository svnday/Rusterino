//! Which split's box gets the keys. In Qt every window and popup has its
//! own focus, and gets it back when the one over it closes. Here most of
//! them share one egui context, which knows a single focused widget and
//! takes the focus from a text box whenever a click ends elsewhere.

use std::collections::HashSet;

use chatterino_core::layout::{Placement, Rect, SplitId};
use eframe::egui;

use super::ChatterinoApp;

/// Who has the keys in one window of the app.
#[derive(Default)]
pub(super) struct Keys {
    /// The egui window (a dialog, the chatter list…) that has the keys, as
    /// it was opened or clicked last. `None`: the splits have them, and
    /// split hotkeys go to the focused split. Menus and tooltips don't
    /// count.
    window: Option<egui::LayerId>,
    /// The egui windows open last frame.
    open: HashSet<egui::LayerId>,
    /// A click or an egui window took the keys from the focused split's
    /// box, which gets them back.
    give_back: bool,
    /// The user typed text last, rather than clicked or pressed a shortcut.
    typing: bool,
    /// The splits of this window that were focused, the last one first.
    recent: Vec<SplitId>,
}

impl Keys {
    pub(super) fn with_splits(&self) -> bool {
        self.window.is_none()
    }

    fn note_event(&mut self, event: &egui::Event) {
        match event {
            egui::Event::Text(_) | egui::Event::Paste(_) => self.typing = true,
            // An empty one can come with the focus.
            egui::Event::Ime(
                egui::ImeEvent::Preedit { text, .. } | egui::ImeEvent::Commit(text),
            ) => self.typing |= !text.is_empty(),
            egui::Event::PointerButton { pressed: true, .. } => self.typing = false,
            egui::Event::Key {
                pressed: true,
                modifiers,
                ..
            } if modifiers.command || modifiers.alt => self.typing = false,
            _ => {}
        }
    }

    /// `clicked` is the layer under a mouse button that went down.
    fn note_click(&mut self, clicked: Option<egui::LayerId>) {
        match clicked.map(|l| l.order) {
            None | Some(egui::Order::Background) => self.window = None,
            Some(egui::Order::Middle) => self.window = clicked,
            Some(_) => {}
        }
    }

    /// The egui windows open now, with the modal dialog over them if there
    /// is one. True if one that opened takes the keys from the splits.
    fn note_windows(
        &mut self,
        mut open: HashSet<egui::LayerId>,
        modal: Option<egui::LayerId>,
    ) -> bool {
        open.extend(modal);
        if self.window.is_some_and(|w| !open.contains(&w)) {
            self.window = None;
            self.give_back = true;
        }
        let new = open.iter().find(|l| !self.open.contains(l)).copied();
        // One that opens by itself (streamlink's question, an expired
        // login) doesn't interrupt typing. egui lets nothing else have the
        // keys under a modal dialog.
        let takes = new.filter(|_| !self.typing || modal.is_some());
        if takes.is_some() {
            self.window = modal.or(takes);
        }
        self.open = open;
        takes.is_some()
    }

    fn note_split(&mut self, split: SplitId) {
        if self.recent.first() != Some(&split) {
            self.recent.retain(|s| *s != split);
            self.recent.insert(0, split);
        }
    }

    /// The split to focus when the window is used again or its tab changes
    /// without a click in one of `splits`, the shown ones: the last focused,
    /// else the first.
    pub(super) fn split_among(&self, splits: impl Iterator<Item = SplitId>) -> Option<SplitId> {
        let splits: Vec<SplitId> = splits.collect();
        let last = self.recent.iter().find(|s| splits.contains(s));
        last.or(splits.first()).copied()
    }
}

impl ChatterinoApp {
    /// Notes what was clicked, typed and opened in the window being drawn.
    /// Called once its egui windows are drawn.
    pub(super) fn track_keys(&mut self, ctx: &egui::Context) {
        let clicked = ctx.input(|i| {
            for event in &i.events {
                self.keys.note_event(event);
            }
            i.pointer
                .primary_pressed()
                .then(|| i.pointer.interact_pos())
                .flatten()
        });
        if let Some(pos) = clicked {
            self.keys.note_click(ctx.layer_id_at(pos));
        }
        // After the click: a window the click opened takes the keys.
        let had_window = !self.keys.with_splits();
        let (open, modal, focused) = ctx.memory(|m| {
            let layers = m.areas().visible_layer_ids().into_iter();
            let open = layers.filter(|l| l.order == egui::Order::Middle).collect();
            (open, m.top_modal_layer(), m.focused())
        });
        if self.keys.note_windows(open, modal)
            && let Some(id) = focused
            && self.inputs.values().any(|i| i.text_id() == Some(id))
        {
            // Or Enter would send the split's text.
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
        if had_window && self.keys.with_splits() {
            // For `focus_pressed_split`, which has run in this frame.
            ctx.request_repaint();
        }
    }

    /// The selected tab's split that had the keys last gets them, or its
    /// first one (`Notebook::select`, `SplitContainer::focusInEvent`).
    pub(super) fn focus_selected_tab(&mut self) {
        let tab = self.window().tabs.get(self.selected_tab_index());
        let splits = tab.map(|t| t.splits.splits()).unwrap_or_default();
        let ids: Vec<SplitId> = splits.iter().map(|s| s.id).collect();
        let split = self.window_keys().split_among(ids.into_iter());
        self.focus_split(split);
    }

    /// The keys of [`Self::window`], which a card, search or thread also
    /// acts on while the main window is drawn.
    fn window_keys(&mut self) -> &mut Keys {
        let uid = self.window().uid.0;
        match self.window_uis.get_mut(&uid) {
            Some(ui) => &mut ui.keys,
            None => &mut self.keys,
        }
    }

    /// Focuses a split of [`Self::window`]. Its box gets the keys as
    /// soon as it is drawn; while an egui window has them, once that closes.
    pub(super) fn focus_split(&mut self, split: Option<SplitId>) {
        let keys = self.window_keys();
        let with_splits = keys.with_splits();
        // The wheel also changes the tab of a window that isn't in use. Its
        // split is the focused one once the window is.
        if self.window().uid.0 != self.selected_window {
            if let Some(id) = split {
                self.window_keys().note_split(id);
            }
            self.focus_input.extend(split.filter(|_| with_splits));
            return;
        }
        self.focused = split;
        if with_splits {
            self.focus_input = split.into_iter().collect();
        }
    }

    /// A mouse button that goes down anywhere in a split gives it the keys
    /// (`ChannelView`'s `ClickFocus`, `SplitHeader::mousePressEvent`).
    /// Called once the splits in `area` are drawn, when egui has handled
    /// the press: a text box that was clicked has the keys already.
    pub(super) fn focus_pressed_split(
        &mut self,
        ui: &egui::Ui,
        area: egui::Rect,
        placement: &Placement,
    ) {
        let ctx = ui.ctx();
        // `focused` can be a split of another window.
        let focused = self
            .focused
            .filter(|f| placement.splits.iter().any(|(id, _)| id == f));
        if let Some(id) = focused {
            self.keys.note_split(id);
        }
        // Other widgets don't type.
        let text_box = ctx
            .memory(|m| m.focused())
            .filter(|id| egui::TextEdit::load_state(ctx, *id).is_some());
        if self.keys.give_back
            && self.keys.with_splits()
            && !ctx.any_popup_open()
            && let Some(input) = focused.and_then(|id| self.inputs.get(&id))
        {
            self.keys.give_back = false;
            if text_box.is_none() {
                input.focus(ctx);
            }
        }

        let (pos, pressed, clicked) = ctx.input(|i| {
            let at = i.pointer.press_origin().or(i.pointer.interact_pos());
            (at, i.pointer.any_pressed(), i.pointer.any_click())
        });
        // Menus and popups over the splits keep their clicks.
        let Some(pos) = pos.filter(|p| ctx.layer_id_at(*p) == Some(ui.layer_id())) else {
            return;
        };
        let hit = |r: Rect| {
            egui::Rect::from_min_size(egui::pos2(r.x, r.y), egui::vec2(r.w, r.h)).contains(pos)
        };
        // The dividers' edges lie over the splits: resizing moves no keys.
        if pressed
            && area.contains(pos)
            && !placement.handles.iter().any(|h| hit(h.rect))
            && let Some((id, _)) = placement.splits.iter().find(|(_, r)| hit(*r))
        {
            self.focused = Some(*id);
            self.keys.note_split(*id);
            self.keys.window = None;
            let clicked_box = text_box
                .and_then(|id| ctx.read_response(id))
                .is_some_and(|r| r.contains_pointer());
            match self.inputs.get(id) {
                _ if clicked || clicked_box => {}
                Some(input) => input.focus(ctx),
                // No channel yet, so no box: nobody types.
                None => {
                    if let Some(id) = text_box {
                        ctx.memory_mut(|m| m.surrender_focus(id));
                    }
                }
            }
        }
        // When a click ends, egui takes the keys from a box that isn't under
        // the mouse, also when a tab or a button above the splits was
        // clicked. They go back in the next frame, or when the menu or the
        // dialog that the click opened has closed. Not in this one: the box
        // ends an input method's composition only when drawn without them.
        if clicked {
            self.keys.give_back = true;
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(order: egui::Order, name: &str) -> egui::LayerId {
        egui::LayerId::new(order, egui::Id::unique(name))
    }

    fn window(name: &str) -> egui::LayerId {
        layer(egui::Order::Middle, name)
    }

    fn typed(keys: &mut Keys) {
        keys.note_event(&egui::Event::Text("a".into()));
    }

    #[test]
    fn a_window_has_the_keys_until_it_closes() {
        let mut keys = Keys::default();
        assert!(keys.with_splits());
        assert!(keys.note_windows([window("dialog")].into(), None));
        assert!(!keys.with_splits());
        // It opened already.
        assert!(!keys.note_windows([window("dialog")].into(), None));
        assert!(!keys.give_back);
        assert!(!keys.note_windows([].into(), None));
        assert!(keys.with_splits());
        assert!(keys.give_back);
    }

    #[test]
    fn a_dialog_gives_the_keys_back_with_another_window_open() {
        let mut keys = Keys::default();
        keys.note_windows([window("list")].into(), None);
        // A split is clicked, then a dialog opens and closes.
        keys.note_click(Some(layer(egui::Order::Background, "splits")));
        assert!(keys.with_splits());
        keys.note_windows([window("list"), window("dialog")].into(), None);
        assert!(!keys.with_splits());
        // Clicking the dialog's button, or a menu, changes nothing.
        keys.note_click(Some(window("dialog")));
        keys.note_click(Some(layer(egui::Order::Foreground, "menu")));
        keys.note_windows([window("list")].into(), None);
        assert!(keys.with_splits());
        assert!(keys.give_back);
    }

    #[test]
    fn a_window_that_opens_by_itself_does_not_interrupt_typing() {
        let mut keys = Keys::default();
        typed(&mut keys);
        assert!(!keys.note_windows([window("streamlink")].into(), None));
        assert!(keys.with_splits());
        // Only a click gives it the keys.
        keys.note_click(Some(window("streamlink")));
        assert!(!keys.with_splits());

        // But one opened with a shortcut has them.
        let mut keys = Keys::default();
        typed(&mut keys);
        keys.note_event(&egui::Event::Key {
            key: egui::Key::R,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        });
        assert!(keys.note_windows([window("dialog")].into(), None));
    }

    #[test]
    fn a_modal_dialog_has_the_keys_even_while_typing() {
        let mut keys = Keys::default();
        typed(&mut keys);
        let modal = layer(egui::Order::Foreground, "rename");
        assert!(keys.note_windows([].into(), Some(modal)));
        assert!(!keys.with_splits());
        keys.note_windows([].into(), None);
        assert!(keys.with_splits());
        assert!(keys.give_back);
    }

    #[test]
    fn a_window_remembers_its_split() {
        let mut keys = Keys::default();
        let mut ids = chatterino_core::layout::Ids::default();
        let [a, b, c] = [ids.next_id(), ids.next_id(), ids.next_id()];
        assert_eq!(keys.split_among([a, b].into_iter()), Some(a));
        keys.note_split(b);
        assert_eq!(keys.split_among([a, b].into_iter()), Some(b));
        assert_eq!(keys.split_among([b, a].into_iter()), Some(b));
        // Another tab is open now, or the split is gone.
        assert_eq!(keys.split_among([c, a].into_iter()), Some(c));
        assert_eq!(keys.split_among([].into_iter()), None);
    }

    #[test]
    fn every_tab_remembers_its_split() {
        let mut keys = Keys::default();
        let mut ids = chatterino_core::layout::Ids::default();
        let [a, b, c, d] = [ids.next_id(), ids.next_id(), ids.next_id(), ids.next_id()];
        let (first, second) = ([a, b], [c, d]);
        for id in [d, c, b, b] {
            keys.note_split(id);
        }
        // Back in the second tab, then in the first one.
        assert_eq!(keys.split_among(second.into_iter()), Some(c));
        keys.note_split(c);
        assert_eq!(keys.split_among(first.into_iter()), Some(b));
    }
}
