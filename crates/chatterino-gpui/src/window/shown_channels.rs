//! Tells background work which chats are on screen. Chat in the others
//! then wakes the windows once a second at most, not 20 times: every wake
//! draws them all again.

use std::collections::HashSet;

use chatterino_core::layout::{SplitId, WindowLayout};

use super::ChatWindow;

impl ChatWindow {
    /// Called when what the windows show may have changed.
    pub(super) fn report_shown_channels(&self) {
        // A user card, search or thread can show any channel, so while one
        // is open every channel counts as on screen (as in egui).
        let shown = self
            .dialogs
            .open
            .is_empty()
            .then(|| channels_on_screen(&self.session.layout, &self.overlays.splits()));
        self.session.repaint.set_shown_channels(shown);
    }
}

/// The channels of every window's selected tab, and of the splits that
/// have an overlay.
fn channels_on_screen(layout: &WindowLayout, overlays: &[SplitId]) -> HashSet<String> {
    let mut shown = HashSet::new();
    for window in &layout.windows {
        let selected = window.tabs.iter().position(|t| t.selected).unwrap_or(0);
        for (i, tab) in window.tabs.iter().enumerate() {
            for split in tab.splits.splits() {
                if i == selected || overlays.contains(&split.id) {
                    shown.extend(super::notebook::split_channels(split));
                }
            }
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_core::layout::Ids;

    fn layout() -> WindowLayout {
        WindowLayout::parse(
            r#"{"windows":[
                {"type":"main","tabs":[
                    {"splits2":{"type":"split","data":{"type":"twitch","name":"hidden"}}},
                    {"selected":true,"splits2":{"type":"horizontal","items":[
                        {"type":"split","data":{"type":"twitch","name":"one"}},
                        {"type":"split","data":{"type":"kick","name":"two"}}
                    ]}},
                    {"splits2":{"type":"split","data":{"type":"youtube","name":"@three"}}}
                ]},
                {"type":"popup","tabs":[
                    {"splits2":{"type":"split","data":{"type":"twitch","name":"popped"}}}
                ]}
            ]}"#,
            &mut Ids::default(),
        )
        .unwrap()
    }

    fn sorted(shown: HashSet<String>) -> Vec<String> {
        let mut shown: Vec<_> = shown.into_iter().collect();
        shown.sort();
        shown
    }

    #[test]
    fn selected_tabs_of_every_window_are_on_screen() {
        assert_eq!(
            sorted(channels_on_screen(&layout(), &[])),
            ["kick:two", "one", "popped"]
        );
    }

    #[test]
    fn a_split_with_an_overlay_is_on_screen_in_a_hidden_tab() {
        let layout = layout();
        let hidden = layout.windows[0].tabs[2].splits.splits()[0].id;
        assert_eq!(
            sorted(channels_on_screen(&layout, &[hidden])),
            ["kick:two", "one", "popped", "youtube:@three"]
        );
    }
}
