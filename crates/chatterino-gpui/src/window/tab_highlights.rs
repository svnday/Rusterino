//! Tab highlights (`NotebookTab::setHighlightState`): a tab whose
//! channels got new messages while it wasn't selected shows "new
//! message", and one with a mention or highlight shows "highlighted",
//! until it is selected. Same rules as egui (`update_tab_highlights`).

use std::collections::{HashMap, HashSet};

use chatterino_core::tab_highlight::{HighlightState, TabHighlights};
use chatterino_settings::keys;

use super::ChatWindow;

impl ChatWindow {
    /// Once per tick, over every window's tabs.
    pub(super) fn update_tab_highlights(&mut self) {
        let highlight_mentions = self.session.settings.get(&keys::HIGHLIGHT_MENTIONS);
        let held = self.dragged_split();
        let tabs: Vec<(u64, bool, bool, Vec<String>)> = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|w| &w.tabs)
            .map(|t| {
                let names = t
                    .splits
                    .without(held)
                    .splits()
                    .into_iter()
                    .flat_map(super::notebook::split_channels)
                    .collect::<Vec<_>>();
                (t.uid.0, t.selected, t.highlights_enabled, names)
            })
            .collect();
        // A channel shown in a selected tab never highlights a tab
        // (`shouldMessageHighlight`).
        let visible: HashSet<&String> = tabs
            .iter()
            .filter(|t| t.1)
            .flat_map(|t| t.3.iter())
            .collect();
        let highlights: &mut TabHighlights = &mut self.tab_highlights;
        let mut scanned: HashMap<&str, HighlightState> = HashMap::new();
        for name in tabs.iter().flat_map(|t| t.3.iter()) {
            if scanned.contains_key(name.as_str()) {
                continue;
            }
            let state = match self.session.state.channel(name) {
                Some(channel) => highlights.scan(channel, highlight_mentions),
                None => HighlightState::None,
            };
            scanned.insert(name.as_str(), state);
        }
        for (uid, selected, enabled, names) in &tabs {
            if *selected {
                highlights.select(*uid, names);
                continue;
            }
            for name in names.iter().filter(|n| !visible.contains(n)) {
                if let Some(state) = scanned.get(name.as_str()) {
                    highlights.raise(*uid, *enabled, name, *state);
                }
            }
        }
        let alive: HashSet<u64> = tabs.iter().map(|t| t.0).collect();
        highlights.retain_tabs(|t| alive.contains(&t));
        let names: HashSet<&String> = tabs.iter().flat_map(|t| t.3.iter()).collect();
        highlights.retain_channels(|n| names.iter().any(|x| x.as_str() == n));
    }
}
