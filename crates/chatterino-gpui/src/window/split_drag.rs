//! Moving splits: dragging a split by its header to another place in its
//! tab, another tab's window or another window (`Split::drag`,
//! `DropOverlay`), and the dividers between splits (`ResizeHandle`).
//!
//! The mouse belongs to the window the drag started in until the button
//! is let go (Windows and X11 capture it), so that window follows the
//! pointer and keeps it in screen coordinates; every window then shows
//! where the split would land in it. On Windows a click of another button
//! ends the capture. The window under the pointer then follows a split,
//! up to its border, where the drag ends.

use chatterino_core::layout::{
    self, DropTarget, Landing, Placement, Rect, ResizeHandle, SplitId, TabUid, WindowUid,
};
use gpui::{
    Context, CursorStyle, Div, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Window, canvas, div, prelude::*, px,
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

/// A split picked up by its header. It stays in its tab in the layout,
/// which is only drawn without it, until it is dropped somewhere else.
pub(super) struct SplitDrag {
    split: SplitId,
    /// The uid of the window it is in.
    window: u64,
    /// The mouse on the screen, in logical pixels.
    pointer: Point<Pixels>,
    hover: Option<Landing>,
    /// Each window's drop places as last drawn: the drop is decided where
    /// the button comes up.
    targets: Vec<Places>,
    /// Escape ends the drag; the other keys do nothing meanwhile.
    _keys: gpui::Subscription,
}

/// The drop places in the tab `tab` that the window `window` shows.
struct Places {
    window: u64,
    tab: TabUid,
    /// Where the window's splits start on the screen.
    origin: Point<Pixels>,
    targets: Vec<DropTarget>,
}

impl Places {
    fn landing(&self, target: &DropTarget) -> Landing {
        Landing {
            window: WindowUid(self.window),
            tab: self.tab,
            node: target.node.clone(),
            direction: target.direction,
        }
    }
}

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

impl ChatWindow {
    /// The split being dragged: its tab is drawn without it, and the
    /// containers make room for drops along their edges (`addSpacing`).
    pub(super) fn dragged_split(&self) -> Option<SplitId> {
        match &self.moving {
            Moving::Split(drag) => Some(drag.split),
            _ => None,
        }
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
        // The input that had the keys may be the dragged split's, which
        // isn't drawn: no element hears of a modifier let go.
        self.pause_modifiers_changed(event.modifiers, cx);
        if !event.dragging() {
            // The button came up where nothing told us, or the mouse is
            // on a window's border, where Windows doesn't say: where it
            // was last isn't where the split was let go.
            self.cancel_split_drag(cx);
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
                drag.pointer = screen;
                cx.notify();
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

    /// `Split::drag`, for a split the window shows. One docked over a
    /// browser stays there: its window isn't a `SplitContainer`.
    fn start_split_drag(
        &mut self,
        window: u64,
        split: SplitId,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let tab = self.shown_tab(window);
        let shown = tab.is_some_and(|tab| tab.splits.contains(split));
        if !shown || self.docked(window) {
            self.moving = Moving::Nothing;
            return;
        }
        let this = cx.weak_entity();
        // The drag has the keyboard, as in Qt (`DoDragDrop` on Windows,
        // `QBasicDrag::eventFilter` on Linux), so no hotkey closes or
        // moves what is dragged or dropped on.
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            cx.stop_propagation();
            if event.keystroke.key == "escape" {
                this.update(cx, |this, cx| {
                    this.pause_modifiers_changed(event.keystroke.modifiers, cx);
                    this.cancel_split_drag(cx);
                })
                .ok();
            }
        });
        self.moving = Moving::Split(Box::new(SplitDrag {
            split,
            window,
            pointer,
            hover: None,
            targets: Vec::new(),
            _keys: keys,
        }));
    }

    /// The button was let go: a dragged split lands where its drop
    /// preview was, in whichever window (`DropOverlay::dropEvent`), or
    /// stays where it was.
    fn mouse_released(&mut self, uid: u64, pos: (f32, f32), cx: &mut Context<Self>) {
        if self.tab_drag_released(pos, cx) {
            cx.notify();
        }
        let source = match &self.moving {
            Moving::Nothing => return,
            Moving::Pressed(press) => press.window,
            // Whichever window hears it: a drag that goes on without the
            // button keeps the keyboard.
            Moving::Split(_) => uid,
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
                self.drop_split(*drag, cx);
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

    /// Whether the window `uid` is docked over a browser: splits aren't
    /// dragged out of it or into it.
    pub(super) fn docked(&self, uid: u64) -> bool {
        self.layout_window(uid).is_some_and(|w| w.docked.is_some())
    }

    /// The layout changed some other way while something was moving. A
    /// press or a divider was about the old one. A dragged split stays in
    /// hand, unless it closed with its tab or window.
    pub(super) fn layout_changed_moving(&mut self) {
        let layout = &self.session.layout;
        match &mut self.moving {
            Moving::Split(drag) if layout.has_split(drag.split) => {
                let open = |uid: WindowUid| layout.index_of(uid).is_some();
                drag.targets.retain(|places| open(WindowUid(places.window)));
                drag.hover.take_if(|landing| !open(landing.window));
            }
            Moving::Split(_) => {
                self.drag_ended = true;
                self.moving = Moving::Nothing;
            }
            _ => self.moving = Moving::Nothing,
        }
    }

    /// Escape while dragging, or the mouse was lost: the split stays
    /// where it was.
    fn cancel_split_drag(&mut self, cx: &mut Context<Self>) {
        if let Moving::Split(_) = self.moving {
            self.moving = Moving::Nothing;
            self.drag_ended = true;
            self.focus_input = true;
            cx.notify();
        }
    }

    fn drop_split(&mut self, drag: SplitDrag, cx: &mut Context<Self>) {
        let Some(landing) = drag.hover else {
            return;
        };
        if !self.session.layout.move_split(drag.split, &landing) {
            return;
        }
        self.focus_split = Some(drag.split);
        let uid = landing.window;
        if uid.0 == drag.window {
            return;
        }
        // Typing goes to the window it landed in.
        self.select_window(uid.0);
        let handle = if self.window().main {
            self.window_handle
        } else {
            self.popup_handle(uid)
        };
        if let Some(handle) = handle {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            });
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
                            released.update(cx, |this, cx| {
                                this.pause_modifiers_changed(event.modifiers, cx);
                                this.mouse_released(uid, pos, cx);
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        )
    }

    /// Over a window's splits: the dividers, and while a split is dragged,
    /// where it would land (`DropOverlay`), one of `targets`. `area` is
    /// where the splits are, under the tab bar.
    pub(super) fn split_overlay(
        &mut self,
        placement: &Placement,
        targets: Vec<DropTarget>,
        area: Rect,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let here = self.window().uid.0;
        let colors = &self.theme.splits;
        let mut overlay = div().absolute().size_full();
        let shown = self.window().tabs.get(self.selected_tab()).map(|t| t.uid);
        if let (Moving::Split(drag), Some(tab)) = (&self.moving, shown) {
            let origin = window.bounds().origin + self.page_origin(here);
            let local = drag.pointer - origin;
            let (x, y) = (local.x.as_f32(), local.y.as_f32());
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
                let places = Places {
                    window: here,
                    tab,
                    origin,
                    targets,
                };
                match target {
                    Some(t) => drag.hover = Some(places.landing(&t)),
                    None => {
                        drag.hover.take_if(|h| h.window.0 == here);
                    }
                }
                drag.targets.retain(|places| places.window != here);
                drag.targets.push(places);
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
                    // Its edges lie over the splits: a press there resizes,
                    // and doesn't move the keys to one of them.
                    .block_mouse_except_scroll()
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
    let windows = drag.targets.iter();
    let source = windows.clone().filter(|p| p.window == drag.window);
    let others = windows.filter(|p| p.window != drag.window);
    Some(source.chain(others).find_map(|places| {
        let local = drag.pointer - places.origin;
        let (x, y) = (local.x.as_f32(), local.y.as_f32());
        let target = places.targets.iter().find(|t| t.rect.contains(x, y))?;
        Some(places.landing(target))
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
