//! Tab management rules from `Notebook`, `SplitNotebook` and
//! `NotebookTab`, as plain functions over tab lists so the UI only draws.

use crate::layout::{Ids, Node, SplitTree, Tab};

/// "Close Multiple Tabs" in the tab menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseScope {
    /// "Close All Visible Tabs".
    AllVisible,
    /// "Close Visible Tabs to Left" (or Top).
    Before,
    /// "Close Visible Tabs to Right" (or Bottom).
    After,
    /// "Close Other Visible Tabs".
    Others,
}

impl CloseScope {
    /// The menu entry and the confirmation question, with the words for
    /// before/after picked by the tab direction (`Left`/`Right` for tabs on
    /// top or bottom, `Top`/`Bottom` for tabs on a side).
    pub fn texts(self, vertical_tabs: bool) -> (String, String) {
        let (before, after) = if vertical_tabs {
            ("Top", "Bottom")
        } else {
            ("Left", "Right")
        };
        match self {
            Self::AllVisible => (
                "Close All Visible Tabs".to_owned(),
                "Are you sure you want to close all visible tabs?".to_owned(),
            ),
            Self::Before => (
                format!("Close Visible Tabs to {before}"),
                format!(
                    "Are you sure you want to close all visible tabs to the {}?",
                    before.to_lowercase()
                ),
            ),
            // The C++ doesn't lowercase this one.
            Self::After => (
                format!("Close Visible Tabs to {after}"),
                format!("Are you sure you want to close all visible tabs to the {after}?"),
            ),
            Self::Others => (
                "Close Other Visible Tabs".to_owned(),
                "Are you sure you want to close all other visible tabs?".to_owned(),
            ),
        }
    }
}

/// The tabs a "Close Multiple Tabs" entry closes for the tab at `index`,
/// highest index first so they can be removed in order.
pub fn tabs_to_close(visible: &[bool], index: usize, scope: CloseScope) -> Vec<usize> {
    let mut out: Vec<usize> = (0..visible.len())
        .filter(|&i| visible[i])
        .filter(|&i| match scope {
            CloseScope::AllVisible => true,
            CloseScope::Before => i < index,
            CloseScope::After => i > index,
            CloseScope::Others => i != index,
        })
        .collect();
    out.reverse();
    out
}

/// Which "Close Multiple Tabs" entries are enabled (`mousePressEvent`):
/// the submenu needs two visible tabs, "before" a visible tab before this
/// one, "after" one after it.
pub fn close_scope_enabled(visible: &[bool], index: usize, scope: CloseScope) -> bool {
    let count = visible.iter().filter(|v| **v).count();
    let visible_index = visible_index_of(visible, index);
    count > 1
        && match scope {
            CloseScope::AllVisible | CloseScope::Others => true,
            CloseScope::Before => visible_index.is_some_and(|v| v > 0),
            CloseScope::After => visible_index.is_some_and(|v| v + 1 < count),
        }
}

fn visible_index_of(visible: &[bool], index: usize) -> Option<usize> {
    visible
        .get(index)
        .copied()
        .unwrap_or(false)
        .then(|| visible[..index].iter().filter(|v| **v).count())
}

/// `Notebook::removePage` for the selected tab: the tab to select once
/// `removing` is gone, as an index into the list *after* removal. `None`
/// when it was the only tab.
pub fn selection_after_remove(visible: &[bool], removing: usize) -> Option<usize> {
    let count = visible.len();
    if count <= 1 {
        return None;
    }
    let after = |i: usize| if i > removing { i - 1 } else { i };
    let count_visible = visible.iter().filter(|v| **v).count();
    let Some(visible_index) = visible_index_of(visible, removing) else {
        // Not visible (can't happen for a selected tab): the next tab.
        return Some(after((removing + 1) % count));
    };
    if count_visible == 1 {
        // The only visible tab: any tab, even a hidden one.
        return Some(after((removing + 1) % count));
    }
    if visible_index == count_visible - 1 {
        // The last visible tab: the previous visible one.
        (0..removing).rev().find(|&i| visible[i]).map(after)
    } else {
        // Otherwise the next visible one.
        (removing + 1..count).find(|&i| visible[i]).map(after)
    }
}

/// The `moveTab` hotkey's target index: `next`, `previous` or a number.
/// `Ok(None)` when a generated index falls off either end (no error, like
/// the C++); `Err` for a bad argument or an out-of-range number.
pub fn move_target(selected: usize, count: usize, arg: &str) -> Result<Option<usize>, String> {
    let (index, generated) = match arg {
        "next" => (selected as i64 + 1, true),
        "previous" => (selected as i64 - 1, true),
        other => match other.parse::<i64>() {
            Ok(n) => (n, false),
            Err(_) => {
                return Err(format!(
                    "Invalid argument for moveTab shortcut: {other}. Use \"next\" or \"previous\" or an integer."
                ));
            }
        },
    };
    if index < 0 || index >= count as i64 {
        if generated {
            return Ok(None);
        }
        return Err(format!("Invalid index for moveTab shortcut: {index}."));
    }
    Ok(Some(index as usize))
}

/// `QList::move`: takes the item at `from` out and puts it at `to`.
pub fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) {
    if from == to || from >= items.len() || to >= items.len() {
        return;
    }
    let item = items.remove(from);
    items.insert(to, item);
}

/// `Notebook::sortTabsAlphabetically`: by title, case-insensitively,
/// keeping the order of equal titles.
pub fn sort_alphabetically(tabs: &mut [Tab]) {
    tabs.sort_by_cached_key(|t| t.title().to_lowercase());
}

/// `/appearance/tabVisibility` plus the hidden state ("Hide all tabs").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    All,
    LiveOnly,
    Hidden,
}

/// `Notebook::shouldShowTab`: the selected tab is always shown unless all
/// tabs are hidden; "Only show live tabs" keeps live tabs and those marked
/// "Show tab while offline".
pub fn is_tab_shown(visibility: Visibility, selected: bool, always_show: bool, live: bool) -> bool {
    match visibility {
        Visibility::Hidden => false,
        Visibility::All => true,
        Visibility::LiveOnly => selected || always_show || live,
    }
}

/// The `tabVisibilityFilter_` for "Only show live tabs" (the selected
/// tab is shown anyway). "Hide all tabs" doesn't filter.
pub fn passes_filter(visibility: Visibility, always_show: bool, live: bool) -> bool {
    visibility != Visibility::LiveOnly || always_show || live
}

/// `Notebook::selectNextTab` / `selectPreviousTab`: the next tab the
/// filter lets through, wrapping around; `None` when there is none.
pub fn neighbor(passes: &[bool], current: usize, forward: bool) -> Option<usize> {
    let size = passes.len();
    if size == 0 {
        return None;
    }
    let step = |i: usize| {
        if forward {
            (i + 1) % size
        } else {
            (i + size - 1) % size
        }
    };
    let mut index = step(current);
    while index != current {
        if passes[index] {
            return Some(index);
        }
        index = step(index);
    }
    None
}

/// The `openTab` hotkey's `next`, `previous`, `last` or number from 0
/// (`Notebook::selectLastTab`, `selectVisibleIndex`): only the tabs the
/// filter lets through count, and the open one (`current`), which the bar
/// always shows (`Notebook::setTabVisibilityFilter`).
pub fn hotkey_tab(passes: &[bool], current: usize, target: &str) -> Option<usize> {
    let mut passing = (0..passes.len()).filter(|&i| passes[i] || i == current);
    match target {
        "next" | "previous" => neighbor(passes, current, target == "next"),
        "last" => passing.next_back(),
        n => passing.nth(n.parse().ok()?),
    }
}

/// `SplitContainer::refreshTabLiveStatus`: live when a split's channel is
/// live; rerun when one is a rerun and none is live (a rerun also counts
/// as live, so it is skipped).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LiveStatus {
    pub live: bool,
    pub rerun: bool,
}

impl LiveStatus {
    /// From each split's channel status as `(live, rerun)`.
    pub fn of(channels: impl IntoIterator<Item = (bool, bool)>) -> Self {
        let mut status = Self::default();
        for (live, rerun) in channels {
            if rerun {
                status.rerun = true;
                continue;
            }
            if live {
                status.live = true;
                break;
            }
        }
        status
    }
}

/// `Notebook::duplicatePage`: the same splits (with new IDs) and custom
/// title, placed by the caller right after the original. The tab's own
/// flags start at their defaults.
pub fn duplicate(tab: &Tab, ids: &mut Ids) -> Tab {
    fn renumber(node: &mut Node, ids: &mut Ids) {
        match node {
            Node::Split(s) => s.id = ids.next_id(),
            Node::Container(c) => c.items.iter_mut().for_each(|n| renumber(n, ids)),
        }
    }
    let mut splits: SplitTree = tab.splits.clone();
    if let Some(root) = &mut splits.root {
        renumber(root, ids);
    }
    let mut copy = Tab::new(splits);
    copy.custom_title = tab.custom_title.clone();
    // A Rust addition: the copy stays in the same tab group.
    copy.group = tab.group.clone();
    copy
}

/// `NotebookTab::setCustomTitle` from the rename dialog: an empty name
/// goes back to the default title.
pub fn renamed_title(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Split;

    #[test]
    fn neighbors_skip_filtered_tabs() {
        let passes = [true, false, true, false];
        assert_eq!(neighbor(&passes, 0, true), Some(2));
        assert_eq!(neighbor(&passes, 2, true), Some(0));
        assert_eq!(neighbor(&passes, 0, false), Some(2));
        assert_eq!(neighbor(&[true], 0, true), None);
        assert_eq!(neighbor(&[true, false], 0, true), None);
    }

    #[test]
    fn hotkeys_count_only_the_tabs_that_pass() {
        let passes = [true, false, true, false];
        assert_eq!(hotkey_tab(&passes, 0, "next"), Some(2));
        assert_eq!(hotkey_tab(&passes, 0, "previous"), Some(2));
        assert_eq!(hotkey_tab(&passes, 0, "last"), Some(2));
        assert_eq!(hotkey_tab(&passes, 0, "0"), Some(0));
        assert_eq!(hotkey_tab(&passes, 0, "1"), Some(2));
        assert_eq!(hotkey_tab(&passes, 0, "2"), None);
        assert_eq!(hotkey_tab(&passes, 0, "x"), None);
        assert_eq!(hotkey_tab(&[false], 0, "last"), Some(0));
        assert_eq!(hotkey_tab(&[true; 3], 0, "last"), Some(2));
    }

    #[test]
    fn hotkeys_count_the_open_tab_though_it_does_not_pass() {
        // The bar shows an offline tab while it is open.
        let passes = [false, true, false, true];
        assert_eq!(hotkey_tab(&passes, 0, "0"), Some(0));
        assert_eq!(hotkey_tab(&passes, 0, "1"), Some(1));
        assert_eq!(hotkey_tab(&passes, 0, "2"), Some(3));
        assert_eq!(hotkey_tab(&passes, 0, "last"), Some(3));
        assert_eq!(hotkey_tab(&[true, false], 1, "last"), Some(1));
        assert_eq!(hotkey_tab(&[true, false], 0, "last"), Some(0));
    }

    #[test]
    fn closes_visible_tabs_around_one() {
        let visible = [true, false, true, true, true];
        assert_eq!(
            tabs_to_close(&visible, 2, CloseScope::AllVisible),
            [4, 3, 2, 0]
        );
        assert_eq!(tabs_to_close(&visible, 2, CloseScope::Before), [0]);
        assert_eq!(tabs_to_close(&visible, 2, CloseScope::After), [4, 3]);
        assert_eq!(tabs_to_close(&visible, 2, CloseScope::Others), [4, 3, 0]);

        assert!(close_scope_enabled(&visible, 2, CloseScope::Before));
        assert!(!close_scope_enabled(&visible, 0, CloseScope::Before));
        assert!(!close_scope_enabled(&visible, 4, CloseScope::After));
        assert!(!close_scope_enabled(&[true, false], 0, CloseScope::Others));
    }

    #[test]
    fn close_texts_follow_the_tab_direction() {
        assert_eq!(
            CloseScope::Before.texts(false),
            (
                "Close Visible Tabs to Left".to_owned(),
                "Are you sure you want to close all visible tabs to the left?".to_owned()
            )
        );
        assert_eq!(
            CloseScope::After.texts(true).0,
            "Close Visible Tabs to Bottom"
        );
        assert_eq!(
            CloseScope::After.texts(true).1,
            "Are you sure you want to close all visible tabs to the Bottom?"
        );
    }

    #[test]
    fn picks_the_next_tab_like_browsers() {
        // Middle tab: the next one, which takes its index.
        assert_eq!(selection_after_remove(&[true, true, true], 1), Some(1));
        // Last visible tab: the previous visible one.
        assert_eq!(selection_after_remove(&[true, true, false], 1), Some(0));
        // Skips hidden tabs.
        assert_eq!(
            selection_after_remove(&[true, true, false, true], 1),
            Some(2)
        );
        // The only visible tab: any tab.
        assert_eq!(selection_after_remove(&[false, true, false], 1), Some(1));
        assert_eq!(selection_after_remove(&[true], 0), None);
    }

    #[test]
    fn move_tab_targets() {
        assert_eq!(move_target(1, 3, "next"), Ok(Some(2)));
        assert_eq!(move_target(2, 3, "next"), Ok(None));
        assert_eq!(move_target(0, 3, "previous"), Ok(None));
        assert_eq!(move_target(0, 3, "2"), Ok(Some(2)));
        assert!(move_target(0, 3, "3").is_err());
        assert!(move_target(0, 3, "x").is_err());

        let mut v = vec!['a', 'b', 'c', 'd'];
        move_item(&mut v, 0, 2);
        assert_eq!(v, ['b', 'c', 'a', 'd']);
        move_item(&mut v, 3, 0);
        assert_eq!(v, ['d', 'b', 'c', 'a']);
    }

    fn tab(channel: &str, title: Option<&str>) -> Tab {
        let mut tree = SplitTree::default();
        tree.insert(
            Split::chat(1, channel),
            None,
            crate::layout::Direction::Right,
        );
        let mut t = Tab::new(tree);
        t.custom_title = title.map(str::to_owned);
        t
    }

    #[test]
    fn sorts_by_title_ignoring_case() {
        let mut tabs = vec![tab("b", None), tab("x", Some("A")), tab("c", None)];
        sort_alphabetically(&mut tabs);
        let titles: Vec<String> = tabs.iter().map(Tab::title).collect();
        assert_eq!(titles, ["A", "b", "c"]);
    }

    #[test]
    fn visibility_and_live_status() {
        use Visibility::*;
        assert!(is_tab_shown(All, false, false, false));
        assert!(!is_tab_shown(Hidden, true, true, true));
        assert!(!is_tab_shown(LiveOnly, false, false, false));
        assert!(is_tab_shown(LiveOnly, true, false, false));
        assert!(is_tab_shown(LiveOnly, false, true, false));
        assert!(is_tab_shown(LiveOnly, false, false, true));

        assert_eq!(
            LiveStatus::of([(true, true), (false, false)]),
            LiveStatus {
                live: false,
                rerun: true
            }
        );
        assert_eq!(
            LiveStatus::of([(true, false)]),
            LiveStatus {
                live: true,
                rerun: false
            }
        );
    }

    #[test]
    fn duplicates_with_new_split_ids() {
        let mut original = tab("forsen", Some("mine"));
        original.highlights_enabled = false;
        let mut ids = Ids::default();
        ids.next_id();
        let copy = duplicate(&original, &mut ids);
        assert_eq!(copy.custom_title.as_deref(), Some("mine"));
        assert!(copy.highlights_enabled);
        assert_eq!(copy.splits.splits()[0].channel, "forsen");
        assert_ne!(copy.splits.splits()[0].id, original.splits.splits()[0].id);
        assert_ne!(copy.uid.0, original.uid.0);
        assert_eq!(renamed_title(""), None);
    }
}
