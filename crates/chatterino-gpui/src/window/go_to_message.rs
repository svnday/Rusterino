//! "Go to message" (`ChannelView::scrollToMessage`,
//! `WindowManager::scrollToMessage`): the deleted-message text that jumps
//! to the deleted message (`Link::JumpToMessage`), and the dialogs'
//! "Go to message".

use chatterino_core::layout::SplitId;
use gpui::{Context, ListOffset, px};

use super::ChatWindow;

impl ChatWindow {
    /// Scrolls the split `from` when it shows `channel`, else the first
    /// split in any window that does, selecting its tab, so the message
    /// with `message_id` is at the top. Nothing when no split shows the
    /// channel or the message is gone.
    pub(super) fn go_to_message(
        &mut self,
        from: SplitId,
        channel: &str,
        message_id: &str,
        cx: &mut Context<Self>,
    ) {
        // A multi-channel split scrolls itself: it has the message too.
        if self
            .split_by_id(from)
            .and_then(|split| self.merged.of(split))
            .is_some_and(|merged| merged.find_message(message_id).is_some())
        {
            self.scroll_to_message(from, message_id);
            cx.notify();
            return;
        }
        if self
            .session
            .state
            .channel(channel)
            .and_then(|c| c.find_message(message_id))
            .is_none()
        {
            return;
        }
        let shows = |s: &chatterino_core::layout::Split| s.shows_chat(channel);
        let own = self.find_split(from).is_some_and(shows).then_some(from);
        let found = self.session.layout.windows.iter().find_map(|window| {
            window.tabs.iter().enumerate().find_map(|(index, tab)| {
                tab.splits
                    .splits()
                    .into_iter()
                    .find(|s| own.map_or(shows(s), |own| s.id == own))
                    .map(|s| (window.uid.0, index, tab.selected, s.id))
            })
        });
        let Some((window, index, selected, split)) = found else {
            return;
        };
        if !selected {
            self.with_window(window, |this| {
                this.focus_split = Some(split);
                this.select_tab(index, cx);
            });
        }
        self.select_window(window);
        self.scroll_to_message(split, message_id);
        cx.notify();
    }

    /// Puts the message at the top of `split`'s view.
    fn scroll_to_message(&mut self, split: SplitId, message_id: &str) {
        let Some(channel) = self.shown_channel(split) else {
            return;
        };
        let Some(view) = self.splits.get(&split) else {
            return;
        };
        let Some(ix) = view
            .index
            .key_of_id(channel, message_id)
            .and_then(|key| view.index.find(key))
        else {
            return;
        };
        view.list.pause_following_tail();
        view.list.scroll_to(ListOffset {
            item_ix: ix,
            offset_in_item: px(0.0),
        });
    }
}
