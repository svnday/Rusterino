//! What the channel picker (`SelectChannelDialog`) edits, for both
//! renderers: a Twitch channel, one of the special channels, or
//! chatterino7's "Multi" page (several channels in one split).

use crate::layout::{MultiSpec, Split};
use crate::multi_channel::IndicatorMode;

/// The pages, in the dialog's order: what `Split::kind` becomes.
pub const KINDS: [(&str, &str, &str); 7] = [
    ("twitch", "Channel", ""),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelPick {
    /// `twitch`, `whispers`, `mentions`, `live`, `automod`, `activity` or
    /// `multi`.
    pub kind: &'static str,
    /// The Twitch page's channel.
    pub text: String,
    /// The "Multi" page: its channels, the one picked in the list, the
    /// channel being typed, the indicator and the context to keep.
    pub multi: Vec<String>,
    pub multi_selected: Option<usize>,
    pub multi_text: String,
    pub indicator: IndicatorMode,
    pub multi_active: usize,
}

/// A typed channel as Twitch names it, or `None` when it can't be one.
fn channel_name(text: &str) -> Option<String> {
    let name = text.trim().trim_start_matches('#').to_lowercase();
    (!name.is_empty() && !name.contains(char::is_whitespace)).then_some(name)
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
            Some(split) if kind == "twitch" => split.channel.clone(),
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

    /// "Add" on the Multi page: the typed channel joins the list.
    pub fn add_multi(&mut self) {
        if let Some(name) = channel_name(&self.multi_text) {
            self.multi.push(name);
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
    /// other settings. Returns `false`, changing nothing, when the Twitch
    /// page has no usable channel.
    pub fn apply(&self, split: &mut Split) -> bool {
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
            "twitch" => {
                let Some(name) = channel_name(&self.text) else {
                    return false;
                };
                split.kind = "twitch".to_owned();
                split.channel = name;
                split.multi = None;
                true
            }
            kind => {
                split.kind = kind.to_owned();
                split.channel = String::new();
                split.multi = None;
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_on_what_the_split_shows() {
        let split = Split::twitch(1, "forsen");
        let pick = ChannelPick::new(Some(&split));
        assert_eq!((pick.kind, pick.text.as_str()), ("twitch", "forsen"));
        let mut mentions = Split::twitch(2, "");
        mentions.kind = "mentions".into();
        assert_eq!(ChannelPick::new(Some(&mentions)).kind, "mentions");
        assert_eq!(ChannelPick::new(None).text, "");
    }

    #[test]
    fn applies_channels_and_special_kinds() {
        let mut split = Split::twitch(1, "forsen");
        split.filters = vec!["f".into()];
        let mut pick = ChannelPick::new(Some(&split));
        pick.text = " #XQC ".into();
        assert!(pick.apply(&mut split));
        assert_eq!(split.channel, "xqc");
        pick.text = "two words".into();
        assert!(!pick.apply(&mut split));
        assert_eq!(split.channel, "xqc");
        pick.kind = "live";
        assert!(pick.apply(&mut split));
        assert_eq!((split.kind.as_str(), split.channel.as_str()), ("live", ""));
        assert_eq!(split.filters, vec!["f".to_owned()]);
    }

    #[test]
    fn multi_list_adds_removes_and_moves() {
        let mut pick = ChannelPick::new(None);
        pick.kind = "multi";
        for name in ["#A", "b", "  "] {
            pick.multi_text = name.into();
            pick.add_multi();
        }
        assert_eq!(pick.multi, vec!["a".to_owned(), "b".to_owned()]);
        pick.multi_selected = Some(0);
        pick.swap_multi(0, 1);
        assert_eq!(pick.multi_selected, Some(1));
        pick.remove_multi();
        assert_eq!(pick.multi, vec!["b".to_owned()]);
        let mut split = Split::twitch(5, "x");
        assert!(pick.apply(&mut split));
        assert_eq!(split.kind, "multi");
        assert_eq!(split.multi.unwrap().children, vec!["b".to_owned()]);
    }
}
