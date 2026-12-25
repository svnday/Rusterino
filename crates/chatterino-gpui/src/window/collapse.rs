//! Long messages shown cut to a few lines (`collapseMessagesMinLines`,
//! `MessageFlag::Collapsed`), ending in a green "..."; a click opens
//! one for good (`handleMouseClick`). Also `wrapAsciiArt`. Same rules
//! as egui's `ChatView`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use chatterino_core::layout::SplitId;
use chatterino_core::{Message, MessageKind};
use gpui::{
    AnyElement, Bounds, Context, FontWeight, MouseButton, Pixels, Window, canvas, div, prelude::*,
    px, rgb,
};

use super::ChatWindow;
use crate::message::{ChatAction, OnAction, Style, tallest_line, theme_color};

/// Messages this far from the one drawn last stay measured.
const KEEP_MEASURED: u64 = 500;

/// A split's opened messages, and where the others are cut.
#[derive(Default)]
pub(super) struct Collapse {
    expanded: HashSet<u64>,
    cuts: Rc<RefCell<Cuts>>,
}

/// What a cut message shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cut {
    height: Pixels,
    /// How many of the row's items are on the lines shown.
    items: usize,
}

/// Where messages are cut, as last drawn; `None` for those that fit.
#[derive(Default)]
struct Cuts(HashMap<u64, Option<Cut>>);

impl Cuts {
    /// Notes where message `seq` is cut; whether that is news.
    fn set(&mut self, seq: u64, cut: Option<Cut>) -> bool {
        // Positions depend on the scroll offset, so the same height can
        // come out a hair different.
        let same = match (self.0.get(&seq), cut) {
            (Some(Some(old)), Some(new)) => {
                old.items == new.items && (old.height - new.height).abs() < px(0.5)
            }
            (Some(None), None) => true,
            _ => false,
        };
        if same {
            return false;
        }
        self.0.insert(seq, cut);
        if self.0.len() as u64 > 2 * KEEP_MEASURED {
            self.0.retain(|s, _| s.abs_diff(seq) < KEEP_MEASURED);
        }
        true
    }
}

/// Where a row's first `lines` lines end, if it has more
/// (`MessageLayoutContainer::breakLine`), and how many of its items are
/// on them. `items` are where the row's items were drawn, in order.
fn lines_end(
    items: &[Bounds<Pixels>],
    lines: usize,
    line_height: Pixels,
) -> Option<(Pixels, usize)> {
    let mut count = 0;
    let mut end: Option<Pixels> = None;
    // Line breaks and images that can't be shown have no height.
    let drawn = |(_, item): &(usize, &Bounds<Pixels>)| item.size.height > px(0.0);
    for (n, item) in items.iter().enumerate().filter(drawn) {
        // Everything on a line ends where the line does, or almost:
        // emotes reach a little past it.
        end = match end {
            Some(end) if item.bottom() < end + line_height / 2.0 => Some(end.min(item.bottom())),
            end => {
                if count == lines {
                    return end.map(|end| (end, n));
                }
                count += 1;
                Some(item.bottom())
            }
        };
    }
    None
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
    /// How many lines a message is cut to, `None` for all of them.
    fn collapsed_lines(
        &self,
        split: SplitId,
        seq: u64,
        msg: &Message,
        style: &Style,
    ) -> Option<usize> {
        let lines = self
            .session
            .settings
            .get(&chatterino_settings::keys::COLLPSE_MESSAGES_MIN_LINES);
        let view = self.splits.get(&split)?;
        usize::try_from(lines).ok().filter(|lines| {
            *lines > 0
                && !view.collapse.expanded.contains(&seq)
                && collapses(msg, style.moderation.is_some())
        })
    }

    /// How many items of a message's row are on the lines it is cut to,
    /// once that has been measured; `None` for all of them.
    pub(super) fn shown_items(
        &self,
        split: SplitId,
        seq: u64,
        msg: &Message,
        style: &Style,
    ) -> Option<usize> {
        self.collapsed_lines(split, seq, msg, style)?;
        let cuts = self.splits.get(&split)?.collapse.cuts.borrow();
        cuts.0.get(&seq).copied().flatten().map(|cut| cut.items)
    }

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
        let (Some(lines), Some(view)) = (
            self.collapsed_lines(split, seq, msg, style),
            self.splits.get(&split),
        ) else {
            return row;
        };
        let padding = px(style.density.row_padding());
        let line_height = style.line_height();
        // Which words share a line, and how tall emotes make it, is only
        // known once the row is laid out: a guess until then.
        let known = view.collapse.cuts.borrow().0.get(&seq).copied();
        let height = match known {
            Some(cut) => cut.map(|cut| cut.height),
            None => Some(tallest_line(msg, style) * lines as f32 + padding * 2.0),
        };
        let cuts = view.collapse.cuts.clone();
        let layouts = self.layouts.clone();
        let measure = canvas(
            // Laid out after the row, whose items have places by then.
            move |bounds, window, _| {
                let end = layouts
                    .borrow()
                    .get(&(split, seq))
                    .and_then(|row| lines_end(&row.items, lines, line_height));
                let cut = end.map(|(end, items)| Cut {
                    height: end - bounds.top() + padding,
                    items,
                });
                if cuts.borrow_mut().set(seq, cut) {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let content = div().flex_none().relative().child(row).child(measure);
        let mut out = div().relative().overflow_hidden().child(content);
        if let Some(height) = height {
            out = out.max_h(height);
        }
        if let Some(Some(_)) = known {
            let on = on_action.clone();
            out = out
                .child(
                    div()
                        .absolute()
                        .right(px(8.0))
                        .bottom(padding)
                        .px(px(2.0))
                        .bg(theme_color(self.theme.messages.backgrounds.regular))
                        .text_size(style.font_size)
                        .line_height(line_height)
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
            view.collapse.cuts.borrow_mut().0.remove(&seq);
            view.list.remeasure();
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, size};

    use super::*;

    /// An item whose bottom is at `bottom`.
    fn item(bottom: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(
            point(px(0.0), px(bottom - height)),
            size(px(20.0), px(height)),
        )
    }

    #[test]
    fn one_line_with_an_emote_fits_on_one_line() {
        // Text of 17 px, and an emote of 32 px that reaches 2 px past the
        // line.
        let row = [item(31.0, 17.0), item(33.0, 32.0), item(31.0, 17.0)];
        assert_eq!(lines_end(&row, 1, px(17.0)), None);
        // The emote first, as when the line starts with one.
        let row = [item(33.0, 32.0), item(31.0, 17.0)];
        assert_eq!(lines_end(&row, 1, px(17.0)), None);
    }

    #[test]
    fn longer_messages_are_cut_after_the_last_line_shown() {
        let row = [
            item(20.0, 17.0),
            item(20.0, 17.0),
            // The second line has an emote.
            item(48.0, 17.0),
            item(50.0, 32.0),
            item(65.0, 17.0),
        ];
        assert_eq!(lines_end(&row, 1, px(17.0)), Some((px(20.0), 2)));
        assert_eq!(lines_end(&row, 2, px(17.0)), Some((px(48.0), 4)));
        assert_eq!(lines_end(&row, 3, px(17.0)), None);
    }

    #[test]
    fn line_breaks_are_not_lines() {
        // A header, its line break, and the message.
        let row = [item(20.0, 17.0), item(20.0, 0.0), item(37.0, 17.0)];
        assert_eq!(lines_end(&row, 1, px(17.0)), Some((px(20.0), 2)));
        assert_eq!(lines_end(&row, 2, px(17.0)), None);
    }

    #[test]
    fn measured_cuts_settle_and_stay_few() {
        let cut = |height, items| {
            Some(Cut {
                height: px(height),
                items,
            })
        };
        let mut cuts = Cuts::default();
        assert!(cuts.set(1, cut(40.0, 5)));
        assert!(!cuts.set(1, cut(40.01, 5)));
        assert!(cuts.set(1, cut(40.0, 6)));
        assert!(cuts.set(1, None));
        assert!(!cuts.set(1, None));
        for seq in 0..10_000 {
            cuts.set(seq, None);
        }
        assert!(cuts.0.len() as u64 <= 2 * KEEP_MEASURED);
        assert!(cuts.0.contains_key(&9_999));
    }
}
