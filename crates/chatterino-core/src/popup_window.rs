//! Popup windows: the extra windows next to the main one, each with its
//! own tabs and splits (`WindowType::Popup`).
//!
//! Ported from `Split::popup`, `SplitContainer::popup` and
//! `WindowManager::openInPopup` (`widgets/splits/Split.cpp`,
//! `widgets/splits/SplitContainer.cpp`, `singletons/WindowManager.cpp`).
//! The windows themselves are drawn by the app; this builds what goes in
//! them and keeps them in the [`WindowLayout`] so `window-layout.json`
//! saves them with `"type": "popup"`.

use crate::layout::{
    Direction, Docked, Ids, Split, SplitId, SplitTree, Tab, Window, WindowLayout, WindowUid,
};
use crate::notebook;

/// A popup window with one tab, selected.
fn popup_with(mut tab: Tab) -> Window {
    tab.selected = true;
    let mut window = Window::main(vec![tab]);
    window.main = false;
    window
}

/// `Split::popup`: a new window whose one split shows what `split` shows,
/// with its moderation mode and filters.
pub fn from_split(split: &Split, ids: &mut Ids) -> Window {
    let copy = Split {
        id: ids.next_id(),
        kind: split.kind.clone(),
        channel: split.channel.clone(),
        chat_name: split.chat_name.clone(),
        multi: split.multi.clone(),
        moderation_mode: split.moderation_mode,
        filters: split.filters.clone(),
        check_spelling: None,
        flex_h: 1.0,
        flex_v: 1.0,
    };
    let mut tree = SplitTree::default();
    tree.insert(copy, None, Direction::Right);
    popup_with(Tab::new(tree))
}

/// `SplitContainer::popup`: a new window with a copy of the tab: its
/// title, highlight and "show while offline" options, and its splits.
pub fn from_tab(tab: &Tab, ids: &mut Ids) -> Window {
    let mut copy = notebook::duplicate(tab, ids);
    copy.highlights_enabled = tab.highlights_enabled;
    copy.always_show = tab.always_show;
    // A popped-out tab is alone in its window: it shows its own name,
    // not the name of the tab group it came from.
    copy.group = None;
    copy.pinned = false;
    popup_with(copy)
}

/// `WindowManager::openInPopup`: a new window with one split showing a
/// Twitch channel.
pub fn for_channel(channel: &str, ids: &mut Ids) -> Window {
    let mut tree = SplitTree::default();
    tree.insert(Split::chat(ids.next_id(), channel), None, Direction::Right);
    popup_with(Tab::new(tree))
}

/// `AttachedWindow`: a window with one split showing `channel` (empty
/// for none yet), docked over a browser window. Not saved.
pub fn docked(channel: &str, docked: Docked, ids: &mut Ids) -> Window {
    let mut window = for_channel(channel, ids);
    window.docked = Some(docked);
    window
}

/// `AttachedWindow::setChannel`: the docked window's split shows
/// `channel` now. Returns that split if this changed it.
pub fn show_in_docked(window: &mut Window, channel: &str) -> Option<SplitId> {
    let tab = window.tabs.first_mut()?;
    let id = tab.splits.splits().first()?.id;
    let split = tab.splits.split_mut(id)?;
    if split.shows_chat(channel) {
        return None;
    }
    *split = Split::chat(id, channel);
    Some(id)
}

impl WindowLayout {
    /// The index of the window docked as `key`.
    pub fn docked_index(&self, key: u64) -> Option<usize> {
        self.windows
            .iter()
            .position(|w| w.docked.as_ref().is_some_and(|d| d.key == key))
    }

    /// Closes a split, in whichever window it is. One docked over a browser
    /// stays: an `AttachedWindow` has no `SplitContainer` to delete it, and
    /// the browser goes on choosing its channel.
    pub fn close_split(&mut self, id: SplitId) {
        let windows = self.windows.iter_mut().filter(|w| w.docked.is_none());
        for tab in windows.flat_map(|w| &mut w.tabs) {
            tab.splits.remove(id);
        }
    }

    /// The index of a window, by its uid.
    pub fn index_of(&self, uid: WindowUid) -> Option<usize> {
        self.windows.iter().position(|w| w.uid.0 == uid.0)
    }

    /// The main window's index; there is always one once the app runs.
    pub fn main_index(&self) -> Option<usize> {
        self.windows.iter().position(|w| w.main)
    }

    /// The popup windows' uids, in order.
    pub fn popup_uids(&self) -> Vec<WindowUid> {
        self.windows
            .iter()
            .filter(|w| !w.main)
            .map(|w| w.uid)
            .collect()
    }

    /// Makes every window ready to show (`WindowManager::initialize`):
    /// each has a tab, and one of them is selected.
    pub fn ensure_tabs(&mut self) {
        for window in &mut self.windows {
            if window.tabs.is_empty() {
                window.tabs.push(Tab::new(SplitTree::default()));
            }
            if !window.tabs.iter().any(|t| t.selected) {
                window.tabs[0].selected = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::MultiSpec;

    #[test]
    fn split_popup_copies_channel_mode_and_filters() {
        let mut ids = Ids::default();
        let mut split = Split::chat(ids.next_id(), "forsen");
        split.moderation_mode = true;
        split.filters = vec!["f1".to_owned()];
        split.check_spelling = Some(true);
        split.flex_h = 3.0;
        let window = from_split(&split, &mut ids);
        assert!(!window.main);
        assert_eq!(window.tabs.len(), 1);
        assert!(window.tabs[0].selected);
        let splits = window.tabs[0].splits.splits();
        assert_eq!(splits.len(), 1);
        let copy = splits[0];
        assert_ne!(copy.id, split.id);
        assert_eq!(copy.channel, "forsen");
        assert_eq!(copy.kind, "twitch");
        assert!(copy.moderation_mode);
        assert_eq!(copy.filters, ["f1"]);
        assert_eq!(copy.check_spelling, None);
        assert_eq!(copy.flex_h, 1.0);
    }

    #[test]
    fn tab_popup_leaves_its_group() {
        let mut ids = Ids::default();
        let mut tree = SplitTree::default();
        tree.insert(Split::chat(ids.next_id(), "boxbox"), None, Direction::Right);
        let mut tab = Tab::new(tree);
        tab.group = Some("others".to_owned());
        tab.pinned = true;
        let window = from_tab(&tab, &mut ids);
        assert_eq!(window.tabs[0].group, None);
        assert!(!window.tabs[0].pinned);
    }

    #[test]
    fn split_popup_keeps_multi_channels() {
        let mut ids = Ids::default();
        let spec = MultiSpec {
            children: vec!["a".to_owned(), "b".to_owned()],
            ..MultiSpec::default()
        };
        let split = Split::multi(ids.next_id(), spec.clone());
        let window = from_split(&split, &mut ids);
        let copy = window.tabs[0].splits.splits()[0].clone();
        assert_eq!(copy.kind, "multi");
        assert_eq!(copy.multi.unwrap().children, spec.children);
    }

    #[test]
    fn tab_popup_copies_the_tab_with_new_ids() {
        let mut ids = Ids::default();
        let mut tree = SplitTree::default();
        let a = ids.next_id();
        tree.insert(Split::chat(a, "a"), None, Direction::Right);
        tree.insert(Split::chat(ids.next_id(), "b"), Some(a), Direction::Below);
        let mut tab = Tab::new(tree);
        tab.custom_title = Some("Mine".to_owned());
        tab.highlights_enabled = false;
        tab.always_show = true;
        let window = from_tab(&tab, &mut ids);
        let copy = &window.tabs[0];
        assert!(copy.selected);
        assert_ne!(copy.uid.0, tab.uid.0);
        assert_eq!(copy.custom_title.as_deref(), Some("Mine"));
        assert!(!copy.highlights_enabled);
        assert!(copy.always_show);
        let old: Vec<_> = tab.splits.splits().iter().map(|s| s.id).collect();
        let new: Vec<_> = copy.splits.splits().iter().map(|s| s.id).collect();
        assert_eq!(new.len(), 2);
        assert!(new.iter().all(|id| !old.contains(id)));
        assert_eq!(copy.splits.title(), tab.splits.title());
    }

    #[test]
    fn channel_popup_and_saving() {
        let mut ids = Ids::default();
        let mut layout = WindowLayout {
            windows: vec![Window::main(Vec::new())],
        };
        layout.windows.push(for_channel("pajlada", &mut ids));
        layout.ensure_tabs();
        assert_eq!(layout.main_index(), Some(0));
        let uids = layout.popup_uids();
        assert_eq!(uids.len(), 1);
        assert_eq!(layout.index_of(uids[0]), Some(1));
        assert!(layout.windows[0].tabs[0].selected, "main got a tab");

        let json = layout.to_json();
        assert!(json.contains(r#""type": "popup""#));
        let again = WindowLayout::parse(&json, &mut Ids::default()).unwrap();
        assert!(!again.windows[1].main);
        assert_eq!(again.windows[1].tabs[0].title(), "pajlada");
    }

    #[test]
    fn docked_windows_are_not_saved() {
        let mut ids = Ids::default();
        let mut layout = WindowLayout {
            windows: vec![Window::main(Vec::new())],
        };
        let docked = Docked {
            key: 3,
            title: "t".to_owned(),
        };
        layout
            .windows
            .push(super::docked("forsen", docked, &mut ids));
        assert_eq!(layout.docked_index(3), Some(1));
        assert_eq!(layout.docked_index(4), None);
        assert_eq!(layout.windows[1].tabs[0].title(), "forsen");
        let again = WindowLayout::parse(&layout.to_json(), &mut Ids::default()).unwrap();
        assert_eq!(again.windows.len(), 1);

        let window = &mut layout.windows[1];
        let id = window.tabs[0].splits.splits()[0].id;
        assert_eq!(show_in_docked(window, "forsen"), None);
        assert_eq!(show_in_docked(window, "xqc"), Some(id));
        let split = window.tabs[0].splits.splits()[0];
        assert_eq!((split.id, split.channel.as_str()), (id, "xqc"));

        // It can't be closed, so the browser's next channel has a place.
        layout.close_split(id);
        let window = &mut layout.windows[1];
        assert_eq!(show_in_docked(window, "nymn"), Some(id));
        // Another popup's split closes.
        layout.windows[1].docked = None;
        layout.close_split(id);
        assert!(!layout.has_split(id));
    }
}
