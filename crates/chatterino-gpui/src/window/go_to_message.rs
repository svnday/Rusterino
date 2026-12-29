//! "Go to message" (`ChannelView::scrollToMessage`,
//! `WindowManager::scrollToMessage`): the deleted-message text that jumps
//! to the deleted message (`Link::JumpToMessage`), and the dialogs'
//! "Go to message".

use chatterino_core::layout::{SplitId, Tab, WindowUid};
use gpui::{Context, ListOffset, px};

use super::ChatWindow;

impl ChatWindow {
    /// The split [`Self::go_to_message`] goes to. For the message's
    /// number it may read the disk, so not while drawing.
    pub(super) fn split_with_message(
        &self,
        from: SplitId,
        message_id: &str,
        seq: Option<u64>,
        own_link: bool,
    ) -> Option<SplitId> {
        let tabs = self.session.layout.windows.iter().flat_map(|w| &w.tabs);
        let splits = tabs.flat_map(|tab| tab.splits.splits());
        let state = &self.session.state;
        if own_link {
            self.merged
                .split_of_link(from, splits, state, message_id, seq)
        } else {
            self.merged
                .split_with_message(from, splits, state, message_id, seq)
        }
    }

    /// Scrolls the split `from` when it shows the message, else the first
    /// split in any window that does, selecting its tab and raising its
    /// window, so the message is at the top. Nothing when no chat's split
    /// shows it (any more). A link in the split's own lines (`own_link`)
    /// doesn't lead out of a chat. `seq` is the message's number, if known.
    pub(super) fn go_to_message(
        &mut self,
        from: SplitId,
        message_id: &str,
        seq: Option<u64>,
        own_link: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(split) = self.split_with_message(from, message_id, seq, own_link) else {
            return;
        };
        let Some(window) = self.show_split(split, cx) else {
            return;
        };
        self.raise_window(window, cx);
        self.scroll_to_message(split, message_id, seq);
        cx.notify();
    }

    /// Selects the tab `split` is in, which also makes a message box it
    /// didn't have yet. Returns its window; `None` when the split is gone.
    pub(super) fn show_split(
        &mut self,
        split: SplitId,
        cx: &mut Context<Self>,
    ) -> Option<WindowUid> {
        let (window, index) = self.session.layout.windows.iter().find_map(|window| {
            let holds = |tab: &Tab| tab.splits.contains(split);
            Some((window.uid, window.tabs.iter().position(holds)?))
        })?;
        self.with_window(window.0, |this| {
            if this.selected_tab() != index {
                this.focus_split = Some(split);
                this.select_tab(index, cx);
            }
        });
        Some(window)
    }

    /// Puts the message at the top of `split`'s view.
    fn scroll_to_message(&mut self, split: SplitId, message_id: &str, seq: Option<u64>) {
        let Some(channel) = self.shown_channel(split) else {
            return;
        };
        let Some(view) = self.splits.get(&split) else {
            return;
        };
        let Some(ix) = view
            .index
            .key_of_id(channel, message_id)
            .or(seq)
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
