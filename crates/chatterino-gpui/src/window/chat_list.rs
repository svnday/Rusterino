//! A split's chat list as a view of its own. GPUI keeps what a cached
//! view drew until the view is notified, so an animated emote's next
//! frame or a new message draws again only the split it is in, not
//! every split of the window.

use chatterino_core::layout::SplitId;
use gpui::{
    Context, Entity, IntoElement, Render, StyleRefinement, Styled, WeakEntity, Window, div,
};

use super::ChatWindow;

pub(super) struct ChatList {
    window: WeakEntity<ChatWindow>,
    split: SplitId,
}

impl ChatList {
    pub(super) fn new(window: &Entity<ChatWindow>, split: SplitId, cx: &mut Context<Self>) -> Self {
        // Whatever the window notifies for may show here (selection,
        // settings, new messages, loaded images). Only the animations
        // notify this view alone.
        cx.observe(window, |_, _, cx| cx.notify()).detach();
        Self {
            window: window.downgrade(),
            split,
        }
    }
}

impl Render for ChatList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(window) = self.window.upgrade() else {
            return div().into_any_element();
        };
        let split = self.split;
        window.update(cx, |window, cx| window.chat_body(split, cx))
    }
}

/// `chat` as a cached child that fills its parent.
pub(super) fn cached(chat: &Entity<ChatList>) -> impl IntoElement {
    chat.clone().cached(StyleRefinement::default().size_full())
}
