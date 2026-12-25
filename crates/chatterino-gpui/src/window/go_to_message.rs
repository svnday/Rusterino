//! "Go to message" (`ChannelView::scrollToMessage`,
//! `WindowManager::scrollToMessage`): the deleted-message text that jumps
//! to the deleted message (`Link::JumpToMessage`), and the dialogs'
//! "Go to message".

use chatterino_core::layout::SplitId;
use gpui::{Context, ListOffset, px};

use super::ChatWindow;

impl ChatWindow {
    /// The split [`Self::go_to_message`] goes to.
    pub(super) fn split_with_message(
        &self,
        from: SplitId,
        message_id: &str,
        own_link: bool,
    ) -> Option<SplitId> {
        let tabs = self.session.layout.windows.iter().flat_map(|w| &w.tabs);
        let splits = tabs.flat_map(|tab| tab.splits.splits());
        let state = &self.session.state;
        if own_link {
            self.merged.split_of_link(from, splits, state, message_id)
        } else {
            self.merged
                .split_with_message(from, splits, state, message_id)
        }
    }

    /// Scrolls the split `from` when it shows the message, else the first
    /// split in any window that does, selecting its tab, so the message is
    /// at the top. Nothing when no chat's split shows it (any more). A link
    /// in the split's own lines (`own_link`) doesn't lead out of a chat.
    pub(super) fn go_to_message(
        &mut self,
        from: SplitId,
        message_id: &str,
        own_link: bool,
        cx: &mut Context<Self>,
    ) {
        let target = self.split_with_message(from, message_id, own_link);
        let found = self.session.layout.windows.iter().find_map(|window| {
            window.tabs.iter().enumerate().find_map(|(index, tab)| {
                tab.splits
                    .splits()
                    .into_iter()
                    .find(|s| Some(s.id) == target)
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
