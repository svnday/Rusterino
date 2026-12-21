//! Undo for tab arrangement changes (a Rust addition): moving tabs,
//! grouping, pinning, renaming a group or changing its colour. The
//! renderers don't report each change: they show the tabs to
//! [`TabUndo::observe`] once a frame, which notices any change in the
//! arrangement and keeps the arrangement before it. Opening or closing
//! tabs isn't undone, since the chats themselves come and go.

use std::collections::{BTreeMap, HashMap};

use crate::layout::Tab;

/// How many changes can be undone.
const DEPTH: usize = 30;

/// One tab's place in an arrangement.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    uid: u64,
    title: String,
    group: Option<String>,
    pinned: bool,
}

/// The order, groups and pins of a window's tabs, and the group colours.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrangement {
    tabs: Vec<Place>,
    colors: String,
}

impl Arrangement {
    pub fn of(tabs: &[Tab], colors: &str) -> Self {
        Self {
            tabs: tabs
                .iter()
                .map(|t| Place {
                    uid: t.uid.0,
                    title: t.title(),
                    group: t.group.clone(),
                    pinned: t.pinned,
                })
                .collect(),
            colors: colors.to_owned(),
        }
    }

    fn uids(&self) -> Vec<u64> {
        let mut uids: Vec<u64> = self.tabs.iter().map(|p| p.uid).collect();
        uids.sort_unstable();
        uids
    }

    /// The same tabs, groups, pins and colours (titles may differ).
    fn same(&self, other: &Self) -> bool {
        self.colors == other.colors
            && self.tabs.len() == other.tabs.len()
            && self
                .tabs
                .iter()
                .zip(&other.tabs)
                .all(|(a, b)| a.uid == b.uid && a.group == b.group && a.pinned == b.pinned)
    }

    fn members(&self) -> BTreeMap<&str, Vec<u64>> {
        let mut groups: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
        for p in &self.tabs {
            if let Some(g) = &p.group {
                groups.entry(g).or_default().push(p.uid);
            }
        }
        groups
    }
}

/// A change that can be undone: the arrangement before it, and what it
/// did, for the toast.
#[derive(Clone, Debug)]
struct Change {
    before: Arrangement,
    what: String,
}

/// A window's undo history.
#[derive(Default, Debug)]
pub struct TabUndo {
    last: Option<Arrangement>,
    changes: Vec<Change>,
}

/// What an undo did: the group colours to save again and what it undid.
#[derive(Debug, PartialEq, Eq)]
pub struct Undone {
    pub colors: String,
    pub what: String,
}

impl TabUndo {
    /// Notes the window's arrangement now. Returns what changed when the
    /// same tabs were moved, grouped, pinned or recoloured since the last
    /// call; opening or closing tabs starts afresh from the new tabs.
    pub fn observe(&mut self, tabs: &[Tab], colors: &str) -> Option<String> {
        let now = Arrangement::of(tabs, colors);
        let Some(last) = self.last.take() else {
            self.last = Some(now);
            return None;
        };
        if last.same(&now) {
            self.last = Some(now);
            return None;
        }
        let what = (last.uids() == now.uids()).then(|| describe(&last, &now));
        if let Some(what) = &what {
            self.changes.push(Change {
                before: last,
                what: what.clone(),
            });
            if self.changes.len() > DEPTH {
                self.changes.remove(0);
            }
        }
        self.last = Some(now);
        what
    }

    /// Whether there is a change to undo.
    pub fn can_undo(&self) -> bool {
        !self.changes.is_empty()
    }

    /// Puts the tabs back as they were before the last change. Tabs
    /// opened since keep their place after the others.
    pub fn undo(&mut self, tabs: &mut [Tab]) -> Option<Undone> {
        let change = self.changes.pop()?;
        restore(tabs, &change.before);
        self.last = Some(Arrangement {
            tabs: Arrangement::of(tabs, "").tabs,
            colors: change.before.colors.clone(),
        });
        Some(Undone {
            colors: change.before.colors,
            what: change.what,
        })
    }
}

fn restore(tabs: &mut [Tab], to: &Arrangement) {
    let order: HashMap<u64, usize> = to
        .tabs
        .iter()
        .enumerate()
        .map(|(i, p)| (p.uid, i))
        .collect();
    // A stable sort keeps tabs it doesn't know in their order, last.
    tabs.sort_by_key(|t| order.get(&t.uid.0).copied().unwrap_or(usize::MAX));
    for tab in tabs.iter_mut() {
        if let Some(p) = order.get(&tab.uid.0).map(|&i| &to.tabs[i]) {
            tab.group.clone_from(&p.group);
            tab.pinned = p.pinned;
        }
    }
}

/// A few words on what changed from `before` to `after` (the same tabs).
fn describe(before: &Arrangement, after: &Arrangement) -> String {
    let title = |uid: u64| {
        after
            .tabs
            .iter()
            .find(|p| p.uid == uid)
            .map_or_else(String::new, |p| p.title.clone())
    };
    let (old, new) = (before.members(), after.members());
    // A renamed group: the same members under a new name.
    let gone: Vec<_> = old.iter().filter(|(g, _)| !new.contains_key(*g)).collect();
    let made: Vec<_> = new.iter().filter(|(g, _)| !old.contains_key(*g)).collect();
    if let ([(from, a)], [(to, b)]) = (gone.as_slice(), made.as_slice())
        && a == b
    {
        return format!("Renamed group {from} to {to}");
    }
    let moved_group: Vec<&Place> = before
        .tabs
        .iter()
        .filter(|p| {
            after
                .tabs
                .iter()
                .find(|q| q.uid == p.uid)
                .is_some_and(|q| q.group != p.group)
        })
        .collect();
    if !moved_group.is_empty() {
        if let [(name, members)] = made.as_slice() {
            return match members.as_slice() {
                [a, b] => format!("Grouped {} and {}", title(*a), title(*b)),
                _ => format!("Made group {name}"),
            };
        }
        if let ([(name, _)], []) = (gone.as_slice(), made.as_slice())
            && moved_group
                .iter()
                .all(|p| p.group.as_deref() == Some(**name))
        {
            return format!("Ungrouped {name}");
        }
        if let [p] = moved_group.as_slice() {
            let now = after
                .tabs
                .iter()
                .find(|q| q.uid == p.uid)
                .and_then(|q| q.group.clone());
            return match (&p.group, now) {
                (_, Some(g)) => format!("Added {} to {g}", title(p.uid)),
                (Some(g), None) => format!("Removed {} from {g}", title(p.uid)),
                (None, None) => "Changed tab groups".to_owned(),
            };
        }
        return "Changed tab groups".to_owned();
    }
    let pins: Vec<(&Place, bool)> = after
        .tabs
        .iter()
        .filter_map(|q| {
            let p = before.tabs.iter().find(|p| p.uid == q.uid)?;
            (p.pinned != q.pinned).then_some((q, q.pinned))
        })
        .collect();
    match pins.as_slice() {
        [] => {}
        [(p, true)] => return format!("Pinned {}", p.title),
        [(p, false)] => return format!("Unpinned {}", p.title),
        _ => {
            return match pins[0].0.group.as_deref() {
                Some(g)
                    if pins
                        .iter()
                        .all(|(p, on)| !on && p.group.as_deref() == Some(g)) =>
                {
                    format!("Collapsed {g}")
                }
                _ => "Changed pinned tabs".to_owned(),
            };
        }
    }
    let order = |a: &Arrangement, skip: &[u64]| -> Vec<u64> {
        a.tabs
            .iter()
            .map(|p| p.uid)
            .filter(|u| !skip.contains(u))
            .collect()
    };
    if order(before, &[]) != order(after, &[]) {
        // One tab moved: the others keep their order without it.
        if let Some(p) = after
            .tabs
            .iter()
            .find(|p| order(before, &[p.uid]) == order(after, &[p.uid]))
        {
            return format!("Moved {}", p.title);
        }
        // A whole group moved.
        for (g, members) in &new {
            if order(before, members) == order(after, members) {
                return format!("Moved {g}");
            }
        }
        return "Moved tabs".to_owned();
    }
    if before.colors != after.colors {
        return "Changed group colour".to_owned();
    }
    "Changed tabs".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::SplitTree;

    fn tab(title: &str) -> Tab {
        let mut t = Tab::new(SplitTree::default());
        t.custom_title = Some(title.to_owned());
        t
    }

    fn titles(tabs: &[Tab]) -> Vec<String> {
        tabs.iter().map(Tab::title).collect()
    }

    #[test]
    fn grouping_is_undone() {
        let mut tabs = vec![tab("xqc"), tab("soda"), tab("forsen")];
        let mut undo = TabUndo::default();
        assert_eq!(undo.observe(&tabs, ""), None);
        tabs[0].group = Some("Group 1".into());
        tabs[1].group = Some("Group 1".into());
        assert_eq!(
            undo.observe(&tabs, "").as_deref(),
            Some("Grouped xqc and soda")
        );
        let undone = undo.undo(&mut tabs).unwrap();
        assert_eq!(undone.what, "Grouped xqc and soda");
        assert!(tabs.iter().all(|t| t.group.is_none()));
        // The undo itself isn't a change to undo.
        assert_eq!(undo.observe(&tabs, ""), None);
        assert!(!undo.can_undo());
    }

    #[test]
    fn a_move_is_undone_and_named() {
        let mut tabs = vec![tab("a"), tab("b"), tab("c")];
        let mut undo = TabUndo::default();
        undo.observe(&tabs, "");
        let moved = tabs.remove(0);
        tabs.push(moved);
        assert_eq!(undo.observe(&tabs, "").as_deref(), Some("Moved a"));
        undo.undo(&mut tabs);
        assert_eq!(titles(&tabs), ["a", "b", "c"]);
    }

    #[test]
    fn closing_a_tab_is_not_a_change_but_earlier_ones_still_undo() {
        let mut tabs = vec![tab("a"), tab("b"), tab("c")];
        let mut undo = TabUndo::default();
        undo.observe(&tabs, "");
        tabs[2].pinned = true;
        assert_eq!(undo.observe(&tabs, "").as_deref(), Some("Pinned c"));
        tabs.remove(0);
        assert_eq!(undo.observe(&tabs, ""), None);
        let mut new = tab("d");
        new.pinned = false;
        tabs.push(new);
        assert_eq!(undo.observe(&tabs, ""), None);
        undo.undo(&mut tabs);
        assert_eq!(titles(&tabs), ["b", "c", "d"]);
        assert!(!tabs[1].pinned);
    }

    #[test]
    fn renames_and_colours_are_named() {
        let mut tabs = vec![tab("a"), tab("b")];
        tabs[0].group = Some("x".into());
        tabs[1].group = Some("x".into());
        let mut undo = TabUndo::default();
        undo.observe(&tabs, "");
        tabs[0].group = Some("y".into());
        tabs[1].group = Some("y".into());
        assert_eq!(
            undo.observe(&tabs, "").as_deref(),
            Some("Renamed group x to y")
        );
        assert_eq!(
            undo.observe(&tabs, "y=#ff0000").as_deref(),
            Some("Changed group colour")
        );
        assert_eq!(undo.undo(&mut tabs).unwrap().colors, "");
        let undone = undo.undo(&mut tabs).unwrap();
        assert_eq!(undone.what, "Renamed group x to y");
        assert_eq!(tabs[0].group.as_deref(), Some("x"));
    }

    #[test]
    fn leaving_and_ungrouping_are_named() {
        let mut tabs = vec![tab("a"), tab("b"), tab("c")];
        for t in &mut tabs {
            t.group = Some("g".into());
        }
        let mut undo = TabUndo::default();
        undo.observe(&tabs, "");
        tabs[2].group = None;
        assert_eq!(undo.observe(&tabs, "").as_deref(), Some("Removed c from g"));
        for t in &mut tabs {
            t.group = None;
        }
        assert_eq!(undo.observe(&tabs, "").as_deref(), Some("Ungrouped g"));
    }
}
