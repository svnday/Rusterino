//! Long messages shown cut to a few lines (`collapseMessagesMinLines`,
//! `MessageFlag::Collapsed`), ending in a green "..."; a click opens
//! one for good (`handleMouseClick`). Also `wrapAsciiArt`. Same rules
//! as egui's `ChatView`.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use chatterino_core::layout::SplitId;
use chatterino_core::{Message, MessageKind};
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Window, canvas, div, prelude::*, px, rgb,
};

use super::ChatWindow;
use crate::message::{ChatAction, OnAction, Style, theme_color};

/// A split's opened messages, and the cut ones that are longer than
/// they show.
#[derive(Default)]
pub(super) struct Collapse {
    expanded: HashSet<u64>,
    over: Rc<RefCell<HashSet<u64>>>,
}

/// `MessageFlag::Collapsed`: chat messages and join/part lists, not
/// AutoMod lines or whispers; in moderation mode only disabled ones.
fn collapses(msg: &Message, moderation: bool) -> bool {
    ((msg.kind == MessageKind::Chat
        && !msg.pubsub
        && !msg.moderation_action
        && !msg.traits.automod
        && !msg.traits.received_whisper)
        || msg.traits.collapsed)
        && (!moderation || msg.disabled)
}

impl ChatWindow {
    /// `row` cut to `collapseMessagesMinLines` lines unless opened.
    pub(super) fn collapse_row(
        &self,
        split: SplitId,
        seq: u64,
        msg: &Message,
        style: &Style,
        on_action: &OnAction,
        row: AnyElement,
    ) -> AnyElement {
        let lines = self
            .session
            .settings
            .get(&chatterino_settings::keys::COLLPSE_MESSAGES_MIN_LINES);
        let Some(view) = self.splits.get(&split) else {
            return row;
        };
        if lines <= 0
            || view.collapse.expanded.contains(&seq)
            || !collapses(msg, style.moderation.is_some())
        {
            return row;
        }
        // The row's padding is 3 px above and below.
        let max = style.font_size * 1.3 * lines as f32 + px(6.0);
        let over = view.collapse.over.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let longer = bounds.size.height > max + px(0.5);
                let changed = if longer {
                    over.borrow_mut().insert(seq)
                } else {
                    over.borrow_mut().remove(&seq)
                };
                if changed {
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let content = div().flex_none().relative().child(row).child(measure);
        let mut out = div().relative().max_h(max).overflow_hidden().child(content);
        if view.collapse.over.borrow().contains(&seq) {
            let on = on_action.clone();
            out = out
                .child(
                    div()
                        .absolute()
                        .right(px(8.0))
                        .bottom(px(3.0))
                        .px(px(2.0))
                        .bg(theme_color(self.theme.messages.backgrounds.regular))
                        .text_size(style.font_size)
                        .line_height(style.font_size * 1.3)
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0x00d80a))
                        .child("..."),
                )
                // A click opens it rather than doing what is under it.
                .child(div().absolute().inset_0().on_mouse_down(
                    MouseButton::Left,
                    move |_, window: &mut Window, cx| {
                        cx.stop_propagation();
                        on(ChatAction::Expand(seq), window, cx);
                    },
                ));
        }
        out.into_any_element()
    }

    /// Opens a cut message for good.
    pub(super) fn expand_message(&mut self, split: SplitId, seq: u64, cx: &mut Context<Self>) {
        if let Some(view) = self.splits.get_mut(&split) {
            view.collapse.expanded.insert(seq);
            view.collapse.over.borrow_mut().remove(&seq);
            view.list.remeasure();
        }
        cx.notify();
    }
}
