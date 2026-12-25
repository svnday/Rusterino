//! Tab highlight states: `NotebookTab::HighlightState` and the
//! `ChannelView::tabHighlightRequested` rules that feed it.
//!
//! A tab that isn't selected shows "new messages" when a channel of its
//! splits gets a message, and "highlighted" when the message is a highlight
//! that shows in mentions (`ChannelView::messageAddedAtEnd`).

use std::collections::{HashMap, HashSet};

use crate::{Channel, MENTIONS_CHANNEL, Message, MessageLog, WHISPERS_CHANNEL};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum HighlightState {
    #[default]
    None,
    NewMessage,
    Highlighted,
}

/// What a new message in `channel` asks of its tab (`messageAppended`);
/// `None` for messages flagged `DoNotTriggerNotification`: history, system
/// lines other than sub notices, and whispers copied into other channels.
pub fn request_for(
    message: &Message,
    channel: &str,
    highlight_mentions: bool,
) -> Option<HighlightState> {
    let inline_whisper = message.traits.received_whisper
        && channel != WHISPERS_CHANNEL
        && channel != MENTIONS_CHANNEL;
    if message.history || message.no_notification || inline_whisper {
        return None;
    }
    let channel_is_mentions = channel == MENTIONS_CHANNEL;
    let highlighted = message.highlighted
        && message.show_in_mentions
        && !message.traits.subscription
        && (highlight_mentions || !channel_is_mentions);
    Some(if highlighted {
        HighlightState::Highlighted
    } else {
        HighlightState::NewMessage
    })
}

/// A tab, as [`TabHighlights::update`] looks at it.
pub struct Tab<'a> {
    pub id: u64,
    pub selected: bool,
    /// `highlightsEnabled`: whether messages that are no highlights mark it.
    pub highlights_enabled: bool,
    /// What its splits show.
    pub sources: Vec<Source<'a>>,
}

/// Something that splits show, in any number of tabs.
pub struct Source<'a> {
    /// The same for splits that show the same (`ChannelView::getID`).
    pub name: String,
    /// The messages, where there are some.
    pub channel: Option<&'a Channel>,
}

/// Remembers how far each source was scanned and the state of each tab.
#[derive(Debug, Default)]
pub struct TabHighlights {
    /// Per source: its message log at the last scan.
    seen: HashMap<String, MessageLog>,
    /// Per tab, the sources that asked it to highlight
    /// (`highlightSources_`).
    states: HashMap<u64, HashMap<String, HighlightState>>,
}

impl TabHighlights {
    /// Marks the tabs for what came in since the last time. `tabs` are those
    /// of every window.
    pub fn update(&mut self, tabs: &[Tab<'_>], highlight_mentions: bool) {
        // What a selected tab shows never highlights another one
        // (`shouldMessageHighlight`).
        let visible: HashSet<&str> = tabs
            .iter()
            .filter(|tab| tab.selected)
            .flat_map(|tab| &tab.sources)
            .map(|source| &*source.name)
            .collect();
        let mut scanned: HashMap<&str, HighlightState> = HashMap::new();
        for source in tabs.iter().flat_map(|tab| &tab.sources) {
            scanned
                .entry(&source.name)
                .or_insert_with(|| match source.channel {
                    Some(channel) => self.scan(&source.name, channel, highlight_mentions),
                    None => HighlightState::None,
                });
        }
        for tab in tabs {
            if tab.selected {
                self.select(tab.id, tab.sources.iter().map(|source| &*source.name));
                continue;
            }
            for Source { name, .. } in &tab.sources {
                if !visible.contains(&**name)
                    && let Some(state) = scanned.get(&**name)
                {
                    self.raise(tab.id, tab.highlights_enabled, name, *state);
                }
            }
        }
        // Tabs that no longer exist, and what no tab shows any more.
        self.states
            .retain(|id, _| tabs.iter().any(|tab| tab.id == *id));
        self.seen.retain(|name, _| scanned.contains_key(&**name));
    }

    /// The strongest request among messages added to `channel`, which the
    /// source `name` has, since the last scan, also of those that were
    /// replaced or removed by now. The first scan only notes the position.
    fn scan(&mut self, name: &str, channel: &Channel, highlight_mentions: bool) -> HighlightState {
        let log = channel.message_log();
        let Some(seen) = self.seen.insert(name.to_owned(), log) else {
            return HighlightState::None;
        };
        if seen.channel != log.channel {
            return HighlightState::None;
        }
        let highlighted = log.asked_highlight > seen.asked_highlight;
        if highlighted && (highlight_mentions || channel.name != MENTIONS_CHANNEL) {
            HighlightState::Highlighted
        } else if highlighted || log.asked_new > seen.asked_new {
            HighlightState::NewMessage
        } else {
            HighlightState::None
        }
    }

    /// `NotebookTab::updateHighlightState`: `source` raises a tab that
    /// isn't selected; `NewMessage` does nothing when the tab's highlights
    /// are off.
    fn raise(&mut self, tab: u64, highlights_enabled: bool, source: &str, to: HighlightState) {
        if to == HighlightState::None || (to == HighlightState::NewMessage && !highlights_enabled) {
            return;
        }
        let state = self
            .states
            .entry(tab)
            .or_default()
            .entry(source.to_owned())
            .or_default();
        *state = (*state).max(to);
    }

    /// `NotebookTab::setSelected`: the selected tab is cleared, and other
    /// tabs forget what its sources asked for.
    fn select<'a>(&mut self, tab: u64, sources: impl Iterator<Item = &'a str>) {
        self.states.remove(&tab);
        for source in sources {
            for others in self.states.values_mut() {
                others.remove(source);
            }
        }
        self.states.retain(|_, sources| !sources.is_empty());
    }

    pub fn state(&self, tab: u64) -> HighlightState {
        self.states
            .get(&tab)
            .and_then(|s| s.values().max().copied())
            .unwrap_or_default()
    }

    /// `NotebookTab::copyHighlightStateAndSourcesFrom`, for a duplicated
    /// tab.
    pub fn copy_tab(&mut self, from: u64, to: u64) {
        if let Some(sources) = self.states.get(&from).cloned() {
            self.states.insert(to, sources);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MessageKind;

    fn msg(highlighted: bool, history: bool) -> Message {
        let mut m = Message::system("x");
        m.kind = MessageKind::Chat;
        m.no_notification = false;
        m.highlighted = highlighted;
        m.show_in_mentions = highlighted;
        m.history = history;
        m
    }

    #[test]
    fn first_scan_only_notes_position() {
        let mut tabs = TabHighlights::default();
        let mut channel = Channel::new("a");
        channel.push(msg(false, false));
        assert_eq!(tabs.scan("", &channel, true), HighlightState::None);
        assert_eq!(tabs.scan("", &channel, true), HighlightState::None);
        channel.push(msg(false, false));
        assert_eq!(tabs.scan("", &channel, true), HighlightState::NewMessage);
        channel.push(msg(false, false));
        channel.push(msg(true, false));
        assert_eq!(tabs.scan("", &channel, true), HighlightState::Highlighted);
    }

    #[test]
    fn history_does_not_trigger() {
        let mut tabs = TabHighlights::default();
        let mut channel = Channel::new("a");
        tabs.scan("", &channel, true);
        channel.push(msg(true, true));
        assert_eq!(tabs.scan("", &channel, true), HighlightState::None);
    }

    #[test]
    fn a_new_line_counts_whatever_happens_to_it() {
        let mut tabs = TabHighlights::default();
        let mut channel = Channel::new("a");
        tabs.scan("", &channel, true);
        // Replaced before anyone looked, by one that is no highlight.
        channel.push(msg(true, false));
        channel.replace_at(0, msg(false, false));
        assert_eq!(tabs.scan("", &channel, true), HighlightState::Highlighted);
        // Older chat was loaded in the same moment.
        channel.push(msg(false, false));
        channel.add_messages_at_start(vec![msg(true, true)]);
        assert_eq!(tabs.scan("", &channel, true), HighlightState::NewMessage);
        assert_eq!(tabs.scan("", &channel, true), HighlightState::None);
    }

    #[test]
    fn a_changed_old_line_marks_nothing() {
        for name in ["a", MENTIONS_CHANNEL] {
            let mut tabs = TabHighlights::default();
            let mut channel = Channel::new("");
            channel.name = name.to_owned();
            channel.push(msg(false, false));
            channel.push(msg(true, false));
            tabs.scan("", &channel, true);
            channel.replace_at(0, msg(true, false));
            channel.replace_at(1, msg(true, false));
            channel.update_message(1, |m| m.highlighted = false);
            assert_eq!(
                tabs.scan("", &channel, true),
                HighlightState::None,
                "{name}"
            );
        }
    }

    #[test]
    fn mentions_channel_respects_the_setting() {
        let mut tabs = TabHighlights::default();
        let mut mentions = Channel::new(MENTIONS_CHANNEL);
        mentions.name = MENTIONS_CHANNEL.to_owned();
        tabs.scan("", &mentions, false);
        mentions.push(msg(true, false));
        assert_eq!(tabs.scan("", &mentions, false), HighlightState::NewMessage);
        mentions.push(msg(true, false));
        assert_eq!(tabs.scan("", &mentions, true), HighlightState::Highlighted);
    }

    #[test]
    fn tab_states_follow_the_cpp_rules() {
        let mut tabs = TabHighlights::default();
        tabs.raise(1, false, "a", HighlightState::NewMessage);
        assert_eq!(tabs.state(1), HighlightState::None, "highlights off");
        tabs.raise(1, false, "a", HighlightState::Highlighted);
        assert_eq!(tabs.state(1), HighlightState::Highlighted);
        tabs.raise(1, true, "a", HighlightState::NewMessage);
        assert_eq!(tabs.state(1), HighlightState::Highlighted, "stays");
        tabs.select(1, [].into_iter());
        assert_eq!(tabs.state(1), HighlightState::None, "selected clears");
    }

    #[test]
    fn selecting_a_tab_clears_its_channels_elsewhere() {
        let mut tabs = TabHighlights::default();
        tabs.raise(2, true, "x", HighlightState::NewMessage);
        tabs.raise(3, true, "x", HighlightState::NewMessage);
        tabs.raise(3, true, "y", HighlightState::NewMessage);
        tabs.select(2, ["x"].into_iter());
        assert_eq!(tabs.state(2), HighlightState::None);
        assert_eq!(tabs.state(3), HighlightState::NewMessage, "y remains");
        tabs.select(4, ["y"].into_iter());
        assert_eq!(tabs.state(3), HighlightState::None);
    }

    #[test]
    fn system_lines_and_inline_whispers_do_not_notify() {
        let system = Message::system("connected");
        assert_eq!(request_for(&system, "a", true), None);
        let mut sub = Message::system("x subscribed");
        sub.no_notification = false;
        assert_eq!(
            request_for(&sub, "a", true),
            Some(HighlightState::NewMessage)
        );
        let mut whisper = msg(true, false);
        whisper.kind = MessageKind::Chat;
        whisper.traits.received_whisper = true;
        assert_eq!(request_for(&whisper, "a", true), None);
        assert_eq!(
            request_for(&whisper, WHISPERS_CHANNEL, true),
            Some(HighlightState::Highlighted)
        );
    }
}
