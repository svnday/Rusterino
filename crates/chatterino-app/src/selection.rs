//! Selecting and copying text in a chat view.
//!
//! Ported from `src/messages/Selection.hpp`,
//! `MessageLayoutContainer::{addSelectionText, getWordBounds,
//! getFirstMessageCharacterIndex, getLastCharacterIndex}` and the
//! `addCopyTextToString` / `getSelectionIndexCount` of the layout elements
//! in `src/messages/layouts/MessageLayoutElement.cpp`.
//!
//! Every laid-out element takes up some selection indexes: text one per
//! character, images one, and one more for a trailing space. A position in
//! a view is a message and an index into that message's elements.

use std::ops::RangeInclusive;

use chatterino_core::selection::EndRows;

/// What a laid-out element is, for the copy modes (its `MessageElementFlag`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Part {
    /// The message text, emotes, links and mentions.
    #[default]
    Body,
    /// Timestamp, username or badges: left out of "Copy message" and
    /// skipped by a triple click.
    Meta,
    /// `#channel` in /mentions: left out of "Copy message".
    ChannelName,
    /// The "Replying to" line (`MessageElementFlag::RepliedMessage`): left
    /// out of both copy entries; skipped by a triple click.
    Replied,
}

/// The selection side of one laid-out element.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sel {
    /// What copying the element gives: its text, an emote's code, or
    /// nothing (badges, the reply curve and button).
    pub copy: String,
    /// Text counts its characters; images (`copy` is not shown) count one.
    pub image: bool,
    pub trailing_space: bool,
    pub part: Part,
    /// Elements of one word (a long word split over lines) share an id
    /// (`MessageLayoutElement::getWordId`).
    pub word: u32,
}

impl Sel {
    /// Indexes the element takes up, without its trailing space.
    pub fn len(&self) -> usize {
        if self.image {
            1
        } else {
            self.copy.chars().count()
        }
    }

    /// `getSelectionIndexCount`.
    pub fn count(&self) -> usize {
        self.len() + usize::from(self.trailing_space)
    }

    /// `addCopyTextToString(str, from, to)`.
    fn add_copy_text(&self, out: &mut String, from: usize, to: usize) {
        if self.image {
            // ImageLayoutElement: the emote's code, then the space.
            out.push_str(&self.copy);
            if !self.copy.is_empty() && self.trailing_space && to >= 2 {
                out.push(' ');
            }
            return;
        }
        // TextLayoutElement: `text.mid(from, to - from)`.
        out.extend(self.copy.chars().skip(from).take(to.saturating_sub(from)));
        if self.trailing_space && to > self.len() {
            out.push(' ');
        }
    }
}

/// `CopyMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyMode {
    /// Selections: everything.
    Everything,
    /// "Copy full message": everything but the "Replying to" line.
    EverythingButReplies,
    /// "Copy message": also without timestamp, username, badges and
    /// channel name.
    OnlyTextAndEmotes,
}

/// `MessageLayoutContainer::addSelectionText`: the copy text of the
/// indexes `from..to`.
pub fn add_selection_text(out: &mut String, sels: &[Sel], from: usize, to: usize, mode: CopyMode) {
    let mut index = 0;
    let mut first = true;
    for sel in sels {
        if mode != CopyMode::Everything && sel.part == Part::Replied {
            continue;
        }
        if mode == CopyMode::OnlyTextAndEmotes && matches!(sel.part, Part::Meta | Part::ChannelName)
        {
            continue;
        }
        let count = sel.count();
        if first {
            if index + count > from {
                sel.add_copy_text(out, from - index, to.saturating_sub(index));
                first = false;
                if index + count >= to {
                    break;
                }
            }
        } else {
            if index + count >= to {
                sel.add_copy_text(out, 0, to - index);
                break;
            }
            sel.add_copy_text(out, 0, usize::MAX);
        }
        index += count;
    }
}

/// `getLastCharacterIndex`: the index after the last element.
pub fn last_index(sels: &[Sel]) -> usize {
    sels.iter().map(Sel::count).sum()
}

/// `getFirstMessageCharacterIndex`: the index after the leading reply
/// line, timestamp, badges and username.
pub fn first_message_index(sels: &[Sel]) -> usize {
    sels.iter()
        .take_while(|s| matches!(s.part, Part::Meta | Part::Replied))
        .map(Sel::count)
        .sum()
}

/// `getWordBounds`: the indexes of the word element `hovered` belongs to,
/// without its trailing space.
pub fn word_bounds(sels: &[Sel], hovered: usize) -> (usize, usize) {
    let Some(word) = sels.get(hovered).map(|s| s.word) else {
        return (0, 0);
    };
    let mut index = 0;
    let mut start = 0;
    while index < sels.len() && sels[index].word != word {
        start += sels[index].count();
        index += 1;
    }
    let mut end = start;
    while index < sels.len() && sels[index].word == word {
        end += sels[index].count();
        index += 1;
    }
    if index > 0 && sels[index - 1].trailing_space {
        end -= 1;
    }
    (start, end)
}

/// `SelectionItem`: a message (by its seq) and an index into its elements.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectionItem {
    pub seq: u64,
    pub index: usize,
}

impl SelectionItem {
    pub fn new(seq: u64, index: usize) -> Self {
        Self { seq, index }
    }
}

/// `Selection`: where the mouse went down and where it is now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Selection {
    pub start: SelectionItem,
    pub end: SelectionItem,
}

impl Selection {
    pub fn new(start: SelectionItem, end: SelectionItem) -> Self {
        Self { start, end }
    }

    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// The rows of its ends. `row` finds the row of a message.
    pub fn rows(&self, row: impl Fn(u64) -> Option<usize>) -> EndRows {
        [self.start.seq, self.end.seq].map(row)
    }

    /// The selection in the rows of a view, if it selects any of them.
    /// `rows` are those of its ends; one that left the list was above the row
    /// `top`.
    pub fn span(&self, rows: EndRows, top: usize) -> Option<Span> {
        if self.is_empty() || rows == [None, None] {
            return None;
        }
        let place =
            |row: Option<usize>, item: SelectionItem| row.map_or((top, 0), |row| (row, item.index));
        let (start, end) = (place(rows[0], self.start), place(rows[1], self.end));
        Some(Span {
            from: start.min(end),
            to: start.max(end),
        })
    }

    /// `Selection::operator|`: from the first end to the last one, in the
    /// rows that `row` finds as in [`Self::rows`].
    pub fn union(&self, other: &Selection, row: impl Fn(u64) -> Option<usize>) -> Selection {
        let place = |item: &SelectionItem| (row(item.seq), item.index);
        let ends = [self.start, self.end, other.start, other.end];
        Selection::new(
            ends.into_iter().min_by_key(place).unwrap_or(self.start),
            ends.into_iter().max_by_key(place).unwrap_or(self.end),
        )
    }
}

/// Where a selection starts and ends: a row of the view and an index into
/// its elements. Rows and not seqs, because messages aren't always in the
/// order of their seqs: merged chats and history that filled a gap are
/// sorted by time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    from: (usize, usize),
    to: (usize, usize),
}

impl Span {
    /// The rows with something selected.
    pub fn rows(&self) -> RangeInclusive<usize> {
        self.from.0..=self.to.0
    }

    /// The indexes of the message in `row` that are selected, if any
    /// (`paintSelection`, `getSelectedText`): a message in the middle is
    /// selected up to one past its last index.
    pub fn range_in(&self, row: usize, last: usize) -> Option<(usize, usize)> {
        if !self.rows().contains(&row) {
            return None;
        }
        let from = if row == self.from.0 { self.from.1 } else { 0 };
        let to = if row == self.to.0 {
            self.to.1
        } else {
            last + 1
        };
        Some((from, to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str, part: Part, word: u32) -> Sel {
        Sel {
            copy: t.into(),
            image: false,
            trailing_space: true,
            part,
            word,
        }
    }

    fn emote(code: &str, word: u32) -> Sel {
        Sel {
            copy: code.into(),
            image: true,
            trailing_space: true,
            part: Part::Body,
            word,
        }
    }

    /// `12:00 badge forsen: hello Kappa world`
    fn message() -> Vec<Sel> {
        vec![
            text("12:00", Part::Meta, 0),
            Sel {
                copy: String::new(),
                image: true,
                trailing_space: true,
                part: Part::Meta,
                word: 1,
            },
            text("forsen:", Part::Meta, 2),
            text("hello", Part::Body, 3),
            emote("Kappa", 4),
            text("world", Part::Body, 5),
        ]
    }

    fn copy(sels: &[Sel], from: usize, to: usize, mode: CopyMode) -> String {
        let mut out = String::new();
        add_selection_text(&mut out, sels, from, to, mode);
        out
    }

    #[test]
    fn copy_modes() {
        let m = message();
        assert_eq!(
            copy(&m, 0, usize::MAX, CopyMode::OnlyTextAndEmotes),
            "hello Kappa world "
        );
        assert_eq!(
            copy(&m, 0, usize::MAX, CopyMode::EverythingButReplies),
            "12:00 forsen: hello Kappa world "
        );
    }

    #[test]
    fn copies_part_of_a_selection() {
        let m = message();
        // 12:00_ = 0..6, badge_ = 6..8, forsen:_ = 8..16, hello_ = 16..22,
        // Kappa_ = 22..24, world_ = 24..30.
        assert_eq!(last_index(&m), 30);
        assert_eq!(copy(&m, 17, 20, CopyMode::Everything), "ell");
        assert_eq!(copy(&m, 18, 23, CopyMode::Everything), "llo Kappa");
        assert_eq!(copy(&m, 18, 24, CopyMode::Everything), "llo Kappa ");
        assert_eq!(copy(&m, 24, 31, CopyMode::Everything), "world ");
    }

    #[test]
    fn word_bounds_drop_the_trailing_space() {
        let mut m = message();
        assert_eq!(word_bounds(&m, 3), (16, 21));
        assert_eq!(word_bounds(&m, 4), (22, 23));
        // A long word split over two lines is one word.
        m[3].trailing_space = false;
        m[4] = text("there", Part::Body, 3);
        assert_eq!(word_bounds(&m, 4), (16, 26));
    }

    #[test]
    fn whole_message_starts_after_the_username() {
        assert_eq!(first_message_index(&message()), 16);
    }

    #[test]
    fn selection_ranges() {
        // The messages 5, 9, 2 and 7, top to bottom.
        let row = |seq| [5, 9, 2, 7].iter().position(|s| *s == seq);
        let up = Selection::new(SelectionItem::new(2, 3), SelectionItem::new(9, 7));
        let down = Selection::new(up.end, up.start);
        let span = up.span(up.rows(row), 0).unwrap();
        assert_eq!(down.span(down.rows(row), 0), Some(span));
        assert_eq!(span.rows(), 1..=2);
        assert_eq!(span.range_in(0, 10), None);
        assert_eq!(span.range_in(1, 10), Some((7, 11)));
        assert_eq!(span.range_in(2, 10), Some((0, 3)));
        assert_eq!(span.range_in(3, 10), None);
        // The message it began at is gone: everything down to the other.
        let gone = Selection::new(SelectionItem::new(1, 4), SelectionItem::new(9, 7));
        let span = gone.span(gone.rows(row), 0).unwrap();
        assert_eq!(span.range_in(0, 10), Some((0, 11)));
        // Under the start of a thread.
        let span = gone.span(gone.rows(row), 1).unwrap();
        assert_eq!(span.range_in(0, 10), None);
        assert_eq!(span.range_in(1, 10), Some((0, 7)));
        assert_eq!(gone.span([None, None], 0), None);
        let nothing = Selection::new(up.start, up.start);
        assert_eq!(nothing.span(nothing.rows(row), 0), None);
    }

    #[test]
    fn a_union_goes_from_the_upper_word_to_the_lower_one() {
        let row = |seq| [5, 9, 2, 7].iter().position(|s| *s == seq);
        let word = |seq, from, to| {
            Selection::new(SelectionItem::new(seq, from), SelectionItem::new(seq, to))
        };
        let both = Selection::new(SelectionItem::new(9, 2), SelectionItem::new(2, 1));
        assert_eq!(word(9, 2, 4).union(&word(2, 0, 1), row), both);
        assert_eq!(word(2, 0, 1).union(&word(9, 2, 4), row), both);
        assert_eq!(word(9, 2, 4).union(&word(9, 6, 8), row), word(9, 2, 8));
    }
}
