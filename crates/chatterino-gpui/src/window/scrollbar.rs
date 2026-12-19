//! A split's scrollbar (`Scrollbar`): the thumb, which can be dragged,
//! with the highlighted messages and the last read message marked on
//! it. `hideScrollbarThumb` hides it, `hideScrollbarHighlights` the
//! marks. Same rules as egui's.

use std::cell::Cell;
use std::rc::Rc;

use chatterino_core::message_view::MessageIndex;
use chatterino_core::{Channel, layout::SplitId};
use chatterino_settings::keys;
use gpui::{
    Bounds, DispatchPhase, Hitbox, HitboxBehavior, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Rgba, Window, canvas, fill, point, prelude::*, px, size,
};

use super::ChatWindow;
use crate::message::theme_color;

const WIDTH: f32 = 10.0;
const MIN_THUMB: f32 = 20.0;

/// The highlighted messages a split's scrollbar marks, found again only
/// when the shown messages change.
#[derive(Default)]
pub(super) struct BarMarks {
    /// The index's length and a sum of its seqs.
    key: (usize, u64),
    /// Positions in the index and colors.
    positions: Vec<(usize, Rgba)>,
}

impl BarMarks {
    /// `ChannelView::addHighlight`: only messages in memory are looked
    /// at; ones kept on disk get no mark.
    fn scan(&mut self, index: &MessageIndex, channel: &Channel) {
        let len = index.len();
        let sum = index
            .seqs()
            .fold(0u64, |sum, seq| sum.wrapping_mul(31).wrapping_add(seq));
        if self.key == (len, sum) {
            return;
        }
        self.key = (len, sum);
        self.positions.clear();
        for i in index.cold_len()..len {
            if let Some(msg) = index.message(channel, i)
                && msg.highlighted
                && let Some(c) = msg.rare.highlight_color
            {
                self.positions.push((i, theme_color([c.r, c.g, c.b, 255])));
            }
        }
    }
}

/// Where the thumb is in a bar of `bounds`: its top and height.
fn thumb(list: &ListState, bounds: Bounds<Pixels>) -> Option<(Pixels, Pixels)> {
    let max = list.max_offset_for_scrollbar().y;
    if max <= px(0.5) {
        return None;
    }
    let height = bounds.size.height;
    let top = (-list.scroll_px_offset_for_scrollbar().y).clamp(px(0.0), max);
    let thumb = (height * (height / (height + max)))
        .max(px(MIN_THUMB))
        .min(height);
    Some((bounds.origin.y + (height - thumb) * (top / max), thumb))
}

/// Scrolls so the thumb's top is at `y`.
fn drag_to(list: &ListState, bounds: Bounds<Pixels>, y: Pixels) {
    let Some((_, thumb)) = thumb(list, bounds) else {
        return;
    };
    let max = list.max_offset_for_scrollbar().y;
    let room = (bounds.size.height - thumb).max(px(1.0));
    let fraction = ((y - bounds.origin.y) / room).clamp(0.0, 1.0);
    list.set_offset_from_scrollbar(point(px(0.0), -(max * fraction)));
}

impl ChatWindow {
    /// The wheel speed-up over `split`'s chat, unless it is 1.
    pub(super) fn wheel_multiplier(&self, split: SplitId) -> Option<gpui::AnyElement> {
        let multiplier = self.session.settings.get(&keys::MOUSE_SCROLL_MULTIPLIER);
        if (multiplier - 1.0).abs() < 0.01 || multiplier <= 0.0 {
            return None;
        }
        let list = self.splits.get(&split)?.list.clone();
        Some(wheel_multiplier(list, multiplier))
    }

    /// The bar over the right edge of `split`'s chat, if it shows.
    pub(super) fn scrollbar(&self, split: SplitId, channel: &str) -> Option<gpui::AnyElement> {
        let settings = &self.session.settings;
        if settings.get(&keys::HIDE_SCROLLBAR_THUMB) {
            return None;
        }
        let highlights = !settings.get(&keys::HIDE_SCROLLBAR_HIGHLIGHTS);
        let marker = self.paint.last_read_color();
        // No marks in special channels (mentions and the like).
        let channel = self.session.state.channel(channel)?;
        let ignore = channel.is_special() && !channel.name.starts_with("/multi:");
        let view = self.splits.get(&split)?;
        if highlights && !ignore {
            view.bar.borrow_mut().scan(&view.index, channel);
        }
        let count = view.index.len();
        let marks: Vec<(usize, Rgba)> = if highlights && !ignore {
            view.bar.borrow().positions.clone()
        } else {
            Vec::new()
        };
        let last_read = marker.and_then(|color| {
            let i = view.index.find(view.last_read?)?;
            Some((i, color))
        });
        let list = view.list.clone();
        let grab = view.bar_grab.clone();
        let colors = &self.theme.scrollbars;
        let (track, thumb_color, thumb_held) = (
            theme_color(colors.background),
            theme_color(colors.thumb),
            theme_color(colors.thumb_selected),
        );
        Some(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |bounds, hitbox: Hitbox, window, _| {
                    let Some((top, height)) = thumb(&list, bounds) else {
                        return;
                    };
                    window.paint_quad(fill(bounds, track));
                    let color = if grab.get().is_some() {
                        thumb_held
                    } else {
                        thumb_color
                    };
                    let thumb_bounds = Bounds::new(
                        point(bounds.origin.x + px(2.0), top),
                        size(bounds.size.width - px(4.0), height),
                    );
                    window.paint_quad(fill(thumb_bounds, color).corner_radii(px(2.0)));
                    paint_marks(window, bounds, count, &marks, last_read);
                    listen(window, &hitbox, bounds, &list, &grab);
                },
            )
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .w(px(WIDTH))
            .into_any_element(),
        )
    }
}

/// `mouseScrollMultiplier`: the wheel scrolls `multiplier` times as far
/// over `list`. Runs before the list's own wheel handling, which it then
/// stops.
pub(super) fn wheel_multiplier(list: ListState, multiplier: f32) -> gpui::AnyElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let list = list.clone();
            window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture
                    || !list.viewport_bounds().contains(&event.position)
                {
                    return;
                }
                let delta = event.delta.pixel_delta(px(20.0)).y * multiplier;
                let max = list.max_offset_for_scrollbar().y;
                let top = (-list.scroll_px_offset_for_scrollbar().y).min(max);
                let top = (top - delta).clamp(px(0.0), max);
                list.set_offset_from_scrollbar(point(px(0.0), -top));
                cx.stop_propagation();
                window.refresh();
            });
        },
    )
    .absolute()
    .size_0()
    .into_any_element()
}

/// `Scrollbar::paintEvent`'s highlights (a quarter of the bar's width in
/// the middle, one message tall or at least 2 px) and last read marker.
fn paint_marks(
    window: &mut Window,
    bar: Bounds<Pixels>,
    count: usize,
    marks: &[(usize, Rgba)],
    last_read: Option<(usize, Rgba)>,
) {
    if count == 0 {
        return;
    }
    let step = bar.size.height / count as f32;
    let height = step.max(px(2.0)).ceil();
    let (x, w) = (
        bar.origin.x + bar.size.width * (3.0 / 8.0),
        bar.size.width / 4.0,
    );
    for &(i, color) in marks {
        let y = bar.origin.y + step * i as f32;
        window.paint_quad(fill(Bounds::new(point(x, y), size(w, height)), color));
    }
    if let Some((i, color)) = last_read {
        let y = (bar.origin.y + step * (i + 1) as f32)
            .round()
            .min(bar.origin.y + bar.size.height - px(1.0));
        let line = Bounds::new(point(bar.origin.x, y), size(bar.size.width, px(1.0)));
        window.paint_quad(fill(line, color));
    }
}

/// Pressing the bar grabs the thumb (a press beside it moves it there
/// first); dragging scrolls. None of it reaches the chat under the bar,
/// so it never selects text.
fn listen(
    window: &mut Window,
    hitbox: &Hitbox,
    bounds: Bounds<Pixels>,
    list: &ListState,
    grab: &Rc<Cell<Option<Pixels>>>,
) {
    let (hit, list_down, grab_down) = (hitbox.clone(), list.clone(), grab.clone());
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !hit.is_hovered(window)
        {
            return;
        }
        let Some((top, height)) = thumb(&list_down, bounds) else {
            return;
        };
        let y = event.position.y;
        let offset = if y >= top && y <= top + height {
            y - top
        } else {
            // Centred under the pointer.
            let offset = height / 2.0;
            drag_to(&list_down, bounds, y - offset);
            offset
        };
        grab_down.set(Some(offset));
        list_down.scrollbar_drag_started();
        cx.stop_propagation();
        window.refresh();
    });
    let (list_move, grab_move) = (list.clone(), grab.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        let Some(offset) = grab_move.get() else {
            return;
        };
        if phase != DispatchPhase::Bubble {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            grab_move.set(None);
            list_move.scrollbar_drag_ended();
            window.refresh();
            return;
        }
        drag_to(&list_move, bounds, event.position.y - offset);
        cx.stop_propagation();
        window.refresh();
    });
    let (list_up, grab_up) = (list.clone(), grab.clone());
    window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || grab_up.get().is_none() {
            return;
        }
        grab_up.set(None);
        list_up.scrollbar_drag_ended();
        cx.stop_propagation();
        window.refresh();
    });
}
