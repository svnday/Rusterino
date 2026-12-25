//! Tab highlights (`NotebookTab::setHighlightState`): a tab whose
//! splits got new messages while it wasn't selected shows "new
//! message", and one with a mention or highlight shows "highlighted",
//! until it is selected. Same rules as egui (`update_tab_highlights`).

use chatterino_settings::keys;

use super::ChatWindow;

impl ChatWindow {
    /// Once per tick, over every window's tabs.
    pub(super) fn update_tab_highlights(&mut self) {
        let held = self.dragged_split();
        self.merged.mark_tabs(
            &mut self.tab_highlights,
            &self.session.layout,
            held,
            &self.session.state,
            self.session.settings.get(&keys::HIGHLIGHT_MENTIONS),
        );
    }
}
