//! Which messages a chat view shows, how tall each one is, and which ones
//! are on screen, without laying every message out.
//!
//! Chatterino lays out only the messages it paints: its scroll bar counts
//! messages, not pixels (`ChannelView::layoutVisibleMessages`). Views here
//! scroll by pixels, so they keep a [`MessageIndex`]: the shown messages in
//! order with a height each. Messages that were laid out keep their real
//! height; the rest get an estimate from [`estimate_height`]. Finding the
//! message at a height is a walk over block sums, so a frame costs about the
//! same with 100 or 100,000 messages of scrollback.
//!
//! When a message's real height differs from its estimate, everything below
//! it moves. [`settle`] keeps the view still while that happens: it anchors
//! the first message in view (or the bottom, while the view follows new
//! messages) and says how far to shift the scroll position.
//!
//! Nothing here knows about the UI toolkit: text is measured through
//! [`TextMeasure`], and laying out is a callback.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use crate::{Channel, Message, MessageKind, MessageLog, Word};

/// Messages per block of summed heights.
const BLOCK: u64 = 256;

/// Measures chat text for height estimates.
pub trait TextMeasure {
    /// The height of one line of chat text.
    fn line_height(&self) -> f32;
    /// The width of `text` in the chat font; may be approximate.
    fn text_width(&self, text: &str) -> f32;
    /// The size an emote or badge is assumed to have before its image is
    /// known.
    fn image_size(&self) -> (f32, f32) {
        (28.0, 28.0)
    }
}

/// The side margins and top/bottom margins of a laid-out message (in
/// logical pixels), as in `MessageLayoutContainer`.
pub const MARGIN_X: f32 = 8.0;
pub const MARGIN_Y: f32 = 4.0;

/// A guess at a message's laid-out height at `width`: its words wrapped
/// greedily, each line as tall as its tallest element. Only used until
/// the message is laid out for real.
pub fn estimate_height(msg: &Message, width: f32, measure: &dyn TextMeasure) -> f32 {
    let line = measure.line_height();
    let (img_w, img_h) = measure.image_size();
    let mut flow = Flow {
        max: (width - 2.0 * MARGIN_X).max(20.0),
        space: measure.text_width(" "),
        line,
        x: 0.0,
        height: line,
        done: 0.0,
    };
    if msg.reply.is_some() && msg.kind == MessageKind::Chat {
        // The "Replying to" line.
        flow.done += line;
    }
    flow.add(measure.text_width("00:00"), line);
    if msg.kind == MessageKind::Chat {
        for _ in 0..msg.badges.len() + msg.rare.external_badges.len() {
            flow.add(18.0, 18.0);
        }
        flow.add(
            measure.text_width(&msg.sender.display_name) + flow.space,
            line,
        );
    }
    for word in &msg.words {
        match word {
            Word::Text(_) | Word::Span { .. } | Word::Styled { .. } => {
                for w in word.plain_words(&msg.text) {
                    flow.add(measure.text_width(w), line);
                }
            }
            Word::LinkSpan { start, end } | Word::ChannelLink { start, end } => {
                let link = msg.text.get(*start as usize..*end as usize).unwrap_or("");
                flow.add(measure.text_width(link), line)
            }
            Word::Emote { .. } => flow.add(img_w, img_h - 4.0),
            // On a line of its own.
            Word::TwitchGif(_) => {
                flow.break_line();
                flow.add(100.0, 100.0);
            }
            Word::Cheer(c) => flow.add(
                img_w + measure.text_width(&c.amount.to_string()),
                img_h - 4.0,
            ),
            Word::Link(l) => flow.add(measure.text_width(&l.original), line),
            Word::Mention(m) => flow.add(measure.text_width(&m.text), line),
            Word::Button(b) => flow.add(measure.text_width(&b.text), line),
            Word::ChannelName(text) => flow.add(measure.text_width(text), line),
            Word::LineBreak => flow.break_line(),
            Word::Timestamp(_) => flow.add(measure.text_width("00:00"), line),
        }
    }
    flow.break_line();
    flow.done + 2.0 * MARGIN_Y
}

/// Greedy line wrapping for [`estimate_height`].
struct Flow {
    max: f32,
    space: f32,
    line: f32,
    x: f32,
    height: f32,
    /// Height of finished lines.
    done: f32,
}

impl Flow {
    fn add(&mut self, w: f32, h: f32) {
        if self.x > 0.0 && self.x + w > self.max {
            self.break_line();
        }
        self.x += w + self.space;
        self.height = self.height.max(h);
    }

    fn break_line(&mut self) {
        self.done += self.height;
        self.x = 0.0;
        self.height = self.line;
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    /// For a hot message: its position in the channel, counted from where
    /// it was when the index was last rebuilt (`MessageLog::popped` plus
    /// the deque index). For a cold one: its number in the channel's
    /// [`ColdLog`](crate::cold::ColdLog).
    pos: u64,
    /// The view's key for the message: its seq, or `pos` in an index
    /// keyed by position.
    seq: u64,
    height: f32,
}

/// The messages a view shows, in order, with their heights.
///
/// Messages the channel keeps on disk are here too, as a number and a
/// height each, so scrolling through them needs nothing read until they
/// come into view. Reading them all happens only to build the index or
/// when the filter changes.
#[derive(Debug, Default)]
pub struct MessageIndex {
    /// Cold messages first (`cold` of them), then hot ones.
    entries: VecDeque<Entry>,
    /// How many entries at the front are cold messages.
    cold: usize,
    /// Number of the front entry, counted since the last rebuild; blocks
    /// cover fixed ranges of these numbers.
    head: u64,
    /// Summed heights of the entries in each block of `BLOCK` numbers.
    blocks: VecDeque<f64>,
    total: f64,
    /// What the index was built from.
    log: Option<MessageLog>,
    /// Hot channel messages seen (front dropped + still there).
    seen_len: usize,
    filter: Option<u64>,
    hidden_before: u64,
    /// Set by [`Self::hide_before`]: what's shown has to be worked out
    /// again from every message.
    stale: bool,
    by_position: bool,
    /// Added to [`Self::ordinal`] so that rebuilding keeps every message's
    /// parity (alternate backgrounds don't flip).
    parity: u64,
    /// The newest entry's key and parity before [`Self::forget_heights`],
    /// for the next rebuild.
    parity_anchor: Option<(u64, u64)>,
}

/// Which messages to show: a test and a generation that changes whenever
/// the test's answers may (`ChannelView::shouldIncludeMessage`).
pub type Filter<'a> = (&'a dyn Fn(&Message) -> bool, u64);

impl MessageIndex {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Entry `i`'s number counted since the index was last built, which
    /// stays the same while older entries leave the front.
    pub fn ordinal(&self, i: usize) -> u64 {
        self.head + i as u64 + self.parity
    }

    /// The newest entry's key and the parity of its ordinal.
    fn newest_parity(&self) -> Option<(u64, u64)> {
        let i = self.entries.len().checked_sub(1)?;
        Some((self.entries[i].seq, self.ordinal(i) % 2))
    }

    /// The height of all shown messages together.
    pub fn total_height(&self) -> f32 {
        self.total as f32
    }

    /// Keys entries by their position in the channel instead of by message
    /// seq, for a channel whose messages aren't in seq order: a search
    /// popup's snapshot of several channels, which shares their messages
    /// and so can't renumber them. Keys then follow the order shown, which
    /// text selection goes by. Only for channels that never get messages
    /// put in at the front or the middle, which would shift the keys, and
    /// that keep every message in memory: such a snapshot is filled with
    /// the messages themselves (the ones its channels keep on disk are
    /// read for it), so nothing of it is cold.
    pub fn key_by_position(&mut self, on: bool) {
        if self.by_position != on {
            self.by_position = on;
            self.forget_heights();
        }
    }

    /// The key of `channel.messages[i]`, which is `msg`, whether shown or
    /// not.
    pub fn key(&self, channel: &Channel, i: usize, msg: &Message) -> u64 {
        if self.by_position {
            channel.message_log().popped + i as u64
        } else {
            msg.seq
        }
    }

    /// The key of the message with this id, whether shown or not, if the
    /// message is at hand ([`Channel::find_message`]).
    pub fn key_of_id(&self, channel: &Channel, id: &str) -> Option<u64> {
        if self.by_position {
            let i = channel.messages.iter().rposition(|m| m.has_id(id))?;
            Some(channel.message_log().popped + i as u64)
        } else {
            channel.find_message(id).map(|m| m.seq)
        }
    }

    /// The message with `key`, whether shown or not, in memory or on
    /// disk.
    pub fn message_by_key(&self, channel: &Channel, key: u64) -> Option<Arc<Message>> {
        if self.by_position {
            let i = key.checked_sub(channel.message_log().popped)?;
            channel.messages.get(i as usize).cloned()
        } else {
            channel.message_by_seq(key)
        }
    }

    /// The key of entry `i`: its message's seq, unless the index is keyed
    /// by position.
    pub fn seq(&self, i: usize) -> u64 {
        self.entries[i].seq
    }

    pub fn height(&self, i: usize) -> f32 {
        self.entries[i].height
    }

    /// The keys of all shown messages, in order.
    pub fn seqs(&self) -> impl Iterator<Item = u64> + '_ {
        self.entries.iter().map(|e| e.seq)
    }

    /// How many of the shown messages are kept on disk.
    pub fn cold_len(&self) -> usize {
        self.cold
    }

    /// The message shown as entry `i`. One kept on disk is read with the
    /// messages around it, which stay in memory while the view is there.
    pub fn message(&self, channel: &Channel, i: usize) -> Option<Arc<Message>> {
        let e = self.entries.get(i)?;
        if i < self.cold {
            let m = channel.cold().get(e.pos)?;
            if m.seq == e.seq {
                return Some(m);
            }
            // A placeholder for a message that couldn't be read back.
            let mut m = Message::clone(&m);
            m.seq = e.seq;
            return Some(Arc::new(m));
        }
        let popped = channel.message_log().popped;
        let m = channel.messages.get(e.pos.checked_sub(popped)? as usize)?;
        (self.by_position || m.seq == e.seq).then(|| m.clone())
    }

    /// The entry whose key is `seq`, if shown.
    pub fn find(&self, seq: u64) -> Option<usize> {
        self.entries.iter().rposition(|e| e.seq == seq)
    }

    /// Drops every known height, so the next sync estimates them again:
    /// for when messages laid out as nothing (hidden) may show again.
    pub fn forget_heights(&mut self) {
        self.parity_anchor = self.newest_parity().or(self.parity_anchor);
        self.entries.clear();
        self.blocks.clear();
        self.head = 0;
        self.total = 0.0;
        self.cold = 0;
        self.log = None;
    }

    /// Hides messages before `seq` (`ChannelView::clearMessages`); later
    /// ones still show.
    pub fn hide_before(&mut self, seq: u64) {
        self.hidden_before = seq;
        self.stale = true;
    }

    /// Catches up with the channel: drops messages that left its front,
    /// adds new ones at the back, and rebuilds after any other change.
    /// New messages get `estimate`'s height. Returns the summed height of
    /// what was dropped from the front.
    pub fn sync(
        &mut self,
        channel: &Channel,
        filter: Option<Filter<'_>>,
        estimate: &mut dyn FnMut(&Message) -> f32,
    ) -> f32 {
        let log = channel.message_log();
        let generation = filter.map(|(_, g)| g);
        let same_view = !self.stale && self.filter == generation;
        let incremental = same_view
            && self.log.is_some_and(|old| {
                let popped = log.popped.wrapping_sub(old.popped);
                let moved = log.cold_end.wrapping_sub(old.cold_end);
                old.channel == log.channel
                    && old.structure == log.structure
                    && old.popped <= log.popped
                    && old.pushed <= log.pushed
                    && old.cold_first <= log.cold_first
                    && old.cold_end <= log.cold_end
                    && self.seen_len + (log.pushed - old.pushed) as usize - popped as usize
                        == channel.messages.len()
                    // Every message that left the hot ones went cold, or
                    // none did and nothing is cold.
                    && (moved == popped || (moved == 0 && log.cold_first == log.cold_end))
            });
        if !incremental {
            self.rebuild(channel, filter, estimate, same_view);
            return 0.0;
        }
        let old = self.log.expect("checked above");
        let mut removed = 0.0;
        if log.cold_end > old.cold_end {
            // The oldest hot messages went cold: the entries stay, under
            // their cold numbers.
            for e in self.entries.iter_mut().skip(self.cold) {
                if e.pos >= log.popped {
                    break;
                }
                e.pos = e.pos - old.popped + old.cold_end;
                self.cold += 1;
            }
        }
        while self.cold > 0 && self.entries.front().is_some_and(|e| e.pos < log.cold_first) {
            removed += self.pop_front();
            self.cold -= 1;
        }
        if self.cold == 0 {
            while self.entries.front().is_some_and(|e| e.pos < log.popped) {
                removed += self.pop_front();
            }
        }
        let new = (log.pushed - old.pushed) as usize;
        let start = channel.messages.len().saturating_sub(new);
        let unseen_cold = (new - (channel.messages.len() - start)) as u64;
        if unseen_cold > 0 && log.cold_end > old.cold_end {
            // Messages that came and went cold since the last look.
            let from = log.cold_end.saturating_sub(unseen_cold);
            channel
                .cold()
                .for_each(from..log.cold_end, &mut |number, msg| {
                    if self.shows(msg, filter) {
                        let height = estimate(msg);
                        self.push(Entry {
                            pos: number,
                            seq: msg.seq,
                            height,
                        });
                    }
                });
            self.cold = self.entries.len();
        }
        for (i, msg) in channel.messages.iter().enumerate().skip(start) {
            if self.shows(msg, filter) {
                let h = estimate(msg);
                let pos = log.popped + i as u64;
                self.push(Entry {
                    pos,
                    seq: if self.by_position { pos } else { msg.seq },
                    height: h,
                });
            }
        }
        self.log = Some(log);
        self.seen_len = channel.messages.len();
        removed as f32
    }

    fn shows(&self, msg: &Message, filter: Option<Filter<'_>>) -> bool {
        msg.seq >= self.hidden_before && filter.is_none_or(|(include, _)| include(msg))
    }

    /// Builds the index again. With `same_view` (same filter, nothing
    /// hidden since), entries of messages that were already cold are
    /// kept as they are, so only the rest is looked at; otherwise every
    /// cold message is read from disk.
    fn rebuild(
        &mut self,
        channel: &Channel,
        filter: Option<Filter<'_>>,
        estimate: &mut dyn FnMut(&Message) -> f32,
        same_view: bool,
    ) {
        let log = channel.message_log();
        let old = self.log.filter(|old| {
            same_view
                && old.channel == log.channel
                && old.cold_first <= log.cold_first
                && old.cold_end <= log.cold_end
        });
        // Like C++ layouts, which keep their `AlternateBackground` flag
        // until the filter changes or the channel is refilled.
        let anchor = self
            .parity_anchor
            .take()
            .or_else(|| self.newest_parity())
            .filter(|_| same_view);
        let entries = std::mem::take(&mut self.entries);
        let kept_cold = if old.is_some() { self.cold } else { 0 };
        // Keep the heights of the other messages that are still shown.
        let known: HashMap<u64, f32> = entries
            .iter()
            .skip(kept_cold)
            .map(|e| (e.seq, e.height))
            .collect();
        self.blocks.clear();
        self.head = 0;
        self.total = 0.0;
        self.cold = 0;
        for e in entries.into_iter().take(kept_cold) {
            if e.pos >= log.cold_first {
                self.push(e);
            }
        }
        // Cold messages not looked at yet; none if all are hidden.
        let hidden = channel
            .cold()
            .max_seq()
            .is_none_or(|seq| seq < self.hidden_before);
        let from = match old {
            _ if hidden => log.cold_end,
            Some(old) => old.cold_end.max(log.cold_first),
            None => log.cold_first,
        };
        channel
            .cold()
            .for_each(from..log.cold_end, &mut |number, msg| {
                if self.shows(msg, filter) {
                    let height = known
                        .get(&msg.seq)
                        .copied()
                        .unwrap_or_else(|| estimate(msg));
                    self.push(Entry {
                        pos: number,
                        seq: msg.seq,
                        height,
                    });
                }
            });
        self.cold = self.entries.len();
        for (i, msg) in channel.messages.iter().enumerate() {
            if self.shows(msg, filter) {
                let pos = log.popped + i as u64;
                let seq = if self.by_position { pos } else { msg.seq };
                let height = known.get(&seq).copied().unwrap_or_else(|| estimate(msg));
                self.push(Entry { pos, seq, height });
            }
        }
        self.log = Some(log);
        self.seen_len = channel.messages.len();
        self.filter = filter.map(|(_, g)| g);
        self.stale = false;
        self.parity = 0;
        if let Some((seq, parity)) = anchor
            && let Some(j) = self.find(seq)
        {
            self.parity = (parity + 2 - self.ordinal(j) % 2) % 2;
        }
    }

    fn block_of(&self, i: usize) -> usize {
        ((self.head + i as u64) / BLOCK - self.head / BLOCK) as usize
    }

    fn push(&mut self, e: Entry) {
        let number = self.head + self.entries.len() as u64;
        if self.entries.is_empty() || number % BLOCK == 0 {
            self.blocks.push_back(0.0);
        }
        *self.blocks.back_mut().expect("pushed above") += f64::from(e.height);
        self.total += f64::from(e.height);
        self.entries.push_back(e);
    }

    fn pop_front(&mut self) -> f64 {
        let Some(e) = self.entries.pop_front() else {
            return 0.0;
        };
        let h = f64::from(e.height);
        self.total -= h;
        self.head += 1;
        if self.entries.is_empty() {
            self.blocks.clear();
            self.head = 0;
            self.total = 0.0;
        } else if self.head % BLOCK == 0 {
            self.blocks.pop_front();
        } else if let Some(b) = self.blocks.front_mut() {
            *b -= h;
        }
        h
    }

    /// Sets entry `i`'s height, returning how much it changed.
    pub fn set_height(&mut self, i: usize, height: f32) -> f32 {
        let b = self.block_of(i);
        let e = &mut self.entries[i];
        let delta = height - e.height;
        if delta != 0.0 {
            e.height = height;
            self.blocks[b] += f64::from(delta);
            self.total += f64::from(delta);
        }
        delta
    }

    /// The top of entry `i` (or the total height for `len()`).
    pub fn top(&self, i: usize) -> f32 {
        if i >= self.entries.len() {
            return self.total as f32;
        }
        let b = self.block_of(i);
        let block_start = if b == 0 {
            0
        } else {
            ((self.head / BLOCK + b as u64) * BLOCK - self.head) as usize
        };
        let before: f64 = self.blocks.iter().take(b).sum();
        let within: f64 = self
            .entries
            .range(block_start..i)
            .map(|e| f64::from(e.height))
            .sum();
        (before + within) as f32
    }

    /// The entry at height `y` and its top; `None` past either end.
    pub fn at(&self, y: f32) -> Option<(usize, f32)> {
        if y < 0.0 || f64::from(y) >= self.total {
            return None;
        }
        let y = f64::from(y);
        let mut top = 0.0;
        let mut start = 0usize;
        for (b, sum) in self.blocks.iter().enumerate() {
            let len = if b == 0 {
                (BLOCK - self.head % BLOCK) as usize
            } else {
                BLOCK as usize
            };
            if top + sum > y {
                break;
            }
            top += sum;
            start += len;
        }
        for (i, e) in self.entries.iter().enumerate().skip(start) {
            let h = f64::from(e.height);
            if top + h > y {
                return Some((i, top as f32));
            }
            top += h;
        }
        // Rounding: the last entry.
        let last = self.entries.len().checked_sub(1)?;
        Some((last, self.top(last)))
    }

    /// The entries overlapping `y0..y1`.
    pub fn range(&self, y0: f32, y1: f32) -> Range<usize> {
        if self.entries.is_empty() || y1 <= y0 {
            return 0..0;
        }
        let start = match self.at(y0.max(0.0)) {
            Some((i, _)) => i,
            None if y0 < 0.0 => 0,
            None => return self.entries.len()..self.entries.len(),
        };
        let mut end = start;
        let mut top = self.top(start);
        while end < self.entries.len() && top < y1 {
            top += self.entries[end].height;
            end += 1;
        }
        start..end
    }
}

/// What a view remembers between frames to keep still while heights change.
#[derive(Debug, Clone, Copy, Default)]
pub struct ViewMemory {
    /// The content height last frame.
    pub total: f32,
    /// The first message starting in view last frame, and its top.
    pub anchor: Option<(u64, f32)>,
}

/// What [`settle`] decided.
#[derive(Debug, Clone, PartialEq)]
pub struct Settled {
    /// Where the view starts now; the toolkit's scroll position is
    /// `start - shift`, so draw everything `shift` higher this frame.
    pub start: f32,
    /// How far to move the scroll position (positive is down) so the
    /// next frame starts at `start`. Zero while following new messages,
    /// which the toolkit does itself.
    pub shift: f32,
    /// The entries in view.
    pub visible: Range<usize>,
}

/// Lays out the messages in the view `start..start + height` (in last
/// frame's coordinates) of `channel`, keeping the first message in view where it was,
/// or the bottom in place while the view follows new messages
/// (`follow`). `removed` is the height [`MessageIndex::sync`] dropped
/// from the front. `layout(key, message)` lays a message out if it needs
/// it and returns its real height (`None` to keep the one known).
pub fn settle(
    index: &mut MessageIndex,
    channel: &Channel,
    memory: &mut ViewMemory,
    view: (f32, f32),
    follow: bool,
    removed: f32,
    layout: &mut dyn FnMut(u64, &Message) -> Option<f32>,
) -> Settled {
    let (v0, view_height) = view;
    let mut lay_out = |index: &mut MessageIndex, range: Range<usize>| {
        let mut changed = false;
        for i in range {
            let key = index.seq(i);
            if let Some(h) = index.message(channel, i).and_then(|m| layout(key, &m)) {
                changed |= index.set_height(i, h) != 0.0;
            }
        }
        changed
    };
    let (start, visible) = if follow {
        // Bottom-anchored: show the last `view_height` pixels.
        let mut s = (index.total_height() - view_height).max(0.0);
        let mut visible = index.range(s, s + view_height);
        for _ in 0..8 {
            if !lay_out(index, visible.clone()) {
                break;
            }
            s = (index.total_height() - view_height).max(0.0);
            visible = index.range(s, s + view_height);
        }
        // Many messages laid out as nothing can need more rounds; lay out
        // what will be drawn at least.
        if lay_out(index, visible.clone()) {
            s = (index.total_height() - view_height).max(0.0);
            visible = index.range(s, s + view_height);
            lay_out(index, visible.clone());
        }
        (s, visible)
    } else {
        // Where last frame's anchor is now, after messages left the front
        // or the index was rebuilt.
        let drift = match memory.anchor {
            Some((seq, top)) => index.find(seq).map_or(-removed, |i| index.top(i) - top),
            None => -removed,
        };
        let u0 = v0 + drift;
        let anchor = index.at(u0.max(0.0)).map(|(i, top)| {
            if top < u0 && i + 1 < index.len() {
                (i + 1, index.top(i + 1))
            } else {
                (i, top)
            }
        });
        let offset = anchor.map_or(0.0, |(_, top)| top - u0);
        let mut s = u0;
        let mut visible = index.range(s, s + view_height);
        for _ in 0..8 {
            if !lay_out(index, visible.clone()) {
                break;
            }
            if let Some((a, _)) = anchor {
                s = index.top(a) - offset;
            }
            visible = index.range(s, s + view_height);
        }
        let max = (index.total_height() - view_height).max(0.0);
        s = s.clamp(0.0, max);
        visible = index.range(s, s + view_height);
        lay_out(index, visible.clone());
        (s, visible)
    };
    let shift = start - v0;
    memory.total = index.total_height().max(view_height);
    memory.anchor = index
        .at(start)
        .map(|(i, top)| {
            if top < start && i + 1 < index.len() {
                i + 1
            } else {
                i
            }
        })
        .map(|i| (index.seq(i), index.top(i)));
    Settled {
        start,
        shift: if follow { 0.0 } else { shift },
        visible,
    }
}

/// Where the view should start so a message at `top` with `height` is in
/// view (`ChannelView`'s reply navigation reveal), or `None` when it
/// already is. A message above the view, or taller than it, goes to the
/// top; one below goes to the bottom.
pub fn reveal_start(top: f32, height: f32, start: f32, view_height: f32) -> Option<f32> {
    let bottom = start + view_height;
    if top < start || (height > view_height && top != start) {
        Some(top)
    } else if height <= view_height && top + height > bottom {
        Some(top + height - view_height)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mono;
    impl TextMeasure for Mono {
        fn line_height(&self) -> f32 {
            10.0
        }
        fn text_width(&self, text: &str) -> f32 {
            text.chars().count() as f32 * 5.0
        }
    }

    fn channel(n: usize, limit: usize) -> Channel {
        let mut c = Channel::with_limit("c", limit);
        for i in 0..n {
            c.push(Message::system(&format!("message {i}")));
        }
        c
    }

    fn index(c: &Channel, h: f32) -> MessageIndex {
        let mut idx = MessageIndex::default();
        idx.sync(c, None, &mut |_| h);
        idx
    }

    #[test]
    fn tops_and_lookups_use_block_sums() {
        let c = channel(1000, 2000);
        let mut idx = index(&c, 10.0);
        assert_eq!(idx.len(), 1000);
        assert_eq!(idx.total_height(), 10_000.0);
        assert_eq!(idx.top(600), 6000.0);
        assert_eq!(idx.at(6005.0), Some((600, 6000.0)));
        assert_eq!(idx.set_height(300, 30.0), 20.0);
        assert_eq!(idx.top(600), 6020.0);
        assert_eq!(idx.at(3015.0), Some((300, 3000.0)));
        assert_eq!(idx.at(3035.0), Some((301, 3030.0)));
        assert_eq!(idx.range(3000.0, 3050.0), 300..303);
        assert_eq!(idx.at(20_000.0), None);
    }

    #[test]
    fn follows_appends_and_drops_from_the_front() {
        let mut c = channel(300, 300);
        let mut idx = index(&c, 10.0);
        for i in 0..520 {
            c.push(Message::system(&format!("more {i}")));
        }
        let removed = idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!(removed, 3000.0);
        assert_eq!(idx.len(), 300);
        assert_eq!(idx.total_height(), 3000.0);
        assert_eq!(idx.seq(299), c.messages.back().unwrap().seq);
        assert_eq!(idx.message(&c, 0).unwrap().text, "more 220".into());
        assert_eq!(idx.top(299), 2990.0);
        assert_eq!(idx.at(2995.0).unwrap().0, 299);
    }

    /// Alternate backgrounds go by ordinal parity, which old messages
    /// leaving and rebuilds (history, hidden messages) don't flip.
    #[test]
    fn ordinal_parity_survives_rebuilds() {
        let mut c = channel(5, 5);
        let mut idx = index(&c, 10.0);
        c.push(Message::system("more"));
        idx.sync(&c, None, &mut |_| 10.0);
        let parities = |idx: &MessageIndex, c: &Channel| -> Vec<(u64, u64)> {
            (0..idx.len())
                .filter_map(|i| Some((idx.message(c, i)?.seq, idx.ordinal(i) % 2)))
                .collect()
        };
        let before = parities(&idx, &c);
        c.add_messages_at_start(vec![Message::system("old")]);
        idx.sync(&c, None, &mut |_| 10.0);
        let after = parities(&idx, &c);
        for p in &before {
            assert!(
                after.contains(p) || !after.iter().any(|a| a.0 == p.0),
                "{before:?} {after:?}"
            );
        }
        assert_eq!(after.last(), before.last());
        idx.forget_heights();
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!(parities(&idx, &c).last(), before.last());
    }

    #[test]
    fn rebuilds_after_history_and_keeps_known_heights() {
        let mut c = channel(10, 100);
        let mut idx = index(&c, 10.0);
        idx.set_height(0, 50.0);
        c.add_messages_at_start(vec![Message::system("old")]);
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!(idx.len(), 11);
        assert_eq!(idx.message(&c, 0).unwrap().text, "old".into());
        assert_eq!(idx.height(1), 50.0);
        assert_eq!(idx.total_height(), 150.0);
    }

    #[test]
    fn filters_and_clearing() {
        let c = channel(10, 100);
        let mut idx = MessageIndex::default();
        let even = |m: &Message| m.text.ends_with(['0', '2', '4', '6', '8']);
        idx.sync(&c, Some((&even, 1)), &mut |_| 10.0);
        assert_eq!(idx.len(), 5);
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!(idx.len(), 10);
        idx.hide_before(c.messages[7].seq);
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!(idx.len(), 3);
    }

    #[test]
    fn keeps_the_first_message_in_view_still() {
        let c = channel(100, 1000);
        let mut idx = index(&c, 10.0);
        let mut memory = ViewMemory::default();
        // Viewing 500..600; messages laid out are 20 tall, not 10.
        let mut real = |_, _: &Message| Some(20.0);
        let s = settle(
            &mut idx,
            &c,
            &mut memory,
            (500.0, 100.0),
            false,
            0.0,
            &mut real,
        );
        // Message 50 started at 500 and still starts the view.
        assert_eq!(s.start, idx.top(50));
        assert_eq!(s.shift, s.start - 500.0);
        assert_eq!(s.visible, 50..55);
        // Next frame, nothing changes.
        let v0 = s.start;
        let s = settle(
            &mut idx,
            &c,
            &mut memory,
            (v0, 100.0),
            false,
            0.0,
            &mut |_, _| None,
        );
        assert_eq!((s.start, s.shift), (v0, 0.0));
    }

    #[test]
    fn follows_the_bottom() {
        let mut c = channel(100, 50);
        let mut idx = index(&c, 10.0);
        let mut memory = ViewMemory::default();
        let s = settle(
            &mut idx,
            &c,
            &mut memory,
            (400.0, 100.0),
            true,
            0.0,
            &mut |_, _| None,
        );
        assert_eq!((s.start, s.visible), (400.0, 40..50));
        c.push(Message::system("new"));
        let removed = idx.sync(&c, None, &mut |_| 10.0);
        let s = settle(
            &mut idx,
            &c,
            &mut memory,
            (400.0, 100.0),
            true,
            removed,
            &mut |_, _| Some(15.0),
        );
        assert_eq!(s.visible.end, 50);
        assert_eq!(s.start, idx.total_height() - 100.0);
        assert_eq!(s.shift, 0.0);
    }

    #[test]
    fn scrolled_up_view_stays_put_when_old_messages_leave() {
        let mut c = channel(50, 50);
        let mut idx = index(&c, 10.0);
        let mut memory = ViewMemory::default();
        settle(
            &mut idx,
            &c,
            &mut memory,
            (200.0, 100.0),
            false,
            0.0,
            &mut |_, _| None,
        );
        let first = idx.seq(20);
        for _ in 0..5 {
            c.push(Message::system("new"));
        }
        let removed = idx.sync(&c, None, &mut |_| 10.0);
        let s = settle(
            &mut idx,
            &c,
            &mut memory,
            (200.0, 100.0),
            false,
            removed,
            &mut |_, _| None,
        );
        assert_eq!(idx.seq(s.visible.start), first);
        assert_eq!(s.shift, -50.0);
    }

    #[test]
    fn position_keys_follow_the_order_shown() {
        // A snapshot of several channels: sorted by time, not by seq.
        let mut c = channel(3, 10);
        c.messages.swap(0, 2);
        let seqs: Vec<u64> = c.messages.iter().map(|m| m.seq).collect();
        assert!(seqs[0] > seqs[2]);
        let mut idx = MessageIndex::default();
        idx.key_by_position(true);
        let odd = |m: &Message| m.seq != seqs[1];
        idx.sync(&c, Some((&odd, 1)), &mut |_| 10.0);
        assert_eq!(idx.seqs().collect::<Vec<_>>(), [0, 2]);
        assert_eq!(idx.message(&c, 1).map(|m| m.seq), Some(seqs[2]));
        assert_eq!(idx.message_by_key(&c, 2).map(|m| m.seq), Some(seqs[2]));
        assert_eq!(idx.message_by_key(&c, 1).map(|m| m.seq), Some(seqs[1]));
        assert_eq!(idx.key(&c, 2, &c.messages[2]), 2);
        assert_eq!(idx.find(2), Some(1));
        // Keys, and the heights known by them, outlast a new filter.
        idx.set_height(1, 25.0);
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!(idx.seqs().collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(idx.height(2), 25.0);

        // By seq, as everywhere else.
        let mut idx = MessageIndex::default();
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!(idx.seqs().collect::<Vec<_>>(), seqs);
        assert_eq!(idx.key(&c, 2, &c.messages[2]), seqs[2]);
        assert_eq!(
            idx.message_by_key(&c, seqs[2]).map(|m| m.seq),
            Some(seqs[2])
        );
    }

    #[test]
    fn position_keys_for_channels_with_messages_on_disk() {
        // A search in two channels that keep most messages on disk: the
        // snapshot holds them all in memory, in order of time.
        let sources: Vec<Channel> = (0..2)
            .map(|c| {
                let mut channel = Channel::with_limit(&format!("c{c}"), 100);
                channel.use_cold_storage(None, 4);
                for i in 0..20 {
                    let mut m = Message::system(&format!("{c} {i}"));
                    m.time = chrono::DateTime::from_timestamp(i * 2 + c, 0)
                        .unwrap()
                        .into();
                    channel.push(m);
                }
                assert_eq!(channel.messages.len(), 4);
                channel
            })
            .collect();
        let loaded: Vec<Vec<Arc<Message>>> = sources
            .iter()
            .map(|c| {
                let mut all = Vec::new();
                c.for_each_message(&mut |m| all.push(m.clone()));
                all
            })
            .collect();
        let slices: Vec<&[Arc<Message>]> = loaded.iter().map(Vec::as_slice).collect();
        let mut snapshot = Channel::new("multichannel");
        snapshot.messages = crate::search::snapshot(&slices).into();
        assert_eq!(snapshot.messages.len(), 40);

        let mut idx = MessageIndex::default();
        idx.key_by_position(true);
        idx.sync(&snapshot, None, &mut |_| 10.0);
        assert_eq!(idx.cold_len(), 0);
        assert_eq!(idx.seqs().collect::<Vec<_>>(), (0..40).collect::<Vec<_>>());
        for key in 0..40u64 {
            let text = format!("{} {}", key % 2, key / 2);
            let shown = idx.message(&snapshot, key as usize).unwrap();
            assert_eq!(shown.text, text.as_str().into());
            let found = idx.message_by_key(&snapshot, key).unwrap();
            assert!(Arc::ptr_eq(&shown, &found));
        }
        // The same keys after the sources moved on.
        let mut sources = sources;
        sources[0].push(Message::system("new"));
        idx.sync(&snapshot, None, &mut |_| 10.0);
        assert_eq!(idx.message_by_key(&snapshot, 3).unwrap().text, "1 1".into());

        // By seq, a view of one such channel finds its messages on disk.
        let mut idx = MessageIndex::default();
        idx.sync(&sources[1], None, &mut |_| 10.0);
        assert_eq!(idx.cold_len(), 16);
        let seq = idx.seq(2);
        assert_eq!(
            idx.message_by_key(&sources[1], seq).unwrap().text,
            "1 2".into()
        );
    }

    #[test]
    fn estimates_wrap_long_messages() {
        let short = Message::system("hi");
        let long = Message::system(&"word ".repeat(100));
        let h1 = estimate_height(&short, 300.0, &Mono);
        let h2 = estimate_height(&long, 300.0, &Mono);
        assert_eq!(h1, 10.0 + 2.0 * MARGIN_Y);
        assert!(h2 > 5.0 * h1, "{h2}");
    }

    #[test]
    fn reveal_moves_the_least_needed() {
        // In view: nothing.
        assert_eq!(reveal_start(120.0, 20.0, 100.0, 200.0), None);
        // Above: to the top.
        assert_eq!(reveal_start(50.0, 20.0, 100.0, 200.0), Some(50.0));
        // Below: to the bottom.
        assert_eq!(reveal_start(290.0, 20.0, 100.0, 200.0), Some(110.0));
        // Taller than the view: its top at the top.
        assert_eq!(reveal_start(150.0, 300.0, 100.0, 200.0), Some(150.0));
        assert_eq!(reveal_start(100.0, 300.0, 100.0, 200.0), None);
    }

    use crate::cold::tests::{channel as cold_channel, texts, user_message};

    /// What an index shows, read through it.
    fn shown(idx: &MessageIndex, c: &Channel) -> Vec<String> {
        (0..idx.len())
            .map(|i| {
                let m = idx.message(c, i).expect("shown message");
                assert_eq!(m.seq, idx.seq(i));
                m.text.to_string()
            })
            .collect()
    }

    #[test]
    fn a_view_follows_messages_onto_disk() {
        let mut c = cold_channel("view", 600, 50);
        let mut idx = MessageIndex::default();
        let mut estimates = 0;
        let mut dropped = 0.0;
        for i in 0..2000 {
            user_message(&mut c, i);
            if i % 7 == 0 {
                dropped += idx.sync(&c, None, &mut |_| {
                    estimates += 1;
                    10.0
                });
                // A height learned while the message was hot is kept.
                idx.set_height(idx.len() - 1, 25.0);
            }
        }
        dropped += idx.sync(&c, None, &mut |_| {
            estimates += 1;
            10.0
        });
        assert_eq!(estimates, 2000, "each message is estimated once");
        assert_eq!(idx.len(), 600);
        assert_eq!(idx.cold_len(), 550);
        assert_eq!(shown(&idx, &c), texts(&c));
        let tall = (0..idx.len()).filter(|&i| idx.height(i) == 25.0).count();
        assert_eq!(tall, 86);
        assert_eq!(idx.total_height(), 600.0 * 10.0 + 86.0 * 15.0);
        assert_eq!(idx.top(600), idx.total_height());
        // 1400 messages left: 200 of them tall.
        assert_eq!(dropped, 1400.0 * 10.0 + 200.0 * 15.0);

        // A fresh index reads everything from disk and agrees.
        let mut fresh = MessageIndex::default();
        fresh.sync(&c, None, &mut |_| 10.0);
        assert_eq!(fresh.cold_len(), 550);
        assert_eq!(shown(&fresh, &c), texts(&c));
    }

    #[test]
    fn a_rebuild_keeps_what_it_knows_about_messages_on_disk() {
        let mut c = cold_channel("rebuild", 1000, 50);
        for i in 0..500 {
            user_message(&mut c, i);
        }
        let mut idx = MessageIndex::default();
        idx.sync(&c, None, &mut |_| 10.0);
        idx.set_height(3, 40.0);
        idx.set_height(480, 30.0);
        for i in 500..520 {
            user_message(&mut c, i);
        }
        // A replaced message changes the structure.
        let last = c.messages.len() - 1;
        c.replace_at(last, Message::system("replaced"));
        let mut estimated = Vec::new();
        idx.sync(&c, None, &mut |m| {
            estimated.push(m.text.to_string());
            10.0
        });
        // Only what the index hadn't seen was measured again.
        assert_eq!(estimated.len(), 20);
        assert_eq!(estimated[19], "replaced");
        assert_eq!(idx.cold_len(), 470);
        assert_eq!((idx.height(3), idx.height(480)), (40.0, 30.0));
        assert_eq!(shown(&idx, &c), texts(&c));

        // Filters see the messages on disk too.
        let odd = |m: &Message| m.sender_login() == Some("odd");
        idx.sync(&c, Some((&odd, 1)), &mut |_| 10.0);
        assert_eq!(idx.len(), 259);
        assert_eq!(idx.cold_len(), 235);
        assert_eq!(idx.message(&c, 0).unwrap().text, "message 1".into());
        // And follow along as before.
        for i in 520..600 {
            user_message(&mut c, i);
        }
        idx.sync(&c, Some((&odd, 1)), &mut |_| 10.0);
        let all: Vec<String> = texts(&c)
            .into_iter()
            .filter(|t| t.ends_with(['1', '3', '5', '7', '9']))
            .collect();
        assert_eq!(shown(&idx, &c), all);

        // Hiding what's shown hides the messages on disk as well.
        idx.hide_before(c.messages[45].seq);
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!((idx.len(), idx.cold_len()), (5, 0));
    }

    #[test]
    fn a_view_survives_limit_changes_and_snapshots() {
        let mut c = cold_channel("limits", 400, 50);
        let mut idx = MessageIndex::default();
        for i in 0..1000 {
            user_message(&mut c, i);
        }
        idx.sync(&c, None, &mut |_| 10.0);
        // A paused view shows the channel as it was.
        let frozen = c.clone();
        for i in 1000..1500 {
            user_message(&mut c, i);
        }
        idx.sync(&frozen, None, &mut |_| 10.0);
        assert_eq!(shown(&idx, &frozen), texts(&frozen));
        assert_eq!(texts(&frozen)[0], "message 600");
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!(shown(&idx, &c), texts(&c));
        drop(frozen);

        c.set_limit(120);
        assert_eq!(idx.sync(&c, None, &mut |_| 10.0), 2800.0);
        assert_eq!(shown(&idx, &c), texts(&c));
        c.set_limit(20);
        user_message(&mut c, 1500);
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!((idx.len(), idx.cold_len()), (20, 0));
        assert_eq!(shown(&idx, &c), texts(&c));
        c.set_limit(300);
        for i in 1501..1700 {
            user_message(&mut c, i);
        }
        idx.sync(&c, None, &mut |_| 10.0);
        assert_eq!((idx.len(), idx.cold_len()), (219, 169));
        assert_eq!(shown(&idx, &c), texts(&c));

        // A popup sharing the messages reads the same ones.
        let mut popup = Channel::new("c");
        popup.share_messages_of(&c);
        let mut view = MessageIndex::default();
        view.sync(&popup, None, &mut |_| 10.0);
        assert_eq!(shown(&view, &popup), texts(&c));
    }
}
