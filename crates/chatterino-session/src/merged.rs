//! Splits that merge several chats, on any site: the messages they show,
//! and which of the chats a message is from.

use std::collections::HashMap;

use chatterino_core::layout::Split;
use chatterino_core::multi_channel::{Marks, MultiChannel, merged_name};
use chatterino_core::platform::Platform;
use chatterino_core::{Channel, ChatState};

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
/// but the merged channel of a multi-channel split. [`MergedChats::channel`]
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

/// The chat an action on message `id` of `split` is about: in a
/// multi-channel split the one that holds it, or a thread it started
/// (`ChannelView::inferChannel`).
pub fn message_channel(split: &Split, state: &ChatState, id: &str) -> Option<String> {
    let holds = |name: &String| {
        state
            .channel(name)
            .is_some_and(|c| c.threads.contains_key(id) || c.find_message(id).is_some())
    };
    children(split)
        .into_iter()
        .find(holds)
        .or_else(|| split_channel_name(split))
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

/// The merged channels of the open multi-channel splits, by name. Splits
/// that merge the same chats share one.
#[derive(Debug, Default)]
pub struct MergedChats {
    chats: HashMap<String, MultiChannel>,
}

impl MergedChats {
    /// Brings the merged channels up to date with their chats, and forgets
    /// those no split shows any more.
    pub fn sync<'a>(&mut self, splits: impl IntoIterator<Item = &'a Split>, state: &ChatState) {
        let mut wanted: HashMap<String, Vec<String>> = HashMap::new();
        for split in splits {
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
    }

    /// The channel named by [`shown_channel_name`].
    pub fn channel<'a>(&'a self, state: &'a ChatState, name: &str) -> Option<&'a Channel> {
        match self.chats.get(name) {
            Some(merged) => Some(&merged.channel),
            None => state.channel(name),
        }
    }

    /// The merged channel `split` shows, if it is a multi-channel split.
    pub fn of(&self, split: &Split) -> Option<&Channel> {
        let children = children(split);
        let merged = self.chats.get(&merged_name(&children))?;
        (!children.is_empty()).then_some(&merged.channel)
    }
}

#[cfg(test)]
mod tests {
    use chatterino_core::Message;
    use chatterino_core::layout::MultiSpec;
    use chatterino_core::multi_channel::IndicatorMode;

    use super::*;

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
        merged.sync([&both, &same], &state);
        say(&mut state, "youtube:@early", "two");
        merged.sync([&both, &same], &state);

        let name = shown_channel_name(&both).unwrap();
        assert_eq!(shown_channel_name(&same).as_ref(), Some(&name));
        assert_eq!(merged.chats.len(), 1);
        let channel = merged.channel(&state, &name).unwrap();
        assert_eq!(texts(channel), ["one", "two"]);
        assert_eq!(texts(merged.of(&both).unwrap()), ["one", "two"]);

        // Actions go to the message's own chat, else to the context.
        assert_eq!(split_channel_name(&both).as_deref(), Some("early"));
        let of = |id| message_channel(&both, &state, id);
        assert_eq!(of("two").as_deref(), Some("youtube:@early"));
        assert_eq!(of("gone").as_deref(), Some("early"));

        merged.sync([], &state);
        assert!(merged.chats.is_empty());
    }

    #[test]
    fn other_splits_show_their_own_channel() {
        let mut state = ChatState::default();
        state.open("early");
        let chat = Split::chat(1, "early");
        let merged = MergedChats::default();
        assert_eq!(shown_channel_name(&chat).as_deref(), Some("early"));
        assert!(merged.channel(&state, "early").is_some());
        assert!(merged.of(&chat).is_none());
        assert_eq!(marks(&chat), None);
        // Nothing picked yet.
        let empty = split(2, &[], 0);
        assert_eq!(shown_channel_name(&empty), None);
        assert!(merged.of(&empty).is_none());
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
