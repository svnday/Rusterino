//! How messages are drawn around their contents, as in egui's
//! `PaintOptions` (`MessageLayout::paint`): alternating backgrounds, a
//! separator line, and the last read message line.

use std::collections::HashMap;

use chatterino_settings::{Settings, enums::LastMessageLineStyle, keys};
use gpui::{AnyElement, IntoElement, ParentElement, Rgba, Styled, div, px};

use super::{ChatWindow, SplitId};
use crate::message::theme_color;

#[derive(Clone, Copy, Default)]
pub(super) struct PaintOptions {
    /// `alternateMessages`: every other message gets
    /// `messages.backgrounds.alternate`.
    alternate: Option<Rgba>,
    /// `separateMessages`: a 1 px `splits.messageSeperator` line on top.
    separator: Option<Rgba>,
    /// `showLastMessageIndicator`: the line under the last message read,
    /// dotted for `LastMessageLineStyle::Dotted`.
    last_read_line: Option<(Rgba, bool)>,
}

impl PaintOptions {
    /// Prism: alternate rows only lighten the see-through glass a
    /// little instead of covering it.
    pub(super) fn frost(&mut self) {
        if let Some(c) = &mut self.alternate {
            *c = Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.04,
            };
        }
    }

    /// The last read line's color, for the scrollbar's marker.
    pub(super) fn last_read_color(&self) -> Option<Rgba> {
        self.last_read_line.map(|(color, _)| color)
    }

    pub(super) fn from_settings(s: &Settings, theme: &chatterino_core::theme::Theme) -> Self {
        Self {
            alternate: s
                .get(&keys::ALTERNATE_MESSAGES)
                .then(|| theme_color(theme.messages.backgrounds.alternate)),
            separator: s
                .get(&keys::SEPARATE_MESSAGES)
                .then(|| theme_color(theme.splits.message_seperator)),
            // `lastMessageColor.isValid()`: no line for a bad color.
            last_read_line: s
                .get(&keys::SHOW_LAST_MESSAGE_INDICATOR)
                .then(|| chatterino_core::theme::parse_color(&s.get(&keys::LAST_MESSAGE_COLOR)))
                .flatten()
                .map(|c| {
                    let dotted = s.get(&keys::LAST_MESSAGE_PATTERN) == LastMessageLineStyle::Dotted;
                    (theme_color(c), dotted)
                }),
        }
    }
}

/// Per window: the selected tab and whether the window was active, to
/// see a tab stop being selected or the window lose focus.
#[derive(Default)]
pub(super) struct LastReadWatch {
    windows: HashMap<u64, (Option<u64>, bool)>,
}

impl ChatWindow {
    /// Wraps a message row in its background, separator and last read
    /// line. `ordinal` is the row's `MessageIndex::ordinal`.
    pub(super) fn paint_row(
        &self,
        split: SplitId,
        seq: u64,
        ordinal: u64,
        row: AnyElement,
    ) -> AnyElement {
        let paint = self.paint;
        let last_read = paint.last_read_line.filter(|_| {
            self.splits
                .get(&split)
                .is_some_and(|view| view.last_read == Some(seq))
        });
        let alternate = paint.alternate.filter(|_| ordinal % 2 == 1);
        if alternate.is_none() && paint.separator.is_none() && last_read.is_none() {
            return row;
        }
        let mut out = div().relative();
        if let Some(color) = alternate {
            out = out.bg(color);
        }
        out = out.child(row);
        if let Some(color) = paint.separator {
            out = out.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(1.0))
                    .bg(color),
            );
        }
        if let Some((color, dotted)) = last_read {
            let line = div()
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .h(px(1.0))
                .overflow_hidden();
            out = out.child(if dotted {
                // `Qt::VerPattern`: one pixel in eight.
                line.flex()
                    .gap(px(7.0))
                    .children((0..1000).map(|_| div().w(px(1.0)).h_full().flex_none().bg(color)))
            } else {
                line.bg(color)
            });
        }
        out.into_any_element()
    }

    /// `SplitNotebook::select` and `Window`'s `WindowDeactivate`: the
    /// splits of a tab that stops being selected, and of the selected tab
    /// when its window loses focus, remember their newest message for
    /// the last read line. `active` is `None` when only the tab may have
    /// changed.
    pub(super) fn watch_last_read(&mut self, uid: u64, active: Option<bool>) {
        let Some(window) = self.session.layout.windows.iter().find(|w| w.uid.0 == uid) else {
            return;
        };
        let selected = window.tabs.iter().find(|t| t.selected).map(|t| t.uid.0);
        let previous = self.last_read_watch.windows.get(&uid).copied();
        let focused = active.or(previous.map(|p| p.1)).unwrap_or(true);
        self.last_read_watch
            .windows
            .insert(uid, (selected, focused));
        let Some((was_selected, was_focused)) = previous else {
            return;
        };
        let mut left = Vec::new();
        if was_selected != selected {
            left.extend(was_selected);
        }
        if was_focused && !focused {
            left.extend(selected);
        }
        if left.is_empty() {
            return;
        }
        let splits: Vec<SplitId> = window
            .tabs
            .iter()
            .filter(|t| left.contains(&t.uid.0))
            .flat_map(|t| t.splits.splits().into_iter().map(|s| s.id))
            // Not the dragged one: it looks gone until it is dropped.
            .filter(|id| Some(*id) != self.dragged_split())
            .collect();
        for id in splits {
            if let Some(view) = self.splits.get_mut(&id) {
                let len = view.index.len();
                if len > 0 {
                    view.last_read = Some(view.index.seq(len - 1));
                }
            }
        }
    }

    /// Once per tick: tab changes in every window.
    pub(super) fn watch_last_read_tabs(&mut self) {
        let uids: Vec<u64> = self
            .session
            .layout
            .windows
            .iter()
            .map(|w| w.uid.0)
            .collect();
        for uid in uids {
            self.watch_last_read(uid, None);
        }
        let alive: Vec<u64> = self
            .session
            .layout
            .windows
            .iter()
            .map(|w| w.uid.0)
            .collect();
        self.last_read_watch
            .windows
            .retain(|uid, _| alive.contains(uid));
    }
}
