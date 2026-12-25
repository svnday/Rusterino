//! Selecting chat text with the mouse and copying it
//! (`ChannelView`'s selection, `MessageLayoutContainer::getSelectedText`).
//!
//! The selection runs between two places in the chat, each before one
//! item (a word, an emote, a badge) of one message's row; whole items
//! are selected. Rows report where their items are when they are laid
//! out, which is how the pointer finds its place.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use chatterino_core::layout::SplitId;
use chatterino_core::message_view::MessageIndex;
use chatterino_core::selection::{EndRows, follow_ends};
use chatterino_core::{Channel, Message};
use gpui::{Bounds, ClipboardItem, Context, Pixels, Point};

use super::{ChatWindow, shown_channel_name};
use crate::message::{Assets, OnLayout, RowLayout, row_texts};

/// Before item `item` of message `seq`'s row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Place {
    seq: u64,
    item: usize,
}

pub(super) struct Selection {
    pub(super) split: SplitId,
    /// The channel the split showed when the selection was made; it
    /// ends when the split shows another.
    channel: String,
    /// Where the mouse went down and where it is now.
    anchor: Place,
    head: Place,
    /// The button is still held.
    dragging: bool,
    /// A double or triple click picked a word or a message: dragging
    /// leaves it as it is.
    multi: bool,
    /// The rows of its ends in the split's list.
    rows: EndRows,
    /// Its ends as places in the split's list, found once per frame.
    span: Option<Span>,
}

/// A selection's ends in the order of the list: the row and item it
/// starts before and the row and item it ends before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    from: (usize, usize),
    to: (usize, usize),
}

impl Span {
    /// The ends, given where their messages are in the list. Messages
    /// are ordered by their row, not their number: one replaced in
    /// place has a newer number than its neighbours. A selection one end
    /// of which has left the list starts at the row `top`.
    fn new(a: (Option<usize>, usize), b: (Option<usize>, usize), top: usize) -> Option<Self> {
        let (from, to) = match (a.0, b.0) {
            (Some(x), Some(y)) => ((x, a.1).min((y, b.1)), (x, a.1).max((y, b.1))),
            (None, Some(y)) => ((top, 0), (y, b.1)),
            (Some(x), None) => ((top, 0), (x, a.1)),
            (None, None) => return None,
        };
        (from < to).then_some(Self { from, to })
    }

    /// The selected items of the row at `index`.
    fn items(self, index: usize) -> Option<Range<usize>> {
        if index < self.from.0 || index > self.to.0 {
            return None;
        }
        let start = if index == self.from.0 { self.from.1 } else { 0 };
        let end = if index == self.to.0 {
            self.to.1
        } else {
            usize::MAX
        };
        (start < end).then_some(start..end)
    }
}

impl Selection {
    fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Finds its ends in the list as it is now. Returns `false` if it is
    /// over.
    fn follow(&mut self, channel: &Channel, index: &MessageIndex) -> bool {
        let (anchor, head) = (&mut self.anchor, &mut self.head);
        let mut ends = [anchor.seq, head.seq];
        let row = |seq| index.find(seq);
        let Some(rows) = follow_ends(&mut ends, self.rows, row, Some(channel), 0) else {
            return false;
        };
        [anchor.seq, head.seq] = ends;
        self.rows = rows;
        self.span = Span::new((rows[0], anchor.item), (rows[1], head.item), 0);
        // Nothing selected yet while the drag has not moved.
        self.span.is_some() || self.dragging
    }

    /// Whether the click that ends this selection is not a click on
    /// what it hits: a drag selected, so it does nothing else. With
    /// "double click to open links" a double click selects a word and
    /// still opens a link.
    fn blocks_click(&self) -> bool {
        !self.is_empty()
            && !(self.multi && chatterino_session::link_info::options().double_click_only)
    }
}

/// What a double click (a word: the item under `point`) or a triple
/// click (the message there) selects: the places before and after it.
fn click_places(
    layouts: &Layouts,
    split: SplitId,
    point: Point<Pixels>,
    clicks: usize,
) -> Option<(Place, Place)> {
    match clicks {
        0 | 1 => None,
        2 => layouts
            .borrow()
            .iter()
            .filter(|((id, _), _)| *id == split)
            .find_map(|((_, seq), row)| {
                let item = row.items.iter().position(|b| b.contains(&point))?;
                Some((
                    Place { seq: *seq, item },
                    Place {
                        seq: *seq,
                        item: item + 1,
                    },
                ))
            }),
        _ => {
            let seq = place_in_layouts(layouts, split, point)?.seq;
            let layouts = layouts.borrow();
            let row = layouts.get(&(split, seq))?;
            let len = row.items.len();
            // `selectWholeMessage`: not the timestamp and the name. A row
            // with nothing after them is selected whole.
            let first = if row.lead < len { row.lead } else { 0 };
            Some((Place { seq, item: first }, Place { seq, item: len }))
        }
    }
}

/// Where each visible row was drawn last, by split and message.
pub(super) type Layouts = Rc<RefCell<HashMap<(SplitId, u64), RowLayout>>>;

/// How many of a row's items lie before `point`: those on the lines
/// above it, and those on its line whose middle is left of it.
fn items_before(items: &[Bounds<Pixels>], point: Point<Pixels>) -> usize {
    // The point's line ends where the first item reaching below it
    // ends: the items of a line share their bottom edge.
    let Some(line) = items
        .iter()
        .map(Bounds::bottom)
        .find(|bottom| *bottom > point.y)
    else {
        return items.len();
    };
    let half = Pixels::from(0.5);
    items
        .iter()
        .filter(|item| {
            let bottom = item.bottom();
            bottom < line - half || (bottom <= line + half && item.center().x <= point.x)
        })
        .count()
}

/// The place in the chat at `point`, among `rows` (message and item
/// boxes, top to bottom).
fn place_at(rows: &[(u64, &[Bounds<Pixels>])], point: Point<Pixels>) -> Option<Place> {
    let bottom = |items: &[Bounds<Pixels>]| {
        items
            .iter()
            .map(Bounds::bottom)
            .fold(Pixels::ZERO, Pixels::max)
    };
    // The first row that reaches below the point; under them all, the
    // end of the last.
    let (seq, items) = rows
        .iter()
        .find(|(_, items)| bottom(items) > point.y)
        .or(rows.last())?;
    Some(Place {
        seq: *seq,
        item: items_before(items, point),
    })
}

/// The place at `point` among the rows `layouts` holds for `split`.
fn place_in_layouts(layouts: &Layouts, split: SplitId, point: Point<Pixels>) -> Option<Place> {
    let layouts = layouts.borrow();
    // The rows on screen now, top to bottom.
    let mut rows: Vec<(u64, &[Bounds<Pixels>])> = layouts
        .iter()
        .filter(|((id, _), row)| *id == split && !row.items.is_empty())
        .map(|((_, seq), row)| (*seq, row.items.as_slice()))
        .collect();
    rows.sort_by(|a, b| {
        let top = |items: &[Bounds<Pixels>]| items.first().map(|item| item.top());
        top(a.1)
            .partial_cmp(&top(b.1))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    place_at(&rows, point)
}

/// The row of the message numbered `seq` in a dialog's list.
fn row_of(shown: &[Arc<Message>], seq: u64) -> Option<usize> {
    shown.iter().position(|m| m.seq == seq)
}

/// The selection of a dialog's own list of messages (the reply thread):
/// the same places and spans as a split's, over the rows it shows.
#[derive(Default)]
pub(super) struct LocalSelection {
    ends: Option<(Place, Place)>,
    dragging: bool,
    /// Picked by a double or triple click: a drag leaves it as it is.
    multi: bool,
    /// How many rows at the top never leave the list.
    fixed: usize,
    /// Where the rows report their items.
    pub(super) layouts: Layouts,
}

impl LocalSelection {
    /// Where the rows report their layout.
    pub(super) fn on_layout(&self) -> OnLayout {
        let layouts = self.layouts.clone();
        Rc::new(move |seq, row| {
            layouts.borrow_mut().insert((0, seq), row);
        })
    }

    /// Before the list is drawn: the rows it shows report again, those
    /// that scrolled out of it don't.
    pub(super) fn forget_rows(&self) {
        self.layouts.borrow_mut().clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ends.is_none_or(|(a, b)| a == b)
    }

    /// Whether the click that ends this selection does nothing else.
    pub(super) fn blocks_click(&self) -> bool {
        !self.is_empty()
            && !(self.multi && chatterino_session::link_info::options().double_click_only)
    }

    /// The button went down over the rows, for the `clicks`th time in a
    /// row.
    pub(super) fn press(&mut self, point: Point<Pixels>, clicks: usize) {
        let picked = click_places(&self.layouts, 0, point, clicks);
        self.multi = picked.is_some();
        self.ends = picked.or_else(|| place_in_layouts(&self.layouts, 0, point).map(|p| (p, p)));
        self.dragging = true;
    }

    /// Returns whether the selection changed.
    pub(super) fn drag(&mut self, point: Point<Pixels>, held: bool) -> bool {
        if !held {
            self.release();
            return false;
        }
        let Some(place) = place_in_layouts(&self.layouts, 0, point) else {
            return false;
        };
        match &mut self.ends {
            Some((_, head)) if self.dragging && !self.multi && *head != place => {
                *head = place;
                true
            }
            _ => false,
        }
    }

    pub(super) fn release(&mut self) {
        self.dragging = false;
        if self.is_empty() {
            self.ends = None;
        }
    }

    /// The list goes from `shown` to `now`, messages of `channel`. The
    /// first `fixed` rows never leave it.
    pub(super) fn follow(
        &mut self,
        shown: &[Arc<Message>],
        now: &[Arc<Message>],
        channel: Option<&Channel>,
        fixed: usize,
    ) {
        self.fixed = fixed;
        let Some((a, b)) = &mut self.ends else {
            return;
        };
        let mut ends = [a.seq, b.seq];
        let before = ends.map(|seq| row_of(shown, seq));
        let row = |seq| row_of(now, seq);
        if follow_ends(&mut ends, before, row, channel, fixed).is_some() {
            [a.seq, b.seq] = ends;
        } else {
            self.ends = None;
        }
    }

    /// The selected items of each of `shown`'s rows, by message number.
    fn span(&self, shown: &[Arc<Message>]) -> Option<Span> {
        let (a, b) = self.ends?;
        let find = |place: Place| (row_of(shown, place.seq), place.item);
        Span::new(find(a), find(b), self.fixed)
    }

    /// The selected items of the row at `index` of `shown`.
    pub(super) fn items(&self, shown: &[Arc<Message>], index: usize) -> Option<Range<usize>> {
        self.span(shown)?.items(index)
    }

    /// The selected text, one message per line.
    pub(super) fn text(
        &self,
        shown: &[Arc<Message>],
        style: &crate::message::Style,
        assets: &mut Assets<'_>,
    ) -> Option<String> {
        let span = self.span(shown)?;
        let mut lines = Vec::new();
        for (index, message) in shown.iter().enumerate() {
            let Some(range) = span.items(index) else {
                continue;
            };
            let texts = row_texts(message, style, assets);
            let end = range.end.min(texts.len());
            let start = range.start.min(end);
            let line: Vec<String> = texts[start..end].iter().flatten().cloned().collect();
            if !line.is_empty() {
                lines.push(line.join(" "));
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

impl ChatWindow {
    /// Where `split`'s rows report their layout.
    pub(super) fn on_layout(&self, split: SplitId) -> OnLayout {
        let layouts = self.layouts.clone();
        Rc::new(move |seq, row| {
            layouts.borrow_mut().insert((split, seq), row);
        })
    }

    /// The selected items of the row at `index` of `split`'s list.
    pub(super) fn selected_items(&self, split: SplitId, index: usize) -> Option<Range<usize>> {
        self.selection
            .as_ref()
            .filter(|selection| selection.split == split)?
            .span?
            .items(index)
    }

    /// Finds the selection's ends in the list as it is now, once per
    /// frame; the selection ends with its split, its channel or its
    /// messages.
    pub(super) fn resolve_selection(&mut self) {
        let Some(mut selection) = self.selection.take() else {
            return;
        };
        let split = selection.split;
        let channel = self.shown_channel(split);
        let channel = channel.filter(|c| c.name == selection.channel);
        self.selection = channel
            .zip(self.splits.get(&split))
            .is_some_and(|(channel, view)| selection.follow(channel, &view.index))
            .then_some(selection);
    }

    /// The row of a place in `split`'s list as it was drawn last.
    fn row_in(&self, split: SplitId, place: Place) -> Option<usize> {
        self.splits.get(&split)?.index.find(place.seq)
    }

    fn place_in(&self, split: SplitId, point: Point<Pixels>) -> Option<Place> {
        place_in_layouts(&self.layouts, split, point)
    }

    /// The mouse went down in `split`'s chat.
    pub(super) fn selection_start(
        &mut self,
        split: SplitId,
        point: Point<Pixels>,
        clicks: usize,
        cx: &mut Context<Self>,
    ) {
        let channel = self.shown_channel(split).map(|c| c.name.clone());
        let picked = click_places(&self.layouts, split, point, clicks);
        let ends = picked.or_else(|| self.place_in(split, point).map(|p| (p, p)));
        self.selection = ends
            .zip(channel)
            .map(|((anchor, head), channel)| Selection {
                split,
                channel,
                anchor,
                head,
                dragging: true,
                multi: picked.is_some(),
                rows: [anchor, head].map(|place| self.row_in(split, place)),
                span: None,
            });
        // `Split`: what is selected in the message box isn't any more, so
        // Ctrl+C copies from the chat and typing keeps the draft.
        if let Some(entry) = self.inputs.get(&split) {
            entry
                .input
                .update(cx, |input, cx| input.clear_selection(cx));
        }
        cx.notify();
    }

    /// The mouse moved over `split`'s chat; `held` when the left button
    /// is down. A drag whose button came up unseen ends here.
    pub(super) fn selection_drag(
        &mut self,
        split: SplitId,
        point: Point<Pixels>,
        held: bool,
        cx: &mut Context<Self>,
    ) {
        if !held {
            if self.selection.as_ref().is_some_and(|s| s.dragging) {
                self.selection_end(cx);
            }
            return;
        }
        let place = self.place_in(split, point);
        let place = place.and_then(|place| Some((place, self.row_in(split, place)?)));
        if let Some(selection) = &mut self.selection
            && selection.split == split
            && selection.dragging
            && !selection.multi
            && let Some((place, row)) = place
            && selection.head != place
        {
            selection.head = place;
            selection.rows[1] = Some(row);
            cx.notify();
        }
    }

    /// The button came up: a click that selected nothing clears.
    pub(super) fn selection_end(&mut self, cx: &mut Context<Self>) {
        if let Some(selection) = &mut self.selection {
            selection.dragging = false;
            if selection.is_empty() {
                self.selection = None;
            }
            cx.notify();
        }
    }

    /// Before `split`'s rows are drawn: they are laid out anew, and those
    /// that scrolled away don't report again.
    ///
    /// Not whenever the window is drawn: a chat that didn't change is then
    /// drawn from GPUI's cache, and its rows report nothing.
    pub(super) fn forget_rows(&self, split: SplitId) {
        self.layouts.borrow_mut().retain(|(id, _), _| *id != split);
    }

    /// The rows of splits that are gone go too.
    pub(super) fn forget_layouts(&self) {
        let all: std::collections::HashSet<SplitId> = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .map(|split| split.id)
            .collect();
        self.layouts
            .borrow_mut()
            .retain(|(id, _), _| all.contains(id));
    }

    /// Whether chat text is selected: a click that ends a drag over a
    /// link or a name selects it and does nothing else.
    pub(super) fn has_selection(&self) -> bool {
        self.selection.as_ref().is_some_and(Selection::blocks_click)
    }

    /// The selected text: the items of a message joined by spaces, one
    /// message per line.
    pub(super) fn selected_text(&mut self, cx: &mut Context<Self>) -> Option<String> {
        self.resolve_selection();
        let selection = self.selection.as_ref().filter(|s| !s.is_empty())?;
        let split = selection.split;
        let span = selection.span?;
        let shown = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .find(|s| s.id == split)?;
        let channel_name = shown_channel_name(shown)?;
        let on_action = Self::on_action(split, cx);
        // The same items the split draws, moderation buttons included.
        let moderation = self.split_moderation(split);
        let live = self.split_live(split);
        let style = match &self.moderation_style {
            Some(style) if moderation => style,
            _ => &self.style,
        }
        .for_channel(live);
        let style = &*style;
        let view = self.splits.get(&split)?;
        let channel = self.merged.shown(shown, &self.session.state)?;
        let mut lines = Vec::new();
        for index in span.from.0..=span.to.0.min(view.index.len().saturating_sub(1)) {
            let Some(message) = view.index.message(channel, index) else {
                continue;
            };
            let Some(range) = span.items(index) else {
                continue;
            };
            let mut assets = Assets {
                on_action: &on_action,
                on_layout: None,
                selection: None,
                can_reply: false,
                images: &mut self.images,
                badges: &self.session.emotes.badges,
                channel: &channel_name,
                marks: view.marks,
                shown_items: None,
            };
            let texts = row_texts(&message, style, &mut assets);
            let end = range.end.min(texts.len());
            let start = range.start.min(end);
            let line: Vec<String> = texts[start..end].iter().flatten().cloned().collect();
            if !line.is_empty() {
                lines.push(line.join(" "));
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// Ctrl+C with nothing selected in the input: the chat's selection.
    pub(super) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text(cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size};

    use super::*;

    fn item(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn drawn(items: Vec<Bounds<Pixels>>, lead: usize) -> RowLayout {
        RowLayout { items, lead }
    }

    /// Two lines: three words, then an emote taller than the word after
    /// it (both end at the same bottom edge).
    fn row() -> Vec<Bounds<Pixels>> {
        vec![
            item(0.0, 0.0, 40.0, 20.0),
            item(45.0, 0.0, 40.0, 20.0),
            item(90.0, 0.0, 40.0, 20.0),
            item(0.0, 20.0, 30.0, 30.0),
            item(35.0, 30.0, 40.0, 20.0),
        ]
    }

    #[test]
    fn the_pointer_finds_its_item() {
        let row = row();
        let at = |x: f32, y: f32| items_before(&row, point(px(x), px(y)));
        assert_eq!(at(5.0, 10.0), 0);
        // Past a word's middle counts it.
        assert_eq!(at(30.0, 10.0), 1);
        assert_eq!(at(200.0, 10.0), 3);
        // Beside the tall emote, above the short word next to it.
        assert_eq!(at(60.0, 25.0), 5);
        assert_eq!(at(40.0, 25.0), 4);
        assert_eq!(at(5.0, 45.0), 3);
        // Under the row: all of it.
        assert_eq!(at(5.0, 80.0), 5);
    }

    #[test]
    fn rows_are_found_top_to_bottom() {
        let first = row();
        let second = vec![item(0.0, 50.0, 40.0, 20.0)];
        let rows = [(7, first.as_slice()), (9, second.as_slice())];
        let at = |x: f32, y: f32| place_at(&rows, point(px(x), px(y)));
        assert_eq!(at(30.0, 10.0), Some(Place { seq: 7, item: 1 }));
        assert_eq!(at(30.0, 60.0), Some(Place { seq: 9, item: 1 }));
        // Below everything: the end of the last row.
        assert_eq!(at(0.0, 500.0), Some(Place { seq: 9, item: 1 }));
        assert_eq!(place_at(&[], point(px(0.0), px(0.0))), None);
    }

    #[test]
    fn a_selection_covers_whole_rows_between_its_ends() {
        // Dragged upwards: from row 9 item 2 to row 7 item 1.
        let span = Span::new((Some(9), 2), (Some(7), 1), 0).unwrap();
        assert_eq!(span.items(6), None);
        assert_eq!(span.items(7), Some(1..usize::MAX));
        assert_eq!(span.items(8), Some(0..usize::MAX));
        assert_eq!(span.items(9), Some(0..2));
        assert_eq!(span.items(10), None);
    }

    #[test]
    fn a_selection_outlives_its_older_end_only() {
        // Nothing between two equal places.
        assert_eq!(Span::new((Some(3), 1), (Some(3), 1), 0), None);
        // The older end left the list: from the top.
        let span = Span::new((None, 4), (Some(2), 1), 0).unwrap();
        assert_eq!(span.items(0), Some(0..usize::MAX));
        assert_eq!(span.items(2), Some(0..1));
        assert_eq!(Span::new((None, 4), (None, 1), 0), None);
        // Under the start of a thread.
        let span = Span::new((None, 4), (Some(2), 1), 1).unwrap();
        assert_eq!(span.items(0), None);
        assert_eq!(span.items(1), Some(0..usize::MAX));
    }

    fn time_out(channel: &mut Channel) {
        use chatterino_core::moderation::{TimeoutStackStyle, timeout_message};
        let line = timeout_message("xqc", Some(600), chrono::Local::now());
        channel.add_or_replace_timeout(line, TimeoutStackStyle::StackHard);
    }

    /// Two lines, a timeout, and a line, in a chat that is full.
    fn chat() -> Channel {
        let mut channel = Channel::with_limit("c", 4);
        channel.push(Message::system("0"));
        channel.push(Message::system("1"));
        time_out(&mut channel);
        channel.push(Message::system("3"));
        channel
    }

    #[test]
    fn a_selection_follows_its_messages() {
        let mut channel = chat();
        let mut index = MessageIndex::default();
        let mut follow = |selection: &mut Selection, channel: &Channel, hide: Option<&str>| {
            let includes = |m: &Message| hide != Some(&*m.text);
            let filter = hide.map(|_| (&includes as &dyn Fn(&Message) -> bool, 1));
            index.sync(channel, filter, &mut |_| 1.0);
            selection.follow(channel, &index)
        };
        let place = |row: usize, item| Place {
            seq: channel.messages[row].seq,
            item,
        };
        let select = |anchor: Place, head: Place, rows: [usize; 2]| Selection {
            split: 1,
            channel: "c".into(),
            anchor,
            head,
            dragging: false,
            multi: false,
            rows: rows.map(Some),
            span: None,
        };
        // From the second line down to the timeout, and up.
        let mut both = [
            select(place(1, 1), place(2, 4), [1, 2]),
            select(place(2, 4), place(1, 1), [2, 1]),
        ];
        // One whose end is hidden is over, whichever it is.
        for hide in ["1", "3"] {
            let mut selection = select(place(1, 0), place(3, 1), [1, 3]);
            assert!(follow(&mut selection, &channel, None));
            assert!(!follow(&mut selection, &channel, Some(hide)), "{hide}");
        }
        // The timeout is replaced, and then the topmost line leaves.
        for (from, to) in [((1, 1), (2, 4)), ((0, 1), (1, 4)), ((0, 0), (0, 4))] {
            time_out(&mut channel);
            for selection in &mut both {
                assert!(follow(selection, &channel, None));
                assert_eq!(selection.span, Some(Span { from, to }));
            }
            channel.push(Message::system("more"));
        }
        assert!(!follow(&mut both[0], &channel, None));
    }

    #[test]
    fn a_dialog_selection_follows_its_messages() {
        let mut channel = chat();
        let list = |channel: &Channel, from: usize| -> Vec<Arc<Message>> {
            channel.messages.iter().skip(from).cloned().collect()
        };
        let mut shown = list(&channel, 0);
        let place = |row: usize, item| Place {
            seq: shown[row].seq,
            item,
        };
        let mut selection = LocalSelection {
            ends: Some((place(1, 1), place(2, 4))),
            ..Default::default()
        };
        // The timeout is replaced; then the line above it leaves the list.
        for (from, rows) in [
            (0, [None, Some(1..usize::MAX), Some(0..4), None]),
            (1, [Some(1..usize::MAX), Some(0..4), None, None]),
            (2, [Some(0..4), None, None, None]),
        ] {
            time_out(&mut channel);
            let now = list(&channel, from);
            selection.follow(&shown, &now, Some(&channel), 0);
            shown = now;
            let items = [0, 1, 2, 3].map(|row| selection.items(&shown, row));
            assert_eq!(items, rows);
        }
        selection.follow(&shown, &list(&channel, 3), Some(&channel), 0);
        assert!(selection.is_empty());
    }

    #[test]
    fn a_dialog_selection_follows_a_drag() {
        let mut selection = LocalSelection::default();
        selection.layouts.borrow_mut().insert(
            (0, 7),
            drawn(
                vec![item(0.0, 0.0, 40.0, 20.0), item(45.0, 0.0, 40.0, 20.0)],
                0,
            ),
        );
        assert!(selection.is_empty());
        selection.press(point(px(1.0), px(5.0)), 1);
        assert!(selection.is_empty());
        assert!(selection.drag(point(px(200.0), px(5.0)), true));
        assert!(!selection.is_empty());
        // The button came up unseen: the drag ends and keeps the text.
        selection.drag(point(px(200.0), px(5.0)), false);
        assert!(!selection.is_empty());
        // A plain click clears.
        selection.press(point(px(1.0), px(5.0)), 1);
        selection.release();
        assert!(selection.is_empty());
    }

    #[test]
    fn a_row_that_scrolled_out_is_not_under_the_pointer() {
        let mut selection = LocalSelection::default();
        let on_layout = selection.on_layout();
        let draw = |rows: &[(u64, f32)]| {
            for (seq, y) in rows {
                on_layout(*seq, drawn(vec![item(0.0, *y, 40.0, 20.0)], 0));
            }
        };
        draw(&[(1, 0.0), (2, 20.0), (3, 40.0)]);
        // Scrolled up by almost two rows: 3 is below the list's end now.
        selection.forget_rows();
        draw(&[(1, 38.0), (2, 58.0)]);
        for clicks in [1, 2, 3] {
            selection.press(point(px(5.0), px(45.0)), clicks);
            assert_eq!(selection.ends.unwrap().0.seq, 1, "{clicks}");
        }
    }

    #[test]
    fn double_click_picks_a_word_and_triple_click_the_message() {
        let layouts = Layouts::default();
        layouts.borrow_mut().insert(
            (0, 7),
            // The time and the name, then two words.
            drawn(
                vec![
                    item(0.0, 0.0, 40.0, 20.0),
                    item(45.0, 0.0, 40.0, 20.0),
                    item(90.0, 0.0, 40.0, 20.0),
                    item(135.0, 0.0, 40.0, 20.0),
                ],
                2,
            ),
        );
        // Only a header.
        layouts
            .borrow_mut()
            .insert((0, 9), drawn(vec![item(0.0, 25.0, 40.0, 20.0)], 1));
        let at = |x: f32, y: f32, clicks| click_places(&layouts, 0, point(px(x), px(y)), clicks);
        assert_eq!(at(50.0, 10.0, 1), None);
        let (from, to) = at(50.0, 10.0, 2).unwrap();
        assert_eq!(
            (from, to),
            (Place { seq: 7, item: 1 }, Place { seq: 7, item: 2 })
        );
        // Between two words: nothing under the pointer.
        assert_eq!(at(42.0, 10.0, 2), None);
        let (from, to) = at(50.0, 10.0, 3).unwrap();
        assert_eq!(
            (from, to),
            (Place { seq: 7, item: 2 }, Place { seq: 7, item: 4 })
        );
        let (from, to) = at(5.0, 30.0, 3).unwrap();
        assert_eq!(
            (from, to),
            (Place { seq: 9, item: 0 }, Place { seq: 9, item: 1 })
        );
    }

    #[test]
    fn a_double_click_selection_stays_while_dragging() {
        let mut selection = LocalSelection::default();
        selection.layouts.borrow_mut().insert(
            (0, 7),
            drawn(
                vec![item(0.0, 0.0, 40.0, 20.0), item(45.0, 0.0, 40.0, 20.0)],
                0,
            ),
        );
        selection.press(point(px(50.0), px(5.0)), 2);
        assert!(!selection.is_empty());
        // A jittering pointer doesn't shrink the word.
        assert!(!selection.drag(point(px(46.0), px(5.0)), true));
        assert!(!selection.is_empty());
    }
}
