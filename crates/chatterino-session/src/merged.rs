//! Splits that show something else than one chat's messages: those that
//! merge several chats, on any site, and those with filters. The messages
//! they show, and which of the chats a message is from.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use chatterino_core::filtered_channel::{FilteredChannel, Rules};
use chatterino_core::layout::{Split, SplitId, WindowLayout};
use chatterino_core::multi_channel::{Marks, MultiChannel, merged_name};
use chatterino_core::platform::Platform;
use chatterino_core::tab_highlight::{Source, Tab, TabHighlights};
use chatterino_core::{Channel, ChatState, Message, search};

use crate::split_filters::FilterRules;
use crate::split_menu::split_channel_name;

/// The chats a multi-channel split merges; empty for other splits.
fn children(split: &Split) -> Vec<String> {
    split
        .multi
        .iter()
        .filter(|_| split.kind == "multi")
        .flat_map(|multi| &multi.children)
        .map(|child| Channel::normalize_name(child))
        .filter(|child| !child.is_empty())
        .collect()
}

/// The channel whose messages `split` shows: like [`split_channel_name`],
/// but the merged channel of a multi-channel split. [`MergedChats::shown`]
/// finds it.
pub fn shown_channel_name(split: &Split) -> Option<String> {
    let children = children(split);
    if children.is_empty() {
        return split_channel_name(split);
    }
    Some(merged_name(&children))
}

/// How a multi-channel split marks where its messages are from; `None` for
/// other splits.
pub fn marks(split: &Split) -> Option<Marks> {
    let spec = split.multi.as_ref().filter(|_| split.kind == "multi")?;
    Some(Marks {
        mode: spec.indicator,
        context: split_channel_name(split).map_or(Platform::Twitch, |name| Platform::of(&name)),
    })
}

/// Whether `split` shows one or more chats, not a list of messages from all
/// of them like the mentions.
fn shows_chats(split: &Split) -> bool {
    split.kind == "multi" || split.chat_channel().is_some()
}

/// Whether a multi-channel split merges the chats of several sites. Those of
/// one streamer often have the same name.
pub fn mixes_sites(split: &Split) -> bool {
    let children = children(split);
    let mut sites = children.iter().map(|name| Platform::of(name));
    let first = sites.next();
    sites.any(|site| Some(site) != first)
}

/// The chat that the names in `split`'s lines without a chat of their own
/// belong to, such as whispers and lists of moderators. Those are all from
/// Twitch: on another site the same name is someone else.
pub fn chat_of_names(split: &Split) -> Option<String> {
    let twitch = |name: &String| Platform::of(name) == Platform::Twitch;
    let context = split_channel_name(split);
    let other = || children(split).into_iter().find(twitch);
    context.clone().filter(twitch).or_else(other).or(context)
}

/// Makes the chat named `channel` the one a multi-channel split sends to.
/// Returns whether that changed anything.
pub fn set_context(split: &mut Split, channel: &str) -> bool {
    if split.kind != "multi" {
        return false;
    }
    let Some(spec) = &mut split.multi else {
        return false;
    };
    let found = spec
        .children
        .iter()
        .position(|child| Channel::normalize_name(child) == channel);
    match found {
        Some(index) if index != spec.active => {
            spec.active = index;
            true
        }
        _ => false,
    }
}

/// What a search of some splits goes through (`SearchPopup::addChannel`).
#[derive(Clone)]
pub struct Searched<'a> {
    /// The first of the splits.
    pub split: SplitId,
    /// The chats the messages are from.
    pub names: Vec<String>,
    /// Hold the messages, on disk too: of a split with filters only those
    /// they let through.
    pub channels: Vec<&'a Channel>,
}

impl Searched<'_> {
    /// Whether the messages are those of one chat, so they are in the order
    /// of their numbers.
    pub fn one_chat(&self) -> bool {
        self.names.len() == 1 && self.channels.len() == 1
    }

    /// `SearchPopup::buildSnapshot`, with what is on disk.
    pub fn snapshot(&self) -> Vec<Arc<Message>> {
        let messages = self.channels.iter().map(|channel| {
            let mut all = Vec::with_capacity(channel.total_len());
            channel.for_each_message(&mut |m| all.push(Arc::clone(m)));
            all
        });
        let messages: Vec<Vec<Arc<Message>>> = messages.collect();
        let sources: Vec<&[Arc<Message>]> = messages.iter().map(Vec::as_slice).collect();
        search::snapshot(&sources)
    }
}

/// The messages of the open splits that show something else than one chat's:
/// the merged channels of the multi-channel splits, and what the splits with
/// filters show.
#[derive(Debug, Default)]
pub struct MergedChats {
    /// By name. Splits that merge the same chats share one.
    chats: HashMap<String, MultiChannel>,
    /// What passed the filters of the splits that have some.
    filtered: HashMap<SplitId, FilteredChannel>,
}

impl MergedChats {
    /// Brings everything up to date with the chats, and forgets what no
    /// split shows any more. `splits` are all there are, hidden ones too:
    /// what a filter lets through has to be picked up before the chat moves
    /// on.
    pub fn sync<'a>(
        &mut self,
        splits: impl IntoIterator<Item = &'a Split>,
        state: &ChatState,
        rules: FilterRules<'_>,
    ) {
        let splits: Vec<&Split> = splits.into_iter().collect();
        let mut wanted: HashMap<String, Vec<String>> = HashMap::new();
        for split in &splits {
            let children = children(split);
            if !children.is_empty() {
                wanted.entry(merged_name(&children)).or_insert(children);
            }
        }
        self.chats.retain(|name, _| wanted.contains_key(name));
        for (name, children) in wanted {
            let merged = self
                .chats
                .entry(name)
                .or_insert_with(|| MultiChannel::new(children, Default::default(), 0));
            merged.channel.set_limit(state.scrollback_limit());
            merged.sync(|child| state.channel(child));
        }

        let mut filtered = HashSet::new();
        for split in splits {
            if !split.filters.is_empty() && filtered.insert(split.id) {
                self.filter(split, state, rules);
            }
        }
        self.filtered.retain(|id, _| filtered.contains(id));
    }

    /// Catches up with what passes the filters of `split`.
    fn filter(&mut self, split: &Split, state: &ChatState, rules: FilterRules<'_>) {
        let merged = self.chats.get(&merged_name(&children(split)));
        let context = split_channel_name(split).and_then(|name| state.channel(&name));
        let Some(source) = merged.map(|merged| &merged.channel).or(context) else {
            return;
        };
        // A merged chat filters with its context's live status.
        let live = context.is_some_and(|channel| channel.live.status.live);
        let own_chat = |msg: &Message| {
            let name = merged.and_then(|merged| merged.channel_of(msg));
            name.map_or(Some(source), |name| state.channel(name))
        };
        let rules = Rules {
            includes: &|msg| rules.passes(&split.filters, live, msg, state),
            generation: rules.generation(&split.filters, state),
            thread: &|msg| own_chat(msg)?.thread_of(msg).cloned(),
        };
        // A split popped out into a window of its own is a new one: it goes
        // on with what the other had.
        if !self.filtered.contains_key(&split.id) {
            let mut others = self.filtered.values();
            let same = others.find(|other| other.follows(source, rules.generation));
            let start = same.cloned().unwrap_or_default();
            self.filtered.insert(split.id, start);
        }
        if let Some(filtered) = self.filtered.get_mut(&split.id) {
            filtered.sync(source, &rules);
        }
    }

    /// The messages `split` shows, if those aren't just its channel's: what
    /// passed its filters, or else the merged chats.
    fn of(&self, split: &Split) -> Option<&Channel> {
        self.kept(split).or_else(|| {
            let merged = self.chats.get(&merged_name(&children(split)))?;
            Some(&merged.channel)
        })
    }

    /// The channel whose messages `split` shows.
    pub fn shown<'a>(&'a self, split: &Split, state: &'a ChatState) -> Option<&'a Channel> {
        self.of(split)
            .or_else(|| state.channel(&split_channel_name(split)?))
    }

    /// The messages that Ctrl+Up and Ctrl+Down go through to pick one to
    /// reply to in `split` (`ChannelView::navigateReplyTarget`), and the
    /// channel with their threads: what the split shows, in a multi-channel
    /// split of the chat it sends to. `None` where nobody can reply.
    pub fn repliable<'a>(
        &'a self,
        split: &Split,
        state: &'a ChatState,
    ) -> Option<(Vec<&'a Message>, &'a Channel)> {
        let context = split_channel_name(split)?;
        let chat = state.channel(&context).filter(|c| !c.is_special())?;
        let kept = self.kept(split);
        let merged = kept.and_then(|_| self.chats.get(&merged_name(&children(split))));
        let here = |m: &&Message| merged.is_none_or(|of| of.channel_of(m) == Some(&*context));
        let shown = kept.unwrap_or(chat);
        let messages = shown.messages.iter().map(|m| &**m);
        Some((messages.filter(here).collect(), shown))
    }

    /// The split to show message `id` in (`WindowManager::scrollToMessage`):
    /// `from`, where that was asked for, or else the first of `splits` that
    /// has it. Lists of messages from every chat, like the mentions, don't
    /// count. `seq` is the message's number, if known: it finds one that is
    /// only on disk, which takes a read there.
    pub fn split_with_message<'a>(
        &self,
        from: SplitId,
        splits: impl IntoIterator<Item = &'a Split>,
        state: &ChatState,
        id: &str,
        seq: Option<u64>,
    ) -> Option<SplitId> {
        let has_it = |split: &&Split| {
            let shown = || {
                let channel = self.shown(split, state)?;
                let on_disk = || channel.message_by_seq(seq?);
                channel.find_message(id).or_else(on_disk)
            };
            shows_chats(split) && shown().is_some()
        };
        let mut found = splits.into_iter().filter(has_it).peekable();
        let first = found.peek().map(|split| split.id);
        found.map(|split| split.id).find(|id| *id == from).or(first)
    }

    /// The split that a link to message `id` in the lines of `from` leads to
    /// (`ChannelView::scrollToMessageId`): `from` itself, if it shows the
    /// message. Only lists of messages from every chat lead to other ones.
    /// `seq` is as in [`Self::split_with_message`].
    pub fn split_of_link<'a>(
        &self,
        from: SplitId,
        splits: impl IntoIterator<Item = &'a Split>,
        state: &ChatState,
        id: &str,
        seq: Option<u64>,
    ) -> Option<SplitId> {
        let splits: Vec<&Split> = splits.into_iter().collect();
        let stays = splits.iter().any(|s| s.id == from && shows_chats(s));
        let splits = splits.into_iter().filter(|s| !stays || s.id == from);
        self.split_with_message(from, splits, state, id, seq)
    }

    /// What passed the filters of `split`, if it has some. Its messages can
    /// be older than those of the chats they are from.
    fn kept(&self, split: &Split) -> Option<&Channel> {
        let filtered = self.filtered.get(&split.id)?;
        (!split.filters.is_empty()).then_some(&filtered.channel)
    }

    /// The chat an action on message `id` of `split` is about: in a
    /// multi-channel split the one that holds it, or a thread it started
    /// (`ChannelView::inferChannel`).
    pub fn message_channel(&self, split: &Split, state: &ChatState, id: &str) -> Option<String> {
        let children = children(split);
        let holds = |name: &&String| {
            state
                .channel(name)
                .is_some_and(|channel| message_or_root(channel, id).is_some())
        };
        // One its chat has no more, or only on disk, says where it is from.
        let from = || {
            let shown = message_or_root(self.of(split)?, id)?;
            let from = Channel::normalize_name(&shown.channel);
            children.iter().find(|name| **name == from)
        };
        children
            .iter()
            .find(holds)
            .or_else(from)
            .cloned()
            .or_else(|| split_channel_name(split))
    }

    /// The message `id`, or the thread's root with that id, from
    /// [`Self::message_channel`], or as `split` still shows it.
    pub fn message(&self, split: &Split, state: &ChatState, id: &str) -> Option<Arc<Message>> {
        let own = self.message_channel(split, state, id);
        own.and_then(|name| message_or_root(state.channel(&name)?, id))
            .or_else(|| message_or_root(self.of(split)?, id))
    }

    /// The root of the thread `root_id`, from the chat `channel` or as
    /// `split` still shows a reply in it.
    pub fn thread_root(
        &self,
        split: SplitId,
        channel: &Channel,
        root_id: &str,
    ) -> Option<Arc<Message>> {
        let kept = || self.filtered.get(&split)?.channel.threads.get(root_id);
        let thread = channel.threads.get(root_id).or_else(kept)?;
        Some(Arc::clone(&thread.root))
    }

    /// [`Channel::thread_messages`] with the replies that only `split` still
    /// shows.
    pub fn thread_messages(
        &self,
        split: SplitId,
        channel: &Channel,
        root: &Arc<Message>,
        root_id: &str,
    ) -> Vec<Arc<Message>> {
        let mut messages = channel.thread_messages(root, root_id);
        if let Some(kept) = self.filtered.get(&split) {
            let there: HashSet<u64> = messages.iter().map(|m| m.seq).collect();
            let gone = |m: &&Arc<Message>| !there.contains(&m.seq);
            let older: Vec<_> = kept
                .channel
                .thread_replies(root_id)
                .filter(gone)
                .cloned()
                .collect();
            messages.splice(1..1, older);
        }
        messages
    }

    /// Marks the tabs that aren't selected for what their splits got since
    /// the last time (`ChannelView::tabHighlightRequested`): with filters
    /// that is only what passes them. `held`: a split that is being dragged
    /// is in no tab.
    pub fn mark_tabs(
        &self,
        highlights: &mut TabHighlights,
        layout: &WindowLayout,
        held: Option<SplitId>,
        state: &ChatState,
        highlight_mentions: bool,
    ) {
        let tabs = layout.windows.iter().flat_map(|window| &window.tabs);
        let tabs = tabs.map(|tab| Tab {
            id: tab.uid.0,
            selected: tab.selected,
            highlights_enabled: tab.highlights_enabled,
            sources: (tab.splits.without(held).splits().into_iter())
                .flat_map(|split| self.sources(split, state))
                .collect(),
        });
        highlights.update(&tabs.collect::<Vec<_>>(), highlight_mentions);
    }

    /// What `split` shows messages from: its chats, or what passes its
    /// filters.
    fn sources<'a>(&'a self, split: &Split, state: &'a ChatState) -> Vec<Source<'a>> {
        if !split.filters.is_empty() {
            let mut name = shown_channel_name(split).unwrap_or_default();
            let filters: BTreeSet<&String> = split.filters.iter().collect();
            for id in filters {
                name.push('\n');
                name.push_str(id);
            }
            let channel = self.kept(split);
            return vec![Source { name, channel }];
        }
        let mut names = children(split);
        if names.is_empty() {
            names.extend(split_channel_name(split));
        }
        let sources = names.into_iter().map(|name| Source {
            channel: state.channel(&name),
            name,
        });
        sources.collect()
    }

    /// What to search for `splits`: what each shows, or every chat of a
    /// multi-channel split without filters. `None` without any chat.
    pub fn searched<'a>(
        &'a self,
        splits: impl IntoIterator<Item = &'a Split>,
        state: &'a ChatState,
    ) -> Option<Searched<'a>> {
        let mut searched: Option<Searched<'a>> = None;
        let mut add = |split, name: String, channel: &'a Channel| {
            let searched = searched.get_or_insert_with(|| Searched {
                split,
                names: Vec::new(),
                channels: Vec::new(),
            });
            if !searched.names.contains(&name) {
                searched.names.push(name);
            }
            if !searched.channels.iter().any(|c| std::ptr::eq(*c, channel)) {
                searched.channels.push(channel);
            }
        };
        for split in splits {
            let mut names = children(split);
            if names.is_empty() {
                names.extend(split_channel_name(split));
            }
            let kept = self.kept(split);
            for name in names {
                if let Some(channel) = kept.or_else(|| state.channel(&name)) {
                    add(split.id, name, channel);
                }
            }
        }
        // Of a message in two of them the first one's copy is searched. The
        // mentions have copies of their own, which no chat knows by number.
        if let Some(searched) = &mut searched {
            searched
                .channels
                .sort_by_key(|channel| channel.is_special());
        }
        searched
    }
}

/// The message with this id in `channel`, or the start of a thread that it
/// has replies of.
fn message_or_root(channel: &Channel, id: &str) -> Option<Arc<Message>> {
    let root = || Some(Arc::clone(&channel.threads.get(id)?.root));
    channel.find_message(id).or_else(root)
}

#[cfg(test)]
mod tests {
    use chatterino_core::MessageKind;
    use chatterino_core::filters::FilterRecord;
    use chatterino_core::layout::{MultiSpec, Node, SplitTree, Tab, Window};
    use chatterino_core::multi_channel::IndicatorMode;
    use chatterino_core::tab_highlight::HighlightState;
    use chatterino_core::threads::Reply;

    use super::*;

    const NO_RULES: FilterRules<'static> = FilterRules {
        records: &[],
        exclude_self: false,
        me: None,
    };

    fn split(id: u64, children: &[&str], active: usize) -> Split {
        let spec = MultiSpec {
            children: children.iter().map(|c| (*c).to_owned()).collect(),
            indicator: IndicatorMode::default(),
            active,
        };
        Split::multi(id, spec)
    }

    #[test]
    fn names_without_a_chat_are_from_twitch() {
        let mixed = split(1, &["youtube:@early", "early"], 0);
        assert!(mixes_sites(&mixed));
        assert_eq!(chat_of_names(&mixed).as_deref(), Some("early"));
        let twitch = split(2, &["a", "b"], 1);
        assert!(!mixes_sites(&twitch));
        assert_eq!(chat_of_names(&twitch).as_deref(), Some("b"));
        assert_eq!(chat_of_names(&Split::chat(3, "c")).as_deref(), Some("c"));
    }

    fn say(state: &mut ChatState, channel: &str, id: &str) {
        let mut message = Message::system(id);
        message.id = Some(id.into());
        message.channel = channel.into();
        state.channel_mut(channel).unwrap().push(message);
    }

    fn texts(channel: &Channel) -> Vec<String> {
        channel
            .messages
            .iter()
            .map(|m| m.text.to_string())
            .collect()
    }

    #[test]
    fn chats_on_two_sites_share_a_split() {
        let mut state = ChatState::default();
        state.open("early");
        state.open("youtube:@early");
        let both = split(1, &["early", "youtube:@early"], 0);
        let same = split(2, &["youtube:@early", "early"], 0);
        let mut merged = MergedChats::default();
        say(&mut state, "early", "one");
        merged.sync([&both, &same], &state, NO_RULES);
        say(&mut state, "youtube:@early", "two");
        merged.sync([&both, &same], &state, NO_RULES);

        let name = shown_channel_name(&both).unwrap();
        assert_eq!(shown_channel_name(&same).as_ref(), Some(&name));
        assert_eq!(merged.chats.len(), 1);
        assert_eq!(texts(merged.of(&both).unwrap()), ["one", "two"]);
        assert_eq!(texts(merged.shown(&same, &state).unwrap()), ["one", "two"]);

        // Actions go to the message's own chat, else to the context.
        assert_eq!(split_channel_name(&both).as_deref(), Some("early"));
        let of = |id| merged.message_channel(&both, &state, id);
        assert_eq!(of("two").as_deref(), Some("youtube:@early"));
        assert_eq!(of("gone").as_deref(), Some("early"));

        merged.sync([], &state, NO_RULES);
        assert!(merged.chats.is_empty());
    }

    #[test]
    fn other_splits_show_their_own_channel() {
        let mut state = ChatState::default();
        state.open("early");
        let chat = Split::chat(1, "early");
        let merged = MergedChats::default();
        assert_eq!(shown_channel_name(&chat).as_deref(), Some("early"));
        assert_eq!(merged.shown(&chat, &state).unwrap().name, "early");
        assert!(merged.of(&chat).is_none());
        assert_eq!(marks(&chat), None);
        // Nothing picked yet.
        let empty = split(2, &[], 0);
        assert_eq!(shown_channel_name(&empty), None);
        assert!(merged.of(&empty).is_none());
    }

    /// Two filters: messages with "keep" in them, and any when live.
    fn records() -> [FilterRecord; 2] {
        [
            FilterRecord::with_id("keep", r#"message.content contains "keep""#, "keep"),
            FilterRecord::with_id("live", "channel.live", "live"),
        ]
    }

    fn rules(records: &[FilterRecord]) -> FilterRules<'_> {
        assert!(records.iter().all(FilterRecord::valid));
        FilterRules {
            records,
            ..NO_RULES
        }
    }

    fn with_filter(mut split: Split, id: &str) -> Split {
        split.filters = vec![id.to_owned()];
        split
    }

    /// Fills the chat up with other messages.
    fn move_on(state: &mut ChatState, channel: &str) {
        for i in 0..state.scrollback_limit() {
            say(state, channel, &format!("noise {channel} {i}"));
        }
    }

    #[test]
    fn a_filtered_split_keeps_its_messages() {
        let mut state = ChatState::default();
        state.set_scrollback_limit(10);
        state.open("early");
        let plain = Split::chat(1, "early");
        let filtered = with_filter(Split::chat(2, "early"), "keep");
        let records = records();
        let mut merged = MergedChats::default();
        say(&mut state, "early", "keep 1");
        say(&mut state, "early", "hi");
        merged.sync([&plain, &filtered], &state, rules(&records));
        assert!(merged.of(&plain).is_none());
        assert_eq!(texts(merged.of(&filtered).unwrap()), ["keep 1"]);
        move_on(&mut state, "early");
        merged.sync([&plain, &filtered], &state, rules(&records));
        say(&mut state, "early", "keep 2");
        merged.sync([&plain, &filtered], &state, rules(&records));
        assert_eq!(texts(merged.of(&filtered).unwrap()), ["keep 1", "keep 2"]);
        assert!(
            state
                .channel("early")
                .unwrap()
                .find_message("keep 1")
                .is_none()
        );

        // Its messages can still be acted on.
        let of = |split, id| {
            merged
                .message(split, &state, id)
                .map(|m| m.text.to_string())
        };
        assert_eq!(of(&filtered, "keep 1").as_deref(), Some("keep 1"));
        assert_eq!(of(&plain, "keep 1"), None);
        assert_eq!(of(&plain, "keep 2").as_deref(), Some("keep 2"));
        let repliable = |split| merged.repliable(split, &state).unwrap().0.len();
        assert_eq!((repliable(&plain), repliable(&filtered)), (10, 2));

        // Popping the split out copies it; the copy shows the same.
        let mut copy = filtered.clone();
        copy.id = 3;
        merged.sync([&plain, &filtered, &copy], &state, rules(&records));
        merged.sync([&plain, &copy], &state, rules(&records));
        assert_eq!(texts(merged.of(&copy).unwrap()), ["keep 1", "keep 2"]);

        // Without its filters it shows the chat again.
        copy.filters.clear();
        assert!(merged.of(&copy).is_none());
        merged.sync([&plain, &copy], &state, rules(&records));
        assert!(merged.filtered.is_empty());
    }

    #[test]
    fn a_split_that_is_live_only_keeps_what_was_live() {
        let mut state = ChatState::default();
        state.open("early");
        let split = with_filter(Split::chat(1, "early"), "live");
        let records = records();
        let mut merged = MergedChats::default();
        for (live, text) in [(false, "before"), (true, "during"), (false, "after")] {
            state.channel_mut("early").unwrap().live.status.live = live;
            merged.sync([&split], &state, rules(&records));
            say(&mut state, "early", text);
            merged.sync([&split], &state, rules(&records));
        }
        assert_eq!(texts(merged.of(&split).unwrap()), ["during"]);
    }

    #[test]
    fn a_filter_knows_who_we_are_on_each_site() {
        let mut state = ChatState::default();
        state.set_site_login(Platform::Kick, Some("Bobby"));
        let mut split = split(1, &["early", "kick:early"], 0);
        split.filters = vec!["mine".to_owned()];
        let records = [FilterRecord::with_id("mine", "author.self", "mine")];
        let rules = FilterRules {
            me: Some("bob"),
            ..rules(&records)
        };
        for channel in ["early", "kick:early"] {
            state.open(channel);
            for login in ["bob", "bobby"] {
                let mut message = Message::system(&format!("{login} in {channel}"));
                message.channel = channel.into();
                message.set_sender_login(Some(login));
                state.channel_mut(channel).unwrap().push(message);
            }
        }
        let mut merged = MergedChats::default();
        merged.sync([&split], &state, rules);
        let shown = texts(merged.of(&split).unwrap());
        assert_eq!(shown, ["bob in early", "bobby in kick:early"]);
        // Someone else signs in there.
        state.set_site_login(Platform::Kick, Some("bob"));
        merged.sync([&split], &state, rules);
        let shown = texts(merged.of(&split).unwrap());
        assert_eq!(shown, ["bob in early", "bob in kick:early"]);
    }

    #[test]
    fn a_merged_split_with_filters() {
        let mut state = ChatState::default();
        state.set_scrollback_limit(10);
        state.open("early");
        state.open("youtube:@early");
        let both = with_filter(split(1, &["early", "youtube:@early"], 0), "keep");
        let records = records();
        let mut merged = MergedChats::default();
        say(&mut state, "early", "keep 1");
        say(&mut state, "youtube:@early", "keep 2");
        merged.sync([&both], &state, rules(&records));
        move_on(&mut state, "early");
        merged.sync([&both], &state, rules(&records));
        move_on(&mut state, "youtube:@early");
        merged.sync([&both], &state, rules(&records));
        assert_eq!(texts(merged.of(&both).unwrap()), ["keep 1", "keep 2"]);
        // Each still belongs to its own chat.
        let of = |id| merged.message_channel(&both, &state, id);
        assert_eq!(of("keep 1").as_deref(), Some("early"));
        assert_eq!(of("keep 2").as_deref(), Some("youtube:@early"));
        assert_eq!(of("gone").as_deref(), Some("early"));
        assert!(merged.message(&both, &state, "keep 2").is_some());
        // Replies go to the chat it sends to, whatever has left that one.
        let repliable = |split: &Split| {
            let (messages, _) = merged.repliable(split, &state).unwrap();
            let texts = messages.iter().map(|m| m.text.to_string());
            texts.collect::<Vec<_>>()
        };
        assert_eq!(repliable(&both), ["keep 1"]);
        let mut other = both.clone();
        assert!(set_context(&mut other, "youtube:@early"));
        assert_eq!(repliable(&other), ["keep 2"]);
        other.filters.clear();
        assert_eq!(repliable(&other).len(), 10);
    }

    #[test]
    fn goes_to_the_split_that_shows_a_message() {
        let mut state = ChatState::default();
        state.set_scrollback_limit(10);
        state.open("early");
        state.open("late");
        let mut mentions = Split::chat(1, "");
        mentions.kind = "mentions".to_owned();
        let mentions = with_filter(mentions, "keep");
        let filtered = with_filter(Split::chat(2, "early"), "keep");
        let plain = Split::chat(3, "early");
        let both = split(4, &["early", "late"], 0);
        let all = [&mentions, &filtered, &plain, &both];
        let records = records();
        let mut merged = MergedChats::default();
        say(&mut state, "early", "keep 1");
        say(&mut state, "early", "hi");
        say(&mut state, "late", "hello");
        let copy = state.channel("early").unwrap().messages[0].clone();
        state.mentions.push_shared(copy);
        merged.sync(all, &state, rules(&records));
        assert!(
            merged
                .of(&mentions)
                .unwrap()
                .find_message("keep 1")
                .is_some()
        );

        let go = |merged: &MergedChats, state: &ChatState, from, id| {
            merged.split_with_message(from, all, state, id, None)
        };
        // The mentions are where one comes from, not where one goes.
        assert_eq!(go(&merged, &state, 1, "keep 1"), Some(2));
        assert_eq!(go(&merged, &state, 3, "keep 1"), Some(3));
        assert_eq!(go(&merged, &state, 4, "keep 1"), Some(4));
        // The filtered split doesn't show this one.
        assert_eq!(go(&merged, &state, 1, "hi"), Some(3));
        assert_eq!(go(&merged, &state, 2, "hi"), Some(3));
        assert_eq!(go(&merged, &state, 1, "hello"), Some(4));
        // A link in a chat stays in that chat's split.
        let link = |from, id| merged.split_of_link(from, all, &state, id, None);
        assert_eq!(link(2, "keep 1"), Some(2));
        assert_eq!(link(2, "hi"), None);
        assert_eq!(link(4, "hello"), Some(4));
        assert_eq!(link(3, "hello"), None);
        assert_eq!(link(1, "hi"), Some(3));
        // Only that one still shows it later on.
        move_on(&mut state, "early");
        merged.sync(all, &state, rules(&records));
        assert_eq!(go(&merged, &state, 1, "keep 1"), Some(2));
        assert_eq!(go(&merged, &state, 3, "keep 1"), Some(2));
        assert_eq!(go(&merged, &state, 1, "hi"), None);
    }

    #[test]
    fn old_messages_of_a_merged_split_can_be_acted_on() {
        let mut state = ChatState::default();
        state.set_scrollback_limit(5000);
        let both = split(1, &["early", "youtube:@early"], 0);
        let mut merged = MergedChats::default();
        for channel in ["early", "youtube:@early"] {
            state.open(channel);
            let chat = state.channel_mut(channel).unwrap();
            chat.use_cold_storage(None, 2);
        }
        merged.sync([&both], &state, NO_RULES);
        let shown = merged.chats.values_mut().next().unwrap();
        shown.channel.use_cold_storage(None, 2);
        let padding = "x".repeat(200);
        for i in 0..1000 {
            say(&mut state, "early", &format!("a{i} {padding}"));
            say(&mut state, "youtube:@early", &format!("b{i} {padding}"));
            merged.sync([&both], &state, NO_RULES);
        }
        // Drawing it reads it back for the split, not for its own chat.
        let id = format!("b0 {padding}");
        let drawn = merged.shown(&both, &state).unwrap().cold().get(1).unwrap();
        assert_eq!(*drawn.text, *id);
        let own = state.channel("youtube:@early").unwrap();
        assert!(own.find_message(&id).is_none());
        let of = merged.message_channel(&both, &state, &id);
        assert_eq!(of.as_deref(), Some("youtube:@early"));
        assert!(merged.message(&both, &state, &id).is_some());
    }

    #[test]
    fn a_message_on_disk_is_gone_to_by_its_number() {
        let mut state = ChatState::default();
        state.set_scrollback_limit(5000);
        let all = [split(1, &["a", "b"], 0), Split::chat(2, "a")];
        let all = [&all[0], &all[1], &Split::chat(3, "b")];
        let mut merged = MergedChats::default();
        for channel in ["a", "b"] {
            state.open(channel);
            let chat = state.channel_mut(channel).unwrap();
            chat.use_cold_storage(None, 2);
        }
        merged.sync(all, &state, NO_RULES);
        let shown = merged.chats.values_mut().next().unwrap();
        shown.channel.use_cold_storage(None, 2);
        let padding = "x".repeat(200);
        for i in 0..1000 {
            say(&mut state, "a", &format!("a{i} {padding}"));
            say(&mut state, "b", &format!("b{i} {padding}"));
            merged.sync(all, &state, NO_RULES);
        }
        // A search of both chats, as they have them on disk too.
        let searched = merged.searched([all[1], all[2]], &state).unwrap();
        let results = searched.snapshot();
        let found = results.iter().find(|m| m.text.starts_with("b0 ")).unwrap();
        let id = found.id.as_ref().unwrap().to_string();
        let go = |from, seq| merged.split_with_message(from, all, &state, &id, seq);
        assert_eq!(go(2, None), None, "its ID is only on disk");
        assert_eq!(go(2, Some(found.seq)), Some(1));
        assert_eq!(go(3, Some(found.seq)), Some(3));
        // Where the split's list has it, without reading any of it.
        let mut index = chatterino_core::message_view::MessageIndex::default();
        index.sync(state.channel("b").unwrap(), None, &mut |_| 10.0);
        assert_eq!(index.find(found.seq), Some(0));
        let chat = state.channel_mut("b").unwrap();
        chat.set_limit(500);
        assert_eq!(
            merged.split_with_message(3, [all[2]], &state, &id, Some(found.seq)),
            None
        );
    }

    #[test]
    fn a_thread_shows_the_replies_that_are_left() {
        let mut state = ChatState::default();
        state.set_scrollback_limit(10);
        state.open("early");
        let split = with_filter(Split::chat(1, "early"), "keep");
        let records = records();
        let mut merged = MergedChats::default();
        say(&mut state, "early", "root");
        let root = state
            .channel("early")
            .unwrap()
            .find_message("root")
            .unwrap();
        let reply = |merged: &mut MergedChats, state: &mut ChatState, id: &str| {
            let channel = state.channel_mut("early").unwrap();
            channel.get_or_create_thread(&root);
            let mut message = Message::system(id);
            message.id = Some(id.into());
            let context = Reply::from_message("root", "root", &root);
            message.reply = Some(Box::new(context));
            channel.push(message);
            merged.sync([&split], state, rules(&records));
        };
        reply(&mut merged, &mut state, "keep 1");
        reply(&mut merged, &mut state, "other 1");
        move_on(&mut state, "early");
        merged.sync([&split], &state, rules(&records));
        let thread = |merged: &MergedChats, state: &ChatState, split| {
            let channel = state.channel("early").unwrap();
            let root = merged.thread_root(split, channel, "root")?;
            let messages = merged.thread_messages(split, channel, &root, "root");
            Some(messages.iter().map(|m| m.text.to_string()).collect())
        };
        // Its chat forgot the thread.
        let shown: Option<Vec<String>> = thread(&merged, &state, 1);
        assert_eq!(shown.unwrap(), ["root", "keep 1"]);
        assert_eq!(thread(&merged, &state, 2), None);
        reply(&mut merged, &mut state, "keep 2");
        reply(&mut merged, &mut state, "other 2");
        let shown = thread(&merged, &state, 1).unwrap();
        assert_eq!(shown, ["root", "keep 1", "keep 2", "other 2"]);
        let shown = thread(&merged, &state, 2).unwrap();
        assert_eq!(shown, ["root", "keep 2", "other 2"]);
    }

    #[test]
    fn a_search_goes_through_what_the_splits_show() {
        let mut state = ChatState::default();
        state.set_scrollback_limit(10);
        state.open("early");
        state.open("late");
        let plain = Split::chat(1, "early");
        let filtered = with_filter(Split::chat(2, "early"), "keep");
        let both = split(3, &["early", "late"], 0);
        let records = records();
        let mut merged = MergedChats::default();
        let all = [&filtered, &plain, &both];
        say(&mut state, "early", "keep 1");
        merged.sync(all, &state, rules(&records));
        move_on(&mut state, "early");
        say(&mut state, "late", "hello");
        merged.sync(all, &state, rules(&records));

        let search = |splits: &[&Split]| {
            let searched = merged.searched(splits.iter().copied(), &state).unwrap();
            let messages = searched.snapshot();
            let ids: Vec<String> = messages.iter().map(|m| m.text.to_string()).collect();
            (
                searched.split,
                searched.names.join(" "),
                searched.one_chat(),
                ids,
            )
        };
        let (split, names, one_chat, found) = search(&[&filtered]);
        assert_eq!((split, &*names, one_chat), (2, "early", true));
        assert_eq!(found, ["keep 1"]);
        let (split, names, one_chat, found) = search(&all);
        assert_eq!((split, &*names, one_chat), (2, "early late", false));
        // Nothing twice.
        assert_eq!(found.len(), 1 + 10 + 1);
        assert_eq!((&*found[0], &*found[11]), ("keep 1", "hello"));
        let (_, names, one_chat, found) = search(&[&plain]);
        assert_eq!((&*names, one_chat, found.len()), ("early", true, 10));
        let nothing = Split::chat(4, "gone");
        assert!(merged.searched([&nothing], &state).is_none());
    }

    /// A tab is marked for what its splits show: messages that their filters
    /// hide don't count.
    #[test]
    fn hidden_messages_do_not_mark_a_tab() {
        use HighlightState::{Highlighted, NewMessage, None};
        let mut state = ChatState::default();
        state.open("early");
        state.open("late");
        let records = records();
        let mut merged = MergedChats::default();
        let mut highlights = TabHighlights::default();
        let mut layout = WindowLayout::default();
        let tabs = [
            Split::chat(1, "other"),
            with_filter(Split::chat(2, "early"), "keep"),
            Split::chat(3, "early"),
            with_filter(split(4, &["early", "late"], 0), "keep"),
        ];
        let tabs = tabs.map(|split| {
            let root = Some(Node::Split(split));
            Tab::new(SplitTree { root })
        });
        layout.windows.push(Window::main(tabs.into()));
        layout.windows[0].tabs[0].selected = true;

        let mut marks = |state: &ChatState, layout: &WindowLayout| {
            let tabs = &layout.windows[0].tabs;
            let splits = tabs.iter().flat_map(|tab| tab.splits.splits());
            merged.sync(splits, state, rules(&records));
            merged.mark_tabs(&mut highlights, layout, Option::None, state, true);
            let states = tabs.iter().map(|tab| highlights.state(tab.uid.0));
            states.collect::<Vec<_>>()
        };
        let write = |state: &mut ChatState, channel: &str, text: &str, highlighted| {
            let mut message = Message::system(text);
            message.kind = MessageKind::Chat;
            message.no_notification = false;
            message.channel = channel.into();
            message.highlighted = highlighted;
            message.show_in_mentions = highlighted;
            state.channel_mut(channel).unwrap().push(message);
        };
        let select = |layout: &mut WindowLayout, selected: usize| {
            for (i, tab) in layout.windows[0].tabs.iter_mut().enumerate() {
                tab.selected = i == selected;
            }
        };

        write(&mut state, "early", "keep this", false);
        assert_eq!(marks(&state, &layout), [None; 4], "from before");
        write(&mut state, "early", "a mention", true);
        assert_eq!(marks(&state, &layout), [None, None, Highlighted, None]);
        write(&mut state, "late", "keep this too", false);
        assert_eq!(
            marks(&state, &layout),
            [None, None, Highlighted, NewMessage]
        );
        // Seeing only a part of a chat isn't seeing the chat, and the other
        // way around.
        select(&mut layout, 1);
        write(&mut state, "early", "keep a mention", true);
        assert_eq!(
            marks(&state, &layout),
            [None, None, Highlighted, Highlighted]
        );
        select(&mut layout, 2);
        assert_eq!(marks(&state, &layout), [None, None, None, Highlighted]);
        write(&mut state, "early", "keep one more", false);
        assert_eq!(
            marks(&state, &layout),
            [None, NewMessage, None, Highlighted]
        );
        select(&mut layout, 0);
        write(&mut state, "early", "hidden", false);
        assert_eq!(
            marks(&state, &layout),
            [None, NewMessage, NewMessage, Highlighted]
        );
    }

    #[test]
    fn a_reply_picks_the_context() {
        let mut both = split(1, &["early", "youtube:@early"], 0);
        assert_eq!(marks(&both).unwrap().context, Platform::Twitch);
        assert!(set_context(&mut both, "youtube:@early"));
        assert_eq!(marks(&both).unwrap().context, Platform::YouTube);
        assert!(!set_context(&mut both, "youtube:@early"));
        assert!(!set_context(&mut both, "someone"));
    }
}
