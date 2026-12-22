//! Moving splits: dragging a split by its header to another place in its
//! tab, another tab's window or another window (`Split::drag`,
//! `DropOverlay`), and the dividers between splits (`ResizeHandle`).
//!
//! The mouse belongs to the window the drag started in until the button
//! is let go (Windows and X11 capture it), so that window follows the
//! pointer and keeps it in screen coordinates; every window then shows
//! where the split would land in it.

use chatterino_core::layout::{
    self, Direction, DropTarget, Placement, Rect, ResizeHandle, Split, SplitId, SplitTree,
};
use gpui::{
    Context, CursorStyle, Div, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Window, canvas, div, prelude::*, px,
};

use super::ChatWindow;
use crate::message::theme_color;

/// How far the mouse moves with the button down before a header press
/// becomes a drag (`QApplication::startDragDistance`).
const START_DISTANCE: f32 = 4.0;

/// Where the mouse went down on a split's header.
pub(super) struct Press {
    split: SplitId,
    window: u64,
    at: Point<Pixels>,
}

/// A split picked up by its header: out of its tab until it is dropped,
/// or put back if the drop goes nowhere.
pub(super) struct SplitDrag {
    split: Split,
    /// The uid of the window it came from.
    window: u64,
    /// The tab it came from, and that tab as it was, to put it back.
    tab: usize,
    original: SplitTree,
    /// The mouse on the screen, in logical pixels.
    pointer: Point<Pixels>,
    /// The window (uid) and the place in its selected tab it would land.
    hover: Option<Landing>,
    /// Each window's drop places as last drawn, with where that window
    /// is on the screen: the drop is decided where the button comes up.
    targets: Vec<(u64, Point<Pixels>, Vec<DropTarget>)>,
    /// Escape puts it back, before any key binding sees the key.
    _escape: gpui::Subscription,
}

/// A window (uid), and a place in its selected tab: next to the node at
/// a path (`None` is the whole tab).
type Landing = (u64, Option<Vec<usize>>, Direction);

/// A divider being dragged, in the window `window`.
pub(super) struct Resize {
    handle: ResizeHandle,
    window: u64,
}

/// What the mouse is doing to the splits, if anything.
#[derive(Default)]
pub(super) enum Moving {
    #[default]
    Nothing,
    Pressed(Press),
    Split(Box<SplitDrag>),
    Divider(Resize),
}

impl Moving {
    /// The split being dragged. It is in no tab until it is dropped.
    pub(super) fn split(&self) -> Option<&Split> {
        match self {
            Moving::Split(drag) => Some(&drag.split),
            _ => None,
        }
    }
}

impl ChatWindow {
    /// Whether a split is being dragged: the containers make room for
    /// drops along their edges (`addSpacing`).
    pub(super) fn dragging_split(&self) -> bool {
        matches!(self.moving, Moving::Split(_))
    }

    /// The header that was pressed got its click because no drag came of
    /// it; one that was dragged doesn't.
    pub(super) fn drag_just_ended(&mut self) -> bool {
        std::mem::take(&mut self.drag_ended)
    }

    /// Whether a new press may start something: nothing is moving, or
    /// only a press whose release went unheard.
    fn may_press(&self) -> bool {
        matches!(self.moving, Moving::Nothing | Moving::Pressed(_))
    }

    /// The left button went down on a split's header.
    pub(super) fn split_header_pressed(
        &mut self,
        split: SplitId,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left || !self.may_press() {
            return;
        }
        self.drag_ended = false;
        self.moving = Moving::Pressed(Press {
            split,
            window: self.window().uid.0,
            at: event.position,
        });
        // Draws the mouse follower.
        cx.notify();
    }

    /// The left button went down on a divider.
    fn divider_pressed(&mut self, handle: ResizeHandle) {
        if self.may_press() {
            self.moving = Moving::Divider(Resize {
                handle,
                window: self.window().uid.0,
            });
        }
    }

    /// The mouse moved with the button down, in the window `uid` where it
    /// went down; `position` is in that window.
    fn mouse_moved(
        &mut self,
        uid: u64,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !event.dragging() {
            // The button came up where nothing told us.
            self.mouse_released(
                uid,
                (event.position.x.as_f32(), event.position.y.as_f32()),
                cx,
            );
            return;
        }
        self.tab_drag_moved(
            uid,
            (event.position.x.as_f32(), event.position.y.as_f32()),
            cx,
        );
        let screen = window.bounds().origin + event.position;
        let page = self.page_origin(uid);
        match &mut self.moving {
            Moving::Nothing => {}
            Moving::Pressed(press) => {
                if press.window == uid {
                    let moved = event.position - press.at;
                    if moved.x.abs().max(moved.y.abs()) >= px(START_DISTANCE) {
                        let split = press.split;
                        self.start_split_drag(uid, split, screen, cx);
                        cx.notify();
                    }
                }
            }
            Moving::Split(drag) => {
                if drag.window == uid {
                    drag.pointer = screen;
                    cx.notify();
                }
            }
            Moving::Divider(resize) => {
                if resize.window == uid {
                    let local = event.position - page;
                    let at = if resize.handle.vertical {
                        local.y
                    } else {
                        local.x
                    };
                    let handle = resize.handle.clone();
                    if let Some(tab) = self.shown_tab(uid) {
                        tab.splits.drag_handle(&handle, at.as_f32());
                    }
                    cx.notify();
                }
            }
        }
    }

    /// `Split::drag`: takes the split out of its tab until it is dropped.
    fn start_split_drag(
        &mut self,
        window: u64,
        id: SplitId,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let tab = self
            .layout_window(window)
            .map_or(0, |w| w.tabs.iter().position(|t| t.selected).unwrap_or(0));
        let Some(tree) = self.shown_tab(window).map(|t| &mut t.splits) else {
            self.moving = Moving::Nothing;
            return;
        };
        let original = tree.clone();
        let this = cx.weak_entity();
        let escape = cx.intercept_keystrokes(move |event, _, cx| {
            if is_escape(&event.keystroke) {
                cx.stop_propagation();
                this.update(cx, |this, cx| this.cancel_split_drag(cx)).ok();
            }
        });
        self.moving = match tree.remove(id) {
            Some(split) => Moving::Split(Box::new(SplitDrag {
                split,
                window,
                tab,
                original,
                pointer,
                hover: None,
                targets: Vec::new(),
                _escape: escape,
            })),
            None => Moving::Nothing,
        };
    }

    /// The button was let go: a dragged split lands where its drop
    /// preview was, in whichever window (`DropOverlay::dropEvent`), or
    /// goes back where it was.
    fn mouse_released(&mut self, uid: u64, pos: (f32, f32), cx: &mut Context<Self>) {
        if self.tab_drag_released(pos, cx) {
            cx.notify();
        }
        let source = match &self.moving {
            Moving::Nothing => return,
            Moving::Pressed(press) => press.window,
            Moving::Split(drag) => drag.window,
            Moving::Divider(resize) => resize.window,
        };
        if source != uid {
            return;
        }
        match std::mem::take(&mut self.moving) {
            Moving::Split(mut drag) => {
                // Where the button came up, if that is known.
                if let Some(hover) = drag_target(&drag) {
                    drag.hover = hover;
                }
                // The header's click isn't a click after a drag.
                self.drag_ended = true;
                self.drop_split(*drag);
                self.layout_changed(cx);
            }
            Moving::Divider(_) => {
                self.session.save_layout();
                cx.notify();
            }
            Moving::Nothing | Moving::Pressed(_) => {}
        }
    }

    /// The window `uid` in the layout.
    fn layout_window(&self, uid: u64) -> Option<&layout::Window> {
        self.session.layout.windows.iter().find(|w| w.uid.0 == uid)
    }

    /// The selected tab of the window `uid`.
    fn shown_tab(&mut self, uid: u64) -> Option<&mut layout::Tab> {
        let window = self
            .session
            .layout
            .windows
            .iter_mut()
            .find(|w| w.uid.0 == uid)?;
        let selected = window.tabs.iter().position(|t| t.selected).unwrap_or(0);
        window.tabs.get_mut(selected)
    }

    /// Before the layout changes some other way, or the window something
    /// is dragged from closes: a dragged split goes back where it was, so
    /// it is never missing from the layout.
    pub(super) fn stop_moving(&mut self) {
        if let Moving::Split(mut drag) = std::mem::take(&mut self.moving) {
            drag.hover = None;
            self.drag_ended = true;
            self.drop_split(*drag);
        }
    }

    /// Escape while dragging: the split goes back where it was.
    fn cancel_split_drag(&mut self, cx: &mut Context<Self>) {
        if let Moving::Split(mut drag) = std::mem::take(&mut self.moving) {
            drag.hover = None;
            self.drag_ended = true;
            self.drop_split(*drag);
            self.layout_changed(cx);
        }
    }

    fn drop_split(&mut self, drag: SplitDrag) {
        let windows = &mut self.session.layout.windows;
        let id = drag.split.id;
        let target = drag.hover.and_then(|(uid, node, direction)| {
            let window = windows.iter_mut().find(|w| w.uid.0 == uid)?;
            let selected = window.tabs.iter().position(|t| t.selected).unwrap_or(0);
            Some((uid, window.tabs.get_mut(selected)?, node, direction))
        });
        match target {
            Some((uid, tab, node, direction)) => {
                tab.splits.insert_at(drag.split, node.as_deref(), direction);
                self.focus_split = Some(id);
                // Typing goes to the window it landed in.
                self.select_window(uid);
                self.focus_input = true;
            }
            None => {
                let window = windows.iter_mut().find(|w| w.uid.0 == drag.window);
                if let Some(tab) = window.and_then(|w| w.tabs.get_mut(drag.tab)) {
                    tab.splits = drag.original;
                }
            }
        }
    }

    /// Lets the window `uid` follow the mouse while its button is down,
    /// wherever the mouse goes.
    pub(super) fn follow_mouse(
        &self,
        uid: u64,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if matches!(self.moving, Moving::Nothing) && !self.dragging_tab() {
            return None;
        }
        let this = cx.entity();
        Some(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let moved = this.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase.bubble() {
                            moved.update(cx, |this, cx| this.mouse_moved(uid, event, window, cx));
                        }
                    });
                    let released = this.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase.bubble() && event.button == MouseButton::Left {
                            let pos = (event.position.x.as_f32(), event.position.y.as_f32());
                            released.update(cx, |this, cx| this.mouse_released(uid, pos, cx));
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        )
    }

    /// Over a window's splits: the dividers, and while a split is dragged,
    /// where it would land (`DropOverlay`). `area` is where the splits
    /// are, under the tab bar.
    pub(super) fn split_overlay(
        &mut self,
        placement: &Placement,
        area: Rect,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let here = self.window().uid.0;
        let colors = &self.theme.splits;
        let mut overlay = div().absolute().size_full();
        if let Moving::Split(drag) = &self.moving {
            let origin = window.bounds().origin + self.page_origin(here);
            let local = drag.pointer - origin;
            let (x, y) = (local.x.as_f32(), local.y.as_f32());
            let selected = self.selected_tab();
            let targets = match self.window().tabs.get(selected) {
                Some(tab) => tab.splits.drop_targets(placement, area),
                None => Vec::new(),
            };
            let target = targets
                .iter()
                .find(|t| area.contains(x, y) && t.rect.contains(x, y))
                .cloned();
            if let Some(t) = &target {
                overlay = overlay.child(
                    place(t.rect)
                        .bg(theme_color(colors.drop_preview))
                        .border_1()
                        .border_color(theme_color(colors.drop_preview_border)),
                );
            }
            // Another window's hover stands until the mouse is over this
            // one's splits.
            if let Moving::Split(drag) = &mut self.moving {
                drag.targets.retain(|(uid, _, _)| *uid != here);
                drag.targets.push((here, origin, targets));
                match target {
                    Some(t) => drag.hover = Some((here, t.node, t.direction)),
                    None if drag.hover.as_ref().is_some_and(|h| h.0 == here) => {
                        drag.hover = None;
                    }
                    None => {}
                }
            }
            return overlay.cursor(CursorStyle::ClosedHand);
        }
        let resizing = match &self.moving {
            Moving::Divider(resize) if resize.window == here => Some(resize.handle.path.clone()),
            _ => None,
        };
        for (i, handle) in placement.handles.iter().enumerate() {
            let pressed = handle.clone();
            let active = resizing.as_ref() == Some(&handle.path);
            let cursor = if handle.vertical {
                CursorStyle::ResizeUpDown
            } else {
                CursorStyle::ResizeLeftRight
            };
            let hover = theme_color(colors.resize_handle);
            overlay = overlay.child(
                place(handle.rect)
                    .id(("split-divider", i))
                    .cursor(cursor)
                    .when(active, |d| d.bg(hover))
                    .hover(move |style| style.bg(hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.divider_pressed(pressed.clone());
                            cx.notify();
                        }),
                    ),
            );
        }
        overlay
    }
}

/// Where the dragged split would land if the button came up now: in the
/// window it came from if the mouse is over that one's splits, else in
/// another one under the mouse. `None` when no window has been drawn.
fn drag_target(drag: &SplitDrag) -> Option<Option<Landing>> {
    if drag.targets.is_empty() {
        return None;
    }
    let source = drag
        .targets
        .iter()
        .filter(|(uid, _, _)| *uid == drag.window);
    let others = drag
        .targets
        .iter()
        .filter(|(uid, _, _)| *uid != drag.window);
    Some(source.chain(others).find_map(|(uid, origin, targets)| {
        let local = drag.pointer - *origin;
        let (x, y) = (local.x.as_f32(), local.y.as_f32());
        targets
            .iter()
            .find(|t| t.rect.contains(x, y))
            .map(|t| (*uid, t.node.clone(), t.direction))
    }))
}

/// A div covering `rect`, in the splits' coordinates.
fn place(rect: Rect) -> Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
}

fn is_escape(keystroke: &Keystroke) -> bool {
    keystroke.key == "escape" && !keystroke.modifiers.modified()
}
