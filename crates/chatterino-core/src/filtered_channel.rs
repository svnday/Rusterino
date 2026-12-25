//! The messages of a split with filters (`ChannelView::setChannel`'s proxy
//! channel, "to keep filtered messages past the time they are removed from
//! their origin channel").
//!
//! A channel keeps its newest messages up to the scrollback limit, and in a
//! busy chat those go by quickly. What a filter picks out of them must not
//! go with them, so a [`FilteredChannel`] keeps its own [`Channel`] with up
//! to as many messages that pass. It holds the source's `Arc<Message>`s (no
//! copies) and catches up from the source's [`MessageLog`] when
//! [`FilteredChannel::sync`] runs, like
//! [`MultiChannel`](crate::multi_channel::MultiChannel): new messages that
//! pass are appended, and any other change (such as history) goes through
//! the source's messages again. Those the source no longer has stay.
//!
//! A message is looked at once, when it arrives, as in C++: what the filter
//! asks may have changed since (`channel.live`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::multi_channel::share_greyed_out;
use crate::threads::MessageThread;
use crate::{Channel, Message, MessageId, MessageLog};

/// What a [`FilteredChannel`] asks about the messages of its source.
pub struct Rules<'a> {
    /// Whether to show a message.
    pub includes: &'a dyn Fn(&Message) -> bool,
    /// Differs between filters: when it changes, everything there is gets
    /// looked at again.
    pub generation: u64,
    /// The thread a message is a reply in.
    pub thread: &'a dyn Fn(&Message) -> Option<MessageThread>,
}

/// The messages of a channel that pass a split's filters.
#[derive(Debug, Clone)]
pub struct FilteredChannel {
    /// The messages that pass, in a channel named like the source.
    pub channel: Channel,
    generation: u64,
    /// The source's message log at the last sync.
    seen: Option<MessageLog>,
    /// The number of each message the source had in memory then, and
    /// whether it is shown.
    verdicts: VecDeque<(u64, bool)>,
}

impl Default for FilteredChannel {
    fn default() -> Self {
        Self {
            channel: Channel::new(""),
            generation: 0,
            seen: None,
            verdicts: VecDeque::new(),
        }
    }
}

impl FilteredChannel {
    /// Whether this keeps what `source` has for the filter numbered
    /// `generation` ([`Rules::generation`]).
    pub fn follows(&self, source: &Channel, generation: u64) -> bool {
        let log = source.message_log();
        self.generation == generation && self.seen.is_some_and(|seen| seen.channel == log.channel)
    }

    /// Catches up with `source`. Another source than before starts over.
    pub fn sync(&mut self, source: &Channel, rules: &Rules<'_>) {
        let log = source.message_log();
        self.channel.set_limit(source.limit());
        match self.seen {
            Some(seen) if seen.channel == log.channel => {
                if seen.greyed_out != log.greyed_out {
                    share_greyed_out(&mut self.channel, source);
                    // The source greys out what it has; the messages that
                    // left it are only here.
                    for change in source.greyed_out_since(seen.greyed_out) {
                        self.channel.grey_out(change.clone());
                    }
                }
                if !self.append(source, seen, rules) {
                    self.catch_up(source, seen, rules);
                }
                if self.generation != rules.generation {
                    self.fill(source, rules);
                }
                for (seq, by) in source.removed_since(seen.removed) {
                    self.channel.message_removed(seq, by);
                }
            }
            _ => {
                self.channel = Channel::new("");
                self.fill(source, rules);
            }
        }
        self.generation = rules.generation;
        self.seen = Some(log);
    }

    /// Adds the messages `source` got since `seen`. Returns `false`, and
    /// does nothing, if more than that changed.
    fn append(&mut self, source: &Channel, seen: MessageLog, rules: &Rules<'_>) -> bool {
        let log = source.message_log();
        if log.structure != seen.structure {
            return false;
        }
        let new = log.pushed.saturating_sub(seen.pushed) as usize;
        let popped = log.popped.saturating_sub(seen.popped) as usize;
        if self.verdicts.len() + new != source.messages.len() + popped {
            return false;
        }
        self.verdicts.drain(..popped.min(self.verdicts.len()));
        let start = source.messages.len() - new.min(source.messages.len());
        let unseen_cold = (new - (source.messages.len() - start)) as u64;
        if unseen_cold > 0 && log.cold_end > seen.cold_end {
            // Messages that came and went to disk since the last look.
            let from = log.cold_end.saturating_sub(unseen_cold);
            source.cold().for_each(from..log.cold_end, &mut |_, msg| {
                self.look_at(msg, source, rules);
            });
        }
        for msg in source.messages.range(start..) {
            let shown = self.look_at(msg, source, rules);
            self.verdicts.push_back((msg.seq, shown));
        }
        true
    }

    /// Adds `msg` of `source` at the end if it passes.
    fn look_at(&mut self, msg: &Arc<Message>, source: &Channel, rules: &Rules<'_>) -> bool {
        let shown = (rules.includes)(msg);
        if shown {
            self.channel.push_shared(Arc::clone(msg));
            self.keep_details(msg, source, rules);
        }
        shown
    }

    /// Keeps what else there is about `msg` as long as `msg` itself: the
    /// thread of a reply (`Message` holds its `replyThread` in C++), and the
    /// alert a line of the activity feed is from.
    fn keep_details(&mut self, msg: &Message, source: &Channel, rules: &Rules<'_>) {
        if let Some(alert) = source.activity_alert(msg.seq) {
            let alerts = &mut self.channel.activity_alerts;
            alerts.push_back((msg.seq, alert.clone()));
            let extra = alerts.len().saturating_sub(source.limit());
            alerts.drain(..extra);
        }
        if let Some(id) = msg.reply.as_ref().and_then(|r| r.thread.as_ref())
            && !self.channel.threads.contains_key(id)
            && let Some(thread) = (rules.thread)(msg)
        {
            self.channel.threads.insert(id.clone(), thread);
        }
    }

    /// Goes through the messages `source` has in memory after some were put
    /// in, replaced or removed, and asks nothing about a message twice. The
    /// ones that left it stay where they are among those it has. That is at
    /// the start, but a merged chat has the newest messages of all its
    /// chats, and when some of those go, older ones come back.
    fn catch_up(&mut self, source: &Channel, seen: MessageLog, rules: &Rules<'_>) {
        let known: HashMap<u64, bool> = self.verdicts.drain(..).collect();
        let there: HashSet<u64> = source.messages.iter().map(|m| m.seq).collect();
        // What went to disk since the last look.
        let mut gone: Vec<Arc<Message>> = Vec::new();
        let on_disk = seen.cold_end..source.message_log().cold_end;
        source
            .cold()
            .for_each(on_disk, &mut |_, msg| gone.push(Arc::clone(msg)));
        let ours: HashSet<u64> = self.channel.messages.iter().map(|m| m.seq).collect();
        let removed: HashMap<u64, Option<u64>> = source.removed_since(seen.removed).collect();
        // One whose replacement is too old for a merged chat stays.
        let is_removed = |seq: u64| {
            let mut last = seq;
            while let Some(by) = removed.get(&last) {
                let Some(by) = by else { return true };
                last = *by;
            }
            last != seq && (there.contains(&last) || gone.iter().any(|m| m.seq == last))
        };
        // One that left can be there again under another number: history
        // was loaded, or a merged chat has room for its replacement now.
        let unknown = source.messages.iter();
        let unknown = unknown.filter(|m| !known.contains_key(&m.seq));
        let unknown: HashMap<&MessageId, u64> = unknown
            .filter_map(|m| Some((m.id.as_ref()?, m.seq)))
            .collect();

        // What left, by the message of the source it goes after.
        let mut left: HashMap<Option<u64>, Vec<Arc<Message>>> = HashMap::new();
        let mut again: HashSet<u64> = HashSet::new();
        let mut after = None;
        for msg in &self.channel.messages {
            let copy = || unknown.get(msg.id.as_ref()?).copied();
            if there.contains(&msg.seq) {
                after = Some(msg.seq);
            } else if is_removed(msg.seq) {
                continue;
            } else if let Some(seq) = copy() {
                again.insert(seq);
                after = Some(seq);
            } else {
                left.entry(after).or_default().push(Arc::clone(msg));
            }
        }

        let mut messages = left.remove(&None).unwrap_or_default();
        // Some of those came since then, too.
        let mut new = gone;
        new.retain(|msg| {
            let known = known.contains_key(&msg.seq) || ours.contains(&msg.seq);
            !known && !self.has_on_disk(msg) && (rules.includes)(msg)
        });
        messages.extend(new.iter().cloned());
        for msg in &source.messages {
            let here = ours.contains(&msg.seq) || again.contains(&msg.seq);
            let shown = match known.get(&msg.seq) {
                // One that isn't here any more was among the oldest.
                Some(&shown) => shown && here,
                None if here => true,
                None if self.has_on_disk(msg) => false,
                None => {
                    let shown = (rules.includes)(msg);
                    new.extend(shown.then(|| Arc::clone(msg)));
                    shown
                }
            };
            messages.extend(shown.then(|| Arc::clone(msg)));
            messages.extend(left.remove(&Some(msg.seq)).into_iter().flatten());
            self.verdicts.push_back((msg.seq, shown));
        }
        self.channel.replace_shared(messages);
        // One in place of a line that was here is no new one.
        let mut changed: HashSet<u64> = HashSet::new();
        for (old, by) in source.removed_since(seen.removed) {
            if known.contains_key(&old) || changed.contains(&old) {
                changed.extend(by);
            }
        }
        for msg in &new {
            self.keep_details(msg, source, rules);
            if !changed.contains(&msg.seq) {
                self.channel.ask_for_tab(msg);
            }
        }
    }

    /// Whether `msg` is one of the older messages here, which are on disk.
    fn has_on_disk(&self, msg: &Message) -> bool {
        let cold = self.channel.cold();
        cold.newest().is_some_and(|last| msg.time <= last.time) && cold.find_seq(msg.seq).is_some()
    }

    /// Looks at every message again: the ones that left `source`, then all
    /// of the source's.
    fn fill(&mut self, source: &Channel, rules: &Rules<'_>) {
        let mut channel = Channel::with_limit("", source.limit());
        channel.name.clone_from(&source.name);
        let before = std::mem::replace(&mut self.channel, channel);
        self.verdicts.clear();
        if before.total_len() > 0 {
            let mut there = HashSet::new();
            source.for_each_message(&mut |msg| {
                there.insert(msg.seq);
            });
            let thread = |msg: &Message| before.thread_of(msg).cloned();
            let rules = Rules {
                thread: &thread,
                ..*rules
            };
            before.for_each_message(&mut |msg| {
                if !there.contains(&msg.seq) {
                    self.look_at(msg, &before, &rules);
                }
            });
        }
        let cold = source.cold();
        cold.for_each(cold.range(), &mut |_, msg| {
            self.look_at(msg, source, rules);
        });
        for msg in &source.messages {
            let shown = self.look_at(msg, source, rules);
            self.verdicts.push_back((msg.seq, shown));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use chrono::{Duration, Local, TimeZone};

    use super::*;
    use crate::cold::tests::{chat, test_pool};
    use crate::moderation::{ModerationOptions, TimeoutStackStyle, timeout_message};
    use crate::multi_channel::{IndicatorMode, MultiChannel};
    use crate::threads::Reply;

    /// Messages of `mod` pass; `asked` lists every message asked about.
    struct Filter {
        login: &'static str,
        asked: RefCell<Vec<String>>,
    }

    impl Filter {
        fn by(login: &'static str) -> Self {
            let asked = RefCell::default();
            Self { login, asked }
        }

        fn sync(&self, filtered: &mut FilteredChannel, source: &Channel) {
            let includes = |m: &Message| {
                self.asked.borrow_mut().push(m.text.to_string());
                m.sender.login.as_deref() == Some(self.login)
            };
            let rules = Rules {
                includes: &includes,
                generation: self.login.len() as u64,
                thread: &|m| source.thread_of(m).cloned(),
            };
            filtered.sync(source, &rules);
        }

        fn asked(&self) -> Vec<String> {
            self.asked.take()
        }
    }

    fn say(c: &mut Channel, login: &str, text: &str) {
        let mut m = chat(login, text, text);
        m.channel = crate::intern::str(&c.name);
        c.push(m);
    }

    /// `n` messages of someone the filters don't let through.
    fn noise(c: &mut Channel, n: usize) {
        for i in 0..n {
            say(c, "viewer", &format!("noise {i}"));
        }
    }

    fn texts(c: &Channel) -> Vec<String> {
        crate::cold::tests::texts(c)
    }

    fn disabled(c: &Channel) -> Vec<bool> {
        let mut all = Vec::new();
        c.for_each_message(&mut |m| all.push(m.disabled));
        all
    }

    #[test]
    fn messages_stay_when_the_chat_moves_on() {
        let mut chat = Channel::with_limit("x", 5);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        say(&mut chat, "mod", "one");
        say(&mut chat, "viewer", "hi");
        filter.sync(&mut filtered, &chat);
        assert_eq!(texts(&filtered.channel), ["one"]);
        assert_eq!(filtered.channel.name, "x");
        // Shared, not copied.
        assert!(Arc::ptr_eq(
            &filtered.channel.messages[0],
            &chat.messages[0]
        ));

        let structure = filtered.channel.message_log().structure;
        for text in ["two", "three"] {
            noise(&mut chat, 4);
            say(&mut chat, "mod", text);
            filter.sync(&mut filtered, &chat);
        }
        noise(&mut chat, 5);
        filter.sync(&mut filtered, &chat);
        assert!(!texts(&chat).contains(&"three".to_owned()));
        assert_eq!(texts(&filtered.channel), ["one", "two", "three"]);
        let log = filtered.channel.message_log();
        assert_eq!(log.structure, structure, "appended only");

        // It keeps as many as the chat does.
        for i in 0..4 {
            say(&mut chat, "mod", &format!("more {i}"));
        }
        filter.sync(&mut filtered, &chat);
        let newest = ["three", "more 0", "more 1", "more 2", "more 3"];
        assert_eq!(texts(&filtered.channel), newest);
        chat.set_limit(2);
        filter.sync(&mut filtered, &chat);
        assert_eq!(texts(&filtered.channel), ["more 2", "more 3"]);
    }

    #[test]
    fn asks_about_a_message_once() {
        let mut chat = Channel::with_limit("x", 4);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        say(&mut chat, "mod", "one");
        filter.sync(&mut filtered, &chat);
        assert_eq!(filter.asked(), ["one"]);
        filter.sync(&mut filtered, &chat);
        assert_eq!(filter.asked(), [""; 0]);

        // A change in the middle only asks about what is new.
        say(&mut chat, "viewer", "two");
        chat.update_message(0, |m| m.deleted = true);
        filter.sync(&mut filtered, &chat);
        assert_eq!(filter.asked(), ["two"]);
        assert_eq!(texts(&filtered.channel), ["one"]);
        assert!(filtered.channel.messages[0].deleted);
    }

    /// What marks the tab: each message that passes, once, whatever else
    /// changes in the same moment.
    #[test]
    fn counts_what_came_in() {
        let mut source = Channel::with_limit("x", 100);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        let mut asked = |source: &Channel| {
            filter.sync(&mut filtered, source);
            filtered.channel.message_log().asked_new
        };
        say(&mut source, "viewer", "hi");
        say(&mut source, "mod", "one");
        assert_eq!(asked(&source), 1);
        say(&mut source, "viewer", "hidden");
        assert_eq!(asked(&source), 1);
        say(&mut source, "mod", "two");
        source.update_message(0, |m| m.deleted = true);
        assert_eq!(asked(&source), 2);
        // Lines that changed, also into one that passes.
        source.replace_at(0, chat("mod", "hi", "hi"));
        let two = source.messages[3].seq;
        source.replace_at(3, chat("mod", "two", "2"));
        source.replace_at(3, chat("mod", "two", "two!"));
        assert_eq!(asked(&source), 2);
        // One that changed before anyone looked is new all the same.
        say(&mut source, "mod", "three");
        source.replace_at(4, chat("mod", "three", "3"));
        assert_eq!(asked(&source), 3);
        let mut old = chat("mod", "old", "old");
        old.history = true;
        source.add_messages_at_start(vec![old]);
        assert_eq!(asked(&source), 3);
        assert_eq!(texts(&filtered.channel), ["old", "hi", "one", "two!", "3"]);
        // What is selected goes on to the lines in their place.
        let now = filtered.channel.messages[3].seq;
        assert_eq!(filtered.channel.replacement_of(two), Some(now));
    }

    #[test]
    fn history_goes_where_it_belongs() {
        let mut source = Channel::with_limit("x", 100);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        let at = |login: &str, text: &str, secs: i64| {
            let mut m = chat(login, text, text);
            m.time = Local::now() - Duration::seconds(100 - secs);
            m
        };
        source.push(at("mod", "live 1", 50));
        filter.sync(&mut filtered, &source);
        // Loaded when the chat is opened.
        source.add_messages_at_start(vec![at("mod", "old", 1), at("viewer", "hi", 2)]);
        filter.sync(&mut filtered, &source);
        assert_eq!(texts(&filtered.channel), ["old", "live 1"]);
        // What was missed while the connection was gone.
        source.push(at("mod", "live 2", 90));
        source.fill_in_missing_messages(vec![at("viewer", "no", 60), at("mod", "missed", 70)]);
        filter.sync(&mut filtered, &source);
        assert_eq!(
            texts(&filtered.channel),
            ["old", "live 1", "missed", "live 2"]
        );
    }

    #[test]
    fn the_older_ones_stay_when_history_is_filled_in() {
        let mut source = Channel::with_limit("x", 4);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        let at = |login: &str, text: &str, secs: i64| {
            let mut m = chat(login, text, text);
            m.time = Local::now() - Duration::seconds(100 - secs);
            m
        };
        for i in 0..4 {
            source.push(at("mod", &format!("m{i}"), i));
        }
        filter.sync(&mut filtered, &source);
        for i in 4..6 {
            source.push(at("viewer", &format!("v{i}"), i));
        }
        filter.sync(&mut filtered, &source);
        // The chat is full: every message put in pushes one out, in the
        // same look as some that just arrived.
        source.push(at("viewer", "v9", 9));
        source.fill_in_missing_messages(vec![at("mod", "m7", 7)]);
        filter.sync(&mut filtered, &source);
        assert_eq!(texts(&source), ["v4", "v5", "m7", "v9"]);
        assert_eq!(texts(&filtered.channel), ["m1", "m2", "m3", "m7"]);
        let seqs: HashSet<u64> = filtered.channel.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs.len(), 4);
    }

    /// What a reconnect asks for goes back further than a small scrollback:
    /// most of it is put in front and leaves again at once.
    #[test]
    fn history_from_before_the_oldest_message_changes_nothing() {
        let mut source = Channel::with_limit("x", 5);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        let at = |i: i64| {
            let id = format!("m{i}");
            let mut m = chat("mod", &id, &id);
            m.time = Local::now() - Duration::seconds(100 - i);
            m
        };
        for i in 10..15 {
            source.push(at(i));
        }
        filter.sync(&mut filtered, &source);
        source.push(at(17));
        filter.sync(&mut filtered, &source);
        source.fill_in_missing_messages((0..18).filter(|i| *i != 14).map(at).collect());
        filter.sync(&mut filtered, &source);
        let expected = ["m13", "m14", "m15", "m16", "m17"];
        assert_eq!(texts(&source), expected);
        assert_eq!(texts(&filtered.channel), expected);
        // They are still known to be the chat's.
        source.update_message(1, |m| m.deleted = true);
        filter.sync(&mut filtered, &source);
        assert_eq!(texts(&filtered.channel), expected);
        assert!(filtered.channel.messages[1].deleted);
    }

    #[test]
    fn a_line_that_is_replaced_shows_once() {
        let mut chat = Channel::with_limit("x", 3);
        let mut filtered = FilteredChannel::default();
        let sync = |filtered: &mut FilteredChannel, chat: &Channel| {
            let rules = Rules {
                includes: &|m| m.timeout,
                generation: 0,
                thread: &|_| None,
            };
            filtered.sync(chat, &rules);
        };
        let style = TimeoutStackStyle::default();
        let now = Local::now();
        chat.add_or_replace_timeout(timeout_message("amy", Some(1), now), style);
        chat.add_or_replace_timeout(timeout_message("bob", Some(1), now), style);
        sync(&mut filtered, &chat);
        chat.add_or_replace_timeout(timeout_message("bob", Some(1), now), style);
        sync(&mut filtered, &chat);
        let amy = "amy has been timed out for 1s.";
        let bob = "bob has been timed out for 1s. (2 times)";
        assert_eq!(texts(&filtered.channel), [amy, bob]);
        // Even when the lines before it leave the chat meanwhile.
        noise(&mut chat, 2);
        chat.add_or_replace_timeout(timeout_message("bob", Some(1), now), style);
        sync(&mut filtered, &chat);
        let bob = "bob has been timed out for 1s. (3 times)";
        assert_eq!(texts(&filtered.channel), [amy, bob]);
    }

    #[test]
    fn another_filter_keeps_what_passes_it_too() {
        let mut chat = Channel::with_limit("x", 3);
        let mut filtered = FilteredChannel::default();
        let either = |generation, login: Option<&'static str>| {
            move |filtered: &mut FilteredChannel, chat: &Channel| {
                let rules = Rules {
                    includes: &|m| login.is_none() || m.sender.login.as_deref() == login,
                    generation,
                    thread: &|_| None,
                };
                filtered.sync(chat, &rules);
            }
        };
        let (all, mods) = (either(1, None), either(2, Some("mod")));
        for (login, text) in [("mod", "1"), ("viewer", "2"), ("mod", "3")] {
            say(&mut chat, login, text);
        }
        all(&mut filtered, &chat);
        noise(&mut chat, 2);
        all(&mut filtered, &chat);
        assert_eq!(texts(&chat), ["3", "noise 0", "noise 1"]);
        mods(&mut filtered, &chat);
        assert_eq!(texts(&filtered.channel), ["3"]);

        // It goes on from there, and back.
        noise(&mut chat, 3);
        mods(&mut filtered, &chat);
        all(&mut filtered, &chat);
        assert_eq!(texts(&filtered.channel), ["noise 0", "noise 1", "noise 2"]);
        // Another chat has nothing to do with it.
        let mut other = Channel::with_limit("y", 3);
        say(&mut other, "mod", "hello");
        all(&mut filtered, &other);
        assert_eq!(texts(&filtered.channel), ["hello"]);
        assert_eq!(filtered.channel.name, "y");
    }

    #[test]
    fn timeouts_and_deletions_reach_the_older_messages() {
        let mut chat = Channel::with_limit("x", 3);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        for text in ["one", "two", "three"] {
            say(&mut chat, "mod", text);
        }
        filter.sync(&mut filtered, &chat);
        noise(&mut chat, 2);
        filter.sync(&mut filtered, &chat);
        assert_eq!(texts(&chat), ["three", "noise 0", "noise 1"]);

        let options = ModerationOptions::default();
        assert!(!chat.delete_message("one", &options));
        assert!(chat.delete_message("three", &options));
        filter.sync(&mut filtered, &chat);
        assert_eq!(texts(&filtered.channel), ["one", "two", "three"]);
        assert_eq!(disabled(&filtered.channel), [true, false, true]);
        let deleted = filtered.channel.messages.iter().map(|m| m.deleted);
        assert_eq!(deleted.collect::<Vec<_>>(), [true, false, true]);

        let ban = |user| timeout_message(user, None, Local::now());
        chat.add_or_replace_timeout(ban("viewer"), options.stack_style);
        filter.sync(&mut filtered, &chat);
        assert_eq!(disabled(&filtered.channel), [true, false, true]);
        chat.add_or_replace_timeout(ban("mod"), options.stack_style);
        filter.sync(&mut filtered, &chat);
        assert_eq!(disabled(&filtered.channel), [true; 3]);

        // Those that come after it are fine.
        say(&mut chat, "mod", "four");
        filter.sync(&mut filtered, &chat);
        assert_eq!(disabled(&filtered.channel), [true, true, false]);
        chat.disable_all_messages();
        filter.sync(&mut filtered, &chat);
        assert_eq!(disabled(&filtered.channel), [true; 3]);
    }

    #[test]
    fn follows_a_chat_with_messages_on_disk() {
        let mut chat = Channel::with_limit("x", 60);
        chat.use_cold_storage(Some(test_pool("filtered-source")), 10);
        for i in 0..20 {
            say(&mut chat, "mod", &format!("m{i}"));
        }
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        // Everything there is, wherever it is kept.
        filter.sync(&mut filtered, &chat);
        let mut expected: Vec<String> = (0..20).map(|i| format!("m{i}")).collect();
        assert_eq!(texts(&filtered.channel), expected);
        // More than the memory holds came at once.
        for i in 20..35 {
            say(&mut chat, "mod", &format!("m{i}"));
            say(&mut chat, "viewer", "hi");
        }
        filter.sync(&mut filtered, &chat);
        expected.extend((20..35).map(|i| format!("m{i}")));
        assert_eq!(texts(&filtered.channel), expected);
        // Also when something was changed meanwhile.
        for i in 35..45 {
            say(&mut chat, "mod", &format!("m{i}"));
            say(&mut chat, "viewer", "hi");
        }
        chat.update_message(0, |m| m.similar = true);
        filter.sync(&mut filtered, &chat);
        expected.extend((35..45).map(|i| format!("m{i}")));
        assert_eq!(texts(&filtered.channel), expected);
        // Gone from the disk too.
        noise(&mut chat, 60);
        filter.sync(&mut filtered, &chat);
        assert_eq!(texts(&filtered.channel), expected);
    }

    #[test]
    fn keeps_its_older_messages_on_disk_too() {
        let mut chat = Channel::with_limit("x", 5);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        filter.sync(&mut filtered, &chat);
        let pool = test_pool("filtered");
        filtered.channel.use_cold_storage(Some(pool), 2);
        chat.set_limit(20);
        for i in 0..8 {
            say(&mut chat, "mod", &format!("m{i}"));
        }
        filter.sync(&mut filtered, &chat);
        assert_eq!(filtered.channel.messages.len(), 2);
        assert_eq!(filtered.channel.total_len(), 8);
        let options = ModerationOptions::default();
        noise(&mut chat, 20);
        chat.delete_message("m1", &options);
        filter.sync(&mut filtered, &chat);
        let mut expected = [false; 8];
        expected[1] = true;
        assert_eq!(disabled(&filtered.channel), expected);
        // However many others are deleted.
        for i in 0..300 {
            say(&mut chat, "viewer", &format!("spam {i}"));
            chat.delete_message(&format!("spam {i}"), &options);
            filter.sync(&mut filtered, &chat);
        }
        assert_eq!(disabled(&filtered.channel), expected);
        let ban = timeout_message("mod", None, Local::now());
        chat.add_or_replace_timeout(ban, options.stack_style);
        filter.sync(&mut filtered, &chat);
        assert_eq!(disabled(&filtered.channel), [true; 8]);
    }

    /// Whatever happens in the chat, the filtered one shows what passes of
    /// what is there, after what passed of what has left.
    #[test]
    fn shows_what_a_look_at_every_message_would() {
        const LIMIT: usize = 12;
        let mut state = 1_u64;
        let mut random = move |below: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) % below
        };
        let users = ["mod", "viewer", "other"];
        let passes = |m: &Message| m.timeout || m.sender.login.as_deref() == Some("mod");
        let options = ModerationOptions::default();
        for _ in 0..200 {
            let start = Local::now();
            let mut time = 0;
            let mut chat = Channel::with_limit("x", LIMIT);
            let mut filtered = FilteredChannel::default();
            // What left the chat, of what was there at some look.
            let mut left: Vec<Arc<Message>> = Vec::new();
            let mut seen: HashSet<u64> = HashSet::new();
            for step in 0..120 {
                time += 10;
                let before = chat.messages.clone();
                let user = users[random(3) as usize];
                let new = |time: i64| {
                    let id = format!("{step} {time}");
                    let mut m = crate::cold::tests::chat(user, &id, &id);
                    m.time = start + Duration::seconds(time);
                    m
                };
                let what = random(10);
                match what {
                    0 => {
                        let now = start + Duration::seconds(time);
                        chat.add_or_replace_timeout(
                            timeout_message(user, Some(1), now),
                            options.stack_style,
                        );
                    }
                    1 => {
                        let i = random(LIMIT as u64) as usize;
                        if let Some(id) = before.get(i).and_then(|m| m.id.clone()) {
                            chat.delete_message(&id.to_string(), &options);
                        }
                    }
                    2 => {
                        let i = random(LIMIT as u64) as usize;
                        if i < before.len() {
                            chat.update_message(i, |m| m.similar = !m.similar);
                        }
                    }
                    3 => {
                        let back = random(80) as i64;
                        chat.fill_in_missing_messages(vec![new(time - back)]);
                    }
                    _ => chat.push(new(time)),
                }
                let here: HashSet<u64> = chat.messages.iter().map(|m| m.seq).collect();
                let full = before.len() == LIMIT && chat.messages.len() == LIMIT;
                // The oldest line can be a timeout that was replaced.
                let newest = before.iter().map(|m| m.seq).max();
                let replaced = what == 0 && Some(chat.messages[0].seq) > newest;
                let gone = before.iter().take_while(|m| !here.contains(&m.seq));
                let gone = gone.filter(|_| full && !replaced);
                left.extend(gone.filter(|m| passes(m) && seen.contains(&m.seq)).cloned());
                if random(3) == 0 {
                    continue;
                }
                seen.extend(here);
                let rules = Rules {
                    includes: &passes,
                    generation: 0,
                    thread: &|_| None,
                };
                filtered.sync(&chat, &rules);
                let shown = chat.messages.iter().filter(|m| passes(m));
                let expected: Vec<u64> = left.iter().chain(shown).map(|m| m.seq).collect();
                let skip = expected.len().saturating_sub(LIMIT);
                let seqs: Vec<u64> = filtered.channel.messages.iter().map(|m| m.seq).collect();
                assert_eq!(seqs, expected[skip..], "step {step}");
                for m in &filtered.channel.messages {
                    let original = chat.messages.iter().find(|o| o.seq == m.seq);
                    assert!(original.is_none_or(|original| Arc::ptr_eq(original, m)));
                }
            }
        }
    }

    #[test]
    fn replies_keep_their_thread() {
        let mut chat = Channel::with_limit("x", 3);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        say(&mut chat, "viewer", "question");
        let root = Arc::clone(&chat.messages[0]);
        let thread = chat.get_or_create_thread(&root).unwrap().clone();
        let mut reply = crate::cold::tests::chat("mod", "answer", "answer");
        let context = Reply::from_message(&thread.root_id, &thread.root_id, &root);
        reply.reply = Some(Box::new(context));
        chat.push(reply);
        filter.sync(&mut filtered, &chat);
        noise(&mut chat, 3);
        filter.sync(&mut filtered, &chat);
        assert!(chat.threads.is_empty());
        let reply = Arc::clone(&filtered.channel.messages[0]);
        let thread = filtered.channel.thread_of(&reply).unwrap();
        assert_eq!(&*thread.root.text, "question");
        // And let go of it with the reply.
        for i in 0..3 {
            say(&mut chat, "mod", &format!("m{i}"));
        }
        filter.sync(&mut filtered, &chat);
        assert!(filtered.channel.threads.is_empty());
    }

    #[test]
    fn filters_merged_chats() {
        let mut a = Channel::with_limit("a", 3);
        let mut b = Channel::with_limit("b", 3);
        let mut merged = MultiChannel::new(vec!["a".into(), "b".into()], IndicatorMode::None, 0);
        merged.channel.set_limit(3);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        let mut sync = |a: &Channel, b: &Channel| {
            merged.sync(|name| [a, b].into_iter().find(|c| c.name == name));
            filter.sync(&mut filtered, &merged.channel);
            (texts(&filtered.channel), disabled(&filtered.channel))
        };
        say(&mut a, "mod", "a1");
        say(&mut b, "mod", "b1");
        sync(&a, &b);
        noise(&mut a, 3);
        assert_eq!(sync(&a, &b).0, ["a1", "b1"]);
        // The one with that name in the other chat isn't banned.
        let ban = timeout_message("mod", None, Local::now());
        a.add_or_replace_timeout(ban, TimeoutStackStyle::default());
        assert_eq!(sync(&a, &b).1, [true, false]);
        // A change that merges them again.
        b.update_message(0, |m| m.deleted = true);
        say(&mut b, "mod", "b2");
        assert_eq!(sync(&a, &b).0, ["a1", "b1", "b2"]);
        b.delete_message("b1", &ModerationOptions::default());
        b.update_message(0, |m| m.similar = true);
        assert_eq!(sync(&a, &b).1, [true, true, false]);
    }
    /// A message of `login` sent `tenths` of a second into the test.
    fn sent(login: &str, text: &str, tenths: i64) -> Message {
        let start = Local.with_ymd_and_hms(2024, 1, 1, 12, 0, 0).unwrap();
        let mut m = chat(login, text, text);
        m.time = start + Duration::milliseconds(tenths * 100);
        m
    }

    /// Two chats in one split, the filter looking at the merged one.
    struct Merged {
        merged: MultiChannel,
        filtered: FilteredChannel,
        filter: Filter,
    }

    impl Merged {
        fn new(limit: usize) -> Self {
            let children = vec!["a".into(), "kick:b".into()];
            let mut merged = MultiChannel::new(children, IndicatorMode::None, 0);
            merged.channel.set_limit(limit);
            let filtered = FilteredChannel::default();
            let filter = Filter::by("mod");
            Self {
                merged,
                filtered,
                filter,
            }
        }

        fn sync(&mut self, a: &Channel, b: &Channel) -> Vec<String> {
            let chats = [a, b];
            self.merged
                .sync(|name| chats.into_iter().find(|c| c.name == name));
            self.filter.sync(&mut self.filtered, &self.merged.channel);
            texts(&self.filtered.channel)
        }
    }

    /// Kick tells whole seconds, so its messages can go before ones that
    /// were there first when the chats are merged again.
    #[test]
    fn merged_chats_that_are_sorted_again_lose_nothing() {
        let mut a = Channel::with_limit("a", 6);
        let mut b = Channel::with_limit("kick:b", 6);
        let mut split = Merged::new(6);
        let again = |a: &mut Channel| {
            let now = sent("", "", 9).time;
            let line = timeout_message("amy", Some(1), now);
            a.add_or_replace_timeout(line, TimeoutStackStyle::default());
        };
        for (text, tenths) in [("a0", 2), ("a1", 4), ("a2", 6)] {
            a.push(sent("mod", text, tenths));
        }
        split.sync(&a, &b);
        b.push(sent("mod", "b0", 0));
        a.push(sent("viewer", "hi", 7));
        a.push(sent("viewer", "hey", 8));
        assert_eq!(split.sync(&a, &b), ["a0", "a1", "a2", "b0"]);
        again(&mut a);
        assert_eq!(split.sync(&a, &b), ["a0", "a1", "a2", "b0"]);
        again(&mut a);
        assert_eq!(split.sync(&a, &b), ["a0", "a1", "a2", "b0"]);
        // As the newest six are all in chat `a`, it left the merged one.
        assert!(!texts(&split.merged.channel).contains(&"b0".to_owned()));
        // What went is there again.
        split.merged.channel.set_limit(12);
        again(&mut a);
        assert_eq!(split.sync(&a, &b), ["b0", "a0", "a1", "a2"]);
        assert!(texts(&split.merged.channel).contains(&"b0".to_owned()));
        let mut asked = split.filter.asked();
        asked.retain(|m| !m.starts_with("amy"));
        assert_eq!(asked, ["a0", "a1", "a2", "b0", "hi", "hey"]);
    }

    /// A quiet chat's message left the merged one long ago when it changes.
    #[test]
    fn merged_chats_keep_what_only_one_chat_still_has() {
        let mut a = Channel::with_limit("a", 6);
        let mut b = Channel::with_limit("kick:b", 6);
        let mut split = Merged::new(6);
        b.push(sent("mod", "b0", 0));
        split.sync(&a, &b);
        noise(&mut a, 6);
        assert_eq!(split.sync(&a, &b), ["b0"]);
        b.replace_at(0, sent("mod", "b0 with an emote", 0));
        assert_eq!(split.sync(&a, &b), ["b0"]);
        // One that the merged chat has is replaced.
        b.push(sent("mod", "b1", 1_000_000_000));
        assert_eq!(split.sync(&a, &b), ["b0", "b1"]);
        b.replace_at(1, sent("mod", "b1 with an emote", 1_000_000_000));
        assert_eq!(split.sync(&a, &b), ["b0", "b1 with an emote"]);
    }

    /// What comes back into a merged chat keeps its place between messages
    /// that are gone from it for good.
    #[test]
    fn merged_chats_keep_the_order_of_what_comes_back() {
        let mut a = Channel::with_limit("a", 3);
        let mut b = Channel::with_limit("kick:b", 3);
        let mut split = Merged::new(3);
        a.push(sent("mod", "a1", 0));
        split.sync(&a, &b);
        b.push(sent("mod", "b1", 10));
        split.sync(&a, &b);
        a.push(sent("mod", "a2", 20));
        split.sync(&a, &b);
        for i in 0..3 {
            a.push(sent("viewer", "hi", 30 + i));
        }
        assert_eq!(split.sync(&a, &b), ["a1", "b1", "a2"]);
        for channel in [&mut a, &mut b, &mut split.merged.channel] {
            channel.set_limit(10);
        }
        for _ in 0..3 {
            a.update_message(0, |m| m.similar = !m.similar);
            assert_eq!(split.sync(&a, &b), ["a1", "b1", "a2"]);
            assert_eq!(split.merged.channel.messages.len(), 4);
        }
        // It is still the chat's.
        b.update_message(0, |m| m.deleted = true);
        assert_eq!(split.sync(&a, &b), ["a1", "b1", "a2"]);
        assert!(split.filtered.channel.messages[1].deleted);
    }

    /// A larger scrollback brings back what had left a merged chat.
    #[test]
    fn merged_chats_show_what_comes_back_once() {
        let mut a = Channel::with_limit("a", 12);
        let mut b = Channel::with_limit("kick:b", 12);
        let mut split = Merged::new(6);
        for i in 0..6 {
            a.push(sent("mod", &format!("a{i}"), i * 2));
            b.push(sent("mod", &format!("b{i}"), i * 2 + 1));
            split.sync(&a, &b);
        }
        let line = |a: &mut Channel| {
            let now = sent("", "", 20).time;
            let line = timeout_message("amy", Some(1), now);
            a.add_or_replace_timeout(line, TimeoutStackStyle::default());
        };
        line(&mut a);
        split.sync(&a, &b);
        split.merged.channel.set_limit(12);
        line(&mut a);
        let expected = [
            "b0", "a1", "b1", "a2", "b2", "a3", "b3", "a4", "b4", "a5", "b5",
        ];
        assert_eq!(split.sync(&a, &b), expected);
    }

    /// A reconnect's history can bring back messages that had left, under
    /// another number, and not at the start of the chat.
    #[test]
    fn history_that_was_there_before_shows_once() {
        let mut source = Channel::with_limit("x", 8);
        let mut filtered = FilteredChannel::default();
        let filter = Filter::by("mod");
        let login = |i: i64| if i < 3 { "mod" } else { "viewer" };
        for i in 0..3 {
            source.push(sent(login(i), &format!("m{i}"), i));
        }
        filter.sync(&mut filtered, &source);
        source.set_limit(5);
        source.push(Message::system("Disconnected"));
        for i in 4..8 {
            source.push(sent(login(i), &format!("m{i}"), i));
        }
        filter.sync(&mut filtered, &source);
        assert_eq!(texts(&filtered.channel), ["m0", "m1", "m2"]);
        filter.asked();
        source.set_limit(20);
        let history = (0..8).map(|i| {
            let mut m = sent(login(i), &format!("m{i}"), i);
            m.history = true;
            m
        });
        source.fill_in_missing_messages(history.collect());
        filter.sync(&mut filtered, &source);
        assert_eq!(texts(&source).len(), 9);
        assert_eq!(texts(&filtered.channel), ["m0", "m1", "m2"]);
        assert_eq!(filter.asked(), ["m3"]);
    }

    /// Whatever happens in two merged chats, a message that was shown only
    /// goes when it is replaced or to make room, and none shows twice.
    #[test]
    fn merged_chats_keep_every_message_that_passed() {
        const LIMIT: usize = 12;
        let mut state = 7_u64;
        let mut random = move |below: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) % below
        };
        let passes = |m: &Message| m.timeout || m.sender.login.as_deref() == Some("mod");
        let numbers = |c: &Channel| c.messages.iter().map(|m| m.seq).collect::<Vec<_>>();
        for round in 0..200 {
            let mut chats = [
                Channel::with_limit("a", LIMIT),
                Channel::with_limit("kick:b", LIMIT),
            ];
            let mut split = Merged::new(LIMIT);
            // Every message that was in the merged chat.
            let mut offered: HashSet<u64> = HashSet::new();
            for step in 0..150 {
                let busy = usize::from(random(10) < 3);
                let chat = &mut chats[busy];
                let before = numbers(chat);
                // Kick's times are whole seconds.
                let time = if busy == 1 { step / 10 * 10 } else { step };
                let user = ["mod", "viewer", "other"][random(3) as usize];
                let structure = chat.message_log().structure;
                let mut updated = false;
                match random(10) {
                    0 => {
                        let line = timeout_message(user, Some(1), sent("", "", time).time);
                        chat.add_or_replace_timeout(line, TimeoutStackStyle::default());
                    }
                    1 => {
                        let i = random(LIMIT as u64) as usize;
                        if i < before.len() {
                            chat.update_message(i, |m| m.similar = !m.similar);
                            updated = true;
                        }
                    }
                    2 => {
                        // An emote in it is known now.
                        let i = random(LIMIT as u64) as usize;
                        if let Some(old) = chat.messages.get(i) {
                            chat.replace_at(i, Message::clone(old));
                        }
                    }
                    _ => chat.push(sent(user, &format!("{step}"), time)),
                }
                let mut replaced = None;
                if !updated && chat.message_log().structure != structure {
                    let here = numbers(chat);
                    let old = before.iter().copied().find(|n| !here.contains(n));
                    replaced = old.zip(here.into_iter().max());
                }
                let shown = numbers(&split.filtered.channel);
                let [a, b] = &chats;
                split
                    .merged
                    .sync(|name| [a, b].into_iter().find(|c| c.name == name));
                let rules = Rules {
                    includes: &passes,
                    generation: 0,
                    thread: &|_| None,
                };
                split.filtered.sync(&split.merged.channel, &rules);
                let now = numbers(&split.filtered.channel);
                let all: HashSet<u64> = now.iter().copied().collect();
                let what = format!("round {round} step {step}: {shown:?} then {now:?}");
                assert_eq!(all.len(), now.len(), "twice: {what}");
                let merged = split.merged.channel.messages.iter();
                let there: Vec<u64> = merged.filter(|m| passes(m)).map(|m| m.seq).collect();
                let both = |list: &[u64], other: &[u64]| -> Vec<u64> {
                    let both = list.iter().filter(|n| other.contains(n));
                    both.copied().collect()
                };
                assert_eq!(both(&now, &there), both(&there, &now), "order: {what}");
                // A replacement can be too old to be in the merged chat.
                let replaced = replaced.filter(|(_, by)| there.contains(by));
                let replaced = replaced.map(|(old, _)| old);
                let new = there.iter().filter(|n| offered.insert(**n));
                let kept: HashSet<u64> = shown.iter().chain(new).copied().collect();
                let kept = kept.iter().filter(|n| Some(**n) != replaced);
                assert!(now.len() >= kept.clone().count().min(LIMIT), "lost: {what}");
                if now.len() < LIMIT {
                    assert!(kept.clone().all(|n| all.contains(n)), "lost: {what}");
                }
                let from = |n: &u64| shown.contains(n) || there.contains(n);
                assert!(now.iter().all(from), "unknown: {what}");
                assert!(!now.iter().any(|n| Some(*n) == replaced), "old: {what}");
            }
        }
    }
}
