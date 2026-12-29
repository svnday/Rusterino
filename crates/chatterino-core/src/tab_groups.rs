//! Tab groups (a Rust addition, not in the C++): tabs that share a group
//! name collapse into one item in the tab strip, which opens a list of
//! its tabs. Groups exist only through their tabs' `group` names.

use crate::layout::{Container, Ids, Node, SplitTree, Tab, Window};

/// One item in the tab strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StripItem {
    /// A tab outside any group, by index.
    Tab(usize),
    /// A group, at the place of its first shown tab, with the indexes of
    /// its shown tabs in order.
    Group { name: String, members: Vec<usize> },
    /// An expanded group's first item: its name, followed in the strip by
    /// its tabs as `Tab` items.
    GroupHeader { name: String, members: Vec<usize> },
}

/// Opens the groups that `expanded` names: each becomes a header followed
/// by its tabs.
pub fn expand_groups(items: Vec<StripItem>, expanded: impl Fn(&str) -> bool) -> Vec<StripItem> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            StripItem::Group { name, members } if expanded(&name) => {
                let tabs = members.clone();
                out.push(StripItem::GroupHeader { name, members });
                out.extend(tabs.into_iter().map(StripItem::Tab));
            }
            other => out.push(other),
        }
    }
    out
}

/// What is being dragged in the tab strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drag {
    /// A tab, by index: a tab of an expanded group moves only inside it.
    Tab(usize),
    /// A whole group, by name.
    Group(String),
}

/// Moves the dragged tab or group over the tab at `target`. A target in
/// another group stands for that whole group, so groups stay together.
/// Moving forward puts the dragged item after the target, moving back
/// before it, like `Notebook::rearrangePage`. Returns whether anything
/// moved.
pub fn drag_over(tabs: &mut Vec<Tab>, drag: &Drag, target: usize) -> bool {
    move_where(tabs, drag, target, None)
}

/// Puts the dragged tab or group just before or after the tab at `target`
/// (its whole group, when the dragged item isn't in it).
pub fn move_to(tabs: &mut Vec<Tab>, drag: &Drag, target: usize, after: bool) -> bool {
    move_where(tabs, drag, target, Some(after))
}

/// `after` `None`: after the target when moving forward, else before.
fn move_where(tabs: &mut Vec<Tab>, drag: &Drag, target: usize, after: Option<bool>) -> bool {
    if target >= tabs.len() {
        return false;
    }
    let in_group = |name: &str| -> Vec<usize> {
        (0..tabs.len())
            .filter(|&i| tabs[i].group.as_deref() == Some(name))
            .collect()
    };
    let dragged = match drag {
        Drag::Tab(i) => {
            let Some(tab) = tabs.get(*i) else {
                return false;
            };
            // A grouped tab stays in its group.
            if tab.group.is_some() && tabs[target].group != tab.group {
                return false;
            }
            vec![*i]
        }
        Drag::Group(name) => in_group(name),
    };
    if dragged.is_empty() || dragged.contains(&target) {
        return false;
    }
    let target_span = match &tabs[target].group {
        Some(g) if !dragged.iter().all(|&i| tabs[i].group.as_ref() == Some(g)) => in_group(g),
        _ => vec![target],
    };
    if target_span.iter().any(|i| dragged.contains(i)) {
        return false;
    }
    let forward = after.unwrap_or(dragged[0] < target_span[0]);
    let anchor = if forward {
        target_span[target_span.len() - 1]
    } else {
        target_span[0]
    };
    let mut moved = Vec::with_capacity(dragged.len());
    let mut rest = Vec::with_capacity(tabs.len());
    for (i, tab) in tabs.drain(..).enumerate() {
        if dragged.contains(&i) {
            moved.push(tab);
        } else {
            rest.push((i, tab));
        }
    }
    let at = rest
        .iter()
        .position(|(i, _)| *i == anchor)
        .map_or(rest.len(), |p| if forward { p + 1 } else { p });
    let mut rest: Vec<Tab> = rest.into_iter().map(|(_, t)| t).collect();
    rest.splice(at..at, moved);
    *tabs = rest;
    true
}

/// Keeps a drag from swapping back and forth while the pointer rests on
/// one tab. When the tabs wrap onto several rows, a move can reflow the
/// strip so the pointer is over the same tab again with the dragged tab on
/// its other side; reordering again would send it straight back, every
/// frame. So after a move over a tab, that tab is ignored until the pointer
/// leaves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragGuard<T> {
    blocked: Option<T>,
}

impl<T> Default for DragGuard<T> {
    fn default() -> Self {
        Self { blocked: None }
    }
}

impl<T: PartialEq + Clone> DragGuard<T> {
    /// Takes the tab under the pointer this frame (`None` over no tab) and
    /// returns it when the dragged item should move over it.
    pub fn hover(&mut self, hovered: Option<T>) -> Option<T> {
        if self.blocked != hovered {
            self.blocked = None;
        }
        if self.blocked.is_some() {
            return None;
        }
        self.blocked = hovered.clone();
        hovered
    }
}

/// Whether a pointer at `fraction` (0 to 1) along a tab is in its middle,
/// where a dragged tab groups with it; nearer the ends it moves past.
pub fn in_middle(fraction: f32) -> bool {
    (0.25..=0.75).contains(&fraction)
}

/// Where a dragged tab or group lands when let go, over the tab at
/// `target` (for a group's item, its first tab).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drop {
    /// Onto the tab: the dragged tab joins its group, or the two start one.
    Merge(usize),
    /// Before or after the tab (its whole group, when the dragged item is
    /// not in that group).
    Insert { target: usize, after: bool },
}

/// Lets go of a drag (see [`Drop`]). A grouped tab put among tabs outside
/// its group leaves the group. Returns whether anything changed.
pub fn apply_drop(tabs: &mut Vec<Tab>, drag: &Drag, drop: Drop) -> bool {
    match (drag, drop) {
        (Drag::Tab(dragged), Drop::Merge(target)) => group_onto(tabs, *dragged, target).is_some(),
        (Drag::Group(_), Drop::Merge(_)) => false,
        (Drag::Tab(dragged), Drop::Insert { target, after }) => {
            let (dragged, target) = (*dragged, target);
            if dragged >= tabs.len() || target >= tabs.len() || dragged == target {
                return false;
            }
            let mut changed = false;
            let mut dragged = dragged;
            if tabs[dragged].group.is_some() && tabs[dragged].group != tabs[target].group {
                let (uid, target_uid) = (tabs[dragged].uid, tabs[target].uid);
                set_group(tabs, dragged, None);
                changed = true;
                let (Some(d), Some(t)) = (
                    tabs.iter().position(|t| t.uid.0 == uid.0),
                    tabs.iter().position(|t| t.uid.0 == target_uid.0),
                ) else {
                    return changed;
                };
                dragged = d;
                return move_to(tabs, &Drag::Tab(dragged), t, after) || changed;
            }
            move_to(tabs, &Drag::Tab(dragged), target, after) || changed
        }
        (Drag::Group(_), Drop::Insert { target, after }) => move_to(tabs, drag, target, after),
    }
}

/// What letting go of a dragged tab does, shown beside the dragged copy:
/// "Group with xqc", "Add to Group 1", "Remove from Group 1". `None` for a
/// plain move. `loose` is a drop off every item (the empty strip, or out
/// of the group's panel), where a grouped tab leaves its group.
pub fn drop_hint(tabs: &[Tab], drag: &Drag, drop: Option<Drop>, loose: bool) -> Option<String> {
    let Drag::Tab(dragged) = drag else {
        return None;
    };
    let tab = tabs.get(*dragged)?;
    match drop {
        Some(Drop::Merge(target)) => {
            let target = tabs.get(target)?;
            match &target.group {
                Some(g) if tab.group.as_ref() == Some(g) => None,
                Some(g) => Some(format!("Add to {g}")),
                None => Some(format!("Group with {}", target.title())),
            }
        }
        Some(Drop::Insert { target, .. }) => {
            let target = tabs.get(target)?;
            match &tab.group {
                Some(g) if target.group.as_ref() != Some(g) => Some(format!("Remove from {g}")),
                _ => None,
            }
        }
        None if loose => tab.group.as_ref().map(|g| format!("Remove from {g}")),
        None => None,
    }
}

/// The next (or previous) chat of the tab group the tab at `current` is
/// in, round the group; `None` outside a group or alone in it. Without the
/// ones that aren't `shown` ("Only show live tabs").
pub fn neighbor_in_group(
    tabs: &[Tab],
    shown: &[bool],
    current: usize,
    forward: bool,
) -> Option<usize> {
    let group = tabs.get(current)?.group.as_deref()?;
    let is_shown = |i: usize| i == current || shown.get(i).copied().unwrap_or(true);
    let members: Vec<usize> = (0..tabs.len())
        .filter(|&i| tabs[i].group.as_deref() == Some(group) && is_shown(i))
        .collect();
    let at = members.iter().position(|&i| i == current)?;
    let n = members.len();
    if n < 2 {
        return None;
    }
    Some(
        members[if forward {
            (at + 1) % n
        } else {
            (at + n - 1) % n
        }],
    )
}

/// The hover hint of a group's item.
pub fn group_item_hint(name: &str, members: usize, pinned: bool) -> String {
    let mut hint = format!(
        "{name}: {members} chats\nClick to see them, drag to move the group.\nDrop a tab here to add it. Ctrl+PgUp/PgDown go through its chats."
    );
    if pinned {
        hint.push_str("\nThe arrow hides or shows the pinned chats.");
    }
    hint
}

/// The hover hint of a chat in a group's panel.
pub fn panel_chat_hint(pinned: bool) -> &'static str {
    if pinned {
        "Click to put it back in the group.\nDrag to reorder, or out to remove it."
    } else {
        "Click to pin it beside the group.\nDrag to reorder, or out to remove it."
    }
}

/// Lets go of several tabs dragged together (by uid, in any order; they
/// keep their order): like [`apply_drop`] for each.
pub fn apply_drop_many(tabs: &mut Vec<Tab>, uids: &[u64], drop: Drop) -> bool {
    let pos = |tabs: &[Tab], uid: u64| tabs.iter().position(|t| t.uid.0 == uid);
    let mut ordered: Vec<u64> = uids.to_vec();
    ordered.sort_by_key(|&u| pos(tabs, u).unwrap_or(usize::MAX));
    ordered.retain(|&u| pos(tabs, u).is_some());
    let (Drop::Merge(target) | Drop::Insert { target, .. }) = drop;
    let Some(target_uid) = tabs.get(target).map(|t| t.uid.0) else {
        return false;
    };
    if ordered.contains(&target_uid) {
        return false;
    }
    let mut changed = false;
    let mut anchor = target_uid;
    for uid in ordered {
        let (Some(d), Some(t)) = (pos(tabs, uid), pos(tabs, anchor)) else {
            continue;
        };
        changed |= match drop {
            Drop::Merge(_) => group_onto(tabs, d, t).is_some(),
            Drop::Insert { after, .. } => {
                let moved = apply_drop(tabs, &Drag::Tab(d), Drop::Insert { target: t, after });
                if after {
                    anchor = uid;
                }
                moved
            }
        };
    }
    changed
}

/// Puts the tabs (by uid) into one new group; returns its name.
pub fn group_many(tabs: &mut Vec<Tab>, uids: &[u64]) -> Option<String> {
    if uids.len() < 2 {
        return None;
    }
    let name = new_group_name(tabs);
    for &uid in uids {
        if let Some(i) = tabs.iter().position(|t| t.uid.0 == uid) {
            set_group(tabs, i, Some(name.clone()));
        }
    }
    Some(name)
}

/// Takes the tabs (by uid) out of their groups.
pub fn ungroup_many(tabs: &mut Vec<Tab>, uids: &[u64]) {
    for &uid in uids {
        if let Some(i) = tabs.iter().position(|t| t.uid.0 == uid) {
            set_group(tabs, i, None);
        }
    }
}

/// The title of a group's "view together" tab.
pub fn together_title(group: &str) -> String {
    format!("{group} (together)")
}

/// "View together": a tab showing every chat of the group side by side
/// (copies of its tabs' splits, with new ids), placed after the group.
/// A "together" tab made before is brought up to date instead. Returns
/// its index, or `None` for a group with no chats.
pub fn view_together(tabs: &mut Vec<Tab>, group: &str, ids: &mut Ids) -> Option<usize> {
    let uids: Vec<u64> = tabs
        .iter()
        .filter(|t| t.group.as_deref() == Some(group))
        .map(|t| t.uid.0)
        .collect();
    view_tabs_together(tabs, &uids, together_title(group), ids)
}

/// The title of the side by side tab for some picked tabs:
/// "a + b + c", or "a + b + 3 more".
pub fn picks_together_title(titles: &[String]) -> String {
    match titles {
        [] => String::new(),
        [_, _, _] | [_, _] | [_] => titles.join(" + "),
        [a, b, rest @ ..] => format!("{a} + {b} + {} more", rest.len()),
    }
}

/// "View selected tabs side by side": like [`view_together`] for the
/// tabs `uids` (in strip order), placed after the last of them.
pub fn view_picks_together(tabs: &mut Vec<Tab>, uids: &[u64], ids: &mut Ids) -> Option<usize> {
    let titles: Vec<String> = tabs
        .iter()
        .filter(|t| uids.contains(&t.uid.0))
        .map(Tab::title)
        .collect();
    let title = picks_together_title(&titles);
    view_tabs_together(tabs, uids, title, ids)
}

fn view_tabs_together(
    tabs: &mut Vec<Tab>,
    uids: &[u64],
    title: String,
    ids: &mut Ids,
) -> Option<usize> {
    fn renumber(node: &mut Node, ids: &mut Ids) {
        match node {
            Node::Split(s) => s.id = ids.next_id(),
            Node::Container(c) => c.items.iter_mut().for_each(|n| renumber(n, ids)),
        }
    }
    let mut items: Vec<Node> = tabs
        .iter()
        .filter(|t| uids.contains(&t.uid.0))
        .filter_map(|t| t.splits.root.clone())
        .collect();
    if items.is_empty() {
        return None;
    }
    for node in &mut items {
        renumber(node, ids);
        match node {
            Node::Split(s) => (s.flex_h, s.flex_v) = (1.0, 1.0),
            Node::Container(c) => (c.flex_h, c.flex_v) = (1.0, 1.0),
        }
    }
    // One row for up to three chats, else a grid about as wide as tall.
    let row = |items: Vec<Node>| -> Node {
        if items.len() == 1 {
            items.into_iter().next().expect("one")
        } else {
            Node::Container(Container {
                vertical: false,
                flex_h: 1.0,
                flex_v: 1.0,
                items,
            })
        }
    };
    let n = items.len();
    let root = if n <= 3 {
        Some(row(items))
    } else {
        let columns = (n as f64).sqrt().ceil() as usize;
        let mut rows = Vec::new();
        let mut rest = items.into_iter().peekable();
        while rest.peek().is_some() {
            rows.push(row(rest.by_ref().take(columns).collect()));
        }
        Some(Node::Container(Container {
            vertical: true,
            flex_h: 1.0,
            flex_v: 1.0,
            items: rows,
        }))
    };
    if let Some(i) = tabs
        .iter()
        .position(|t| t.custom_title.as_deref() == Some(title.as_str()))
    {
        tabs[i].splits = SplitTree { root };
        return Some(i);
    }
    let mut tab = Tab::new(SplitTree { root });
    tab.custom_title = Some(title);
    let at = tabs
        .iter()
        .rposition(|t| uids.contains(&t.uid.0))
        .map_or(tabs.len(), |i| i + 1);
    tabs.insert(at, tab);
    Some(at)
}

/// The strip's items for the shown tabs (`shown[i]` for tab `i`) with
/// their `groups`.
pub fn strip_items(groups: &[Option<&str>], shown: &[bool]) -> Vec<StripItem> {
    let mut items: Vec<StripItem> = Vec::new();
    for (i, group) in groups.iter().enumerate() {
        if !shown.get(i).copied().unwrap_or(false) {
            continue;
        }
        match group {
            None => items.push(StripItem::Tab(i)),
            Some(name) => {
                let existing = items.iter_mut().find_map(|item| match item {
                    StripItem::Group { name: n, members } if n == name => Some(members),
                    _ => None,
                });
                match existing {
                    Some(members) => members.push(i),
                    None => items.push(StripItem::Group {
                        name: (*name).to_owned(),
                        members: vec![i],
                    }),
                }
            }
        }
    }
    items
}

/// Lets go of the tab at `dragged` over the tab at `target` after a hold
/// (or with Shift): a tab dropped on a tab outside any group while it is in
/// one leaves its group and takes the place next to that tab; otherwise the
/// two end up in a group (see [`group_onto`]). Returns whether anything
/// changed.
pub fn merge_or_remove(tabs: &mut Vec<Tab>, dragged: usize, target: usize) -> bool {
    if dragged >= tabs.len() || target >= tabs.len() || dragged == target {
        return false;
    }
    if tabs[dragged].group.is_none() || tabs[target].group.is_some() {
        return group_onto(tabs, dragged, target).is_some();
    }
    let (dragged_uid, target_uid) = (tabs[dragged].uid, tabs[target].uid);
    set_group(tabs, dragged, None);
    let from = tabs.iter().position(|t| t.uid.0 == dragged_uid.0);
    let to = tabs.iter().position(|t| t.uid.0 == target_uid.0);
    if let (Some(from), Some(to)) = (from, to) {
        drag_over(tabs, &Drag::Tab(from), to);
    }
    true
}

/// A group that has pinned members: after its item come those members as
/// tabs of their own, still in the group (`pinned` says by tab index).
pub fn pin_items(items: Vec<StripItem>, pinned: impl Fn(usize) -> bool) -> Vec<StripItem> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let tabs: Vec<usize> = match &item {
            StripItem::Group { members, .. } => {
                members.iter().copied().filter(|&i| pinned(i)).collect()
            }
            _ => Vec::new(),
        };
        out.push(item);
        out.extend(tabs.into_iter().map(StripItem::Tab));
    }
    out
}

/// The group names in use, in tab order.
pub fn group_names(tabs: &[Tab]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in tabs.iter().filter_map(|t| t.group.as_ref()) {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
}

/// Puts the tab at `index` in `group` (or takes it out with `None`) and
/// moves it next to the group's other tabs so groups stay together:
/// after the group's last tab when joining, after it when leaving. Returns
/// the tab's new index.
pub fn set_group(tabs: &mut Vec<Tab>, index: usize, group: Option<String>) -> usize {
    if index >= tabs.len() {
        return index;
    }
    let anchor_group = group.clone().or_else(|| tabs[index].group.clone());
    set_group_in_place(tabs, index, group);
    let Some(anchor_group) = anchor_group else {
        return index;
    };
    let last_other = tabs
        .iter()
        .enumerate()
        .filter(|(i, t)| *i != index && t.group.as_ref() == Some(&anchor_group))
        .map(|(i, _)| i)
        .next_back();
    let Some(last) = last_other else {
        return index;
    };
    let tab = tabs.remove(index);
    let to = if last > index { last } else { last + 1 };
    tabs.insert(to, tab);
    to
}

/// Puts the tab at `index` in `group` (or takes it out with `None`), but
/// leaves it where it is in the strip, as a locked layout asks for.
pub fn set_group_in_place(tabs: &mut [Tab], index: usize, group: Option<String>) {
    let Some(tab) = tabs.get_mut(index).filter(|t| t.group != group) else {
        return;
    };
    tab.pinned = false;
    // The group it left keeps only one chat: that one is a plain tab again.
    if let Some(old) = std::mem::replace(&mut tab.group, group) {
        dissolve_if_alone(tabs, &old);
    }
}

/// Takes a tab that closes out of the list. Only the group it was in can
/// end with it: another one with a single chat was made like that.
pub fn remove_tab(tabs: &mut Vec<Tab>, index: usize) -> Tab {
    let closed = tabs.remove(index);
    if let Some(group) = &closed.group {
        dissolve_if_alone(tabs, group);
    }
    closed
}

/// A group left with a single tab is no group: that tab goes back to being
/// a plain tab.
pub fn dissolve_if_alone(tabs: &mut [Tab], name: &str) {
    let mut members = tabs.iter_mut().filter(|t| t.group.as_deref() == Some(name));
    if let (Some(only), None) = (members.next(), members.next()) {
        only.group = None;
        only.pinned = false;
    }
}

/// Drops the tab at `dragged` onto the tab at `target`: it joins the
/// target's group, or the two start a new one. Returns the group's name,
/// or `None` when nothing changed.
pub fn group_onto(tabs: &mut Vec<Tab>, dragged: usize, target: usize) -> Option<String> {
    if dragged >= tabs.len() || target >= tabs.len() || dragged == target {
        return None;
    }
    let name = match tabs[target].group.clone() {
        Some(name) => name,
        None => {
            let name = new_group_name(tabs);
            tabs[target].group = Some(name.clone());
            name
        }
    };
    if tabs[dragged].group.as_deref() == Some(name.as_str()) {
        return None;
    }
    set_group(tabs, dragged, Some(name.clone()));
    Some(name)
}

/// Renames a group; the name of another group merges the two. An empty
/// name changes nothing.
pub fn rename_group(tabs: &mut [Tab], from: &str, to: &str) -> bool {
    let to = to.trim();
    if to.is_empty() || to == from {
        return false;
    }
    for tab in tabs.iter_mut().filter(|t| t.group.as_deref() == Some(from)) {
        tab.group = Some(to.to_owned());
    }
    true
}

/// "Ungroup": the tabs stay where they are.
pub fn ungroup(tabs: &mut [Tab], name: &str) {
    for tab in tabs.iter_mut().filter(|t| t.group.as_deref() == Some(name)) {
        tab.group = None;
        tab.pinned = false;
    }
}

/// The indexes of a group's tabs that are `shown`, highest first so they
/// can be removed in order.
pub fn shown_members_descending(tabs: &[Tab], name: &str, shown: &[bool]) -> Vec<usize> {
    let mut out: Vec<usize> = (0..tabs.len())
        .filter(|&i| shown[i] && tabs[i].group.as_deref() == Some(name))
        .collect();
    out.reverse();
    out
}

/// What "Close Group" asks. Like "Close Multiple Tabs" it leaves the tabs
/// that aren't `shown`, and says so if there are any.
pub fn close_group_question(tabs: &[Tab], name: &str, shown: &[bool]) -> String {
    let mut members = tabs.iter().zip(shown);
    let hides_some = members.any(|(tab, shown)| !shown && tab.group.as_deref() == Some(name));
    let which = if hides_some { "visible tabs" } else { "tabs" };
    format!("Are you sure you want to close all {which} in the group \"{name}\"?")
}

/// A free default name for a new group: "Group 1", "Group 2", ...
pub fn new_group_name(tabs: &[Tab]) -> String {
    (1..)
        .map(|n| format!("Group {n}"))
        .find(|name| !tabs.iter().any(|t| t.group.as_deref() == Some(name)))
        .expect("an unused name exists")
}

/// The colors a group can be given by hand, by name.
pub const PALETTE: [(&str, [u8; 4]); 8] = [
    ("Blue", [79, 195, 247, 255]),
    ("Orange", [255, 183, 77, 255]),
    ("Purple", [186, 104, 200, 255]),
    ("Green", [129, 199, 132, 255]),
    ("Red", [255, 138, 128, 255]),
    ("Teal", [77, 208, 225, 255]),
    ("Yellow", [255, 213, 79, 255]),
    ("Pink", [240, 98, 146, 255]),
];

/// A group's own pick from the palette by its name, used until the user
/// chooses one: stable, and the same in every window.
pub fn auto_group_color(name: &str) -> [u8; 4] {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    PALETTE[(hasher.finish() % 8) as usize].1
}

/// Saved in place of a palette name for a group without a color.
pub const NO_COLOR: &str = "None";

type Colors = std::collections::BTreeMap<String, String>;

fn parse_colors(saved: &str) -> Colors {
    serde_json::from_str(saved).unwrap_or_default()
}

/// A group's color: the palette color the user chose for it (`saved` is
/// the setting's JSON, group name to palette name), else its automatic one.
/// `None` when the user chose `NO_COLOR`: its tabs look like loose ones.
pub fn group_color(saved: &str, name: &str) -> Option<[u8; 4]> {
    let chosen = chosen_color(saved, name);
    if chosen.as_deref() == Some(NO_COLOR) {
        return None;
    }
    chosen
        .and_then(|c| PALETTE.iter().find(|(n, _)| *n == c).map(|(_, rgba)| *rgba))
        .or_else(|| Some(auto_group_color(name)))
}

/// The palette name (or `NO_COLOR`) chosen for a group, if any.
pub fn chosen_color(saved: &str, name: &str) -> Option<String> {
    parse_colors(saved).remove(name)
}

/// The setting's JSON with a group's color set (`None`: automatic).
pub fn with_group_color(saved: &str, name: &str, color: Option<&str>) -> String {
    let mut colors = parse_colors(saved);
    match color {
        Some(c) => colors.insert(name.to_owned(), c.to_owned()),
        None => colors.remove(name),
    };
    write_colors(&colors)
}

fn write_colors(colors: &Colors) -> String {
    if colors.is_empty() {
        String::new()
    } else {
        serde_json::to_string(colors).unwrap_or_default()
    }
}

/// Whether any window has a group of this name.
fn group_in_use(windows: &[Window], name: &str) -> bool {
    let mut tabs = windows.iter().flat_map(|w| &w.tabs);
    tabs.any(|t| t.group.as_deref() == Some(name))
}

/// The setting's JSON without the groups that no window has any more.
/// Names come back ("Group 1"), and a new group starts with its automatic
/// color.
pub fn colors_in_use(saved: &str, windows: &[Window]) -> String {
    let mut colors = parse_colors(saved);
    colors.retain(|name, _| group_in_use(windows, name));
    write_colors(&colors)
}

/// The color follows a group that was renamed. Another of the `windows`
/// can still have a group of the old name, which keeps it.
pub fn rename_group_color(saved: &str, from: &str, to: &str, windows: &[Window]) -> String {
    let Some(color) = chosen_color(saved, from) else {
        return saved.to_owned();
    };
    let new = with_group_color(saved, to.trim(), Some(&color));
    if group_in_use(windows, from) {
        new
    } else {
        with_group_color(&new, from, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::SplitTree;

    fn tabs(groups: &[Option<&str>]) -> Vec<Tab> {
        groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let mut t = Tab::new(SplitTree::default());
                t.custom_title = Some(i.to_string());
                t.group = g.map(str::to_owned);
                t
            })
            .collect()
    }

    fn titles(tabs: &[Tab]) -> Vec<String> {
        tabs.iter()
            .map(|t| t.custom_title.clone().unwrap())
            .collect()
    }

    #[test]
    fn chosen_colors_save_and_follow_renames() {
        assert_eq!(group_color("", "A"), Some(auto_group_color("A")));
        let s = with_group_color("", "A", Some("Red"));
        assert_eq!(group_color(&s, "A"), Some(PALETTE[4].1));
        let s = rename_group_color(&s, "A", "B", &[]);
        assert_eq!(chosen_color(&s, "A"), None);
        assert_eq!(group_color(&s, "B"), Some(PALETTE[4].1));
        assert_eq!(with_group_color(&s, "B", None), "");
        assert_eq!(group_color("not json", "A"), Some(auto_group_color("A")));
    }

    #[test]
    fn a_group_can_have_no_color() {
        let s = with_group_color("", "A", Some(NO_COLOR));
        assert_eq!(group_color(&s, "A"), None);
        // The others keep theirs.
        assert_eq!(group_color(&s, "B"), Some(auto_group_color("B")));
        let s = rename_group_color(&s, "A", "B", &[]);
        assert_eq!(group_color(&s, "B"), None);
        // "Automatic" gives it a color again.
        let s = with_group_color(&s, "B", None);
        assert_eq!(group_color(&s, "B"), Some(auto_group_color("B")));
        assert!(PALETTE.iter().all(|(name, _)| *name != NO_COLOR));
    }

    #[test]
    fn a_grouped_tab_put_among_loose_ones_leaves_its_group() {
        let mut t = tabs(&[Some("g"), Some("g"), Some("g"), None]);
        let uid = t[0].uid;
        let drop = Drop::Insert {
            target: 3,
            after: true,
        };
        assert!(apply_drop(&mut t, &Drag::Tab(0), drop));
        // It left the group and sits after the loose tab, at the end.
        assert_eq!(t[3].uid, uid);
        assert_eq!(t[3].group, None);
        assert_eq!(t[0].group.as_deref(), Some("g"));
    }

    #[test]
    fn a_tab_let_go_on_another_groups_them() {
        let mut t = tabs(&[None, Some("g")]);
        assert!(apply_drop(&mut t, &Drag::Tab(0), Drop::Merge(1)));
        assert!(t.iter().all(|x| x.group.as_deref() == Some("g")));
        let mut t = tabs(&[None, None]);
        assert!(apply_drop(&mut t, &Drag::Tab(1), Drop::Merge(0)));
        assert!(t[0].group.is_some() && t[0].group == t[1].group);
    }

    #[test]
    fn a_tab_goes_before_or_after_the_target() {
        let mut t = tabs(&[None, None, None]);
        let uids: Vec<_> = t.iter().map(|x| x.uid).collect();
        let before = Drop::Insert {
            target: 2,
            after: false,
        };
        assert!(apply_drop(&mut t, &Drag::Tab(0), before));
        assert_eq!(
            t.iter().map(|x| x.uid).collect::<Vec<_>>(),
            [uids[1], uids[0], uids[2]]
        );
        let after = Drop::Insert {
            target: 0,
            after: true,
        };
        assert!(apply_drop(&mut t, &Drag::Tab(2), after));
        assert_eq!(
            t.iter().map(|x| x.uid).collect::<Vec<_>>(),
            [uids[1], uids[2], uids[0]]
        );
    }

    #[test]
    fn a_group_left_with_one_tab_ends() {
        let mut t = tabs(&[Some("g"), Some("g"), None]);
        set_group(&mut t, 0, None);
        assert!(t.iter().all(|x| x.group.is_none()));
        let mut t = tabs(&[Some("g"), Some("g"), Some("h"), Some("h")]);
        assert!(apply_drop(&mut t, &Drag::Tab(0), Drop::Merge(2)));
        assert_eq!(
            t.iter().filter(|x| x.group.as_deref() == Some("h")).count(),
            3
        );
        assert!(t.iter().all(|x| x.group.as_deref() != Some("g")));
    }

    #[test]
    fn closing_a_tab_ends_only_its_own_group() {
        let mut t = tabs(&[Some("new"), None, Some("g"), Some("g")]);
        remove_tab(&mut t, 1);
        assert_eq!(group_names(&t), ["new", "g"]);
        let closed = remove_tab(&mut t, 1);
        assert_eq!(closed.group.as_deref(), Some("g"));
        assert_eq!(group_names(&t), ["new"]);
    }

    #[test]
    fn a_tab_changes_groups_in_place() {
        // A new group starts with one chat, and more can follow.
        let mut t = tabs(&[None, Some("g"), Some("g"), None]);
        t[1].pinned = true;
        for i in [0, 1, 3] {
            set_group_in_place(&mut t, i, Some("new".into()));
        }
        assert_eq!(titles(&t), ["0", "1", "2", "3"]);
        let groups: Vec<_> = t.iter().map(|x| x.group.as_deref()).collect();
        assert_eq!(groups, [Some("new"), Some("new"), None, Some("new")]);
        assert!(!t[1].pinned);
        set_group_in_place(&mut t, 0, None);
        set_group_in_place(&mut t, 9, None);
        assert_eq!(group_names(&t), ["new"]);
    }

    #[test]
    fn colors_end_with_the_last_group_of_the_name() {
        let window = |groups: &[Option<&str>]| Window::main(tabs(groups));
        let saved = with_group_color("", "Group 1", Some("Red"));
        let saved = with_group_color(&saved, "other", Some("Blue"));
        // Any window's group counts.
        let windows = [
            window(&[Some("other"), Some("other")]),
            window(&[None, Some("Group 1")]),
        ];
        assert_eq!(colors_in_use(&saved, &windows), saved);
        let left = colors_in_use(&saved, &windows[..1]);
        assert_eq!(chosen_color(&left, "Group 1"), None);
        assert_eq!(chosen_color(&left, "other").as_deref(), Some("Blue"));
        assert_eq!(colors_in_use(&saved, &[]), "");

        // A rename leaves the color of the other window's group.
        let both = rename_group_color(&saved, "Group 1", " Mods ", &windows);
        assert_eq!(chosen_color(&both, "Group 1").as_deref(), Some("Red"));
        assert_eq!(chosen_color(&both, "Mods").as_deref(), Some("Red"));
        let moved = rename_group_color(&saved, "Group 1", "Mods", &windows[..1]);
        assert_eq!(chosen_color(&moved, "Group 1"), None);
        assert_eq!(chosen_color(&moved, "Mods").as_deref(), Some("Red"));
    }

    #[test]
    fn only_the_middle_of_a_tab_groups() {
        assert!(!in_middle(0.1));
        assert!(in_middle(0.5));
        assert!(!in_middle(0.9));
    }

    #[test]
    fn pinned_members_follow_their_group_item() {
        let items = strip_items(&[Some("g"), None, Some("g"), Some("g")], &[true; 4]);
        let out = pin_items(items, |i| i == 2 || i == 3);
        assert_eq!(
            out,
            [
                StripItem::Group {
                    name: "g".into(),
                    members: vec![0, 2, 3]
                },
                StripItem::Tab(2),
                StripItem::Tab(3),
                StripItem::Tab(1),
            ]
        );
    }

    #[test]
    fn dropping_a_tab_on_another_groups_them() {
        let mut t = tabs(&[None, None, None]);
        let name = group_onto(&mut t, 0, 2).unwrap();
        assert_eq!(name, "Group 1");
        // The dragged tab moved next to the target.
        let groups: Vec<_> = t.iter().map(|x| x.group.as_deref()).collect();
        assert_eq!(groups, [None, Some("Group 1"), Some("Group 1")]);
        // A third joins the group.
        assert_eq!(group_onto(&mut t, 0, 1).as_deref(), Some("Group 1"));
        assert!(t.iter().all(|x| x.group.is_some()));
        // Nothing to do when already in it, or onto itself.
        assert_eq!(group_onto(&mut t, 0, 1), None);
        assert_eq!(group_onto(&mut t, 1, 1), None);
    }

    #[test]
    fn groups_collapse_at_their_first_tab() {
        let groups = [None, Some("a"), None, Some("a"), Some("b")];
        let items = strip_items(&groups, &[true; 5]);
        assert_eq!(
            items,
            vec![
                StripItem::Tab(0),
                StripItem::Group {
                    name: "a".into(),
                    members: vec![1, 3]
                },
                StripItem::Tab(2),
                StripItem::Group {
                    name: "b".into(),
                    members: vec![4]
                },
            ]
        );
        // A group with no shown tab is not in the strip.
        let items = strip_items(&groups, &[true, false, true, false, true]);
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn joining_moves_next_to_the_group() {
        let mut t = tabs(&[Some("a"), None, None, Some("a")]);
        let at = set_group(&mut t, 1, Some("a".into()));
        assert_eq!(titles(&t), ["0", "2", "3", "1"]);
        assert_eq!(at, 3);
        let mut t = tabs(&[None, Some("a"), None]);
        let at = set_group(&mut t, 0, Some("a".into()));
        assert_eq!(titles(&t), ["1", "0", "2"]);
        assert_eq!(at, 1);
        // A new group: the tab stays.
        let mut t = tabs(&[None, None]);
        assert_eq!(set_group(&mut t, 1, Some("new".into())), 1);
    }

    #[test]
    fn leaving_moves_after_the_group() {
        let mut t = tabs(&[Some("a"), Some("a"), Some("a"), None]);
        let at = set_group(&mut t, 0, None);
        assert_eq!(titles(&t), ["1", "2", "0", "3"]);
        assert_eq!(at, 2);
        assert_eq!(t[2].group, None);
    }

    #[test]
    fn renames_ungroups_and_names() {
        let mut t = tabs(&[Some("a"), Some("b"), Some("a")]);
        assert!(!rename_group(&mut t, "a", " "));
        assert!(rename_group(&mut t, "a", "c"));
        assert_eq!(group_names(&t), ["c", "b"]);
        assert_eq!(shown_members_descending(&t, "c", &[true; 3]), [2, 0]);
        // Closing a group leaves the tabs the bar hides.
        assert_eq!(shown_members_descending(&t, "c", &[true, true, false]), [0]);
        let asks = |shown: &[bool]| close_group_question(&t, "c", shown);
        let all = "Are you sure you want to close all tabs in the group \"c\"?";
        assert_eq!(asks(&[true; 3]), all);
        // A hidden tab of another group has nothing to do with it.
        assert_eq!(asks(&[true, false, true]), all);
        let some = "Are you sure you want to close all visible tabs in the group \"c\"?";
        assert_eq!(asks(&[true, true, false]), some);
        // A taken name merges the groups.
        assert!(rename_group(&mut t, "b", "c"));
        assert_eq!(group_names(&t), ["c"]);
        ungroup(&mut t, "c");
        assert!(group_names(&t).is_empty());
        assert_eq!(new_group_name(&t), "Group 1");
    }

    #[test]
    fn expanded_groups_show_their_tabs() {
        let groups = [None, Some("a"), None, Some("a")];
        let items = expand_groups(strip_items(&groups, &[true; 4]), |n| n == "a");
        assert_eq!(
            items,
            vec![
                StripItem::Tab(0),
                StripItem::GroupHeader {
                    name: "a".into(),
                    members: vec![1, 3]
                },
                StripItem::Tab(1),
                StripItem::Tab(3),
                StripItem::Tab(2),
            ]
        );
    }

    #[test]
    fn dragging_a_group_moves_all_its_tabs() {
        let mut t = tabs(&[Some("a"), Some("a"), None, None]);
        assert!(drag_over(&mut t, &Drag::Group("a".into()), 2));
        assert_eq!(titles(&t), ["2", "0", "1", "3"]);
        assert!(drag_over(&mut t, &Drag::Group("a".into()), 0));
        assert_eq!(titles(&t), ["0", "1", "2", "3"]);
        // Over its own tabs: nothing.
        assert!(!drag_over(&mut t, &Drag::Group("a".into()), 1));
        // Over another group: passes the whole group.
        let mut t = tabs(&[Some("a"), Some("b"), Some("b"), None]);
        assert!(drag_over(&mut t, &Drag::Group("a".into()), 1));
        assert_eq!(titles(&t), ["1", "2", "0", "3"]);
    }

    #[test]
    fn dragging_a_tab_respects_groups() {
        // An ungrouped tab passes a group whole.
        let mut t = tabs(&[None, Some("a"), Some("a"), None]);
        assert!(drag_over(&mut t, &Drag::Tab(0), 1));
        assert_eq!(titles(&t), ["1", "2", "0", "3"]);
        assert!(drag_over(&mut t, &Drag::Tab(2), 0));
        assert_eq!(titles(&t), ["0", "1", "2", "3"]);
        // A grouped tab reorders inside its group only.
        assert!(drag_over(&mut t, &Drag::Tab(1), 2));
        assert_eq!(titles(&t), ["0", "2", "1", "3"]);
        assert!(!drag_over(&mut t, &Drag::Tab(1), 3));
        assert!(!drag_over(&mut t, &Drag::Tab(1), 1));
        // Plain tabs swap like before.
        let mut t = tabs(&[None, None, None]);
        assert!(drag_over(&mut t, &Drag::Tab(0), 2));
        assert_eq!(titles(&t), ["1", "2", "0"]);
    }

    /// The recording's bug: in a wrapped strip, a tab dragged onto the
    /// first tab of the next row moved after it, which let it fit back at
    /// the end of the row above, under the same pointer, so it flipped
    /// between the rows every frame.
    #[test]
    fn a_drag_that_reflows_the_rows_does_not_bounce() {
        use crate::notebook_layout::{LayoutInput, TabLocation, layout};
        // Row 1: tabs 0-2 and the narrow dragged tab d; the wide tab 4
        // doesn't fit after them, even without d, so it starts row 2.
        let widths = |t: &[Tab]| -> Vec<f32> {
            t.iter()
                .map(|t| match t.custom_title.as_deref() {
                    Some("d") => 20.0,
                    Some("4") => 90.0,
                    _ => 40.0,
                })
                .collect()
        };
        let rects = |t: &[Tab]| {
            let w = widths(t);
            layout(&LayoutInput {
                location: TabLocation::Top,
                width: 200.0,
                height: 400.0,
                scale: 1.0,
                tab_widths: &w,
                buttons: &[],
                show_tabs: true,
                grow_lines: false,
            })
            .tabs
        };
        let mut t = tabs(&[None; 6]);
        t[3].custom_title = Some("d".into());
        let start = rects(&t);
        // The strip really wraps, and the first tab of row 2 is tab 4.
        assert!(start[4].y > start[0].y);
        let dragged = t[3].uid.0;
        // Pointer on the left part of tab 4 (the first tab of row 2).
        let (px, py) = (start[4].x + 5.0, start[4].y + 5.0);
        let mut guard = DragGuard::default();
        let mut orders = Vec::new();
        for _ in 0..6 {
            let r = rects(&t);
            let from = t.iter().position(|x| x.uid.0 == dragged).unwrap();
            let hovered = (0..t.len())
                .find(|&i| r[i].contains(px, py))
                .map(|i| t[i].uid.0);
            if let Some(uid) = guard.hover(hovered) {
                let target = t.iter().position(|x| x.uid.0 == uid).unwrap();
                drag_over(&mut t, &Drag::Tab(from), target);
            }
            orders.push(titles(&t));
        }
        // It moved once, after the hovered tab, and then stayed there.
        assert_eq!(orders[0], ["0", "1", "2", "4", "d", "5"]);
        assert!(orders.iter().all(|o| *o == orders[0]), "{orders:?}");
    }

    #[test]
    fn the_guard_lets_the_same_tab_through_after_leaving_it() {
        let mut g = DragGuard::default();
        assert_eq!(g.hover(Some(1)), Some(1));
        assert_eq!(g.hover(Some(1)), None);
        assert_eq!(g.hover(None), None);
        assert_eq!(g.hover(Some(1)), Some(1));
        assert_eq!(g.hover(Some(2)), Some(2));
    }

    #[test]
    fn drop_hints_say_what_happens() {
        let mut tabs = vec![
            Tab::new(Default::default()),
            Tab::new(Default::default()),
            Tab::new(Default::default()),
        ];
        tabs[1].custom_title = Some("xqc".into());
        tabs[2].group = Some("G".into());
        let drag = Drag::Tab(0);
        assert_eq!(
            drop_hint(&tabs, &drag, Some(Drop::Merge(1)), false).as_deref(),
            Some("Group with xqc")
        );
        assert_eq!(
            drop_hint(&tabs, &drag, Some(Drop::Merge(2)), false).as_deref(),
            Some("Add to G")
        );
        assert_eq!(drop_hint(&tabs, &drag, None, true), None);
        let grouped = Drag::Tab(2);
        assert_eq!(
            drop_hint(
                &tabs,
                &grouped,
                Some(Drop::Insert {
                    target: 1,
                    after: true
                }),
                false
            )
            .as_deref(),
            Some("Remove from G")
        );
        assert_eq!(
            drop_hint(&tabs, &grouped, None, true).as_deref(),
            Some("Remove from G")
        );
    }

    #[test]
    fn group_neighbors_go_round_the_group() {
        let mut tabs: Vec<Tab> = (0..4).map(|_| Tab::new(Default::default())).collect();
        tabs[0].group = Some("g".into());
        tabs[2].group = Some("g".into());
        tabs[3].group = Some("g".into());
        let all = [true; 4];
        assert_eq!(neighbor_in_group(&tabs, &all, 0, true), Some(2));
        assert_eq!(neighbor_in_group(&tabs, &all, 3, true), Some(0));
        assert_eq!(neighbor_in_group(&tabs, &all, 0, false), Some(3));
        assert_eq!(neighbor_in_group(&tabs, &all, 1, true), None);
        // The hidden chats are passed over, also from one of them.
        let live = [true, true, false, true];
        assert_eq!(neighbor_in_group(&tabs, &live, 0, true), Some(3));
        assert_eq!(neighbor_in_group(&tabs, &live, 3, false), Some(0));
        assert_eq!(neighbor_in_group(&tabs, &live, 2, true), Some(3));
        assert_eq!(neighbor_in_group(&tabs, &[false; 4], 0, true), None);
    }

    #[test]
    fn several_tabs_drop_together() {
        let mut tabs: Vec<Tab> = (0..5)
            .map(|i| {
                let mut t = Tab::new(Default::default());
                t.custom_title = Some(i.to_string());
                t
            })
            .collect();
        let uid = |tabs: &[Tab], i: usize| tabs[i].uid.0;
        let (a, b) = (uid(&tabs, 0), uid(&tabs, 2));
        // Onto tab 4: all three in one group.
        assert!(apply_drop_many(&mut tabs, &[b, a], Drop::Merge(4)));
        let g = tabs
            .iter()
            .find(|t| t.title() == "4")
            .unwrap()
            .group
            .clone();
        assert!(g.is_some());
        assert_eq!(tabs.iter().filter(|t| t.group == g).count(), 3);
        // After tab "1", in their order, out of the group.
        let one = tabs.iter().position(|t| t.title() == "1").unwrap();
        assert!(apply_drop_many(
            &mut tabs,
            &[b, a],
            Drop::Insert {
                target: one,
                after: true
            }
        ));
        let titles: Vec<String> = tabs.iter().map(Tab::title).collect();
        assert_eq!(titles[..3], ["1", "0", "2"]);
        assert!(tabs[1].group.is_none() && tabs[2].group.is_none());
    }

    #[test]
    fn several_tabs_group_and_ungroup() {
        let mut tabs: Vec<Tab> = (0..3).map(|_| Tab::new(Default::default())).collect();
        let uids: Vec<u64> = tabs.iter().map(|t| t.uid.0).collect();
        let name = group_many(&mut tabs, &uids[..2]).unwrap();
        assert_eq!(tabs[0].group.as_deref(), Some(name.as_str()));
        assert_eq!(tabs[1].group.as_deref(), Some(name.as_str()));
        ungroup_many(&mut tabs, &uids[..1]);
        // The group left with one tab ends.
        assert!(tabs.iter().all(|t| t.group.is_none()));
    }

    #[test]
    fn a_group_viewed_together_gets_one_tab_of_its_chats() {
        use crate::layout::{Direction, Split};
        let mut ids = Ids::default();
        let mut tabs = Vec::new();
        for channel in ["xqc", "soda", "forsen"] {
            let mut tree = SplitTree::default();
            tree.insert(Split::chat(ids.next_id(), channel), None, Direction::Right);
            let mut tab = Tab::new(tree);
            if channel != "forsen" {
                tab.group = Some("g".into());
            }
            tabs.push(tab);
        }
        let at = view_together(&mut tabs, "g", &mut ids).unwrap();
        assert_eq!(at, 2);
        assert_eq!(tabs[at].title(), "g (together)");
        let channels: Vec<String> = tabs[at]
            .splits
            .splits()
            .iter()
            .map(|s| s.channel.clone())
            .collect();
        assert_eq!(channels, ["xqc", "soda"]);
        assert!(tabs[at].group.is_none());
        // Its splits are new ones.
        let first = tabs[0].splits.splits()[0].id;
        assert!(tabs[at].splits.splits().iter().all(|s| s.id != first));
        // Again: the same tab, brought up to date.
        assert_eq!(view_together(&mut tabs, "g", &mut ids), Some(2));
        assert_eq!(tabs.len(), 4);
    }

    #[test]
    fn many_chats_together_make_a_grid() {
        use crate::layout::{Direction, Split};
        let mut ids = Ids::default();
        let mut tabs: Vec<Tab> = (0..5)
            .map(|i| {
                let mut tree = SplitTree::default();
                tree.insert(
                    Split::chat(ids.next_id(), &format!("c{i}")),
                    None,
                    Direction::Right,
                );
                let mut tab = Tab::new(tree);
                tab.group = Some("g".into());
                tab
            })
            .collect();
        let at = view_together(&mut tabs, "g", &mut ids).unwrap();
        let Some(Node::Container(root)) = &tabs[at].splits.root else {
            panic!("a grid");
        };
        assert!(root.vertical);
        let widths: Vec<usize> = root
            .items
            .iter()
            .map(|r| match r {
                Node::Container(c) => c.items.len(),
                Node::Split(_) => 1,
            })
            .collect();
        assert_eq!(widths, [3, 2]);
    }

    #[test]
    fn picked_tabs_viewed_together_get_one_tab() {
        use crate::layout::{Direction, Split};
        let mut ids = Ids::default();
        let mut tabs: Vec<Tab> = (0..4)
            .map(|i| {
                let mut tree = SplitTree::default();
                tree.insert(
                    Split::chat(ids.next_id(), &format!("c{i}")),
                    None,
                    Direction::Right,
                );
                Tab::new(tree)
            })
            .collect();
        tabs[1].group = Some("g".into());
        tabs[2].group = Some("g".into());
        let picks = [tabs[0].uid.0, tabs[2].uid.0];
        let at = view_picks_together(&mut tabs, &picks, &mut ids).unwrap();
        assert_eq!(at, 3, "after the last pick");
        assert_eq!(tabs[at].title(), "c0 + c2");
        assert_eq!(tabs[at].group, None);
        let Some(Node::Container(root)) = &tabs[at].splits.root else {
            panic!("a row");
        };
        assert_eq!(root.items.len(), 2);
        let titles: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).into();
        assert_eq!(picks_together_title(&titles), "a + b + 3 more");
    }
}
