//! Right-click menus (`QMenu`): entries with a shortcut text, check marks
//! and disabled entries, separators, and one level of submenus. A menu
//! belongs to the window it was opened in, closes on a click outside it
//! or Escape, and runs the picked entry's action on the [`ChatWindow`].
//!
//! ```ignore
//! self.open_menu(position, vec![
//!     MenuEntry::item("Rename Tab…", |this, cx| this.rename(cx)),
//!     MenuEntry::Separator,
//!     MenuEntry::item("Lock Tab Layout", ..).checked(locked),
//!     MenuEntry::submenu("Tab visibility", vec![..]),
//! ], cx);
//! ```

use std::rc::Rc;

use gpui::{
    Context, Div, Keystroke, Pixels, Point, SharedString, Stateful, Subscription, Window, div,
    point, prelude::*, px,
};

use super::ChatWindow;
use crate::message::theme_color;

const ROW_HEIGHT: f32 = 24.0;
const SEPARATOR_HEIGHT: f32 = 9.0;
const PADDING: f32 = 4.0;
const MIN_WIDTH: f32 = 160.0;

/// Builds a menu's rows again.
type BuildRows = dyn Fn(&ChatWindow) -> Vec<MenuEntry>;
/// Moves the row known as the first id to the place of the second.
type MoveRow = dyn Fn(&mut ChatWindow, u64, u64);

/// What dropping a row outside its menu does, for the row known as the id.
type DropRow = dyn Fn(&mut ChatWindow, u64, &mut Context<ChatWindow>);

/// What picking an entry does.
type Action = Rc<dyn Fn(&mut ChatWindow, &mut Context<ChatWindow>)>;

/// One line of a menu.
pub(super) enum MenuEntry {
    Item {
        label: SharedString,
        shortcut: SharedString,
        /// `Some` draws a check box, checked or not.
        checked: Option<bool>,
        enabled: bool,
        action: Action,
    },
    Separator,
    /// Opens its entries on hover; a click runs its action, if any.
    Submenu {
        label: SharedString,
        checked: Option<bool>,
        enabled: bool,
        action: Option<Action>,
        entries: Vec<MenuEntry>,
        /// A row that can be dragged to another place in the menu (see
        /// [`Reorder`]), by an id the reordering knows it by.
        drag: Option<u64>,
    },
}

/// A menu whose rows can be dragged into another order: `entries` builds
/// them again after each move, `moved` makes the move.
pub(super) struct Reorder {
    pub(super) entries: Rc<BuildRows>,
    pub(super) moved: Rc<MoveRow>,
    dropped: Rc<DropRow>,
    /// The row held, and whether it has moved since the press.
    dragging: Option<u64>,
    did_move: bool,
}

impl Reorder {
    pub(super) fn new(
        entries: impl Fn(&ChatWindow) -> Vec<MenuEntry> + 'static,
        moved: impl Fn(&mut ChatWindow, u64, u64) + 'static,
        dropped: impl Fn(&mut ChatWindow, u64, &mut Context<ChatWindow>) + 'static,
    ) -> Self {
        Self {
            entries: Rc::new(entries),
            moved: Rc::new(moved),
            dropped: Rc::new(dropped),
            dragging: None,
            did_move: false,
        }
    }
}

impl MenuEntry {
    pub(super) fn item(
        label: impl Into<SharedString>,
        action: impl Fn(&mut ChatWindow, &mut Context<ChatWindow>) + 'static,
    ) -> Self {
        Self::Item {
            label: label.into(),
            shortcut: SharedString::default(),
            checked: None,
            enabled: true,
            action: Rc::new(action),
        }
    }

    pub(super) fn submenu(label: impl Into<SharedString>, entries: Vec<MenuEntry>) -> Self {
        Self::Submenu {
            label: label.into(),
            checked: None,
            enabled: true,
            action: None,
            entries,
            drag: None,
        }
    }

    /// The row can be dragged to reorder the menu, known as `id`.
    pub(super) fn draggable(mut self, id: u64) -> Self {
        if let Self::Submenu { drag, .. } = &mut self {
            *drag = Some(id);
        }
        self
    }

    /// Shows a check box, checked when `on`.
    pub(super) fn checked(mut self, on: bool) -> Self {
        if let Self::Item { checked, .. } | Self::Submenu { checked, .. } = &mut self {
            *checked = Some(on);
        }
        self
    }

    /// What a click on a submenu's own row does.
    pub(super) fn on_click(
        mut self,
        on_click: impl Fn(&mut ChatWindow, &mut Context<ChatWindow>) + 'static,
    ) -> Self {
        if let Self::Submenu { action, .. } = &mut self {
            *action = Some(Rc::new(on_click));
        }
        self
    }

    pub(super) fn enabled(mut self, on: bool) -> Self {
        match &mut self {
            Self::Item { enabled, .. } | Self::Submenu { enabled, .. } => *enabled = on,
            Self::Separator => {}
        }
        self
    }

    /// The hotkey's text, shown on the right.
    #[expect(dead_code, reason = "for the hotkeys' texts in the tab menu")]
    pub(super) fn shortcut(mut self, text: impl Into<SharedString>) -> Self {
        if let Self::Item { shortcut, .. } = &mut self {
            *shortcut = text.into();
        }
        self
    }

    fn height(&self) -> f32 {
        match self {
            Self::Separator => SEPARATOR_HEIGHT,
            _ => ROW_HEIGHT,
        }
    }
}

/// The open menu.
pub(super) struct ContextMenu {
    /// The window (uid) it is in.
    window: u64,
    at: Point<Pixels>,
    entries: Vec<MenuEntry>,
    /// The submenu shown, by its entry's index.
    open: Option<usize>,
    pub(super) reorder: Option<Reorder>,
    /// Escape closes it, before any key binding sees the key.
    _escape: Subscription,
}

impl ChatWindow {
    /// Opens a menu at `at` (in the current window) in place of any other.
    pub(super) fn open_menu(
        &mut self,
        at: Point<Pixels>,
        entries: Vec<MenuEntry>,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let escape = cx.intercept_keystrokes(move |event, _, cx| {
            if !is_escape(&event.keystroke) {
                return;
            }
            // Only Escape typed in the menu's window.
            let close = this
                .update(cx, |this, _| {
                    this.context_menu
                        .as_ref()
                        .is_some_and(|m| m.window == this.window().uid.0)
                })
                .unwrap_or(false);
            if close {
                cx.stop_propagation();
                this.update(cx, |this, cx| this.close_menu(cx)).ok();
            }
        });
        self.context_menu = Some(ContextMenu {
            window: self.window().uid.0,
            at,
            entries,
            open: None,
            reorder: None,
            _escape: escape,
        });
        cx.notify();
    }

    /// Makes the open menu's draggable rows reorderable.
    pub(super) fn set_menu_reorder(&mut self, reorder: Reorder) {
        if let Some(menu) = &mut self.context_menu {
            menu.reorder = Some(reorder);
        }
    }

    /// A press on a draggable row.
    fn menu_drag_start(&mut self, id: u64) {
        if let Some(r) = self.context_menu.as_mut().and_then(|m| m.reorder.as_mut()) {
            r.dragging = Some(id);
            r.did_move = false;
        }
    }

    /// The button came up, `outside` the menu or not. A row let go outside
    /// is dropped out of the menu's list (and the menu closes).
    fn menu_drag_end(&mut self, outside: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.as_mut() else {
            return;
        };
        let window = menu.window;
        let Some(r) = menu.reorder.as_mut() else {
            return;
        };
        let Some(row) = r.dragging.take() else {
            return;
        };
        if !outside {
            return;
        }
        let dropped = r.dropped.clone();
        self.context_menu = None;
        self.with_window(window, |this| dropped(this, row, cx));
        cx.notify();
    }

    /// The pointer moved over the draggable row `over` with a row held.
    fn menu_drag_over(&mut self, over: u64, cx: &mut Context<Self>) {
        let Some(menu) = &self.context_menu else {
            return;
        };
        let window = menu.window;
        let Some(r) = &menu.reorder else {
            return;
        };
        let Some(from) = r.dragging.filter(|&from| from != over) else {
            return;
        };
        let (moved, build) = (r.moved.clone(), r.entries.clone());
        self.with_window(window, |this| {
            moved(this, from, over);
            let entries = build(this);
            if let Some(menu) = &mut this.context_menu {
                menu.entries = entries;
                menu.open = None;
                if let Some(r) = &mut menu.reorder {
                    r.did_move = true;
                }
            }
        });
        cx.notify();
    }

    /// Whether the last press on a row ended in a drag, not a click.
    fn menu_drag_moved(&self) -> bool {
        self.context_menu
            .as_ref()
            .and_then(|m| m.reorder.as_ref())
            .is_some_and(|r| r.did_move)
    }

    pub(super) fn context_menu_window(&self) -> Option<u64> {
        self.context_menu.as_ref().map(|m| m.window)
    }

    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Runs the entry at `path` (an index, then a submenu's index).
    fn pick(&mut self, path: (usize, Option<usize>), cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        let entry = menu.entries.get(path.0);
        let entry = match (entry, path.1) {
            (Some(MenuEntry::Submenu { entries, .. }), Some(i)) => entries.get(i),
            (entry, None) => entry,
            _ => None,
        };
        let action = match entry {
            Some(MenuEntry::Item {
                enabled: true,
                action,
                ..
            }) => Some(action.clone()),
            Some(MenuEntry::Submenu {
                enabled: true,
                action,
                ..
            }) => action.clone(),
            _ => None,
        };
        // A click on a reorderable list's row (a pin toggle) keeps the
        // list open, with its rows made again.
        let keep = path.1.is_none()
            && menu.reorder.is_some()
            && matches!(entry, Some(MenuEntry::Submenu { .. }));
        if let Some(action) = action {
            // On the window the menu was opened in.
            self.with_window(menu.window, |this| action(this, cx));
        }
        if keep {
            let mut menu = menu;
            if let Some(build) = menu.reorder.as_ref().map(|r| r.entries.clone()) {
                self.with_window(menu.window, |this| menu.entries = build(this));
            }
            self.context_menu = Some(menu);
        }
        cx.notify();
    }

    /// The open menu, if it is in the window being drawn: over
    /// everything, with a backdrop that closes it on a click outside.
    pub(super) fn context_menu_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let menu = self.context_menu.as_ref()?;
        if menu.window != self.window().uid.0 {
            return None;
        }
        let size = window.viewport_size();
        let (width, height) = panel_size(&menu.entries, window);
        // Kept inside the window.
        let x = menu.at.x.min(size.width - px(width)).max(px(0.0));
        let y = menu.at.y.min(size.height - px(height)).max(px(0.0));
        let mut overlay = div()
            .id("context-menu")
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _, _, cx| this.close_menu(cx)))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    let (px_x, px_y) = (event.position.x.as_f32(), event.position.y.as_f32());
                    let inside = px_x >= x.as_f32()
                        && px_x <= x.as_f32() + width
                        && px_y >= y.as_f32()
                        && px_y <= y.as_f32() + height;
                    this.menu_drag_end(!inside, cx);
                }),
            )
            .child(self.menu_panel(&menu.entries, None, point(x, y), width, cx));
        if let Some(index) = menu.open
            && let Some(MenuEntry::Submenu { entries, .. }) = menu.entries.get(index)
        {
            let (sub_width, sub_height) = panel_size(entries, window);
            let row_y: f32 = menu.entries[..index].iter().map(MenuEntry::height).sum();
            // To the right of the menu, else to its left, else (in a
            // narrow window) under its entry.
            let right = x + px(width - 2.0);
            let left = x - px(sub_width - 2.0);
            let (sx, sy) = if right + px(sub_width) <= size.width {
                (right, y + px(row_y))
            } else if left >= px(0.0) {
                (left, y + px(row_y))
            } else {
                (
                    (x + px(16.0)).min(size.width - px(sub_width)).max(px(0.0)),
                    y + px(row_y + ROW_HEIGHT),
                )
            };
            let sy = sy.min(size.height - px(sub_height)).max(px(0.0));
            overlay =
                overlay.child(self.menu_panel(entries, Some(index), point(sx, sy), sub_width, cx));
        }
        Some(overlay)
    }

    /// One menu's box; `parent` is the entry a submenu belongs to.
    fn menu_panel(
        &self,
        entries: &[MenuEntry],
        parent: Option<usize>,
        at: Point<Pixels>,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let splits = &self.theme.splits;
        let hover = theme_color(splits.input.background);
        let text = theme_color(splits.header.text);
        let faint = theme_color(self.theme.messages.text_colors.system);
        let border = theme_color(splits.header.border);
        let mut panel = div()
            .absolute()
            .left(at.x)
            .top(at.y)
            .w(px(width))
            .py(px(PADDING))
            .rounded(px(3.0))
            .border_1()
            .border_color(border)
            .bg(theme_color(splits.header.background))
            .text_size(px(12.0))
            .text_color(text)
            // Clicks in the menu don't close it.
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation());
        let has_checks = has_checks(entries);
        for (i, entry) in entries.iter().enumerate() {
            let path = match parent {
                Some(p) => (p, Some(i)),
                None => (i, None),
            };
            let id = ("menu-entry", path.0 * 1000 + path.1.unwrap_or(999));
            let line = match entry {
                MenuEntry::Separator => {
                    panel = panel.child(
                        div()
                            .h(px(SEPARATOR_HEIGHT))
                            .flex()
                            .items_center()
                            .child(div().h(px(1.0)).w_full().bg(border)),
                    );
                    continue;
                }
                MenuEntry::Item {
                    label,
                    shortcut,
                    checked,
                    enabled,
                    ..
                } => {
                    let enabled = *enabled;
                    row(
                        id,
                        label.clone(),
                        has_checks.then_some(checked.unwrap_or(false)),
                    )
                    .when(!shortcut.is_empty(), |r| {
                        r.child(
                            div()
                                .flex_none()
                                .pl(px(16.0))
                                .text_color(faint)
                                .child(shortcut.clone()),
                        )
                    })
                    .when(enabled, |r| {
                        r.cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(path, cx)))
                    })
                    .when(!enabled, |r| r.opacity(0.5))
                    .on_hover(cx.listener(
                        move |this, hovered: &bool, _, cx| {
                            // Over another entry of the main menu, its
                            // submenu closes.
                            if *hovered
                                && parent.is_none()
                                && let Some(menu) = &mut this.context_menu
                                && menu.open.is_some()
                            {
                                menu.open = None;
                                cx.notify();
                            }
                        },
                    ))
                }
                MenuEntry::Submenu {
                    label,
                    enabled,
                    checked,
                    action,
                    drag,
                    ..
                } => {
                    let enabled = *enabled;
                    let drag = *drag;
                    let clickable = enabled && action.is_some();
                    let open = self
                        .context_menu
                        .as_ref()
                        .is_some_and(|m| parent.is_none() && m.open == Some(i));
                    row(
                        id,
                        label.clone(),
                        has_checks.then_some(checked.unwrap_or(false)),
                    )
                    .child(div().flex_none().pl(px(16.0)).child("›"))
                    .when(clickable, |r| {
                        r.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                // Letting go after a drag is not a pick.
                                if !this.menu_drag_moved() {
                                    this.pick(path, cx);
                                }
                            }))
                    })
                    .when_some(drag, |r, id| {
                        r.on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _, _, _| this.menu_drag_start(id)),
                        )
                        .on_mouse_move(cx.listener(
                            move |this, event: &gpui::MouseMoveEvent, _, cx| {
                                if event.dragging() {
                                    this.menu_drag_over(id, cx);
                                }
                            },
                        ))
                    })
                    .when(open, |r| r.bg(hover))
                    .when(enabled, |r| {
                        r.hover(move |s| s.bg(hover)).on_hover(cx.listener(
                            move |this, hovered: &bool, _, cx| {
                                // One level of submenus only.
                                if *hovered
                                    && parent.is_none()
                                    && let Some(menu) = &mut this.context_menu
                                    && menu.reorder.as_ref().is_none_or(|r| r.dragging.is_none())
                                {
                                    menu.open = Some(i);
                                    cx.notify();
                                }
                            },
                        ))
                    })
                    .when(!enabled, |r| r.opacity(0.5))
                }
            };
            panel = panel.child(line);
        }
        self.floating(panel, ("menu-panel", parent.map_or(0, |p| p + 1)))
    }
}

/// An entry's row: an optional check box, then the label.
fn row(id: (&'static str, usize), label: SharedString, check: Option<bool>) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(ROW_HEIGHT))
        .px(px(10.0))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .when_some(check, |r, on| {
            r.child(
                div()
                    .flex_none()
                    .w(px(18.0))
                    .child(if on { "✓" } else { "" }),
            )
        })
        .child(div().flex_1().child(label))
}

/// A menu's width and height: as wide as its longest line.
fn panel_size(entries: &[MenuEntry], window: &mut Window) -> (f32, f32) {
    let height = entries.iter().map(MenuEntry::height).sum::<f32>() + 2.0 * PADDING + 2.0;
    let has_checks = has_checks(entries);
    let widest = entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Item {
                label, shortcut, ..
            } => {
                let shortcut = if shortcut.is_empty() {
                    0.0
                } else {
                    16.0 + text_width(shortcut, window)
                };
                text_width(label, window) + shortcut
            }
            MenuEntry::Submenu { label, .. } => text_width(label, window) + 26.0,
            MenuEntry::Separator => 0.0,
        })
        .fold(0.0, f32::max);
    let checks = if has_checks { 18.0 } else { 0.0 };
    ((widest + checks + 22.0).ceil().max(MIN_WIDTH), height)
}

fn text_width(text: &str, window: &mut Window) -> f32 {
    let style = window.text_style();
    let run = style.to_run(text.len());
    window
        .text_system()
        .layout_line(text, px(12.0), &[run], None)
        .width
        .as_f32()
}

fn is_escape(keystroke: &Keystroke) -> bool {
    keystroke.key == "escape" && !keystroke.modifiers.modified()
}

fn has_checks(entries: &[MenuEntry]) -> bool {
    entries.iter().any(|e| {
        matches!(
            e,
            MenuEntry::Item {
                checked: Some(_),
                ..
            } | MenuEntry::Submenu {
                checked: Some(_),
                ..
            }
        )
    })
}
