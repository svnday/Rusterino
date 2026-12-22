//! A tab group's panel: its chats as rows styled like tabs, under the
//! group's item. A
//! click pins a chat beside the group (or puts it back); a drag moves it
//! within the group, or out onto the tab bar like any other tab.

use std::time::{Duration, Instant};

use chatterino_core::layout::Rect;
use chatterino_core::notebook_layout::TabLocation;
use chatterino_core::tab_groups;
use chatterino_core::tab_highlight::HighlightState;
use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, MouseMoveEvent, SharedString, Window, div,
    prelude::*, px,
};

use super::super::ChatWindow;
use super::{Dragged, NotebookView, TAB_FONT_SIZE, TabDrag, TabInfo, place, text_width};
use crate::message::theme_color;

/// A chat's row: its height, and the space around and between rows.
const CHIP_HEIGHT: f32 = 26.0;
const PAD: f32 = 6.0;
const GAP: f32 = 3.0;
/// The row of actions under the chats.
const ACTIONS_HEIGHT: f32 = 24.0;

/// The open panel of a window's group.
pub(super) struct OpenPanel {
    pub(super) window: u64,
    pub(super) name: String,
}

/// The panel, laid out for a frame.
pub(super) struct PanelView {
    name: String,
    rect: Rect,
    chips: Vec<Chip>,
    actions: Vec<(SharedString, Rect, Action)>,
}

struct Chip {
    /// The tab's index in the window.
    index: usize,
    info: TabInfo,
    rect: Rect,
    /// The width of the tab that follows the pointer when it is dragged.
    ghost_width: f32,
}

#[derive(Clone, Copy)]
enum Action {
    Collapse,
    ShowInBar,
    Together,
}

/// Stacks `count` rows; returns each row's offset from the panel's
/// corner and the panel's height.
fn stack(count: usize) -> (Vec<(f32, f32)>, f32) {
    let out: Vec<(f32, f32)> = (0..count)
        .map(|i| (PAD, PAD + i as f32 * (CHIP_HEIGHT + GAP)))
        .collect();
    let rows_height = if count == 0 {
        0.0
    } else {
        count as f32 * (CHIP_HEIGHT + GAP) - GAP
    };
    (out, PAD + rows_height + GAP + ACTIONS_HEIGHT + PAD)
}

impl ChatWindow {
    /// A click on a group's item: opens its panel, or closes it.
    pub(super) fn toggle_group_panel(&mut self, name: &str, cx: &mut Context<Self>) {
        let window = self.window().uid.0;
        let open = self
            .notebook
            .panel
            .as_ref()
            .is_some_and(|p| p.window == window && p.name == name);
        // The press that closed it from outside comes back as this click.
        let just_closed = self
            .notebook
            .panel_closed
            .take()
            .is_some_and(|(n, at)| n == name && at.elapsed() < Duration::from_millis(400));
        self.notebook.panel = (!open && !just_closed).then(|| OpenPanel {
            window,
            name: name.to_owned(),
        });
        cx.notify();
    }

    pub(super) fn close_group_panel(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = self.notebook.panel.take() {
            self.notebook.panel_closed = Some((panel.name, Instant::now()));
            cx.notify();
        }
    }

    /// Lays out the open panel of this window, under (or beside) its
    /// group's item.
    pub(super) fn panel_layout(
        &mut self,
        view: &NotebookView,
        tabs: &[TabInfo],
        window: &mut Window,
    ) -> Option<PanelView> {
        let uid = self.window().uid.0;
        let panel = self.notebook.panel.as_ref().filter(|p| p.window == uid)?;
        let name = panel.name.clone();
        let anchor = view
            .items
            .iter()
            .zip(&view.layout.tabs)
            .find_map(|((item, _), rect)| {
                matches!(item, tab_groups::StripItem::Group { name: n, .. } if *n == name)
                    .then_some(*rect)
            });
        let Some(anchor) = anchor else {
            // The group ended, or shows open in the strip.
            self.notebook.panel = None;
            return None;
        };
        let members: Vec<usize> = (0..tabs.len())
            .filter(|&i| tabs[i].group.as_deref() == Some(name.as_str()))
            .collect();
        let (win_w, win_h) = (view.size.0, view.size.1 + view.top);
        let actions_width = text_width("Collapse group", window)
            + text_width("Side by side", window)
            + text_width("Show tabs in the tab bar", window)
            + 48.0
            + 2.0 * GAP
            + 2.0 * PAD;
        let widest = members
            .iter()
            .map(|&i| text_width(&tabs[i].title, window) + tabs[i].logos_width() + 40.0 + 2.0 * PAD)
            .fold(0.0, f32::max);
        let width = anchor
            .w
            .max(actions_width)
            .max(widest.min(320.0))
            .min((win_w - 8.0).max(120.0));
        let inner = width - 2.0 * PAD;
        let (offsets, height) = stack(members.len());
        let (x, y) = match view.location {
            TabLocation::Top => (anchor.x, anchor.y + anchor.h + 2.0),
            TabLocation::Bottom => (anchor.x, anchor.y - height - 2.0),
            TabLocation::Left => (anchor.x + anchor.w + 2.0, anchor.y),
            TabLocation::Right => (anchor.x - width - 2.0, anchor.y),
        };
        let x = x.min(win_w - width - 4.0).max(4.0);
        let y = y.min(win_h - height - 4.0).max(view.top);
        let chips = members
            .iter()
            .zip(&offsets)
            .map(|(&index, &(dx, dy))| Chip {
                index,
                info: tabs[index].clone(),
                ghost_width: (text_width(&tabs[index].title, window) + 26.0).clamp(48.0, 180.0),
                rect: Rect {
                    x: x + dx,
                    y: y + dy,
                    w: inner,
                    h: CHIP_HEIGHT,
                },
            })
            .collect();
        let mut actions = Vec::new();
        let mut ax = x + PAD;
        let ay = y + height - PAD - ACTIONS_HEIGHT;
        if members.iter().any(|&i| tabs[i].pinned) {
            let label = "Collapse group";
            let w = text_width(label, window) + 16.0;
            actions.push((
                SharedString::from(label),
                Rect {
                    x: ax,
                    y: ay,
                    w,
                    h: ACTIONS_HEIGHT,
                },
                Action::Collapse,
            ));
            ax += w + GAP;
        }
        let label = "Side by side";
        let w = text_width(label, window) + 16.0;
        actions.push((
            SharedString::from(label),
            Rect {
                x: ax,
                y: ay,
                w,
                h: ACTIONS_HEIGHT,
            },
            Action::Together,
        ));
        ax += w + GAP;
        let label = "Show tabs in the tab bar";
        actions.push((
            SharedString::from(label),
            Rect {
                x: ax,
                y: ay,
                w: text_width(label, window) + 16.0,
                h: ACTIONS_HEIGHT,
            },
            Action::ShowInBar,
        ));
        Some(PanelView {
            name,
            rect: Rect {
                x,
                y,
                w: width,
                h: height,
            },
            chips,
            actions,
        })
    }

    /// The panel and, behind it, a backdrop that closes it on a press
    /// outside.
    pub(super) fn panel_elements(
        &mut self,
        panel: PanelView,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let window_uid = self.window().uid.0;
        self.notebook.panel_rect = Some((window_uid, panel.rect));
        let theme = &self.theme.tabs;
        let backdrop = div()
            .id("group-panel-backdrop")
            .absolute()
            .inset_0()
            .on_any_mouse_down(cx.listener(|this, _, _, cx| this.close_group_panel(cx)));
        let accent = theme_color(theme.selected.line.regular);
        let mut boxed = place(panel.rect)
            .id("group-panel")
            .occlude()
            .rounded(px(6.0))
            .border_1()
            .border_color(theme_color(theme.divider_line))
            .bg(theme_color(self.theme.window.background))
            .shadow_lg()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation());
        let origin = (panel.rect.x, panel.rect.y);
        let dragging = self.notebook.drag.as_ref().and_then(|d| match &d.dragged {
            Dragged::Tab(uid) if d.moving() => Some(*uid),
            _ => None,
        });
        for chip in panel.chips {
            let faded = dragging == Some(chip.info.uid);
            boxed = boxed.child(self.chip_element(chip, origin, faded, accent, cx));
        }
        for (label, rect, action) in panel.actions {
            let name = panel.name.clone();
            let hover = theme_color(theme.regular.backgrounds.hover);
            boxed = boxed.child(
                place(Rect {
                    x: rect.x - origin.0,
                    y: rect.y - origin.1,
                    ..rect
                })
                .id(SharedString::from(format!("group-panel-{label}")))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.0))
                .text_size(px(TAB_FONT_SIZE))
                .text_color(theme_color(theme.regular.text))
                .opacity(0.8)
                .hover(move |s| s.bg(hover).opacity(1.0))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| match action {
                    Action::Collapse => this.unpin_group(&name, cx),
                    Action::Together => {
                        this.close_group_panel(cx);
                        this.view_group_together(&name, cx);
                    }
                    Action::ShowInBar => {
                        this.expand_group(&name, true, cx);
                        this.close_group_panel(cx);
                    }
                }))
                .child(label),
            );
        }
        vec![backdrop.into_any_element(), boxed.into_any_element()]
    }

    /// One chat of the panel, a row drawn like a tab: pinned ones like the
    /// selected tab.
    fn chip_element(
        &self,
        chip: Chip,
        origin: (f32, f32),
        faded: bool,
        accent: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme.tabs;
        let info = &chip.info;
        let colors = if info.pinned {
            &theme.selected
        } else {
            match info.highlight {
                HighlightState::Highlighted => &theme.highlighted,
                HighlightState::NewMessage => &theme.new_message,
                HighlightState::None => &theme.regular,
            }
        };
        let hover = theme_color(colors.backgrounds.hover);
        let line = if info.pinned {
            accent
        } else {
            theme_color(colors.line.regular)
        };
        let rect = chip.rect;
        let local = Rect {
            x: rect.x - origin.0,
            y: rect.y - origin.1,
            ..rect
        };
        let window_uid = self.window().uid.0;
        let (uid, index) = (info.uid, chip.index);
        let title = SharedString::from(info.title.clone());
        let ghost_width = chip.ghost_width;
        let mut el = place(local)
            .id(("group-chip", uid))
            .when(self.notebook.drag.is_none(), |c| {
                c.tooltip(self.tip(tab_groups::panel_chat_hint(info.pinned)))
            })
            .rounded(px(3.0))
            .overflow_hidden()
            .bg(theme_color(colors.backgrounds.regular))
            .when(!info.pinned, |c| c.hover(move |s| s.bg(hover)))
            .when(faded, |c| c.opacity(0.35))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(2.0))
                    .bg(line),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .pl(px(10.0))
                    .pr(px(18.0))
                    .text_size(px(TAB_FONT_SIZE))
                    .text_color(theme_color(colors.text))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .children(info.label()),
            );
        // Picked with Ctrl+click.
        if self.in_multi(uid) {
            el = el.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(3.0))
                    .border_2()
                    .border_color(accent)
                    .bg(accent.opacity(0.15)),
            );
        }
        if info.live.live || info.live.rerun {
            let color = if info.live.live {
                theme.live_indicator
            } else {
                theme.rerun_indicator
            };
            el = el.child(
                div()
                    .absolute()
                    .top(px((CHIP_HEIGHT - 6.0) / 2.0))
                    .right(px(8.0))
                    .size(px(6.0))
                    .rounded_full()
                    .bg(theme_color(color)),
            );
        }
        el.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                // Ctrl+click picks chats here too.
                if event.modifiers.control || event.modifiers.platform {
                    this.toggle_multi(uid, cx);
                    return;
                }
                if !this.in_multi(uid) {
                    this.clear_multi(cx);
                }
                let at = (event.position.x.as_f32(), event.position.y.as_f32());
                // The ghost is tab sized, not row wide.
                let w = (ghost_width).min(rect.w);
                this.notebook.drag = Some(TabDrag {
                    window: window_uid,
                    dragged: Dragged::Tab(uid),
                    size: (w, rect.h),
                    drop: None,
                    start: at,
                    pointer: at,
                    title: title.clone(),
                    from_panel: true,
                });
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_tab_menu(uid, event.position, cx);
            }),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            this.chip_dragged_over(window_uid, index, rect, event, cx);
        }))
        .into_any_element()
    }

    /// A drag over a chat of the panel: within its own group it goes
    /// above or below the chat; from elsewhere it joins the group.
    fn chip_dragged_over(
        &mut self,
        window_uid: u64,
        target: usize,
        rect: Rect,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if !event.dragging() {
            return;
        }
        let Some(drag) = &self.notebook.drag else {
            return;
        };
        if drag.window != window_uid {
            return;
        }
        let x = event.position.x.as_f32() - rect.x;
        let y = event.position.y.as_f32() - rect.y;
        if x < 0.0 || y < 0.0 || x >= rect.w || y >= rect.h {
            return;
        }
        let tabs = &self.window().tabs;
        let Some(target_tab) = tabs.get(target) else {
            return;
        };
        let drop = match &drag.dragged {
            Dragged::Tab(uid) if target_tab.uid.0 == *uid => None,
            Dragged::Tab(uid) => {
                let same = tabs
                    .iter()
                    .find(|t| t.uid.0 == *uid)
                    .is_some_and(|t| t.group.is_some() && t.group == target_tab.group);
                Some(if same {
                    tab_groups::Drop::Insert {
                        target,
                        after: y >= rect.h / 2.0,
                    }
                } else {
                    tab_groups::Drop::Merge(target)
                })
            }
            Dragged::Group(_) => None,
        };
        let new = drop.map(|d| (d, rect));
        if let Some(drag) = &mut self.notebook.drag
            && drag.drop != new
        {
            drag.drop = new;
            cx.notify();
        }
    }

    /// Whether `pos` (window points) is on the open panel of `window`.
    pub(super) fn on_panel(&self, window: u64, pos: (f32, f32)) -> bool {
        self.notebook
            .panel
            .as_ref()
            .is_some_and(|p| p.window == window)
            && self
                .notebook
                .panel_rect
                .is_some_and(|(w, r)| w == window && super::contains(&r, pos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chats_stack_as_rows() {
        let (at, height) = stack(3);
        assert_eq!(at[0], (PAD, PAD));
        assert_eq!(at[1], (PAD, PAD + CHIP_HEIGHT + GAP));
        assert_eq!(at[2], (PAD, PAD + 2.0 * (CHIP_HEIGHT + GAP)));
        assert!(height > 3.0 * CHIP_HEIGHT + ACTIONS_HEIGHT);
    }
}
