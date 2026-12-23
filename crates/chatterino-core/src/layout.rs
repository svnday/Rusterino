//! Tabs and splits, and the `window-layout.json` file they are saved in.
//!
//! Ported from Chatterino:
//!
//! - `common/WindowDescriptors.cpp`: the JSON format (`windows`, `tabs`,
//!   `splits2` trees of `horizontal`/`vertical` containers and `split`s).
//! - `widgets/splits/SplitContainer.cpp`: `SplitContainer::Node`, the tree
//!   operations (`insertSplitRelative`, `nestSplitIntoCollection`,
//!   `insertNextToThis`, `releaseSplit`), `layout` with its flex rules and
//!   48 px minimum, and the resize handle's flex arithmetic.
//! - `singletons/WindowManager.cpp`: `save`/`encodeTab`.

use std::borrow::Cow;

use serde_json::{Map, Value, json};

use crate::multi_channel::{self, IndicatorMode};
use crate::platform::{self, Platform, normalize_key, short_name, split_key};

/// Identifies a split while the app runs. Not saved.
pub type SplitId = u64;

/// A split: one channel's chat with its header and input.
#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    pub id: SplitId,
    /// `twitch` or another [`Platform::id`], `mentions`, `watching`,
    /// `whispers`, `live`, `automod`, `multi` or `misc`; empty for a split
    /// with no channel yet.
    pub kind: String,
    /// The chat's key ([`crate::platform`]): its site is always the one
    /// `kind` names. [`Split::set_chat`] sets both.
    pub channel: String,
    /// What to call the chat where its key says little, as with a single
    /// stream's ID.
    pub chat_name: Option<String>,
    /// A `multi` split's channels (chatterino7's `MultiChannel`).
    pub multi: Option<MultiSpec>,
    pub moderation_mode: bool,
    pub filters: Vec<String>,
    pub check_spelling: Option<bool>,
    pub flex_h: f64,
    pub flex_v: f64,
}

impl Split {
    /// A split showing the chat with this key ([`crate::platform`]): a
    /// Twitch login, or another site's chat. Empty for none yet.
    pub fn chat(id: SplitId, channel: &str) -> Self {
        let (kind, channel) = kind_and_key(channel);
        Self {
            id,
            kind,
            channel,
            chat_name: None,
            multi: None,
            moderation_mode: false,
            filters: Vec::new(),
            check_spelling: None,
            flex_h: 1.0,
            flex_v: 1.0,
        }
    }

    /// A multi-channel split (`SplitDescriptor` with type `multi`).
    pub fn multi(id: SplitId, spec: MultiSpec) -> Self {
        let mut split = Self::chat(id, "");
        split.kind = "multi".to_owned();
        split.channel =
            multi_channel::channel_name(spec.children.iter().map(String::as_str), false);
        split.multi = Some(spec);
        split
    }

    /// Shows another chat in this split, by its key.
    pub fn set_chat(&mut self, channel: &str) {
        let (kind, channel) = kind_and_key(channel);
        if channel != self.channel {
            self.chat_name = None;
        }
        (self.kind, self.channel) = (kind, channel);
        self.multi = None;
    }

    /// The site whose chat this split shows; `None` for a special or
    /// merged split, or without a channel.
    pub fn platform(&self) -> Option<Platform> {
        Platform::from_id(&self.kind).filter(|_| !self.channel.is_empty())
    }

    /// The site whose logo the split's header shows: Twitch goes without
    /// saying.
    pub fn header_logo(&self) -> Option<Platform> {
        self.platform().filter(|&p| p != Platform::Twitch)
    }

    /// The key of the chat this split shows, on whichever site, if it
    /// shows one.
    pub fn chat_channel(&self) -> Option<&str> {
        self.platform().map(|_| self.channel.as_str())
    }

    /// Whether this split shows the chat with this key (not merged with
    /// others).
    pub fn shows_chat(&self, channel: &str) -> bool {
        self.chat_channel()
            .is_some_and(|c| normalize_key(c) == normalize_key(channel))
    }

    /// The sites this split's chats are on: more than one only when they
    /// are merged.
    pub fn platforms(&self) -> impl Iterator<Item = Platform> {
        let merged = self.multi.iter().filter(|_| self.kind == "multi");
        self.platform()
            .into_iter()
            .chain(merged.flat_map(|m| m.children.iter().map(|c| Platform::of(c))))
    }
}

/// `Split::kind` for a chat's key.
/// `Split::kind` and `Split::channel` for a chat's key as typed. A Twitch
/// login keeps its case, as in Chatterino.
fn kind_and_key(channel: &str) -> (String, String) {
    if channel.is_empty() {
        return (String::new(), String::new());
    }
    let key = platform::normalize_key(channel);
    match Platform::of(&key) {
        Platform::Twitch => (Platform::Twitch.id().to_owned(), channel.to_owned()),
        other => (other.id().to_owned(), key),
    }
}

/// What a multi-channel split shows: `children`, `indicatorMode` and
/// `activeIndex` in its `data`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MultiSpec {
    /// The chats' keys ([`crate::platform`]), in the order picked.
    pub children: Vec<String>,
    pub indicator: IndicatorMode,
    pub active: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Container {
    pub vertical: bool,
    pub flex_h: f64,
    pub flex_v: f64,
    pub items: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Split(Split),
    Container(Container),
}

/// Which side of a split a new one goes on (`SplitDirection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Above,
    Below,
}

impl Direction {
    /// `toContainerType`: left/right means a horizontal container.
    fn vertical(self) -> bool {
        matches!(self, Self::Above | Self::Below)
    }

    fn after(self) -> bool {
        matches!(self, Self::Right | Self::Below)
    }
}

/// A rectangle in points.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    fn size(&self, vertical: bool) -> f32 {
        if vertical { self.h } else { self.w }
    }
}

/// A draggable divider between two neighboring nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct ResizeHandle {
    /// Path to the container's child after the divider.
    pub path: Vec<usize>,
    pub vertical: bool,
    pub rect: Rect,
    /// The two nodes' combined area, which the divider can move across.
    pub span: Rect,
}

/// A place a dragged split can be dropped (`SplitContainer::DropRect`):
/// next to the node at `node` (a path; `None` is the whole tab).
#[derive(Debug, Clone, PartialEq)]
pub struct DropTarget {
    pub rect: Rect,
    pub node: Option<Vec<usize>>,
    pub direction: Direction,
}

/// Where a dragged split would land: at a [`DropTarget`] of `tab`, the one
/// `window` showed it for.
#[derive(Debug, Clone)]
pub struct Landing {
    pub window: WindowUid,
    pub tab: TabUid,
    pub node: Option<Vec<usize>>,
    pub direction: Direction,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Where every split and divider goes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Placement {
    pub splits: Vec<(SplitId, Rect)>,
    pub handles: Vec<ResizeHandle>,
    /// The "add split" strips along each container's edges, only laid out
    /// while a split is dragged or Ctrl+Alt is held (`addSpacing`).
    pub drops: Vec<DropTarget>,
}

/// The splits of one tab (`SplitContainer`). `None` is an empty tab.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SplitTree {
    pub root: Option<Node>,
}

impl SplitTree {
    pub fn splits(&self) -> Vec<&Split> {
        fn walk<'a>(node: &'a Node, out: &mut Vec<&'a Split>) {
            match node {
                Node::Split(s) => out.push(s),
                Node::Container(c) => c.items.iter().for_each(|n| walk(n, out)),
            }
        }
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            walk(root, &mut out);
        }
        out
    }

    pub fn split_mut(&mut self, id: SplitId) -> Option<&mut Split> {
        let path = self.find(id)?;
        match self.node_mut(&path)? {
            Node::Split(s) => Some(s),
            Node::Container(_) => None,
        }
    }

    /// The sites this tab's chats are on, each once, for its logos.
    pub fn platforms(&self) -> Vec<Platform> {
        let mut platforms: Vec<_> = self
            .splits()
            .into_iter()
            .flat_map(Split::platforms)
            .collect();
        platforms.sort_unstable();
        platforms.dedup();
        platforms
    }

    /// `refreshTabTitle`: the channel names, or "empty".
    pub fn title(&self) -> String {
        // A multi-channel split's `getLocalizedName` is `a, b`.
        let names: Vec<String> = self
            .splits()
            .iter()
            .map(|s| match &s.multi {
                Some(m) if s.kind == "multi" && m.children.is_empty() => "empty".to_owned(),
                Some(m) if s.kind == "multi" => {
                    multi_channel::channel_name(m.children.iter().map(|c| short_name(c)), true)
                }
                _ => match s.kind.as_str() {
                    "mentions" => "Mentions".to_owned(),
                    "automod" => "AutoMod".to_owned(),
                    "live" => "Live".to_owned(),
                    "activity" => "Activity".to_owned(),
                    "whispers" => "Whispers".to_owned(),
                    _ => match &s.chat_name {
                        Some(name) => name.clone(),
                        None => short_name(&s.channel).to_owned(),
                    },
                },
            })
            .filter(|c| !c.is_empty())
            .collect();
        if names.is_empty() {
            "empty".to_owned()
        } else {
            names.join(", ")
        }
    }

    /// The tab as it looks while the split `held` is dragged: without it
    /// (`Split::drag` takes it out of the container). It really stays in
    /// the tree until [`WindowLayout::move_split`], so whatever saves,
    /// closes or looks up splits meanwhile finds it where it was.
    pub fn without(&self, held: Option<SplitId>) -> Cow<'_, SplitTree> {
        match held.filter(|&id| self.contains(id)) {
            Some(id) => {
                let mut rest = self.clone();
                rest.remove(id);
                Cow::Owned(rest)
            }
            None => Cow::Borrowed(self),
        }
    }

    pub fn contains(&self, id: SplitId) -> bool {
        self.find(id).is_some()
    }

    fn find(&self, id: SplitId) -> Option<Vec<usize>> {
        fn walk(node: &Node, id: SplitId, path: &mut Vec<usize>) -> bool {
            match node {
                Node::Split(s) => s.id == id,
                Node::Container(c) => {
                    for (i, child) in c.items.iter().enumerate() {
                        path.push(i);
                        if walk(child, id, path) {
                            return true;
                        }
                        path.pop();
                    }
                    false
                }
            }
        }
        let mut path = Vec::new();
        walk(self.root.as_ref()?, id, &mut path).then_some(path)
    }

    fn node_mut(&mut self, path: &[usize]) -> Option<&mut Node> {
        let mut node = self.root.as_mut()?;
        for &i in path {
            node = match node {
                Node::Container(c) => c.items.get_mut(i)?,
                Node::Split(_) => return None,
            };
        }
        Some(node)
    }

    /// `SplitContainer::insertSplit`: next to `relative` if given,
    /// otherwise added to the whole tab (`appendNewSplit`).
    pub fn insert(&mut self, split: Split, relative: Option<SplitId>, direction: Direction) {
        let path = relative.and_then(|id| self.find(id));
        self.insert_at(split, path.as_deref(), direction);
    }

    /// `insertSplit` with a `Position`: next to the node at `node` (a
    /// split or a container), or added to the whole tab for `None`.
    pub fn insert_at(&mut self, mut split: Split, node: Option<&[usize]>, direction: Direction) {
        // A new `Node` has flex 1, also for a split that comes from
        // another place where it had more or less.
        (split.flex_h, split.flex_v) = (1.0, 1.0);
        let path = match node.filter(|p| self.node_mut(p).is_some()) {
            Some(path) => path.to_vec(),
            None => {
                match &mut self.root {
                    None => self.root = Some(Node::Split(split)),
                    Some(root) => nest(root, split, direction),
                }
                return;
            }
        };
        // insertSplitRelative
        if path.is_empty() {
            nest(self.root.as_mut().expect("found"), split, direction);
            return;
        }
        let (index, parent_path) = path.split_last().expect("not empty");
        let Some(Node::Container(parent)) = self.node_mut(parent_path) else {
            return;
        };
        if parent.vertical == direction.vertical() {
            // insertNextToThis
            let at = if direction.after() { index + 1 } else { *index };
            parent.items.insert(at, Node::Split(split));
        } else {
            nest(&mut parent.items[*index], split, direction);
        }
    }

    /// `releaseSplit`: takes a split out. A container left with one child
    /// becomes that child.
    pub fn remove(&mut self, id: SplitId) -> Option<Split> {
        let path = self.find(id)?;
        let Some((index, parent_path)) = path.split_last() else {
            return match self.root.take() {
                Some(Node::Split(s)) => Some(s),
                other => {
                    self.root = other;
                    None
                }
            };
        };
        let parent = self.node_mut(parent_path)?;
        let Node::Container(container) = parent else {
            return None;
        };
        let Node::Split(removed) = container.items.remove(*index) else {
            return None;
        };
        if container.items.len() == 1 {
            // The parent takes on its last child's type and contents but
            // keeps its own flex.
            let (flex_h, flex_v) = (container.flex_h, container.flex_v);
            let mut only = container.items.pop().expect("one left");
            match &mut only {
                Node::Split(s) => (s.flex_h, s.flex_v) = (flex_h, flex_v),
                Node::Container(c) => (c.flex_h, c.flex_v) = (flex_h, flex_v),
            }
            *parent = only;
        }
        Some(removed)
    }

    /// `Node::layout`: places every split inside `area`. Like Chatterino it
    /// also normalizes the flex values it walks over, so they are saved
    /// the same way.
    pub fn layout(&mut self, area: Rect, scale: f32) -> Placement {
        self.layout_with_spacing(area, scale, false)
    }

    /// Like [`SplitTree::layout`]; with `spacing` (dragging a split, or
    /// Ctrl+Alt held) each container leaves strips along its edges to drop
    /// or add a split there.
    pub fn layout_with_spacing(&mut self, area: Rect, scale: f32, spacing: bool) -> Placement {
        let mut placement = Placement::default();
        if let Some(root) = &mut self.root {
            layout_node(root, area, scale, spacing, &mut Vec::new(), &mut placement);
        }
        placement
    }

    /// Every place a dragged split can go (`DropOverlay::setRects`): the
    /// edge strips first, then the left and right thirds and the top and
    /// bottom halves of each split. The first one under the pointer wins.
    pub fn drop_targets(&self, placement: &Placement, area: Rect) -> Vec<DropTarget> {
        let mut targets = placement.drops.clone();
        for (id, g) in &placement.splits {
            let Some(path) = self.find(*id) else {
                continue;
            };
            let node = Some(path);
            let third = g.w / 3.0;
            let half = g.h / 2.0;
            targets.push(DropTarget {
                rect: Rect::new(g.x, g.y, third, g.h),
                node: node.clone(),
                direction: Direction::Left,
            });
            targets.push(DropTarget {
                rect: Rect::new(g.x + g.w - third, g.y, third, g.h),
                node: node.clone(),
                direction: Direction::Right,
            });
            targets.push(DropTarget {
                rect: Rect::new(g.x, g.y, g.w, half),
                node: node.clone(),
                direction: Direction::Above,
            });
            targets.push(DropTarget {
                rect: Rect::new(g.x, g.y + g.h - half, g.w, half),
                node,
                direction: Direction::Below,
            });
        }
        if self.root.is_none() {
            targets.push(DropTarget {
                rect: area,
                node: None,
                direction: Direction::Below,
            });
        }
        targets
    }

    /// The layout while the split `held` is dragged, out of this tab or
    /// another: the other splits, with room for drops along the
    /// containers' edges, and every place `held` can go. The sizes the
    /// splits have beside `held` stay as they are in the tree.
    pub fn layout_dragging(
        &mut self,
        held: SplitId,
        area: Rect,
        scale: f32,
    ) -> (Placement, Vec<DropTarget>) {
        let mut rest;
        let shown = match self.without(Some(held)) {
            Cow::Owned(tree) => {
                rest = tree;
                &mut rest
            }
            Cow::Borrowed(_) => self,
        };
        let placement = shown.layout_with_spacing(area, scale, true);
        let targets = shown.drop_targets(&placement, area);
        (placement, targets)
    }

    /// `ResizeHandle::mouseMoveEvent`: moves the divider before the node at
    /// `handle.path` to `pointer` (x for side-by-side, y for stacked).
    pub fn drag_handle(&mut self, handle: &ResizeHandle, pointer: f32) {
        let Some((index, parent_path)) = handle.path.split_last() else {
            return;
        };
        let Some(Node::Container(parent)) = self.node_mut(parent_path) else {
            return;
        };
        // A handle from another tree's layout can point past this one's.
        if *index == 0 || *index >= parent.items.len() {
            return;
        }
        let (start, len) = if handle.vertical {
            (handle.span.y, handle.span.h)
        } else {
            (handle.span.x, handle.span.w)
        };
        if len <= 0.0 {
            return;
        }
        let fraction = f64::from(((pointer - start) / len).clamp(0.0, 1.0));
        let vertical = handle.vertical;
        let total = *flex_mut(&mut parent.items[index - 1], vertical)
            + *flex_mut(&mut parent.items[*index], vertical);
        let before = total * fraction;
        *flex_mut(&mut parent.items[index - 1], vertical) = before;
        *flex_mut(&mut parent.items[*index], vertical) = total - before;
    }
}

fn flex_mut(node: &mut Node, vertical: bool) -> &mut f64 {
    match (node, vertical) {
        (Node::Split(s), true) => &mut s.flex_v,
        (Node::Split(s), false) => &mut s.flex_h,
        (Node::Container(c), true) => &mut c.flex_v,
        (Node::Container(c), false) => &mut c.flex_h,
    }
}

/// `nestSplitIntoCollection`.
fn nest(node: &mut Node, split: Split, direction: Direction) {
    if let Node::Container(c) = node
        && c.vertical == direction.vertical()
    {
        c.items.push(Node::Split(split));
        return;
    }
    // Wrap this node in a new container that takes its place (and flex);
    // the moved node starts over with flex 1.
    let (flex_h, flex_v) = match node {
        Node::Split(s) => (s.flex_h, s.flex_v),
        Node::Container(c) => (c.flex_h, c.flex_v),
    };
    let placeholder = Node::Container(Container {
        vertical: direction.vertical(),
        flex_h,
        flex_v,
        items: Vec::new(),
    });
    let mut moved = std::mem::replace(node, placeholder);
    match &mut moved {
        Node::Split(s) => (s.flex_h, s.flex_v) = (1.0, 1.0),
        Node::Container(c) => (c.flex_h, c.flex_v) = (1.0, 1.0),
    }
    let Node::Container(c) = node else {
        unreachable!()
    };
    if direction.after() {
        c.items = vec![moved, Node::Split(split)];
    } else {
        c.items = vec![Node::Split(split), moved];
    }
}

fn layout_node(
    node: &mut Node,
    rect: Rect,
    scale: f32,
    spacing: bool,
    path: &mut Vec<usize>,
    out: &mut Placement,
) {
    let c = match node {
        Node::Split(s) => {
            // rect.marginsRemoved(QMargins(1, 1, 0, 0))
            out.splits.push((
                s.id,
                Rect::new(rect.x + 1.0, rect.y + 1.0, rect.w - 1.0, rect.h - 1.0),
            ));
            return;
        }
        Node::Container(c) => c,
    };
    let vertical = c.vertical;
    let min_size = 48.0 * scale;
    // addSpacing: drop strips along the two edges across the stacking
    // direction, and the children get what is left.
    let mut rect = rect;
    if spacing {
        let node = Some(path.clone());
        let offset = (rect.size(!vertical) * 0.1).min(24.0 * scale);
        if vertical {
            out.drops.push(DropTarget {
                rect: Rect::new(rect.x, rect.y, offset, rect.h),
                node: node.clone(),
                direction: Direction::Left,
            });
            out.drops.push(DropTarget {
                rect: Rect::new(rect.x + rect.w - offset, rect.y, offset, rect.h),
                node,
                direction: Direction::Right,
            });
            rect.x += offset;
            rect.w -= 2.0 * offset;
        } else {
            out.drops.push(DropTarget {
                rect: Rect::new(rect.x, rect.y, rect.w, offset),
                node: node.clone(),
                direction: Direction::Above,
            });
            out.drops.push(DropTarget {
                rect: Rect::new(rect.x, rect.y + rect.h - offset, rect.w, offset),
                node,
                direction: Direction::Below,
            });
            rect.y += offset;
            rect.h -= 2.0 * offset;
        }
    }
    let flex_of = |n: &Node| -> f64 {
        let f = match (n, vertical) {
            (Node::Split(s), true) => s.flex_v,
            (Node::Split(s), false) => s.flex_h,
            (Node::Container(c), true) => c.flex_v,
            (Node::Container(c), false) => c.flex_h,
        };
        f.max(0.0)
    };
    let size = rect.size(vertical);
    let total_flex = c.items.iter().map(flex_of).sum::<f64>().max(0.0001);
    let wanted = |n: &Node| ((f64::from(size) / total_flex * flex_of(n)) as f32).max(min_size);
    let total_size = c.items.iter().map(wanted).sum::<f32>().max(0.0001);
    let multiplier = size / total_size;
    let count = c.items.len();
    let end = if vertical {
        rect.y + rect.h
    } else {
        rect.x + rect.w
    };
    let mut pos = if vertical { rect.y } else { rect.x };
    let mut previous: Option<Rect> = None;
    for (i, child) in c.items.iter_mut().enumerate() {
        let len = if i + 1 == count {
            end - pos
        } else {
            (wanted(child) * multiplier).round()
        };
        let child_rect = if vertical {
            Rect::new(rect.x, pos, rect.w, len)
        } else {
            Rect::new(pos, rect.y, len, rect.h)
        };
        path.push(i);
        if let Some(prev) = previous {
            let handle = if vertical {
                Rect::new(rect.x, pos - 4.0, rect.w, 8.0)
            } else {
                Rect::new(pos - 4.0, rect.y, 8.0, rect.h)
            };
            let span = if vertical {
                Rect::new(rect.x, prev.y, rect.w, prev.h + len)
            } else {
                Rect::new(prev.x, rect.y, prev.w + len, rect.h)
            };
            out.handles.push(ResizeHandle {
                path: path.clone(),
                vertical,
                rect: handle,
                span,
            });
        }
        layout_node(child, child_rect, scale, spacing, path, out);
        path.pop();
        // Normalize flex so the children's flex adds up to their count.
        let normalized = flex_of(child) / total_flex * count as f64;
        match (child, vertical) {
            (Node::Split(s), true) => (s.flex_v, s.flex_h) = (normalized, 1.0),
            (Node::Split(s), false) => (s.flex_h, s.flex_v) = (normalized, 1.0),
            (Node::Container(c), true) => (c.flex_v, c.flex_h) = (normalized, 1.0),
            (Node::Container(c), false) => (c.flex_h, c.flex_v) = (normalized, 1.0),
        }
        previous = Some(child_rect);
        pos += len;
    }
}

/// A tab's runtime identity. Two tabs with different IDs but the same
/// contents are equal.
#[derive(Debug, Clone, Copy)]
pub struct TabUid(pub u64);

impl TabUid {
    fn next() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl PartialEq for TabUid {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// One tab of a window (`TabDescriptor`).
#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    /// Identifies the tab while the app runs (the notebook's page pointer
    /// in C++): tab history and the quick switcher refer to tabs by it.
    /// Not saved.
    pub uid: TabUid,
    pub custom_title: Option<String>,
    pub selected: bool,
    pub highlights_enabled: bool,
    pub always_show: bool,
    /// The tab group it is in (a Rust addition, saved as `group`; the
    /// C++ ignores the key).
    pub group: Option<String>,
    /// Shown as a tab of its own beside its group's item (a Rust
    /// addition, saved as `pinned`).
    pub pinned: bool,
    pub splits: SplitTree,
}

impl Tab {
    pub fn new(splits: SplitTree) -> Self {
        Self {
            uid: TabUid::next(),
            custom_title: None,
            selected: false,
            highlights_enabled: true,
            always_show: false,
            group: None,
            pinned: false,
            splits,
        }
    }

    pub fn title(&self) -> String {
        self.title_with(&self.splits)
    }

    /// Its title while it shows `splits` ([`SplitTree::without`]).
    pub fn title_with(&self, splits: &SplitTree) -> String {
        self.custom_title.clone().unwrap_or_else(|| splits.title())
    }
}

/// Identifies a window while the app runs (the `Window` pointer in C++).
/// Not saved; equal whatever the numbers, like [`TabUid`].
#[derive(Debug, Clone, Copy)]
pub struct WindowUid(pub u64);

impl WindowUid {
    pub fn next() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl PartialEq for WindowUid {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A window (`WindowDescriptor`): the main window or a popup window.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// Not saved.
    pub uid: WindowUid,
    pub main: bool,
    /// `maximized`, `minimized`, or `None`.
    pub state: Option<String>,
    pub geometry: Option<[i64; 4]>,
    pub tabs: Vec<Tab>,
    /// Keys we don't use, written back unchanged.
    pub extra: Map<String, Value>,
    /// A split docked over Twitch's chat in a browser window
    /// (`AttachedWindow`); never saved.
    pub docked: Option<Docked>,
}

/// What a window docked over a browser is (see [`Window::docked`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Docked {
    /// The browser extension's name for it.
    pub key: u64,
    /// The OS window's title, by which it is kept in place.
    pub title: String,
}

impl Window {
    pub fn main(tabs: Vec<Tab>) -> Self {
        Self {
            uid: WindowUid::next(),
            main: true,
            state: None,
            geometry: None,
            tabs,
            extra: Map::new(),
            docked: None,
        }
    }
}

/// The whole `window-layout.json`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowLayout {
    pub windows: Vec<Window>,
}

/// Hands out split IDs.
#[derive(Debug, Default)]
pub struct Ids(SplitId);

impl Ids {
    pub fn next_id(&mut self) -> SplitId {
        self.0 += 1;
        self.0
    }
}

impl WindowLayout {
    /// `WindowLayout::loadFromFile`, from the file's text.
    pub fn parse(text: &str, ids: &mut Ids) -> Result<Self, String> {
        let root: Value =
            serde_json::from_str(text).map_err(|e| format!("Failed to parse JSON: {e}"))?;
        let root = root.as_object().ok_or("Root element is not an object")?;
        let windows = root
            .get("windows")
            .and_then(Value::as_array)
            .ok_or("Root object does not contain a 'windows' array")?;
        let mut layout = Self::default();
        let mut has_main = false;
        for window in windows {
            let Some(obj) = window.as_object() else {
                continue;
            };
            // Only the first main window is the main one; later ones are
            // opened as popups.
            let mut main = obj.get("type").and_then(Value::as_str) == Some("main");
            if main && has_main {
                main = false;
            }
            has_main |= main;
            let int = |k: &str| obj.get(k).and_then(Value::as_i64);
            let geometry = match (int("x"), int("y"), int("width"), int("height")) {
                (Some(x), Some(y), Some(w), Some(h)) => Some([x, y, w, h]),
                _ => None,
            };
            let groups = moltorino_groups(obj);
            let tabs = obj
                .get("tabs")
                .and_then(Value::as_array)
                .map(|tabs| tabs.iter().map(|t| parse_tab(t, &groups, ids)).collect())
                .unwrap_or_default();
            let mut extra = obj.clone();
            for key in [
                "type",
                "state",
                "x",
                "y",
                "width",
                "height",
                "tabs",
                "tabGroups",
            ] {
                extra.remove(key);
            }
            layout.windows.push(Window {
                uid: WindowUid::next(),
                main,
                state: obj.get("state").and_then(Value::as_str).map(str::to_owned),
                geometry,
                tabs,
                extra,
                docked: None,
            });
        }
        Ok(layout)
    }

    /// `WindowManager::save`.
    pub fn to_json(&self) -> String {
        let windows: Vec<Value> = self
            .windows
            .iter()
            // `AttachedWindow`s aren't part of the layout.
            .filter(|w| w.docked.is_none())
            .map(|w| {
                let mut obj = w.extra.clone();
                obj.insert("type".into(), json!(if w.main { "main" } else { "popup" }));
                if let Some(state) = &w.state {
                    obj.insert("state".into(), json!(state));
                }
                if let Some([x, y, width, height]) = w.geometry {
                    obj.insert("x".into(), json!(x));
                    obj.insert("y".into(), json!(y));
                    obj.insert("width".into(), json!(width));
                    obj.insert("height".into(), json!(height));
                }
                obj.insert(
                    "tabs".into(),
                    Value::Array(w.tabs.iter().map(encode_tab).collect()),
                );
                Value::Object(obj)
            })
            .collect();
        serde_json::to_string_pretty(&json!({ "windows": windows })).expect("valid JSON")
    }

    /// Whether the split is still in a tab.
    pub fn has_split(&self, id: SplitId) -> bool {
        let mut tabs = self.windows.iter().flat_map(|w| &w.tabs);
        tabs.any(|t| t.splits.contains(id))
    }

    /// `DropOverlay::dropEvent`: moves a split to where it was dropped.
    /// `false` if nothing changes: the split or the tab is gone, or its
    /// window shows another tab by now. Nor can a split docked over a
    /// browser leave, or another one join it: an `AttachedWindow` has no
    /// `SplitContainer`.
    pub fn move_split(&mut self, id: SplitId, to: &Landing) -> bool {
        let has_it = |w: &Window| w.tabs.iter().any(|t| t.splits.contains(id));
        let Some(from) = self.windows.iter().position(has_it) else {
            return false;
        };
        let Some(window) = self.index_of(to.window) else {
            return false;
        };
        let tabs = &self.windows[window].tabs;
        let shown = tabs.iter().position(|t| t.selected).unwrap_or(0);
        if tabs.get(shown).is_none_or(|t| t.uid.0 != to.tab.0)
            || [from, window]
                .iter()
                .any(|&i| self.windows[i].docked.is_some())
        {
            return false;
        }
        let mut tabs = self.windows[from].tabs.iter_mut();
        let Some(split) = tabs.find_map(|t| t.splits.remove(id)) else {
            return false;
        };
        let tree = &mut self.windows[window].tabs[shown].splits;
        // Makes the others' flex add up to their count, so that the new
        // split's 1 is an equal share.
        tree.layout(Rect::default(), 1.0);
        tree.insert_at(split, to.node.as_deref(), to.direction);
        true
    }

    pub fn main_window_mut(&mut self) -> &mut Window {
        if let Some(i) = self.windows.iter().position(|w| w.main) {
            return &mut self.windows[i];
        }
        self.windows.insert(0, Window::main(Vec::new()));
        &mut self.windows[0]
    }
}

/// A tab group of Moltorino's `window-layout.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoltorinoGroup {
    /// What its tabs have as their `groupId`.
    pub id: String,
    /// Its name here, where groups are told apart by name: one without a
    /// name, or with another group's, gets a name of its own.
    pub name: String,
    /// The color picked for it.
    pub color: Option<[u8; 4]>,
    /// Whether it was picked to have none.
    pub no_color: bool,
    /// Its tabs don't light up, and their channels make no sound.
    pub muted: bool,
}

/// The tab groups Moltorino saved with a window.
pub fn moltorino_groups(window: &Map<String, Value>) -> Vec<MoltorinoGroup> {
    let saved = window
        .get("tabGroups")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let text = |group: &Value, key: &str| {
        let text = group.get(key).and_then(Value::as_str).unwrap_or_default();
        text.chars().take(64).collect::<String>().trim().to_owned()
    };
    let mut names: Vec<String> = saved.iter().map(|g| text(g, "name")).collect();
    let mut groups: Vec<MoltorinoGroup> = Vec::new();
    for (i, group) in saved.iter().enumerate() {
        let id = text(group, "id");
        if id.is_empty() || groups.iter().any(|g| g.id == id) {
            continue;
        }
        let name = std::mem::take(&mut names[i]);
        let taken = |name: &String| names.contains(name) || groups.iter().any(|g| g.name == *name);
        let name = if name.is_empty() {
            (1..).map(|n| format!("Group {n}")).find(|n| !taken(n))
        } else if groups.iter().any(|g| g.name == name) {
            (2..).map(|n| format!("{name} {n}")).find(|n| !taken(n))
        } else {
            Some(name)
        };
        let color = text(group, "color");
        let mode = text(group, "colorMode").to_lowercase();
        let custom = !matches!(mode.as_str(), "theme" | "none");
        groups.push(MoltorinoGroup {
            id,
            name: name.unwrap_or_default(),
            color: custom.then(|| crate::theme::parse_color(&color)).flatten(),
            no_color: mode == "none",
            muted: (group.get("muted").and_then(Value::as_bool)).unwrap_or(false),
        });
    }
    groups
}

/// The channels that are only open in tab groups muted in Moltorino.
pub fn moltorino_muted_channels(windows: &[Value]) -> Vec<String> {
    let (mut muted, mut heard) = (Vec::new(), Vec::new());
    for window in windows.iter().filter_map(Value::as_object) {
        let groups = moltorino_groups(window);
        let tabs = window.get("tabs").and_then(Value::as_array);
        for value in tabs.into_iter().flatten() {
            let tab = parse_tab(value, &groups, &mut Ids::default());
            let group = groups.iter().find(|g| Some(&g.name) == tab.group.as_ref());
            let list = match group {
                Some(group) if group.muted => &mut muted,
                _ => &mut heard,
            };
            for split in tab.splits.splits() {
                match &split.multi {
                    Some(multi) => list.extend(multi.children.iter().cloned()),
                    None => list.extend(split.chat_channel().map(str::to_owned)),
                }
            }
        }
    }
    let mut seen = Vec::new();
    muted.retain(|channel| {
        let key = normalize_key(channel);
        let is_new = !seen.contains(&key) && heard.iter().all(|c| normalize_key(c) != key);
        seen.push(key);
        is_new && !channel.is_empty()
    });
    muted
}

fn parse_tab(value: &Value, groups: &[MoltorinoGroup], ids: &mut Ids) -> Tab {
    let obj = value.as_object();
    let get = |k: &str| obj.and_then(|o| o.get(k));
    let group_id = get("groupId").and_then(Value::as_str).unwrap_or_default();
    let moltorino_group = groups.iter().find(|g| g.id == group_id.trim());
    let root = get("splits2")
        .and_then(Value::as_object)
        .filter(|o| !o.is_empty())
        .and_then(|o| match o.get("type").and_then(Value::as_str) {
            Some("split") => Some(Node::Split(parse_split(o, ids))),
            Some("horizontal" | "vertical") => Some(Node::Container(parse_container(o, ids))),
            _ => None,
        })
        // A container with nothing in it is an empty tab.
        .filter(|n| !matches!(n, Node::Container(c) if c.items.is_empty()));
    Tab {
        uid: TabUid::next(),
        custom_title: get("title")
            .and_then(Value::as_str)
            // `NotebookTab::setCustomTitle`: an empty one is none.
            .filter(|title| !title.is_empty())
            .map(str::to_owned),
        selected: get("selected").and_then(Value::as_bool).unwrap_or(false),
        highlights_enabled: get("highlightsEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true)
            && !moltorino_group.is_some_and(|g| g.muted),
        always_show: get("alwaysShow")
            // Moltorino's name for it.
            .or_else(|| get("alwaysVisible"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        group: get("group")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .or(moltorino_group.map(|g| g.name.as_str()))
            .map(str::to_owned),
        pinned: get("pinned").and_then(Value::as_bool).unwrap_or(false),
        splits: SplitTree { root },
    }
}

fn flex(obj: &Map<String, Value>, key: &str) -> f64 {
    obj.get(key).and_then(Value::as_f64).unwrap_or(1.0)
}

fn parse_split(obj: &Map<String, Value>, ids: &mut Ids) -> Split {
    let data = obj.get("data").and_then(Value::as_object);
    let data_str = |k: &str| {
        data.and_then(|d| d.get(k))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let channel = if data.is_some_and(|d| d.contains_key("channel")) {
        data_str("channel")
    } else {
        data_str("name")
    };
    let kind = data_str("type");
    // Saved without the site, which is the `type`.
    let channel = match Platform::from_id(&kind) {
        Some(platform) if platform != Platform::Twitch && !channel.trim().is_empty() => {
            saved_key(platform, &channel)
        }
        _ => channel,
    };
    let multi = (kind == "multi").then(|| parse_multi(data));
    Split {
        id: ids.next_id(),
        kind,
        channel,
        chat_name: Some(data_str("chatName")).filter(|name| !name.is_empty()),
        multi,
        moderation_mode: obj
            .get("moderationMode")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        filters: obj
            .get("filters")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        check_spelling: obj.get("checkSpelling").and_then(Value::as_bool),
        flex_h: flex(obj, "flexh"),
        flex_v: flex(obj, "flexv"),
    }
}

/// A saved channel's key. Moltorino writes a YouTube chat's name with what
/// it is in front: `handle:@name`, `channel:UC...` or `video:ID`.
fn saved_key(platform: Platform, name: &str) -> String {
    if platform == Platform::YouTube
        && let Some((what, id)) = name.trim().split_once(':')
    {
        match what {
            "handle" => return platform.key(&format!("@{}", id.trim_start_matches('@'))),
            "channel" => return platform.key(&format!("channel/{id}")),
            "video" => return platform.key(&format!("watch/{id}")),
            _ => {}
        }
    }
    platform.key(name)
}

/// `SplitDescriptor::loadFromJSON`'s `multi` part.
fn parse_multi(data: Option<&Map<String, Value>>) -> MultiSpec {
    let get = |k: &str| data.and_then(|d| d.get(k));
    let saved = get("children")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let active = get("activeIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut children: Vec<String> = Vec::with_capacity(saved.len());
    let mut new_active = 0;
    for (i, child) in saved.iter().enumerate() {
        let get = |k: &str| child.get(k).and_then(Value::as_str);
        // A site that isn't supported here, such as Moltorino's TikTok.
        let Some(platform) = get("platform").and_then(Platform::from_name) else {
            continue;
        };
        let key = saved_key(platform, get("channel").unwrap_or_default());
        if short_name(&key).is_empty() {
            continue;
        }
        if i == active {
            new_active = children.len();
        }
        children.push(key);
    }
    MultiSpec {
        children,
        indicator: IndicatorMode::from_name(
            get("indicatorMode")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ),
        active: new_active,
    }
}

fn parse_container(obj: &Map<String, Value>, ids: &mut Ids) -> Container {
    let items = obj
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    if o.get("type").and_then(Value::as_str) == Some("split") {
                        Node::Split(parse_split(o, ids))
                    } else {
                        Node::Container(parse_container(o, ids))
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Container {
        vertical: obj.get("type").and_then(Value::as_str) == Some("vertical"),
        flex_h: flex(obj, "flexh"),
        flex_v: flex(obj, "flexv"),
        items,
    }
}

fn encode_tab(tab: &Tab) -> Value {
    let mut obj = Map::new();
    if let Some(title) = &tab.custom_title {
        obj.insert("title".into(), json!(title));
    }
    if tab.selected {
        obj.insert("selected".into(), json!(true));
    }
    obj.insert("highlightsEnabled".into(), json!(tab.highlights_enabled));
    obj.insert("alwaysShow".into(), json!(tab.always_show));
    if let Some(group) = &tab.group {
        obj.insert("group".into(), json!(group));
        if tab.pinned {
            obj.insert("pinned".into(), json!(true));
        }
    }
    // buildDescriptor of an empty tab is a container with no items.
    let root = match &tab.splits.root {
        Some(node) => encode_node(node),
        None => json!({"type": "horizontal", "flexh": 1.0, "flexv": 1.0, "items": []}),
    };
    obj.insert("splits2".into(), root);
    Value::Object(obj)
}

fn encode_node(node: &Node) -> Value {
    match node {
        Node::Split(s) => encode_split(s),
        Node::Container(c) => json!({
            "type": if c.vertical { "vertical" } else { "horizontal" },
            "flexh": c.flex_h,
            "flexv": c.flex_v,
            "items": c.items.iter().map(encode_node).collect::<Vec<_>>(),
        }),
    }
}

fn encode_split(s: &Split) -> Value {
    let mut data = Map::new();
    data.insert("type".into(), json!(s.kind));
    if !s.channel.is_empty() {
        let name = s.chat_channel().map_or(s.channel.as_str(), short_name);
        data.insert("name".into(), json!(name));
    }
    if let Some(name) = &s.chat_name {
        data.insert("chatName".into(), json!(name));
    }
    if let Some(multi) = s.multi.as_ref().filter(|_| s.kind == "multi") {
        let children: Vec<Value> = multi
            .children
            .iter()
            .map(|c| {
                let (platform, channel) = split_key(c);
                json!({"platform": platform.name(), "channel": channel})
            })
            .collect();
        data.insert("children".into(), json!(children));
        data.insert("indicatorMode".into(), json!(multi.indicator.name()));
        data.insert("activeIndex".into(), json!(multi.active));
    }
    let mut obj = Map::new();
    obj.insert("type".into(), json!("split"));
    obj.insert("moderationMode".into(), json!(s.moderation_mode));
    obj.insert("data".into(), Value::Object(data));
    obj.insert("filters".into(), json!(s.filters));
    if let Some(check) = s.check_spelling {
        obj.insert("checkSpelling".into(), json!(check));
    }
    obj.insert("flexh".into(), json!(s.flex_h));
    obj.insert("flexv".into(), json!(s.flex_v));
    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(ids: &mut Ids, names: &[&str]) -> SplitTree {
        let mut t = SplitTree::default();
        for n in names {
            t.insert(Split::chat(ids.next_id(), n), None, Direction::Right);
        }
        t
    }

    fn channels(node: &Node) -> String {
        match node {
            Node::Split(s) => s.channel.clone(),
            Node::Container(c) => format!(
                "{}({})",
                if c.vertical { "v" } else { "h" },
                c.items.iter().map(channels).collect::<Vec<_>>().join(" ")
            ),
        }
    }

    #[test]
    fn pinned_tabs_of_a_group_are_saved_and_loaded() {
        let mut ids = Ids::default();
        let mut tab = Tab::new(tree(&mut ids, &["a"]));
        tab.group = Some("g".into());
        tab.pinned = true;
        let mut plain = Tab::new(tree(&mut ids, &["b"]));
        plain.pinned = true; // not in a group: not saved
        let layout = WindowLayout {
            windows: vec![Window::main(vec![tab, plain])],
        };
        let back = WindowLayout::parse(&layout.to_json(), &mut ids).unwrap();
        let tabs = &back.windows[0].tabs;
        assert!(tabs[0].pinned);
        assert!(!tabs[1].pinned);
    }

    #[test]
    fn appending_splits_goes_side_by_side() {
        let mut ids = Ids::default();
        let t = tree(&mut ids, &["a", "b", "c"]);
        assert_eq!(channels(t.root.as_ref().unwrap()), "h(a b c)");
        assert_eq!(t.title(), "a, b, c");
    }

    #[test]
    fn inserting_below_nests_a_vertical_container() {
        let mut ids = Ids::default();
        let mut t = tree(&mut ids, &["a", "b"]);
        let b = t.splits()[1].id;
        t.insert(Split::chat(ids.next_id(), "c"), Some(b), Direction::Below);
        assert_eq!(channels(t.root.as_ref().unwrap()), "h(a v(b c))");
        // Appending to the tab adds to the horizontal root.
        t.insert(Split::chat(ids.next_id(), "d"), None, Direction::Right);
        assert_eq!(channels(t.root.as_ref().unwrap()), "h(a v(b c) d)");
        // Above a split inside the vertical container inserts next to it.
        let c = t.splits()[2].id;
        t.insert(Split::chat(ids.next_id(), "e"), Some(c), Direction::Above);
        assert_eq!(channels(t.root.as_ref().unwrap()), "h(a v(b e c) d)");
    }

    #[test]
    fn removing_collapses_single_child_containers() {
        let mut ids = Ids::default();
        let mut t = tree(&mut ids, &["a", "b"]);
        let b = t.splits()[1].id;
        t.insert(Split::chat(ids.next_id(), "c"), Some(b), Direction::Below);
        let c = t.splits()[2].id;
        assert_eq!(t.remove(c).unwrap().channel, "c");
        assert_eq!(channels(t.root.as_ref().unwrap()), "h(a b)");
        let a = t.splits()[0].id;
        t.remove(a);
        assert_eq!(channels(t.root.as_ref().unwrap()), "b");
        t.remove(b);
        assert_eq!(t.root, None);
        assert_eq!(t.title(), "empty");
    }

    #[test]
    fn layout_divides_by_flex_with_a_minimum() {
        let mut ids = Ids::default();
        let mut t = tree(&mut ids, &["a", "b"]);
        let p = t.layout(Rect::new(0.0, 0.0, 400.0, 300.0), 1.0);
        assert_eq!(p.splits[0].1, Rect::new(1.0, 1.0, 199.0, 299.0));
        assert_eq!(p.splits[1].1, Rect::new(201.0, 1.0, 199.0, 299.0));
        assert_eq!(p.handles.len(), 1);
        assert_eq!(p.handles[0].rect, Rect::new(196.0, 0.0, 8.0, 300.0));

        // Drag the divider to 100: flex 0.5 / 1.5.
        let handle = p.handles[0].clone();
        t.drag_handle(&handle, 100.0);
        let p = t.layout(Rect::new(0.0, 0.0, 400.0, 300.0), 1.0);
        assert_eq!(p.splits[0].1.w, 99.0);
        assert_eq!(p.splits[1].1.x, 101.0);

        // A split dragged to nothing still asks for 48 px, scaled down with
        // the rest to fit: 48 * 400 / 448.
        t.drag_handle(&p.handles[0].clone(), 0.0);
        let p = t.layout(Rect::new(0.0, 0.0, 400.0, 300.0), 1.0);
        assert_eq!(p.splits[0].1.w, 42.0, "{:?}", p.splits);
    }

    #[test]
    fn special_splits_name_their_tab() {
        let text = r#"{"windows":[{"type":"main","tabs":[{"splits2":{"type":"split","data":{"type":"mentions"}}}]}]}"#;
        let mut ids = Ids::default();
        let layout = WindowLayout::parse(text, &mut ids).unwrap();
        assert_eq!(layout.windows[0].tabs[0].title(), "Mentions");
    }

    #[test]
    fn reads_and_writes_chatterino_layouts() {
        let text = r#"{"windows":[{"type":"main","x":10,"y":20,"width":800,"height":600,
            "emotePopup":{"x":0,"y":0,"width":300,"height":500},
            "tabs":[{"highlightsEnabled":true,"selected":true,"splits2":{"type":"horizontal",
              "flexh":1,"flexv":1,"items":[
                {"type":"split","moderationMode":false,"data":{"type":"twitch","name":"forsen"},"filters":[],"flexh":1.5,"flexv":1},
                {"type":"vertical","flexh":0.5,"flexv":1,"items":[
                  {"type":"split","data":{"type":"mentions"},"filters":[],"flexh":1,"flexv":1},
                  {"type":"split","data":{"type":"twitch","channel":"pajlada"},"flexh":1,"flexv":1}]}]}},
              {"title":"Mine","splits2":{"type":"split","data":{"type":"twitch","name":"xqc"}}}]},
            {"type":"main","tabs":[]}]}"#;
        let mut ids = Ids::default();
        let layout = WindowLayout::parse(text, &mut ids).unwrap();
        assert_eq!(layout.windows.len(), 2);
        assert!(layout.windows[0].main);
        assert!(
            !layout.windows[1].main,
            "only the first main window is main"
        );
        let w = &layout.windows[0];
        assert_eq!(w.geometry, Some([10, 20, 800, 600]));
        assert!(w.extra.contains_key("emotePopup"));
        assert_eq!(w.tabs[0].title(), "forsen, Mentions, pajlada");
        assert!(w.tabs[0].selected);
        assert_eq!(w.tabs[1].title(), "Mine");
        let splits = w.tabs[0].splits.splits();
        assert_eq!(splits[0].flex_h, 1.5);
        assert_eq!(splits[1].kind, "mentions");
        assert_eq!(splits[2].chat_channel(), Some("pajlada"));

        // Round trip.
        let again = WindowLayout::parse(&layout.to_json(), &mut Ids::default()).unwrap();
        let strip = |l: &WindowLayout| {
            let mut l = l.clone();
            for w in &mut l.windows {
                for t in &mut w.tabs {
                    let mut ids = Ids::default();
                    fn renumber(n: &mut Node, ids: &mut Ids) {
                        match n {
                            Node::Split(s) => s.id = ids.next_id(),
                            Node::Container(c) => c.items.iter_mut().for_each(|n| renumber(n, ids)),
                        }
                    }
                    if let Some(r) = &mut t.splits.root {
                        renumber(r, &mut ids);
                    }
                }
            }
            l
        };
        assert_eq!(strip(&again), strip(&layout));
    }

    #[test]
    fn multi_channel_splits_round_trip() {
        // A chatterino7 multi split with a Kick child.
        let text = r#"{"windows":[{"type":"main","tabs":[{"splits2":{"type":"split","moderationMode":false,"data":{"type":"multi","name":"a,b","children":[{"platform":"Twitch","channel":"B"},{"platform":"Kick","channel":"k"},{"platform":"Twitch","channel":"a"}],"indicatorMode":"ChannelName","activeIndex":1},"filters":[],"flexh":1,"flexv":1}}]}]}"#;
        let mut ids = Ids::default();
        let layout = WindowLayout::parse(text, &mut ids).unwrap();
        let splits = layout.windows[0].tabs[0].splits.splits();
        let multi = splits[0].multi.as_ref().unwrap();
        assert_eq!(multi.children, ["b", "kick:k", "a"]);
        assert_eq!(multi.indicator, IndicatorMode::ChannelName);
        assert_eq!(multi.active, 1);

        let again = WindowLayout::parse(&layout.to_json(), &mut ids).unwrap();
        let split = again.windows[0].tabs[0].splits.splits()[0].clone();
        assert_eq!(split.kind, "multi");
        assert_eq!(split.channel, "a,b");
        assert_eq!(split.multi.as_ref(), Some(multi));
        let json = layout.to_json();
        assert!(json.contains(r#""platform": "Twitch""#), "{json}");
        assert!(json.contains(r#""platform": "Kick""#), "{json}");
        assert!(!json.contains("kick:k\""), "{json}");
        assert_eq!(
            layout.windows[0].tabs[0].splits.platforms(),
            [Platform::Twitch, Platform::Kick]
        );
        assert_eq!(layout.windows[0].tabs[0].splits.title(), "a, b, k");

        let made = Split::multi(9, multi.clone());
        assert_eq!(made.channel, "a,b,kick:k");
        assert!(made.chat_channel().is_none());
    }

    #[test]
    fn other_sites_chats_round_trip() {
        let text = r#"{"windows":[{"type":"main","tabs":[{"splits2":{"type":"horizontal","items":[
            {"type":"split","data":{"type":"youtube","name":"@Early"}},
            {"type":"split","data":{"type":"youtube","name":"watch/aB-c_9"}},
            {"type":"split","data":{"type":"kick","name":"Xqc"}},
            {"type":"split","data":{"type":"twitch","name":"xqc"}}]}}]}]}"#;
        let layout = WindowLayout::parse(text, &mut Ids::default()).unwrap();
        let keys = |layout: &WindowLayout| -> Vec<String> {
            let splits = layout.windows[0].tabs[0].splits.splits();
            splits
                .iter()
                .map(|s| s.chat_channel().unwrap().to_owned())
                .collect()
        };
        let expected = ["youtube:@early", "youtube:watch/aB-c_9", "kick:xqc", "xqc"];
        assert_eq!(keys(&layout), expected);
        let json = layout.to_json();
        assert!(json.contains(r#""name": "@early""#), "{json}");
        let again = WindowLayout::parse(&json, &mut Ids::default()).unwrap();
        assert_eq!(keys(&again), expected);

        let tree = &layout.windows[0].tabs[0].splits;
        assert_eq!(tree.platforms(), Platform::ALL);
        let splits = tree.splits();
        assert!(splits[2].shows_chat("kick:XQC") && !splits[2].shows_chat("xqc"));
        assert!(splits[3].shows_chat("#xqc") && !splits[3].shows_chat("kick:xqc"));

        // As typed, for example on the command line.
        let typed = Split::chat(1, "YouTube:channel/UCabcDEF");
        assert_eq!(typed.kind, "youtube");
        assert_eq!(typed.channel, "youtube:channel/UCabcDEF");

        let mut split = Split::chat(1, "xqc");
        split.set_chat("kick:xqc");
        assert_eq!(
            (split.kind.as_str(), split.platform()),
            ("kick", Some(Platform::Kick))
        );
        assert_eq!(Split::chat(1, "").platform(), None);
    }

    #[test]
    fn empty_tabs_round_trip() {
        let layout = WindowLayout {
            windows: vec![Window::main(vec![Tab::new(SplitTree::default())])],
        };
        let json = layout.to_json();
        assert!(json.contains(r#""items": []"#), "{json}");
        let again = WindowLayout::parse(&json, &mut Ids::default()).unwrap();
        assert_eq!(again.windows[0].tabs[0].splits.root, None);
        // A split with no channel yet is kept.
        let text = r#"{"windows":[{"type":"main","tabs":[{"splits2":{"type":"split","data":{"type":""}}}]}]}"#;
        let layout = WindowLayout::parse(text, &mut Ids::default()).unwrap();
        let split = layout.windows[0].tabs[0].splits.splits()[0].clone();
        assert_eq!(split.chat_channel(), None);
    }

    #[test]
    fn rejects_bad_files() {
        assert!(WindowLayout::parse("[]", &mut Ids::default()).is_err());
        assert!(WindowLayout::parse("{}", &mut Ids::default()).is_err());
        assert!(WindowLayout::parse("nope", &mut Ids::default()).is_err());
    }

    fn target_at(targets: &[DropTarget], x: f32, y: f32) -> &DropTarget {
        targets
            .iter()
            .find(|t| t.rect.contains(x, y))
            .expect("a target")
    }

    #[test]
    fn spacing_adds_edge_strips_and_shrinks_children() {
        let mut ids = Ids::default();
        let mut t = tree(&mut ids, &["a", "b"]);
        let area = Rect::new(0.0, 0.0, 400.0, 300.0);
        let plain = t.layout(area, 1.0);
        assert!(plain.drops.is_empty());
        let spaced = t.layout_with_spacing(area, 1.0, true);
        // A row: strips above and below, 10% of the height capped at 24.
        assert_eq!(spaced.drops.len(), 2);
        assert_eq!(spaced.drops[0].rect, Rect::new(0.0, 0.0, 400.0, 24.0));
        assert_eq!(spaced.drops[0].direction, Direction::Above);
        assert_eq!(spaced.drops[1].direction, Direction::Below);
        assert_eq!(spaced.splits[0].1.y, 25.0);
    }

    #[test]
    fn dropping_moves_a_split_where_the_pointer_is() {
        let mut ids = Ids::default();
        let mut t = tree(&mut ids, &["a", "b", "c"]);
        let c = t.splits()[2].id;
        let area = Rect::new(0.0, 0.0, 600.0, 300.0);
        // Drag "c" away, then drop it on the bottom half of "a".
        let original = t.clone();
        let dragged = t.remove(c).unwrap();
        let placement = t.layout_with_spacing(area, 1.0, true);
        let targets = t.drop_targets(&placement, area);
        let target = target_at(&targets, 150.0, 250.0).clone();
        assert_eq!(target.direction, Direction::Below);
        t.insert_at(dragged, target.node.as_deref(), target.direction);
        assert_eq!(channels(t.root.as_ref().unwrap()), "h(v(a c) b)");
        // The left third of "a" puts it before.
        let mut t = original.clone();
        let dragged = t.remove(c).unwrap();
        let placement = t.layout_with_spacing(area, 1.0, true);
        let targets = t.drop_targets(&placement, area);
        let target = target_at(&targets, 40.0, 150.0).clone();
        assert_eq!(target.direction, Direction::Left);
        t.insert_at(dragged, target.node.as_deref(), target.direction);
        assert_eq!(channels(t.root.as_ref().unwrap()), "h(c a b)");
        // The strip along the top of the row wraps the whole row.
        let mut t = original;
        let dragged = t.remove(c).unwrap();
        let placement = t.layout_with_spacing(area, 1.0, true);
        let targets = t.drop_targets(&placement, area);
        let target = target_at(&targets, 300.0, 5.0).clone();
        assert_eq!(
            (target.node.as_deref(), target.direction),
            (Some(&[][..]), Direction::Above)
        );
        t.insert_at(dragged, target.node.as_deref(), target.direction);
        assert_eq!(channels(t.root.as_ref().unwrap()), "v(c h(a b))");
    }

    #[test]
    fn an_empty_tab_is_one_target() {
        let t = SplitTree::default();
        let area = Rect::new(0.0, 0.0, 100.0, 100.0);
        let targets = t.drop_targets(&Placement::default(), area);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].node, None);
    }

    /// Two tabs, `h(v(a b) c)` (selected) and `h(d e)`, in the main window,
    /// and a popup window with `f`. The IDs of a, b, c, d, e and f are 1
    /// to 6.
    fn dragging_layout() -> WindowLayout {
        let mut ids = Ids::default();
        let mut first = SplitTree::default();
        first.insert(Split::chat(ids.next_id(), "a"), None, Direction::Right);
        let b = Split::chat(ids.next_id(), "b");
        first.insert(b, Some(1), Direction::Below);
        first.insert(Split::chat(ids.next_id(), "c"), None, Direction::Right);
        let mut first = Tab::new(first);
        first.selected = true;
        let second = Tab::new(tree(&mut ids, &["d", "e"]));
        let mut third = Tab::new(tree(&mut ids, &["f"]));
        third.selected = true;
        let mut popup = Window::main(vec![third]);
        popup.main = false;
        WindowLayout {
            windows: vec![Window::main(vec![first, second]), popup],
        }
    }

    /// Every window's tabs, as [`channels`] writes them.
    fn tabs(layout: &WindowLayout) -> Vec<Vec<String>> {
        let tab = |t: &Tab| t.splits.root.as_ref().map_or("-".to_owned(), channels);
        let window = |w: &Window| w.tabs.iter().map(tab).collect();
        layout.windows.iter().map(window).collect()
    }

    fn select(layout: &mut WindowLayout, tab: usize) {
        for (i, t) in layout.windows[0].tabs.iter_mut().enumerate() {
            t.selected = i == tab;
        }
    }

    /// A place in the tab that window `i` shows.
    fn landing(
        layout: &WindowLayout,
        i: usize,
        node: Option<Vec<usize>>,
        direction: Direction,
    ) -> Landing {
        let window = &layout.windows[i];
        Landing {
            window: window.uid,
            tab: window.tabs.iter().find(|t| t.selected).unwrap().uid,
            node,
            direction,
        }
    }

    const AREA: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 600.0,
        h: 300.0,
    };

    #[test]
    fn a_dragged_split_only_looks_gone() {
        let mut layout = dragging_layout();
        let splits = &mut layout.windows[0].tabs[0].splits;
        // Sizes that layout would change (they don't add up).
        splits.split_mut(3).unwrap().flex_h = 0.5;
        let before = layout.clone();
        let splits = &mut layout.windows[0].tabs[0].splits;
        let (placement, targets) = splits.layout_dragging(3, AREA, 1.0);
        let shown: Vec<_> = placement.splits.iter().map(|(id, _)| *id).collect();
        assert_eq!(shown, [1, 2]);
        // The others fill the tab, and the targets are places among them.
        assert_eq!(target_at(&targets, 590.0, 290.0).node, Some(vec![]));
        assert_eq!(target_at(&targets, 500.0, 60.0).node, Some(vec![0]));
        // Escape has nothing to put back, and a save meanwhile has it.
        assert_eq!(layout, before);
        assert_eq!(layout.to_json(), before.to_json());

        // The tab's title and logos leave it out.
        let splits = &layout.windows[0].tabs[0].splits;
        assert_eq!(splits.without(Some(3)).title(), "a, b");
        assert_eq!(splits.without(None).title(), "a, b, c");
        assert_eq!(splits.without(Some(4)).title(), "a, b, c");

        // A tab it isn't in is laid out as ever.
        let other = &mut layout.windows[0].tabs[1].splits;
        let (placement, targets) = other.layout_dragging(3, AREA, 1.0);
        let expected = other.layout_with_spacing(AREA, 1.0, true);
        assert_eq!(placement, expected);
        assert_eq!(targets, other.drop_targets(&expected, AREA));
    }

    #[test]
    fn a_tab_can_change_while_its_split_is_dragged() {
        // Nothing is put back, so nothing is undone: a split added, one
        // closed, and the tabs closed or moved.
        let mut layout = dragging_layout();
        let added = Split::chat(7, "g");
        let splits = &mut layout.windows[0].tabs[0].splits;
        splits.layout_dragging(3, AREA, 1.0);
        splits.insert(added, None, Direction::Right);
        assert_eq!(tabs(&layout)[0], ["h(v(a b) c g)", "h(d e)"]);
        layout.windows[0].tabs[0].splits.remove(1);
        assert_eq!(tabs(&layout)[0], ["h(b c g)", "h(d e)"]);
        layout.windows[0].tabs.swap(0, 1);
        assert!(layout.has_split(3));
        assert!(layout.has_split(6));
        layout.windows[0].tabs.remove(1);
        assert!(!layout.has_split(3));
        assert_eq!(tabs(&layout), [vec!["h(d e)"], vec!["f"]]);
    }

    #[test]
    fn dropping_a_split_moves_it() {
        // Next to the others in its own tab: the places are those of the
        // tab without it.
        let mut layout = dragging_layout();
        let splits = &mut layout.windows[0].tabs[0].splits;
        let (_, targets) = splits.layout_dragging(3, AREA, 1.0);
        let t = target_at(&targets, 500.0, 60.0).clone();
        let to = landing(&layout, 0, t.node, t.direction);
        assert!(layout.move_split(3, &to));
        assert_eq!(tabs(&layout)[0], ["v(h(a c) b)", "h(d e)"]);

        // Into the tab selected meanwhile, next to one of its splits.
        let mut layout = dragging_layout();
        select(&mut layout, 1);
        let to = landing(&layout, 0, Some(vec![1]), Direction::Below);
        assert!(layout.move_split(3, &to));
        assert_eq!(tabs(&layout)[0], ["v(a b)", "h(d v(e c))"]);

        // Into another window. The tab it was alone in stays, empty.
        let mut layout = dragging_layout();
        let to = landing(&layout, 0, None, Direction::Right);
        assert!(layout.move_split(6, &to));
        assert_eq!(tabs(&layout), [vec!["h(v(a b) c f)", "h(d e)"], vec!["-"]]);
        // An empty tab takes it whole.
        let splits = &mut layout.windows[1].tabs[0].splits;
        let (_, targets) = splits.layout_dragging(6, AREA, 1.0);
        let t = target_at(&targets, 300.0, 150.0).clone();
        let to = landing(&layout, 1, t.node, t.direction);
        assert!(layout.move_split(6, &to));
        assert_eq!(tabs(&layout), [vec!["h(v(a b) c)", "h(d e)"], vec!["f"]]);

        // Alone in its tab and dropped there again.
        let to = landing(&layout, 1, None, Direction::Below);
        assert!(layout.move_split(6, &to));
        assert_eq!(tabs(&layout)[1], ["f"]);
    }

    #[test]
    fn a_drop_that_goes_nowhere_changes_nothing() {
        let mut layout = dragging_layout();
        let before = layout.clone();
        let to_main = landing(&layout, 0, None, Direction::Right);
        let to_popup = landing(&layout, 1, None, Direction::Right);
        // The split closed, or the window did.
        assert!(!layout.move_split(99, &to_main));
        let mut closed = to_popup.clone();
        closed.window = WindowUid::next();
        assert!(!layout.move_split(3, &closed));
        assert_eq!(layout, before);
        // The window shows another tab by now, whose places are others.
        select(&mut layout, 1);
        assert!(!layout.move_split(6, &to_main));
        select(&mut layout, 0);
        assert_eq!(layout, before);
        // The tab closed, and no other is left.
        let mut empty = layout.clone();
        empty.windows[1].tabs.clear();
        assert!(!empty.move_split(3, &to_popup));
        assert_eq!(empty.windows[0], before.windows[0]);
        // Splits docked over a browser stay there, and take no others:
        // they aren't saved.
        layout.windows[1].docked = Some(Docked {
            key: 1,
            title: String::new(),
        });
        let before = layout.clone();
        assert!(!layout.move_split(3, &to_popup));
        assert!(!layout.move_split(6, &to_main));
        assert_eq!(layout, before);
    }

    #[test]
    fn a_dropped_split_gets_an_equal_share() {
        let mut layout = dragging_layout();
        let splits = &mut layout.windows[0].tabs[0].splits;
        // A narrow split, and a tab that was never laid out.
        splits.split_mut(3).unwrap().flex_h = 0.2;
        select(&mut layout, 1);
        let other = &mut layout.windows[0].tabs[1].splits;
        other.split_mut(4).unwrap().flex_h = 0.2;
        other.split_mut(5).unwrap().flex_h = 0.2;
        let to = landing(&layout, 0, None, Direction::Right);
        assert!(layout.move_split(3, &to));
        let other = &mut layout.windows[0].tabs[1].splits;
        let widths = other.layout(AREA, 1.0).splits;
        let widths: Vec<_> = widths.iter().map(|(_, r)| r.w).collect();
        assert_eq!(widths, [199.0; 3]);
    }

    #[test]
    fn reads_what_moltorino_saves_its_own_way() {
        let text = r##"{"windows":[{"type":"main","tabGroups":[
            {"id":"a","name":" Friends ","colorMode":"custom","color":"#ff4cc478"},
            {"id":"b","name":"Friends","colorMode":"theme","color":"#ff4cc478","muted":true},
            {"id":"c","name":"","colorMode":"none"},
            {"id":"c","name":"the same id again"},
            {"id":"d","name":"Group 1"},
            {"id":"","name":"no id"}],
          "tabs":[
            {"title":"","groupId":"a","alwaysVisible":true,"splits2":
                {"type":"split","data":{"type":"twitch","name":"both"}}},
            {"title":"1","groupId":"b","splits2":{"type":"horizontal","items":[
                {"type":"split","data":{"type":"twitch","name":"Both"}},
                {"type":"split","data":{"type":"kick","name":"Quiet"}},
                {"type":"split","data":{"type":"mentions"}}]}},
            {"title":"2","groupId":"c","splits2":{}},
            {"title":"3","groupId":"d","splits2":{}},
            {"title":"4","groupId":"gone","splits2":{}},
            {"title":"5","splits2":{"type":"horizontal","items":[
                {"type":"split","data":{"type":"youtube","name":"handle:@Early"}},
                {"type":"split","data":{"type":"youtube","name":"channel:UCabcDEF"}},
                {"type":"split","data":{"type":"youtube","name":"video:aB-c_9"}},
                {"type":"split","data":{"type":"multi","activeIndex":2,"children":[
                    {"platform":"TikTok","channel":"t"},
                    {"platform":"Twitch","channel":"a"},
                    {"platform":"YouTube","channel":"handle:early"}]}}]}}]}]}"##;
        let layout = WindowLayout::parse(text, &mut Ids::default()).unwrap();
        let tabs = &layout.windows[0].tabs;
        let groups: Vec<_> = tabs.iter().map(|t| t.group.as_deref()).collect();
        let expected = [
            Some("Friends"),
            Some("Friends 2"),
            Some("Group 2"),
            Some("Group 1"),
            None,
            None,
        ];
        assert_eq!(groups, expected);
        assert!(tabs[0].always_show && !tabs[1].always_show);
        assert!(tabs[0].highlights_enabled && !tabs[1].highlights_enabled);
        assert_eq!(tabs[0].custom_title, None);
        let splits = tabs[5].splits.splits();
        let channels: Vec<_> = splits.iter().map(|s| s.channel.as_str()).collect();
        assert_eq!(
            channels[..3],
            [
                "youtube:@early",
                "youtube:channel/UCabcDEF",
                "youtube:watch/aB-c_9"
            ]
        );
        let multi = splits[3].multi.as_ref().unwrap();
        assert_eq!(multi.children, ["a", "youtube:@early"]);
        assert_eq!(multi.active, 1, "still the YouTube chat");

        // Saved the way this app does it.
        let saved = layout.to_json();
        assert!(!saved.contains("tabGroups") && saved.contains("Friends 2"));
        let again = WindowLayout::parse(&saved, &mut Ids::default()).unwrap();
        assert_eq!(again.windows[0].tabs[1].group.as_deref(), Some("Friends 2"));

        let window: Value = serde_json::from_str(text).unwrap();
        let groups = moltorino_groups(window["windows"][0].as_object().unwrap());
        assert_eq!(groups[0].color, Some([0x4c, 0xc4, 0x78, 0xff]));
        assert!(groups[1..].iter().all(|g| g.color.is_none()));
        let without: Vec<_> = groups.iter().map(|g| g.no_color).collect();
        assert_eq!(without, [false, false, true, false]);
        let muted = moltorino_muted_channels(window["windows"].as_array().unwrap());
        assert_eq!(muted, ["kick:quiet"], "the other one is open elsewhere too");
    }
}
