//! The text of the chat input and what editing does to it. No GPUI in
//! here, so it can be tested on its own.

use std::ops::Range;

/// One line of text with a cursor and a selection. Offsets are bytes
/// and always sit on character boundaries.
#[derive(Debug, Default)]
pub struct Editor {
    text: String,
    /// Where typing goes; the moving end of the selection.
    cursor: usize,
    /// The other end of the selection; equal to `cursor` without one.
    anchor: usize,
    /// Text an input method is still composing.
    marked: Option<Range<usize>>,
}

impl Editor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn unmark(&mut self) {
        self.marked = None;
    }

    /// The cursor as a count of characters, as the completion code in
    /// `chatterino-core` counts.
    pub fn cursor_chars(&self) -> usize {
        self.text[..self.cursor].chars().count()
    }

    /// Replaces everything; the cursor goes after `cursor_chars`
    /// characters.
    pub fn set(&mut self, text: &str, cursor_chars: usize) {
        self.take();
        self.replace(None, text);
        let cursor = self
            .text
            .char_indices()
            .nth(cursor_chars)
            .map_or(self.text.len(), |(i, _)| i);
        self.move_to(cursor, false);
    }

    /// The whole text, leaving the editor empty.
    pub fn take(&mut self) -> String {
        self.cursor = 0;
        self.anchor = 0;
        self.marked = None;
        std::mem::take(&mut self.text)
    }

    /// Puts `new` in place of `range`, or of what is being composed, or
    /// of the selection. The cursor ends up after it. Line breaks become
    /// spaces: a chat message is one line.
    pub fn replace(&mut self, range: Option<Range<usize>>, new: &str) -> Range<usize> {
        let range = range
            .or_else(|| self.marked.take())
            .unwrap_or_else(|| self.selection());
        let range = self.clamp(range);
        let new = new.replace(['\r', '\n'], " ");
        self.text.replace_range(range.clone(), &new);
        self.cursor = range.start + new.len();
        self.anchor = self.cursor;
        self.marked = None;
        range.start..self.cursor
    }

    /// `replace`, with the new text still being composed. `selected` is
    /// a range within the new text.
    pub fn replace_and_mark(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        selected: Option<Range<usize>>,
    ) {
        let inserted = self.replace(range, new);
        self.marked = (!inserted.is_empty()).then(|| inserted.clone());
        if let Some(selected) = selected {
            self.select(inserted.start + selected.start..inserted.start + selected.end);
        }
    }

    /// Moves the cursor, keeping the other end of the selection in
    /// place when `select` is set.
    pub fn move_to(&mut self, offset: usize, select: bool) {
        self.cursor = self.boundary(offset);
        if !select {
            self.anchor = self.cursor;
        }
    }

    /// Selects `range`; the cursor is at its end.
    pub fn select(&mut self, range: Range<usize>) {
        let range = self.clamp(range);
        self.anchor = range.start;
        self.cursor = range.end;
    }

    pub fn left(&mut self, select: bool) {
        // Leaving a selection puts the cursor at its start.
        let to = match self.selection() {
            selection if !select && !selection.is_empty() => selection.start,
            _ => self.previous(self.cursor),
        };
        self.move_to(to, select);
    }

    pub fn right(&mut self, select: bool) {
        let to = match self.selection() {
            selection if !select && !selection.is_empty() => selection.end,
            _ => self.next(self.cursor),
        };
        self.move_to(to, select);
    }

    /// The start of the word before the cursor.
    pub fn word_left(&mut self, select: bool) {
        let before = &self.text[..self.cursor];
        let trimmed = before.trim_end();
        let to = trimmed.rfind(char::is_whitespace).map_or(0, |i| {
            i + trimmed[i..].chars().next().map_or(1, char::len_utf8)
        });
        self.move_to(to, select);
    }

    /// The end of the word after the cursor.
    pub fn word_right(&mut self, select: bool) {
        let after = &self.text[self.cursor..];
        let skipped = after.len() - after.trim_start().len();
        let word = after[skipped..]
            .find(char::is_whitespace)
            .unwrap_or(after.len() - skipped);
        self.move_to(self.cursor + skipped + word, select);
    }

    /// Selects the word at `offset`, which ends at a space or a
    /// punctuation mark, as in Qt's text boxes. With no word there it is
    /// the marks, else the spaces.
    pub fn select_word(&mut self, offset: usize) {
        let kind = |c: char| match c {
            c if c.is_whitespace() => 0,
            c if c.is_ascii_punctuation() && c != '_' => 1,
            _ => 2,
        };
        let offset = self.boundary(offset);
        let (before, after) = self.text.split_at(offset);
        let beside = [before.chars().next_back(), after.chars().next()];
        let Some(found) = beside.into_iter().flatten().map(kind).max() else {
            return;
        };
        let start = before.trim_end_matches(|c| kind(c) == found).len();
        let rest = after.trim_start_matches(|c| kind(c) == found).len();
        self.select(start..self.text.len() - rest);
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    /// Deletes the selection, or the character before the cursor.
    pub fn backspace(&mut self) {
        if self.selection().is_empty() {
            self.anchor = self.previous(self.cursor);
        }
        self.replace(None, "");
    }

    /// Deletes the selection, or the character after the cursor.
    pub fn delete(&mut self) {
        if self.selection().is_empty() {
            self.anchor = self.next(self.cursor);
        }
        self.replace(None, "");
    }

    /// Deletes the selection, or the word before the cursor (Ctrl+Backspace).
    pub fn delete_word_left(&mut self) {
        if self.selection().is_empty() {
            self.word_left(true);
        }
        self.replace(None, "");
    }

    /// Deletes the selection, or the word after the cursor (Ctrl+Delete).
    pub fn delete_word_right(&mut self) {
        if self.selection().is_empty() {
            self.word_right(true);
        }
        self.replace(None, "");
    }

    fn previous(&self, offset: usize) -> usize {
        self.text[..offset]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self, offset: usize) -> usize {
        self.text[offset..]
            .chars()
            .next()
            .map_or(self.text.len(), |c| offset + c.len_utf8())
    }

    /// `offset`, moved back onto a character boundary within the text.
    fn boundary(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    fn clamp(&self, range: Range<usize>) -> Range<usize> {
        let start = self.boundary(range.start);
        start..self.boundary(range.end).max(start)
    }

    /// A byte offset as input methods count: in UTF-16 code units.
    pub fn to_utf16(&self, offset: usize) -> usize {
        self.text[..self.boundary(offset)].encode_utf16().count()
    }

    pub fn offset_of_utf16(&self, offset: usize) -> usize {
        let mut units = 0;
        for (i, c) in self.text.char_indices() {
            if units >= offset {
                return i;
            }
            units += c.len_utf16();
        }
        self.text.len()
    }

    pub fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }

    pub fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.offset_of_utf16(range.start);
        start..self.offset_of_utf16(range.end).max(start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> Editor {
        let mut editor = Editor::default();
        editor.replace(None, text);
        editor
    }

    #[test]
    fn ctrl_backspace_deletes_a_word() {
        let mut e = editor("hello big world");
        e.delete_word_left();
        assert_eq!(e.text(), "hello big ");
        e.delete_word_left();
        assert_eq!(e.text(), "hello ");
        e.move_to(0, false);
        e.delete_word_right();
        assert_eq!(e.text(), " ");
    }

    #[test]
    fn typing_replaces_the_selection() {
        let mut e = editor("hello world");
        e.select(0..5);
        e.replace(None, "bye");
        assert_eq!(e.text(), "bye world");
        assert_eq!(e.selection(), 3..3);
    }

    #[test]
    fn line_breaks_become_spaces() {
        assert_eq!(editor("a\r\nb\nc").text(), "a  b c");
    }

    #[test]
    fn deleting_removes_whole_characters() {
        let mut e = editor("aé日😀");
        e.backspace();
        assert_eq!(e.text(), "aé日");
        e.move_to(1, false);
        e.delete();
        assert_eq!(e.text(), "a日");
        e.move_to(0, false);
        e.backspace();
        assert_eq!(e.text(), "a日");
    }

    #[test]
    fn arrows_leave_a_selection_at_its_edge() {
        let mut e = editor("abcdef");
        e.select(2..4);
        e.left(false);
        assert_eq!(e.selection(), 2..2);
        e.select(2..4);
        e.right(false);
        assert_eq!(e.selection(), 4..4);
        e.left(true);
        e.left(true);
        assert_eq!(e.selection(), 2..4);
        assert_eq!(e.cursor(), 2);
        assert_eq!(e.selected_text(), "cd");
    }

    #[test]
    fn word_moves_stop_at_word_edges() {
        let mut e = editor("one  two three");
        e.word_left(false);
        assert_eq!(e.cursor(), 9);
        e.word_left(false);
        assert_eq!(e.cursor(), 5);
        e.word_right(false);
        assert_eq!(e.cursor(), 8);
        e.word_right(false);
        assert_eq!(e.cursor(), 14);
        e.move_to(0, false);
        e.word_left(false);
        assert_eq!(e.cursor(), 0);
    }

    #[test]
    fn a_double_click_selects_the_word_there() {
        let word = |text: &str, offset: usize| {
            let mut e = editor(text);
            e.select_word(offset);
            e.selected_text().to_owned()
        };
        let mut e = editor("one two three");
        e.select_word(5);
        assert_eq!(e.selection(), 4..7);
        // At its edges too, and at those of the text.
        assert_eq!(word("one two three", 4), "two");
        assert_eq!(word("one two three", 7), "two");
        assert_eq!(word("one two three", 0), "one");
        assert_eq!(word("one two three", 13), "three");
        assert_eq!(word("hi @some_one, é😀", 8), "some_one");
        assert_eq!(word("hi @some_one, é😀", 16), "é😀");
        assert_eq!(word("one ... two", 5), "...");
        assert_eq!(word("one   two", 4), "   ");
        assert_eq!(word("", 0), "");
    }

    #[test]
    fn utf16_offsets_round_trip() {
        let e = editor("a😀é");
        assert_eq!(e.to_utf16(5), 3);
        assert_eq!(e.offset_of_utf16(3), 5);
        assert_eq!(e.offset_of_utf16(99), e.text().len());
        // Inside the emoji: back to its start.
        assert_eq!(e.to_utf16(3), 1);
        assert_eq!(e.range_from_utf16(&(1..3)), 1..5);
        // A backwards range is empty, not a panic waiting to happen.
        assert_eq!(e.range_from_utf16(&Range { start: 3, end: 1 }), 5..5);
    }

    #[test]
    fn composing_marks_what_was_inserted() {
        let mut e = editor("ab");
        e.move_to(1, false);
        e.replace_and_mark(None, "に", Some(3..3));
        assert_eq!(e.text(), "aにb");
        assert_eq!(e.marked(), Some(1..4));
        assert_eq!(e.selection(), 4..4);
        // The next composition step replaces the marked text.
        e.replace_and_mark(None, "日本", None);
        assert_eq!(e.text(), "a日本b");
        assert_eq!(e.marked(), Some(1..7));
        e.replace(None, "日本語");
        assert_eq!(e.text(), "a日本語b");
        assert_eq!(e.marked(), None);
    }

    #[test]
    fn set_places_the_cursor_by_characters() {
        let mut e = editor("old");
        e.set("日本語 abc", 2);
        assert_eq!(e.text(), "日本語 abc");
        assert_eq!(e.cursor(), 6);
        assert_eq!(e.cursor_chars(), 2);
        e.set("ab", 9);
        assert_eq!(e.cursor(), 2);
    }

    #[test]
    fn take_empties_the_editor() {
        let mut e = editor("hi");
        assert_eq!(e.take(), "hi");
        assert_eq!(e.text(), "");
        assert_eq!(e.selection(), 0..0);
    }
}
