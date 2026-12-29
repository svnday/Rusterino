//! chatterino7's multi-channel split (`util/MultiChannel.cpp`): one split
//! that shows several channels' messages merged, and sends to the one
//! picked as its context.
//!
//! The C++ `MultiChannel` reposts every message its children add. Here a
//! [`MultiChannel`] keeps its own [`Channel`] holding the children's
//! `Arc<Message>`s (no copies) and catches up from their [`MessageLog`]s
//! when [`MultiChannel::sync`] runs: new messages are appended, greyed out
//! ones (timeouts, deletions) are greyed out here too, and any other change
//! (such as history) merges the children again. To what already went to disk
//! ([`crate::cold`]) only the former two apply.
//! Message numbers are unique across channels, so views keep their cached
//! layouts through a merge.

use std::collections::HashMap;
use std::sync::Arc;

use crate::platform::{Platform, short_name};
use crate::{Channel, Message, MessageKind, MessageLog};

/// How a multi-channel split marks where a message is from
/// (`MultiChannelIndicatorMode`). Stored by its C++ enum name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IndicatorMode {
    None,
    /// A platform badge on messages from another platform than the
    /// context channel's.
    #[default]
    PlatformBadgeIfUnselected,
    /// A platform badge on every message.
    PlatformBadgeAlways,
    /// `#channel` in front of every message.
    ChannelName,
}

impl IndicatorMode {
    pub const ALL: [Self; 4] = [
        Self::None,
        Self::PlatformBadgeIfUnselected,
        Self::PlatformBadgeAlways,
        Self::ChannelName,
    ];

    /// The name saved in `window-layout.json` (`qmagicenum::enumName`).
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::PlatformBadgeIfUnselected => "PlatformBadgeIfUnselected",
            Self::PlatformBadgeAlways => "PlatformBadgeAlways",
            Self::ChannelName => "ChannelName",
        }
    }

    /// Reads a saved name; unknown ones fall back to the default, like
    /// `SplitDescriptor::loadFromJSON`.
    pub fn from_name(name: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|m| m.name() == name)
            .unwrap_or_default()
    }

    /// The label in the channel dialog (`SelectChannelDialog`).
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::PlatformBadgeIfUnselected => "Platform badge if unselected",
            Self::PlatformBadgeAlways => "Platform badge",
            Self::ChannelName => "Channel name",
        }
    }
}

/// How a merged chat marks its messages: the split's [`IndicatorMode`], and
/// the site of its context channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marks {
    pub mode: IndicatorMode,
    pub context: Platform,
}

impl Marks {
    /// The site whose logo goes in front of `msg`.
    pub fn logo(self, msg: &Message) -> Option<Platform> {
        let from = msg.channel.trim_start_matches('#');
        if from.is_empty() || from.starts_with('/') {
            return None;
        }
        let site = Platform::of(from);
        // Twitch's own lines go without, as in chatterino7; elsewhere a
        // line can be someone becoming a member.
        if site == Platform::Twitch && msg.kind != MessageKind::Chat {
            return None;
        }
        let shows = match self.mode {
            IndicatorMode::PlatformBadgeAlways => true,
            IndicatorMode::PlatformBadgeIfUnselected => site != self.context,
            IndicatorMode::None | IndicatorMode::ChannelName => false,
        };
        shows.then_some(site)
    }

    /// Whether `#channel` goes in front of every message.
    pub fn names(self) -> bool {
        self.mode == IndicatorMode::ChannelName
    }

    /// Differs between marks that draw messages differently. 1 to 7.
    pub fn key(self) -> u64 {
        match self.mode {
            IndicatorMode::None => 1,
            IndicatorMode::PlatformBadgeAlways => 2,
            IndicatorMode::ChannelName => 3,
            IndicatorMode::PlatformBadgeIfUnselected => 4 + self.context as u64,
        }
    }
}

/// `makeChannelName`: the children's names without duplicates, sorted
/// ignoring case, joined by `,` (`, ` for display).
pub fn channel_name<'a>(children: impl IntoIterator<Item = &'a str>, space: bool) -> String {
    let mut names: Vec<&str> = Vec::new();
    for name in children {
        if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return "Multichannel[empty]".to_owned();
    }
    names.sort_by_key(|n| n.to_lowercase());
    names.join(if space { ", " } else { "," })
}

/// The name of the channel a multi-channel split's messages live in. It
/// starts with `/` like the other channels that aren't joined.
pub fn merged_name(children: &[String]) -> String {
    format!(
        "/multi:{}",
        channel_name(children.iter().map(String::as_str), false)
    )
}

/// One multi-channel split's merged messages and context channel.
#[derive(Debug)]
pub struct MultiChannel {
    /// The chats' keys ([`crate::platform`]), in the order picked.
    pub children: Vec<String>,
    pub indicator: IndicatorMode,
    active: usize,
    /// The merged messages. Its name is [`merged_name`].
    pub channel: Channel,
    /// Each child's message log at the last sync.
    seen: Vec<Option<MessageLog>>,
}

impl MultiChannel {
    pub fn new(children: Vec<String>, indicator: IndicatorMode, active: usize) -> Self {
        let children: Vec<String> = children
            .iter()
            .map(|c| Channel::normalize_name(c))
            .filter(|c| !c.is_empty())
            .collect();
        let mut channel = Channel::new("");
        channel.name = merged_name(&children);
        let mut multi = Self {
            seen: vec![None; children.len()],
            children,
            indicator,
            active: 0,
            channel,
        };
        multi.set_active(active);
        multi
    }

    /// `getDisplayName`: the children, `a, b, c`; `empty` without any.
    pub fn display_name(&self) -> String {
        if self.children.is_empty() {
            return "empty".to_owned();
        }
        channel_name(self.children.iter().map(|c| short_name(c)), true)
    }

    /// The context channel's index (`activeChannelIndex`).
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// The context channel: where messages are sent and whose room modes
    /// and live status the header shows (`activeChannel`).
    pub fn active(&self) -> Option<&str> {
        self.children.get(self.active).map(String::as_str)
    }

    /// `setActiveChannelIndex`, kept inside the list.
    pub fn set_active(&mut self, index: usize) {
        self.active = index.min(self.children.len().saturating_sub(1));
    }

    /// The `changeMultichannelContext` hotkey: `next`, `prev` or an index.
    /// Returns an error to show, like the C++ action.
    pub fn change_context(&mut self, arg: Option<&str>) -> Result<(), String> {
        let Some(arg) = arg else {
            return Err("Expected at least one argument".to_owned());
        };
        let len = self.children.len();
        if len == 0 {
            return Ok(());
        }
        let next = match arg {
            "next" => (self.active + 1) % len,
            "prev" => (self.active + len - 1) % len,
            n => n
                .parse::<usize>()
                .map_err(|_| "Failed to parse argument as integer".to_owned())?,
        };
        self.set_active(next);
        Ok(())
    }

    /// `ChannelView::inferChannel`: the child a message is from, the
    /// context channel first, falling back to the context channel.
    pub fn channel_of(&self, msg: &Message) -> Option<&str> {
        let from = msg.channel.trim_start_matches('#');
        if let Some(active) = self.active()
            && active.eq_ignore_ascii_case(from)
        {
            return Some(active);
        }
        self.children
            .iter()
            .find(|c| c.eq_ignore_ascii_case(from))
            .map(String::as_str)
            .or_else(|| self.active())
    }

    /// Catches up with the children. `lookup` finds a joined channel.
    pub fn sync<'a>(&mut self, lookup: impl Fn(&str) -> Option<&'a Channel>) {
        let children: Vec<Option<&Channel>> = self.children.iter().map(|c| lookup(c)).collect();
        let mut appended: Vec<Arc<Message>> = Vec::new();
        let mut remerge = false;
        for (child, seen) in children.iter().zip(&self.seen) {
            let log = child.map(|c| c.message_log());
            match (seen, log, child) {
                (None, None, _) => {}
                (Some(seen), Some(log), Some(child))
                    if seen.channel == log.channel && seen.structure == log.structure =>
                {
                    let new = (log.pushed - seen.pushed) as usize;
                    if new > child.messages.len() {
                        remerge = true;
                    } else {
                        appended
                            .extend(child.messages.range(child.messages.len() - new..).cloned());
                    }
                }
                _ => remerge = true,
            }
        }
        for (child, seen) in children.iter().zip(&self.seen) {
            if let (Some(child), Some(seen)) = (child, seen)
                && child.message_log().channel == seen.channel
            {
                for (seq, by) in child.removed_since(seen.removed) {
                    self.channel.message_removed(seq, by);
                }
            }
        }
        // Before anything is added: what comes now looks as it should, and
        // may have been sent after a timeout.
        for (child, seen) in children.iter().zip(&self.seen) {
            let (Some(child), Some(seen)) = (child, seen) else {
                continue;
            };
            let log = child.message_log();
            if log.channel != seen.channel || log.greyed_out == seen.greyed_out {
                continue;
            }
            share_greyed_out(&mut self.channel, child);
            for change in child.greyed_out_since(seen.greyed_out) {
                self.channel.grey_out_in(child, change);
            }
        }
        if remerge {
            // Cheap: only the pointers are copied.
            let sources: Vec<Vec<Arc<Message>>> = children
                .iter()
                .flatten()
                .map(|c| c.messages.iter().cloned().collect())
                .collect();
            let sources: Vec<&[Arc<Message>]> = sources.iter().map(Vec::as_slice).collect();
            let merged = merge_newest(&sources, self.channel.limit());
            self.channel.set_shared(merged);
        } else if !appended.is_empty() {
            // Messages that arrived in the same frame go in time order.
            appended.sort_by_key(|m| m.time);
            for msg in appended {
                self.channel.push_shared(msg);
            }
        }
        self.seen = children
            .iter()
            .map(|c| c.map(Channel::message_log))
            .collect();
    }
}

/// Greys out the messages in `channel` that are greyed out in `source`, by
/// sharing those again: changing a shared message makes a new one.
pub(crate) fn share_greyed_out(channel: &mut Channel, source: &Channel) {
    let greyed_out: HashMap<u64, &Arc<Message>> = source
        .messages
        .iter()
        .filter(|m| m.disabled)
        .map(|m| (m.seq, m))
        .collect();
    for msg in &mut channel.messages {
        if let Some(&new) = greyed_out.get(&msg.seq) {
            *msg = Arc::clone(new);
        }
    }
}

/// `Channel::mergeFrom`: takes the newest message of all sources until
/// `limit` are taken, and returns them oldest first. Ties go to the
/// earlier source.
fn merge_newest(sources: &[&[Arc<Message>]], limit: usize) -> Vec<Arc<Message>> {
    let mut ends: Vec<usize> = sources.iter().map(|s| s.len()).collect();
    let mut out = Vec::new();
    while out.len() < limit {
        let mut best: Option<usize> = None;
        for (i, src) in sources.iter().enumerate() {
            if ends[i] == 0 {
                continue;
            }
            let time = src[ends[i] - 1].time;
            if best.is_none_or(|b| time > sources[b][ends[b] - 1].time) {
                best = Some(i);
            }
        }
        let Some(i) = best else {
            break;
        };
        ends[i] -= 1;
        out.push(sources[i][ends[i]].clone());
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Duration, Local};

    use super::*;
    use crate::moderation::ModerationOptions;

    fn msg(channel: &str, text: &str, secs: i64) -> Message {
        let mut m = Message::system(text);
        m.channel = crate::intern::str(channel);
        m.time = Local::now() - Duration::seconds(100 - secs);
        m
    }

    fn texts(c: &Channel) -> Vec<String> {
        c.messages.iter().map(|m| m.text.to_string()).collect()
    }

    #[test]
    fn names_like_make_channel_name() {
        assert_eq!(channel_name(["b", "A", "a"], false), "A,b");
        assert_eq!(channel_name(["forsen", "Pajlada"], true), "forsen, Pajlada");
        assert_eq!(channel_name([], true), "Multichannel[empty]");
        let multi = MultiChannel::new(vec![], IndicatorMode::None, 3);
        assert_eq!(multi.display_name(), "empty");
        assert_eq!(multi.active(), None);
    }

    #[test]
    fn merges_children_by_time_then_follows_them() {
        let mut a = Channel::new("a");
        let mut b = Channel::new("b");
        a.push(msg("a", "a1", 1));
        b.push(msg("b", "b2", 2));
        a.push(msg("a", "a3", 3));
        let mut multi =
            MultiChannel::new(vec!["a".into(), "B".into()], IndicatorMode::default(), 0);
        multi.sync(|n| [&a, &b].into_iter().find(|c| c.name == n));
        assert_eq!(texts(&multi.channel), ["a1", "b2", "a3"]);
        // Shared, not copied.
        assert!(Arc::ptr_eq(&multi.channel.messages[0], &a.messages[0]));

        b.push(msg("b", "b4", 4));
        a.push(msg("a", "a5", 5));
        let log = multi.channel.message_log();
        multi.sync(|n| [&a, &b].into_iter().find(|c| c.name == n));
        assert_eq!(texts(&multi.channel), ["a1", "b2", "a3", "b4", "a5"]);
        assert_eq!(
            multi.channel.message_log().structure,
            log.structure,
            "appended only"
        );

        // A change in a child merges again and keeps the numbers.
        let seqs: Vec<u64> = multi.channel.messages.iter().map(|m| m.seq).collect();
        b.update_message(0, |m| m.deleted = true);
        multi.sync(|n| [&a, &b].into_iter().find(|c| c.name == n));
        assert!(multi.channel.messages[1].deleted);
        let after: Vec<u64> = multi.channel.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, after);
    }

    #[test]
    fn deletions_and_timeouts_show_in_a_merged_split() {
        let mut a = Channel::new("a");
        let mut b = Channel::new("b");
        a.push(msg("a", "a1", 1));
        for i in 2..5 {
            let mut m = msg("b", &format!("b{i}"), i);
            (m.kind, m.id) = (MessageKind::Chat, Some(format!("id{i}").into()));
            m.set_sender_login(Some(if i == 4 { "bob" } else { "al" }));
            b.push(m);
        }
        let mut multi =
            MultiChannel::new(vec!["a".into(), "b".into()], IndicatorMode::default(), 0);
        multi.sync(|n| [&a, &b].into_iter().find(|c| c.name == n));
        let structure = multi.channel.message_log().structure;
        let disabled = |multi: &MultiChannel| -> Vec<bool> {
            multi.channel.messages.iter().map(|m| m.disabled).collect()
        };

        let options = crate::moderation::ModerationOptions::default();
        assert!(b.delete_message("id2", &options));
        multi.sync(|n| [&a, &b].into_iter().find(|c| c.name == n));
        assert!(multi.channel.messages[1].deleted);
        assert_eq!(disabled(&multi), [false, true, false, false, false]);

        a.push(msg("a", "a6", 6));
        b.disable_message("id3");
        multi.sync(|n| [&a, &b].into_iter().find(|c| c.name == n));
        assert_eq!(disabled(&multi), [false, true, true, false, false, false]);

        let mut ban = msg("b", "bob has been banned.", 7);
        ban.timeout = true;
        ban.set_timeout_user(Some("bob"));
        b.add_or_replace_timeout(ban, options.stack_style);
        multi.sync(|n| [&a, &b].into_iter().find(|c| c.name == n));
        let mut expected = vec![false, true, true, true, false, false, false];
        assert_eq!(disabled(&multi), expected);

        let mut m = msg("b", "b8", 8);
        m.kind = MessageKind::Chat;
        b.push(m);
        multi.sync(|n| [&a, &b].into_iter().find(|c| c.name == n));
        b.disable_all_messages();
        multi.sync(|n| [&a, &b].into_iter().find(|c| c.name == n));
        expected.push(true);
        assert_eq!(disabled(&multi), expected);
        assert_eq!(multi.channel.message_log().structure, structure);
    }

    #[test]
    fn merging_keeps_the_newest_up_to_the_limit() {
        let a: Vec<Arc<Message>> = (0..5)
            .map(|i| Arc::new(msg("a", &format!("a{i}"), i * 2)))
            .collect();
        let b: Vec<Arc<Message>> = (0..5)
            .map(|i| Arc::new(msg("b", &format!("b{i}"), i * 2 + 1)))
            .collect();
        let merged = merge_newest(&[&a, &b], 4);
        let texts: Vec<&str> = merged.iter().map(|m| &*m.text).collect();
        assert_eq!(texts, ["a3", "b3", "a4", "b4"]);
    }

    #[test]
    fn context_follows_hotkey_arguments() {
        let mut multi = MultiChannel::new(
            vec!["a".into(), "b".into(), "c".into()],
            IndicatorMode::ChannelName,
            1,
        );
        assert_eq!(multi.active(), Some("b"));
        multi.change_context(Some("next")).unwrap();
        multi.change_context(Some("next")).unwrap();
        assert_eq!(multi.active(), Some("a"));
        multi.change_context(Some("prev")).unwrap();
        assert_eq!(multi.active(), Some("c"));
        multi.change_context(Some("1")).unwrap();
        assert_eq!(multi.active(), Some("b"));
        multi.change_context(Some("9")).unwrap();
        assert_eq!(multi.active(), Some("c"), "kept in the list");
        assert!(multi.change_context(Some("x")).is_err());
        assert!(multi.change_context(None).is_err());
    }

    #[test]
    fn infers_the_channel_of_a_message() {
        let multi = MultiChannel::new(vec!["a".into(), "b".into()], IndicatorMode::None, 0);
        assert_eq!(multi.channel_of(&msg("b", "x", 0)), Some("b"));
        assert_eq!(multi.channel_of(&msg("#B", "x", 0)), Some("b"));
        assert_eq!(multi.channel_of(&msg("zzz", "x", 0)), Some("a"));
    }

    #[test]
    fn marks_say_the_site() {
        let chat = |channel: &str| {
            let mut m = msg(channel, "x", 0);
            m.kind = MessageKind::Chat;
            m
        };
        let (twitch, youtube) = (chat("a"), chat("youtube:@a"));
        let marks = |mode, context| Marks { mode, context };
        let other = marks(IndicatorMode::PlatformBadgeIfUnselected, Platform::Twitch);
        assert_eq!(other.logo(&twitch), None);
        assert_eq!(other.logo(&youtube), Some(Platform::YouTube));
        // The other way around once YouTube is the context.
        let other = marks(IndicatorMode::PlatformBadgeIfUnselected, Platform::YouTube);
        assert_eq!(other.logo(&twitch), Some(Platform::Twitch));
        assert_eq!(other.logo(&youtube), None);
        let always = marks(IndicatorMode::PlatformBadgeAlways, Platform::Twitch);
        assert_eq!(always.logo(&twitch), Some(Platform::Twitch));
        assert_eq!(always.logo(&youtube), Some(Platform::YouTube));
        // Lines of a site: only other sites' ones.
        assert_eq!(always.logo(&msg("a", "x", 0)), None);
        assert_eq!(
            always.logo(&msg("youtube:@a", "x", 0)),
            Some(Platform::YouTube)
        );
        assert_eq!(always.logo(&msg("", "x", 0)), None);
        assert!(marks(IndicatorMode::ChannelName, Platform::Twitch).names());
        assert_eq!(
            marks(IndicatorMode::ChannelName, Platform::Twitch).logo(&youtube),
            None
        );
    }

    #[test]
    fn indicator_names_round_trip() {
        for mode in IndicatorMode::ALL {
            assert_eq!(IndicatorMode::from_name(mode.name()), mode);
        }
        assert_eq!(
            IndicatorMode::from_name("bogus"),
            IndicatorMode::PlatformBadgeIfUnselected
        );
    }

    #[test]
    fn a_remerge_keeps_what_went_to_disk() {
        let mut a = Channel::with_limit("a", 1000);
        let mut multi = MultiChannel::new(vec!["a".to_owned()], IndicatorMode::default(), 0);
        multi.channel.set_limit(1000);
        multi
            .channel
            .use_cold_storage(Some(crate::cold::tests::test_pool("multi")), 10);
        for i in 0..30 {
            a.push(msg("a", &format!("m{i}"), i));
            multi.sync(|_| Some(&a));
        }
        assert_eq!(
            (multi.channel.messages.len(), multi.channel.cold().len()),
            (10, 20)
        );
        // The source keeps fewer messages than the merged view has seen.
        a.set_limit(15);
        // A replaced message makes the merged channel start over.
        let last = a.messages.len() - 1;
        a.replace_at(last, msg("a", "replaced", 29));
        a.push(msg("a", "m30", 30));
        multi.sync(|_| Some(&a));
        let mut all = Vec::new();
        multi
            .channel
            .for_each_message(&mut |m| all.push(m.text.to_string()));
        let mut expected: Vec<String> = (0..29).map(|i| format!("m{i}")).collect();
        expected.extend(["replaced".to_owned(), "m30".to_owned()]);
        assert_eq!(all, expected);
        assert_eq!(multi.channel.messages.len(), 10);
    }

    #[test]
    fn a_remerge_adds_nothing_twice_when_times_are_equal() {
        let mut c = Channel::with_limit("c", 5000);
        c.use_cold_storage(Some(crate::cold::tests::test_pool("same-time")), 10);
        let time = Local::now();
        // Enough to fill several blocks on disk, all sent at one moment.
        for i in 0..1000 {
            let mut m = msg("a", &format!("m{i} {}", "padding ".repeat(20)), 0);
            m.time = time;
            c.push(m);
        }
        let mut all = Vec::new();
        c.for_each_message(&mut |m| all.push(m.clone()));
        assert_eq!(all.len(), 1000);
        let mut newer = msg("a", "newer", 0);
        newer.time = time + Duration::seconds(1);
        newer.seq = crate::next_seq();
        all.push(Arc::new(newer));
        c.set_shared(all.clone());
        let mut after = Vec::new();
        c.for_each_message(&mut |m| after.push(m.seq));
        let expected: Vec<u64> = all.iter().map(|m| m.seq).collect();
        assert_eq!(after, expected);
    }

    /// Two chats merged with only 10 messages in memory. Those of the
    /// second one arrive later than they were sent, as from YouTube.
    struct Late {
        chats: [Channel; 2],
        multi: MultiChannel,
    }

    impl Late {
        fn new() -> Self {
            let names = ["a", "youtube:@b"];
            let children = names.iter().map(|&n| n.to_owned()).collect();
            let mut multi = MultiChannel::new(children, IndicatorMode::default(), 0);
            multi.channel.set_limit(1000);
            let pool = crate::cold::tests::test_pool("late");
            multi.channel.use_cold_storage(Some(pool), 10);
            let chats = names.map(|n| Channel::with_limit(n, 1000));
            let mut late = Self { chats, multi };
            for i in 0..12 {
                late.push(0, &format!("a{i}"), i * 10);
                late.sync();
            }
            late
        }

        fn push(&mut self, chat: usize, text: &str, sent: i64) {
            self.chats[chat].push(msg("", text, sent));
        }

        /// `n` more messages of the first chat.
        fn more(&mut self, n: i64) {
            for i in 12..12 + n {
                self.push(0, &format!("a{i}"), i * 10);
                self.sync();
            }
        }

        fn sync(&mut self) {
            let chats = &self.chats;
            self.multi.sync(|n| chats.iter().find(|c| c.name == n));
        }

        /// Replaces a line of `chat`, which merges the chats again.
        fn replace(&mut self, chat: usize, old: &str, new: &str, sent: i64) {
            let chat = &mut self.chats[chat];
            let at = chat.messages.iter().position(|m| *m.text == *old);
            chat.replace_at(at.unwrap(), msg("", new, sent));
        }

        fn newest_on_disk(&self) -> String {
            self.multi.channel.cold().newest().unwrap().text.to_string()
        }

        fn sorted(&self) -> Vec<String> {
            let mut all = Vec::new();
            let channel = &self.multi.channel;
            channel.for_each_message(&mut |m| all.push(m.text.to_string()));
            all.sort();
            all
        }
    }

    /// `a0` to `a<n - 1>` and `more`, sorted.
    fn and(n: i64, more: &[&str]) -> Vec<String> {
        let mut all: Vec<String> = (0..n).map(|i| format!("a{i}")).collect();
        all.extend(more.iter().map(|&m| m.to_owned()));
        all.sort();
        all
    }

    #[test]
    fn timeouts_clears_and_deletions_reach_what_went_to_disk() {
        let mut chats = ["a", "b"].map(|n| Channel::with_limit(n, 1000));
        let names = ["a", "b"].map(str::to_owned).to_vec();
        let mut multi = MultiChannel::new(names, IndicatorMode::default(), 0);
        multi.channel.set_limit(1000);
        let pool = crate::cold::tests::test_pool("merged-moderation");
        multi.channel.use_cold_storage(Some(pool), 10);
        let sync = |multi: &mut MultiChannel, chats: &[Channel]| {
            multi.sync(|n| chats.iter().find(|c| c.name == n));
        };
        for i in 0..20 {
            for chat in &mut chats {
                let login = ["bob", "alice"][i % 2];
                let id = format!("{}{i}", chat.name);
                let mut m = crate::cold::tests::chat(login, &id, &id);
                m.channel = crate::intern::str(&chat.name);
                m.time = Local::now();
                chat.push(m);
            }
            sync(&mut multi, &chats);
        }
        assert_eq!(multi.channel.cold().len(), 30);
        let changed = |multi: &MultiChannel| {
            let mut out = Vec::new();
            let channel = &multi.channel;
            channel.for_each_message(&mut |m| {
                if m.disabled {
                    let mark = if m.deleted { " deleted" } else { "" };
                    out.push(format!("{}{mark}", m.text));
                }
            });
            out
        };
        let options = ModerationOptions::default();
        assert!(chats[0].delete_message("a1", &options));
        assert!(chats[1].delete_message("b19", &options));
        sync(&mut multi, &chats);
        assert_eq!(changed(&multi), ["a1 deleted", "b19 deleted"]);
        chats[0].disable_user("bob");
        sync(&mut multi, &chats);
        let bobs = |i: i32| i % 2 == 0;
        let mut expected: Vec<String> = (0..20)
            .filter(|&i| i == 1 || bobs(i))
            .map(|i| format!("a{i}{}", if i == 1 { " deleted" } else { "" }))
            .collect();
        expected.push("b19 deleted".to_owned());
        assert_eq!(changed(&multi), expected);
        chats[1].disable_all_messages();
        sync(&mut multi, &chats);
        let of_b = changed(&multi).into_iter().filter(|m| m.starts_with('b'));
        assert_eq!(of_b.count(), 20);
        assert_eq!(changed(&multi).len(), 20 + 11);
    }

    /// A merged split in a tab that isn't open looks less often than its
    /// chats change.
    #[test]
    fn many_timeouts_at_once_end_as_in_the_chats() {
        let looks = |channel: &Channel| {
            let mut looks = HashMap::new();
            channel.for_each_message(&mut |m| {
                looks.insert(m.text.to_string(), m.disabled);
            });
            looks
        };
        for of_a in [0, 4, 9, 30] {
            for of_b in [0, 4, 9, 30] {
                let pool = crate::cold::tests::test_pool(&format!("late-{of_a}-{of_b}"));
                let mut chats = ["a", "b"].map(|n| {
                    let mut chat = Channel::with_limit(n, 1000);
                    chat.use_cold_storage(Some(pool.clone()), 10);
                    chat
                });
                let names = ["a", "b"].map(str::to_owned).to_vec();
                let mut multi = MultiChannel::new(names, IndicatorMode::default(), 0);
                multi.channel.set_limit(1000);
                multi.channel.use_cold_storage(Some(pool), 10);
                let mut sent = 0;
                let mut say = |chat: &mut Channel, login: &str, text: &str| {
                    let mut m = crate::cold::tests::chat(login, text, text);
                    m.channel = crate::intern::str(&chat.name);
                    m.time = DateTime::from_timestamp(sent, 0).unwrap().into();
                    chat.push(m);
                    sent += 1;
                };
                let user = |i: usize| format!("user{i}");
                for i in 0..100 {
                    say(&mut chats[0], &user(i), &format!("before {i}"));
                    say(&mut chats[1], &user(i), &format!("elsewhere {i}"));
                    multi.sync(|n| chats.iter().find(|c| c.name == n));
                }
                // As a moderator hears of each twice.
                for i in (0..100).flat_map(|i| [i, i]) {
                    chats[0].disable_user(&user(i));
                }
                say(&mut chats[0], &user(0), "after");
                for i in 0..of_a {
                    say(&mut chats[0], "someone", &format!("a {i}"));
                }
                for i in 0..of_b {
                    say(&mut chats[1], "someone", &format!("b {i}"));
                }
                multi.sync(|n| chats.iter().find(|c| c.name == n));

                let mut expected = looks(&chats[0]);
                assert_eq!(expected.values().filter(|&&off| off).count(), 100);
                expected.extend(looks(&chats[1]));
                let shown = looks(&multi.channel);
                assert!(shown.len() > 190, "{}", shown.len());
                for (text, off) in shown {
                    assert_eq!(off, expected[&text], "{text}, {of_a} and {of_b} more");
                }
            }
        }
    }

    /// Only so many deletions of messages on disk are remembered.
    #[test]
    fn deletions_of_new_messages_keep_an_older_one_deleted() {
        let mut chats = ["a", "b"].map(|n| Channel::with_limit(n, 1000));
        let names = ["a", "b"].map(str::to_owned).to_vec();
        let mut multi = MultiChannel::new(names, IndicatorMode::default(), 0);
        multi.channel.set_limit(1000);
        let pool = crate::cold::tests::test_pool("merged-deletions");
        multi.channel.use_cold_storage(Some(pool), 10);
        let options = ModerationOptions::default();
        let mut sent = 0;
        let mut say = |chat: &mut Channel, id: &str| {
            let mut m = crate::cold::tests::chat("someone", id, id);
            m.channel = crate::intern::str(&chat.name);
            m.time = DateTime::from_timestamp(sent, 0).unwrap().into();
            chat.push(m);
            sent += 1;
        };
        let mut old = |chats: &[Channel]| {
            multi.sync(|n| chats.iter().find(|c| c.name == n));
            let mut old = None;
            multi.channel.for_each_message(&mut |m| {
                if *m.text == *"old" {
                    old = Some((m.disabled, m.deleted));
                }
            });
            old.expect("the old message is there")
        };
        say(&mut chats[0], "old");
        for i in 0..20 {
            say(&mut chats[1], &format!("{i}"));
        }
        assert_eq!(old(&chats), (false, false));
        assert!(chats[0].delete_message("old", &options));
        assert_eq!(old(&chats), (true, true));
        // By a bot, before the merged chats look again.
        for i in 0..300 {
            let id = format!("spam {i}");
            say(&mut chats[1], &id);
            assert!(chats[1].delete_message(&id, &options));
            assert_eq!(old(&chats), (true, true), "after {i}");
        }
    }

    #[test]
    fn a_remerge_keeps_a_late_message_that_is_older_than_the_disk() {
        let mut late = Late::new();
        late.push(1, "b", 95);
        late.more(9);
        // The late one is the oldest in memory.
        assert_eq!(late.newest_on_disk(), "a11");
        assert_eq!(texts(&late.multi.channel)[0], "b");
        for i in 0..3 {
            let of = |i| format!("line {i}");
            let old = if i == 0 { "a20".to_owned() } else { of(i - 1) };
            late.replace(0, &old, &of(i), 200);
            late.sync();
            assert_eq!(late.sorted(), and(20, &["b", &of(i)]));
        }
        // It may itself be replaced: allowed after being held.
        late.replace(1, "b", "allowed", 95);
        late.sync();
        assert_eq!(late.sorted(), and(20, &["allowed", "line 2"]));
    }

    #[test]
    fn a_remerge_adds_nothing_twice_behind_a_late_message() {
        let mut late = Late::new();
        late.push(1, "b", 95);
        late.more(10);
        assert_eq!(late.newest_on_disk(), "b");
        for i in 0..3 {
            let of = |i| format!("line {i}");
            let old = if i == 0 { "a21".to_owned() } else { of(i - 1) };
            late.replace(0, &old, &of(i), 210);
            late.sync();
            assert_eq!(late.sorted(), and(21, &["b", &of(i)]));
        }
    }

    /// The line in place of another has gone to disk itself, and a late
    /// message after it, so by its time it could still belong in memory.
    #[test]
    fn a_remerge_adds_no_replaced_line_that_is_on_disk() {
        let mut late = Late::new();
        late.replace(0, "a11", "line", 110);
        late.sync();
        late.push(1, "b", 95);
        late.sync();
        late.more(10);
        assert_eq!(late.newest_on_disk(), "b");
        for i in 0..3 {
            let of = |i| format!("other {i}");
            let old = if i == 0 { "a21".to_owned() } else { of(i - 1) };
            late.replace(0, &old, &of(i), 210);
            late.sync();
            let mut expected = and(21, &["b", "line", &of(i)]);
            expected.retain(|m| m != "a11");
            assert_eq!(late.sorted(), expected);
        }
        // Nor what takes its place now, sent at the same time.
        let line = late.chats[0]
            .messages
            .iter()
            .position(|m| *m.text == *"line");
        let line = line.unwrap();
        let mut edited = Message::clone(&late.chats[0].messages[line]);
        edited.text = "edited".into();
        late.chats[0].replace_at(line, edited);
        late.sync();
        let mut expected = and(21, &["b", "line", "other 2"]);
        expected.retain(|m| m != "a11");
        assert_eq!(late.sorted(), expected);
    }

    /// A line stacks onto one that is on disk and follows it there.
    #[test]
    fn a_remerge_adds_a_stacked_line_once() {
        let mut late = Late::new();
        late.more(10);
        assert_eq!(late.newest_on_disk(), "a11");
        late.replace(0, "a11", "a11 (2 times)", 115);
        late.sync();
        assert_eq!(late.sorted(), and(22, &["a11 (2 times)"]));
        late.push(1, "b", 95);
        late.sync();
        for i in 22..32 {
            late.push(0, &format!("a{i}"), i * 10);
            late.sync();
        }
        assert_eq!(late.newest_on_disk(), "b");
        for i in 0..3 {
            let of = |i| format!("line {i}");
            let old = if i == 0 { "a31".to_owned() } else { of(i - 1) };
            late.replace(0, &old, &of(i), 310);
            late.sync();
            assert_eq!(late.sorted(), and(31, &["a11 (2 times)", "b", &of(i)]));
        }
    }

    #[test]
    fn a_late_message_that_comes_with_a_remerge_is_kept() {
        let mut late = Late::new();
        late.more(10);
        late.push(1, "b", 95);
        late.push(1, "held", 96);
        late.replace(1, "held", "allowed", 96);
        late.replace(0, "a21", "line", 210);
        late.sync();
        assert_eq!(late.sorted(), and(21, &["allowed", "b", "line"]));
        // One that is on disk stays as it was there.
        late.replace(0, "a3", "edited", 30);
        late.sync();
        assert_eq!(late.sorted(), and(21, &["allowed", "b", "line"]));
    }
}
