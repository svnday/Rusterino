//! The quick switcher's suggestions (Ctrl+K).
//!
//! Ported from `QuickSwitcherPopup::updateSuggestions` in
//! `widgets/dialogs/switcher/QuickSwitcherPopup.cpp`. The popup itself is
//! in the app.

use crate::layout::{SplitId, Tab};
use crate::platform::short_name;

/// A tab and its splits, as the switcher sees them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabEntry {
    pub uid: u64,
    pub title: String,
    /// Each split with its channel name (`Channel::getName`).
    pub splits: Vec<(SplitId, String)>,
    /// Its tab group (a Rust addition).
    pub group: Option<String>,
}

impl TabEntry {
    /// `QuickSwitcherPopup`'s view of a tab.
    pub fn from_tab(tab: &Tab) -> Self {
        Self {
            uid: tab.uid.0,
            title: tab.title(),
            splits: tab
                .splits
                .splits()
                .iter()
                .map(|s| {
                    let name = match s.kind.as_str() {
                        _ if s.platform().is_some() => short_name(&s.channel).to_owned(),
                        "" => String::new(),
                        kind => format!("/{kind}"),
                    };
                    (s.id, name)
                })
                .collect(),
            group: tab.group.clone(),
        }
    }
}

/// What a suggestion does when chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// `SwitchSplitItem`: select a tab, and a split in it if given.
    Switch { tab: u64, split: Option<SplitId> },
    /// `NewTabItem`: open the channel in a new tab.
    NewTab(String),
    /// `NewPopupItem`: open the channel in a new popup window.
    NewPopup(String),
    /// Put a tab into a tab group (a Rust addition).
    MoveToGroup { tab: u64, group: String },
}

impl Item {
    /// The label (`NewTabItem::TEXT_FORMAT`) of a "new" item.
    pub fn new_tab_text(channel: &str) -> String {
        format!("Open channel \"{channel}\" in new tab")
    }

    /// `NewPopupItem::TEXT_FORMAT`.
    pub fn new_popup_text(channel: &str) -> String {
        format!("Open channel \"{channel}\" in new popup")
    }

    /// The row's text (`SwitchSplitItem::paint`, `NewTabItem`,
    /// `NewPopupItem`): a split's channel and its tab's title.
    pub fn label(&self, tabs: &[TabEntry]) -> String {
        match self {
            Self::MoveToGroup { tab, group } => {
                let title = tabs
                    .iter()
                    .find(|t| t.uid == *tab)
                    .map_or("", |t| t.title.as_str());
                format!("Move \"{title}\" to group {group}")
            }
            Self::NewTab(name) => Self::new_tab_text(name),
            Self::NewPopup(name) => Self::new_popup_text(name),
            Self::Switch { tab, split } => {
                let Some(entry) = tabs.iter().find(|t| t.uid == *tab) else {
                    return String::new();
                };
                match split.and_then(|s| entry.splits.iter().find(|(id, _)| *id == s)) {
                    Some((_, channel)) => format!("{channel}    ({})", entry.title),
                    None => entry.title.clone(),
                }
            }
        }
    }
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// The suggestions for the text typed so far. `history` is the tab visit
/// history, most recent first (`getVisitHistoryPages`).
///
/// Empty text lists the visited tabs. Otherwise a page is listed once: by
/// its first split whose channel matches, else by its tab title. Then the
/// "open in new tab" and "open in new popup" items. A tab group whose
/// name matches offers to move the `current` tab into it.
pub fn suggestions(
    tabs: &[TabEntry],
    history: &[u64],
    current: Option<u64>,
    text: &str,
) -> Vec<Item> {
    if text.is_empty() {
        return history
            .iter()
            .filter(|uid| tabs.iter().any(|t| t.uid == **uid))
            .map(|&tab| Item::Switch { tab, split: None })
            .collect();
    }
    let mut items = Vec::new();
    for tab in tabs {
        if let Some((split, _)) = tab
            .splits
            .iter()
            .find(|(_, name)| contains_ignore_case(name, text))
        {
            items.push(Item::Switch {
                tab: tab.uid,
                split: Some(*split),
            });
        } else if contains_ignore_case(&tab.title, text) {
            items.push(Item::Switch {
                tab: tab.uid,
                split: None,
            });
        }
    }
    if let Some(current) = tabs.iter().find(|t| Some(t.uid) == current) {
        let mut groups: Vec<&str> = Vec::new();
        for g in tabs.iter().filter_map(|t| t.group.as_deref()) {
            if !groups.contains(&g) {
                groups.push(g);
            }
        }
        for g in groups {
            if current.group.as_deref() != Some(g) && contains_ignore_case(g, text) {
                items.push(Item::MoveToGroup {
                    tab: current.uid,
                    group: g.to_owned(),
                });
            }
        }
    }
    items.push(Item::NewTab(text.to_owned()));
    items.push(Item::NewPopup(text.to_owned()));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs() -> Vec<TabEntry> {
        vec![
            TabEntry {
                uid: 1,
                title: "forsen, pajlada".into(),
                splits: vec![(10, "forsen".into()), (11, "pajlada".into())],
                group: None,
            },
            TabEntry {
                uid: 2,
                title: "Mine".into(),
                splits: vec![(12, "xqc".into())],
                group: Some("Streamers".into()),
            },
        ]
    }

    #[test]
    fn empty_text_lists_history() {
        let items = suggestions(&tabs(), &[2, 7, 1], None, "");
        assert_eq!(
            items,
            vec![
                Item::Switch {
                    tab: 2,
                    split: None
                },
                Item::Switch {
                    tab: 1,
                    split: None
                }
            ]
        );
    }

    #[test]
    fn matches_split_then_title_then_offers_new_tab() {
        let items = suggestions(&tabs(), &[], None, "PAJ");
        assert_eq!(
            items,
            vec![
                Item::Switch {
                    tab: 1,
                    split: Some(11)
                },
                Item::NewTab("PAJ".into()),
                Item::NewPopup("PAJ".into())
            ]
        );
        let items = suggestions(&tabs(), &[], None, "mine");
        assert_eq!(
            items[0],
            Item::Switch {
                tab: 2,
                split: None
            }
        );
    }

    #[test]
    fn page_listed_once() {
        let items = suggestions(&tabs(), &[], None, "e");
        // tab 1 (forsen), tab 2 (xqc), new tab, new popup
        assert_eq!(items.len(), 4);
        assert_eq!(items[3], Item::NewPopup("e".into()));
    }

    #[test]
    fn a_matching_group_offers_to_move_the_current_tab() {
        let items = suggestions(&tabs(), &[], Some(1), "stream");
        let entries = tabs();
        let labels: Vec<String> = items.iter().map(|i| i.label(&entries)).collect();
        assert!(labels.contains(&"Move \"forsen, pajlada\" to group Streamers".to_owned()));
        // Not into the group it is already in.
        let items = suggestions(&tabs(), &[], Some(2), "stream");
        assert!(!items.iter().any(|i| matches!(i, Item::MoveToGroup { .. })));
    }
}
