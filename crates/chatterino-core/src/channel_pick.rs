//! What the channel picker (`SelectChannelDialog`) edits, for both
//! renderers: a chat on Twitch or another site, one of the special
//! channels, or chatterino7's "Multi" page (several channels in one split).

use crate::layout::{MultiSpec, Split};
use crate::multi_channel::IndicatorMode;
use crate::platform::{Platform, short_name, split_key};

/// The pages, in the dialog's order: what `Split::kind` becomes.
pub const KINDS: [(&str, &str, &str); 8] = [
    ("twitch", "Twitch", ""),
    ("youtube", "YouTube", ""),
    (
        "whispers",
        "Whispers",
        "Shows the whispers that you receive while Rusterino is running.",
    ),
    (
        "mentions",
        "Mentions",
        "Shows all the messages that highlight you from any channel.",
    ),
    ("live", "Live", "Shows when channels go live"),
    (
        "automod",
        "AutoMod",
        "Shows when AutoMod catches a message in any channel you moderate.",
    ),
    (
        "activity",
        "Activity",
        "Shows subs, gifted subs, cheers, raids, redemptions and watch streaks from every open \
         channel. Pick which in Settings > General > Activity feed.",
    ),
    ("multi", "Multi", ""),
];

/// The "Multi" page's note.
pub const MULTI_NOTE: &str = "Show multiple channels in one split. From the input box, you can \
                              select an active/context channel to send messages in.";

/// What a chat is called in the "Multi" page's list.
pub fn multi_label(key: &str) -> String {
    let (site, name) = split_key(key);
    format!("{name} ({})", site.name())
}

/// The chat meant by what was typed on a site's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTarget {
    /// Its key ([`crate::platform`]).
    pub key: String,
    /// See [`Split::chat_name`].
    pub name: Option<String>,
}

impl ChatTarget {
    /// Makes `split` show it.
    pub fn show_in(&self, split: &mut Split) {
        split.set_chat(&self.key);
        if self.name.is_some() {
            split.chat_name.clone_from(&self.name);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelPick {
    /// One of [`KINDS`]: a site ([`Platform::id`]), a special channel or
    /// `multi`.
    pub kind: &'static str,
    /// What is typed for the picked site. Switching sites keeps it.
    pub text: String,
    /// The "Multi" page: its channels, the one picked in the list, the
    /// channel being typed, the indicator and the context to keep.
    pub multi: Vec<String>,
    pub multi_selected: Option<usize>,
    pub multi_text: String,
    pub indicator: IndicatorMode,
    pub multi_active: usize,
}

impl ChannelPick {
    /// The picker for `current` (what the split shows), or for a new split.
    pub fn new(current: Option<&Split>) -> Self {
        let kind = match current.map(|s| s.kind.as_str()) {
            Some(kind) => KINDS
                .iter()
                .map(|(k, _, _)| *k)
                .find(|k| *k == kind)
                .unwrap_or("twitch"),
            None => "twitch",
        };
        let spec = current
            .and_then(|s| s.multi.clone())
            .filter(|_| kind == "multi")
            .unwrap_or_default();
        let text = match current {
            // The whole key on a page that isn't its own, where a bare
            // name would mean someone else.
            Some(split) if split.kind != kind && split.platform().is_some() => {
                split.channel.clone()
            }
            Some(split) if Platform::from_id(kind).is_some() => {
                short_name(&split.channel).to_owned()
            }
            _ => String::new(),
        };
        Self {
            kind,
            text,
            multi: spec.children,
            multi_selected: None,
            multi_text: String::new(),
            indicator: spec.indicator,
            multi_active: spec.active,
        }
    }

    /// The site whose field is shown, on the pages that have one.
    pub fn site(&self) -> Option<Platform> {
        Platform::from_id(self.kind)
    }

    /// Goes to the page of a site.
    pub fn set_site(&mut self, site: Platform) {
        self.kind = site.id();
    }

    /// "Add" on the Multi page: the chat meant by what was typed joins the
    /// list, once. Without one the text stays.
    pub fn add_multi(&mut self, chat: Option<String>) {
        if let Some(key) = chat {
            if !self.multi.contains(&key) {
                self.multi.push(key);
            }
            self.multi_text.clear();
        }
    }

    /// "Remove" on the Multi page: the picked channel leaves the list.
    pub fn remove_multi(&mut self) {
        if let Some(i) = self.multi_selected.take()
            && i < self.multi.len()
        {
            self.multi.remove(i);
        }
    }

    /// Swaps two channels of the Multi list; the pick moves along.
    pub fn swap_multi(&mut self, a: usize, b: usize) {
        if a >= self.multi.len() || b >= self.multi.len() {
            return;
        }
        self.multi.swap(a, b);
        self.multi_selected = match self.multi_selected {
            Some(i) if i == a => Some(b),
            Some(i) if i == b => Some(a),
            other => other,
        };
    }

    /// OK: makes `split` show what was picked, keeping its filters and
    /// other settings. `chat` is the one that `text` means.
    /// Returns `false`, changing nothing, when a site's page has none.
    pub fn apply(&self, split: &mut Split, chat: Option<&ChatTarget>) -> bool {
        match self.kind {
            "multi" => {
                let spec = MultiSpec {
                    children: self.multi.clone(),
                    indicator: self.indicator,
                    active: self.multi_active,
                };
                *split = Split {
                    filters: std::mem::take(&mut split.filters),
                    moderation_mode: split.moderation_mode,
                    check_spelling: split.check_spelling,
                    flex_h: split.flex_h,
                    flex_v: split.flex_v,
                    ..Split::multi(split.id, spec)
                };
                true
            }
            _ if self.site().is_some() => {
                let Some(chat) = chat else {
                    return false;
                };
                chat.show_in(split);
                true
            }
            kind => {
                split.kind = kind.to_owned();
                split.channel = String::new();
                split.chat_name = None;
                split.multi = None;
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(key: &str) -> ChatTarget {
        ChatTarget {
            key: key.to_owned(),
            name: None,
        }
    }

    #[test]
    fn a_name_goes_with_its_chat() {
        let mut split = Split::chat(1, "");
        let named = ChatTarget {
            name: Some("Early Bird".to_owned()),
            ..target("youtube:watch/jfKfPfyJRdk")
        };
        named.show_in(&mut split);
        assert_eq!(split.chat_name.as_deref(), Some("Early Bird"));
        // Picked again without having been looked up.
        target("youtube:watch/jfKfPfyJRdk").show_in(&mut split);
        assert_eq!(split.chat_name.as_deref(), Some("Early Bird"));
        target("xqc").show_in(&mut split);
        assert_eq!(split.chat_name, None);
    }

    #[test]
    fn a_site_without_a_page_keeps_its_whole_key() {
        let split = Split::chat(1, "kick:xqc");
        assert_eq!(ChannelPick::new(Some(&split)).text, "kick:xqc");
    }

    #[test]
    fn opens_on_what_the_split_shows() {
        let split = Split::chat(1, "forsen");
        let pick = ChannelPick::new(Some(&split));
        assert_eq!((pick.kind, pick.text.as_str()), ("twitch", "forsen"));
        let split = Split::chat(1, "youtube:@early");
        let pick = ChannelPick::new(Some(&split));
        assert_eq!((pick.kind, pick.text.as_str()), ("youtube", "@early"));
        assert_eq!(pick.site(), Some(Platform::YouTube));
        let mut mentions = Split::chat(2, "");
        mentions.kind = "mentions".into();
        assert_eq!(ChannelPick::new(Some(&mentions)).kind, "mentions");
        assert_eq!(ChannelPick::new(None).text, "");
    }

    #[test]
    fn applies_channels_and_special_kinds() {
        let mut split = Split::chat(1, "forsen");
        split.filters = vec!["f".into()];
        let mut pick = ChannelPick::new(Some(&split));
        assert!(pick.apply(&mut split, Some(&target("xqc"))));
        assert_eq!(split.channel, "xqc");
        assert!(!pick.apply(&mut split, None));
        assert_eq!(split.channel, "xqc");
        pick.set_site(Platform::YouTube);
        assert!(pick.apply(&mut split, Some(&target("youtube:@early"))));
        assert_eq!(split.kind, "youtube");
        pick.kind = "live";
        assert!(pick.apply(&mut split, None));
        assert_eq!((split.kind.as_str(), split.channel.as_str()), ("live", ""));
        assert_eq!(split.filters, vec!["f".to_owned()]);
    }

    #[test]
    fn multi_list_adds_removes_and_moves() {
        let mut pick = ChannelPick::new(None);
        pick.kind = "multi";
        for chat in [Some("a"), Some("b"), None, Some("a")] {
            pick.multi_text = "typed".into();
            pick.add_multi(chat.map(str::to_owned));
            // What isn't a chat stays to be fixed.
            assert_eq!(pick.multi_text.is_empty(), chat.is_some());
        }
        assert_eq!(pick.multi, vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(multi_label("youtube:@early"), "@early (YouTube)");
        assert_eq!(multi_label("a"), "a (Twitch)");
        pick.multi_selected = Some(0);
        pick.swap_multi(0, 1);
        assert_eq!(pick.multi_selected, Some(1));
        pick.remove_multi();
        assert_eq!(pick.multi, vec!["b".to_owned()]);
        let mut split = Split::chat(5, "x");
        assert!(pick.apply(&mut split, None));
        assert_eq!(split.kind, "multi");
        assert_eq!(split.multi.unwrap().children, vec!["b".to_owned()]);
    }
}
