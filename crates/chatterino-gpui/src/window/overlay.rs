//! The split's overlay window ("Popup overlay", `Split::showOverlayWindow`):
//! the channel's messages in a frameless, see-through, always-on-top
//! window, for keeping chat over a game or a stream. Dragging anywhere
//! moves it, the edges resize it, a close button shows while the mouse
//! moves over it, and in click-through mode (`toggleOverlayInertia`) the
//! mouse goes to the windows below. Not saved in the window layout.
//!
//! Ported from the egui renderer's `app/overlay.rs` (C++
//! `widgets/OverlayWindow.cpp`, `widgets/helper/OverlayInteraction.cpp`);
//! the rules are in `chatterino_core::overlay`. Not ported: the drop
//! shadow under the text (GPUI has no text shadow).

use std::rc::Rc;
use std::time::{Duration, Instant};

use chatterino_core::layout::SplitId;
use chatterino_core::overlay::{self as rules, Hit, InertiaTarget};
use chatterino_settings::hotkeys::{Category, Hotkeys};
use chatterino_settings::keys;
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, CursorStyle, Div, Entity,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ResizeEdge, ScrollEvent, Task,
    Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowDecorations,
    WindowKind, WindowOptions, div, list, point, prelude::*, px, rgba, size,
};

use super::confirm::cancel;
use super::popups::close_windows;
use super::{ChatWindow, HiddenEverywhere, SplitView, merged, shown_channel_name};
use crate::message::{Assets, OnAction, message_row, theme_color};

/// How long the outline and close button stay after the mouse stopped
/// moving (`shortInteraction_`).
const SHORT_INTERACTION: Duration = Duration::from_millis(750);
/// A new overlay's size (`OverlayWindow`'s 300x500).
const SIZE: (f32, f32) = (300.0, 500.0);

/// The open overlays: at most one per split (`Split::overlayWindow_`).
#[derive(Default)]
pub(super) struct Overlays {
    open: Vec<Overlay>,
    /// The mouse on screen as of the last frame drawn, where a new
    /// overlay opens (menu entries and hotkeys have no `Window` at hand).
    pointer: Option<Point<Pixels>>,
}

impl Overlays {
    /// The OS windows that are open.
    pub(super) fn handles(&self) -> impl Iterator<Item = AnyWindowHandle> {
        self.open.iter().filter_map(|overlay| overlay.handle)
    }

    /// The splits that have an overlay.
    pub(super) fn splits(&self) -> Vec<SplitId> {
        self.open.iter().map(|overlay| overlay.split).collect()
    }
}

struct Overlay {
    split: SplitId,
    /// The channel, as the split last showed it.
    channel: String,
    view: SplitView,
    /// Click-through (`inert_`).
    inert: bool,
    /// When the mouse last moved over it.
    last_move: Option<Instant>,
    /// Redraws it when the outline should fade.
    fade: Option<Task<()>>,
    handle: Option<AnyWindowHandle>,
}

impl Overlay {
    fn interacting(&self) -> bool {
        !self.inert
            && self
                .last_move
                .is_some_and(|t| t.elapsed() < SHORT_INTERACTION)
    }
}

impl ChatWindow {
    /// Remembers where the mouse is on screen, for [`Self::show_overlay`].
    pub(super) fn note_pointer(&mut self, window: &Window) {
        self.overlays.pointer = Some(window.bounds().origin + window.mouse_position());
    }

    /// `Split::showOverlayWindow`: opens the split's overlay under the
    /// mouse, or brings it to the front.
    pub(super) fn show_overlay(&mut self, split: SplitId, cx: &mut Context<Self>) {
        if let Some(overlay) = self.overlays.open.iter().find(|o| o.split == split) {
            if let Some(handle) = overlay.handle {
                handle
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
            }
            return;
        }
        let Some(channel) = self.find_split(split).and_then(shown_channel_name) else {
            return;
        };
        // Centered on the mouse (`move(QCursor::pos() - rect().center())`).
        let pointer = self.overlays.pointer.unwrap_or(point(px(400.0), px(400.0)));
        let origin = pointer - point(px(SIZE.0 / 2.0), px(SIZE.1 / 2.0));
        let min = 2.0 * rules::BORDER + 10.0;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                origin,
                size(px(SIZE.0), px(SIZE.1)),
            ))),
            titlebar: None,
            kind: WindowKind::Floating,
            is_movable: true,
            is_resizable: true,
            app_owns_titlebar_drag: true,
            window_background: WindowBackgroundAppearance::Transparent,
            window_decorations: Some(WindowDecorations::Client),
            window_min_size: Some(size(px(min), px(min))),
            app_id: Some("chatterino".to_owned()),
            ..Default::default()
        };
        self.overlays.open.push(Overlay {
            split,
            channel,
            view: SplitView::new(),
            inert: false,
            last_move: None,
            fade: None,
            handle: None,
        });
        self.report_shown_channels();
        let app = cx.entity();
        let opened = cx.open_window(options, move |window, cx| {
            cx.new(|cx| OverlayWindow::new(split, app, window, cx))
        });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            this.update(cx, |this, cx| {
                let closing = this.closing_all();
                let found = this.overlays.open.iter_mut().find(|o| o.split == split);
                match (opened, found) {
                    (Ok(handle), Some(overlay)) if !closing => {
                        overlay.handle = Some(handle.into());
                    }
                    // It closed, or the main window did, while it opened.
                    (Ok(handle), _) => close_windows(vec![handle.into()], cx),
                    (Err(err), _) => {
                        tracing::error!("could not open the overlay: {err:#}");
                        this.overlay_closed(split, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
        self.first_overlay_activation(cx);
    }

    /// `OverlayWindow::triggerFirstActivation`: how to use it, once.
    fn first_overlay_activation(&mut self, cx: &mut Context<Self>) {
        let level = self.session.settings.get(&keys::OVERLAY_KNOWLEDGE_LEVEL);
        if rules::knows_activation(level) {
            return;
        }
        self.session.settings.set_for_good(
            &keys::OVERLAY_KNOWLEDGE_LEVEL,
            rules::acquire_activation(level),
        );
        self.session.settings.save();
        let hotkeys = Hotkeys::load(&mut self.session.settings);
        let (shortcut, _) = rules::inertia_shortcut(&|args| {
            hotkeys
                .display_sequence(Category::Split, "toggleOverlayInertia", args)
                .to_string()
        });
        let text = rules::welcome_text(&shortcut);
        self.confirm("Rusterino - Overlay", text, vec![cancel("OK")], cx);
    }

    /// The `toggleOverlayInertia` split hotkey (`Split::addShortcuts`).
    pub(super) fn toggle_overlay_inertia(
        &mut self,
        split: SplitId,
        arg: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = InertiaTarget::from_arg(arg) else {
            return;
        };
        let own = self.overlays.open.iter().position(|o| o.split == split);
        match (target, own) {
            (InertiaTarget::This | InertiaTarget::ThisOrAll, Some(i)) => {
                let inert = !self.overlays.open[i].inert;
                self.set_overlay_inert(i, inert, cx);
            }
            (InertiaTarget::This, None) => {}
            (InertiaTarget::ThisOrAll | InertiaTarget::All, _) => {
                // `WindowManager::toggleAllOverlayInertia`.
                let inert: Vec<bool> = self.overlays.open.iter().map(|o| o.inert).collect();
                let new = rules::toggle_all_inertia(&inert);
                for i in 0..self.overlays.open.len() {
                    self.set_overlay_inert(i, new, cx);
                }
            }
        }
    }

    /// `OverlayWindow::setInert`.
    fn set_overlay_inert(&mut self, index: usize, inert: bool, cx: &mut Context<Self>) {
        let overlay = &mut self.overlays.open[index];
        overlay.inert = inert;
        // endInteraction.
        overlay.last_move = None;
        if let Some(handle) = overlay.handle {
            handle
                .update(cx, |_, window, _| set_click_through(window, inert))
                .ok();
        }
        cx.notify();
    }

    /// The overlay's window closed, or should.
    fn overlay_closed(&mut self, split: SplitId, cx: &mut Context<Self>) {
        self.overlays.open.retain(|o| o.split != split);
        cx.notify();
    }

    fn close_overlay(&mut self, split: SplitId, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay_closed(split, cx);
        window.remove_window();
    }

    /// The mouse moved over the overlay: the outline and close button show
    /// for a moment.
    fn overlay_touched(&mut self, split: SplitId, cx: &mut Context<Self>) {
        let Some(overlay) = self.overlays.open.iter_mut().find(|o| o.split == split) else {
            return;
        };
        if overlay.inert {
            return;
        }
        overlay.last_move = Some(Instant::now());
        overlay.fade = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHORT_INTERACTION).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        }));
        cx.notify();
    }

    /// `handleNCHITTEST`: edges resize, the close button closes, anything
    /// else moves the window.
    fn overlay_pressed(
        &mut self,
        split: SplitId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(overlay) = self.overlays.open.iter().find(|o| o.split == split) else {
            return;
        };
        if overlay.inert {
            return;
        }
        // The close button counts only if it showed before this press.
        let close_visible = overlay.interacting();
        match overlay_hit(event.position, window, close_visible) {
            Hit::Move => window.start_window_move(),
            Hit::Close => self.close_overlay(split, window, cx),
            hit => {
                if let Some(edge) = resize_edge(hit) {
                    window.start_window_resize(edge);
                }
            }
        }
        self.overlay_touched(split, cx);
    }

    /// `OverlayWindow::wheelEvent`: Ctrl+wheel zooms.
    fn overlay_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        if !event.modifiers.control {
            return;
        }
        let Some(step) = super::zoom::wheel_step(event) else {
            return;
        };
        let scale = chatterino_settings::clamped_overlay_scale(&self.session.settings);
        chatterino_settings::set_clamped_overlay_scale(&mut self.session.settings, scale + step);
        self.remeasure_overlays();
        cx.notify();
    }

    /// The rows' heights changed.
    pub(super) fn remeasure_overlays(&self) {
        for overlay in &self.overlays.open {
            overlay.view.list.remeasure();
        }
    }

    /// What the overlay window shows.
    fn overlay_contents(
        &mut self,
        split: SplitId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(index) = self.overlays.open.iter().position(|o| o.split == split) else {
            return div();
        };
        // The channel follows the split while it lives (`IndirectChannel`);
        // the overlay goes with it.
        let Some(split_now) = self.find_split(split).cloned() else {
            self.overlay_closed(split, cx);
            cx.defer_in(window, |_, window, _| window.remove_window());
            return div();
        };
        if let Some(name) = shown_channel_name(&split_now) {
            self.overlays.open[index].channel = name;
        }
        if let Some(state) = self.merged.shown(&split_now, &self.session.state) {
            let hidden =
                HiddenEverywhere::new(&self.session.settings, self.session.connection_hiding());
            let view = &mut self.overlays.open[index].view;
            view.sync(state, hidden);
            view.set_marks(merged::marks(&split_now));
        }
        let overlay = &self.overlays.open[index];
        let theme = &self.theme.overlay_messages;
        let opacity = self
            .session
            .settings
            .get(&keys::OVERLAY_BACKGROUND_OPACITY)
            .clamp(0, 255) as u32;
        let [r, g, b, _] = theme.background;
        let background =
            rgba((u32::from(r) << 24) | (u32::from(g) << 16) | (u32::from(b) << 8) | opacity);
        let interacting = overlay.interacting();
        let close_visible = interacting;
        let cursor = if overlay.inert {
            CursorStyle::Arrow
        } else {
            cursor_for(overlay_hit(window.mouse_position(), window, close_visible))
        };
        let this = cx.weak_entity();
        let messages = list(overlay.view.list.clone(), move |index, _, cx| {
            this.upgrade().map_or_else(
                || div().into_any_element(),
                |this| this.update(cx, |this, _| this.overlay_message(split, index)),
            )
        })
        .size_full();
        let mut root = div()
            .id("overlay")
            .size_full()
            .relative()
            .bg(background)
            .cursor(cursor)
            .child(
                // Windows moves the window by the hit test, before any
                // mouse event.
                div()
                    .absolute()
                    .inset(px(rules::BORDER))
                    .when(!overlay.inert, |d| {
                        d.window_control_area(WindowControlArea::Drag)
                    }),
            )
            .child(div().absolute().inset_0().overflow_hidden().child(messages))
            // Over the messages: their list would scroll, away from the
            // new messages, and nothing in an overlay brings it back.
            .child(
                div()
                    .id("overlay-wheel")
                    .absolute()
                    .inset_0()
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                        cx.stop_propagation();
                        this.overlay_wheel(event, cx);
                    })),
            )
            .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                this.overlay_touched(split, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.overlay_pressed(split, event, window, cx);
                }),
            );
        // OverlayInteraction: the outline and the close button.
        if interacting {
            root = root
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_2()
                        .border_color(rgba(0xffff_ffff)),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .w(px(rules::CLOSE_BUTTON.0))
                        .h(px(rules::CLOSE_BUTTON.1))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgba(0xffff_ff40))
                        .text_color(rgba(0xffff_ffff))
                        .text_size(px(14.0))
                        .child("×"),
                );
        }
        div().size_full().child(root)
    }

    /// One message of the overlay's list, in the overlay's colors and
    /// zoom. Its clicks do nothing: the whole window moves it.
    fn overlay_message(&mut self, split: SplitId, index: usize) -> AnyElement {
        let Some(overlay) = self.overlays.open.iter().find(|o| o.split == split) else {
            return div().into_any_element();
        };
        let channel = overlay.channel.clone();
        let marks = overlay.view.marks;
        let shown = self.shown_channel(split);
        let message = shown.and_then(|state| {
            Some((
                overlay.view.index.seq(index),
                overlay.view.index.message(state, index)?,
            ))
        });
        let Some((seq, message)) = message else {
            return div().into_any_element();
        };
        let colors = &self.theme.overlay_messages.text_colors;
        let scale = chatterino_settings::clamped_overlay_scale(&self.session.settings);
        let mut style = self.style.clone();
        style.text = theme_color(colors.regular);
        style.system = theme_color(colors.system);
        style.link = theme_color(colors.link);
        style.selection = theme_color(self.theme.overlay_messages.selection);
        // `OverlayWindow::desiredScale`: the images grow with the text.
        style.font_size *= scale;
        style.zoom *= scale;
        let on_action: OnAction = Rc::new(|_, _, _| {});
        let shadows = overlay_shadows(&self.session.settings);
        let mut assets = Assets {
            on_action: &on_action,
            on_layout: None,
            selection: None,
            can_reply: false,
            images: &mut self.images,
            badges: &self.session.emotes.badges,
            channel: &channel,
            marks,
            shown_items: None,
        };
        let row = message_row(seq, &message, &style, &mut assets);
        if shadows.is_empty() {
            return row;
        }
        // Each copy lies under the message, in its own id space.
        let copies = shadows.into_iter().enumerate().map(|(n, (x, y, color))| {
            let mut style = style.clone();
            style.shadow = Some(color);
            div()
                .id(("overlay-shadow", n))
                .absolute()
                .left(px(x))
                .top(px(y))
                .w_full()
                .child(message_row(seq, &message, &style, &mut assets))
        });
        div()
            .relative()
            .children(copies)
            .child(row)
            .into_any_element()
    }
}

/// An overlay's root: draws through the [`ChatWindow`].
struct OverlayWindow {
    split: SplitId,
    app: Entity<ChatWindow>,
    _changed: gpui::Subscription,
}

impl OverlayWindow {
    fn new(
        split: SplitId,
        app: Entity<ChatWindow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // New messages, settings and the interaction state redraw it.
        let changed = cx.observe(&app, |_, _, cx| cx.notify());
        let closing = app.clone();
        window.on_window_should_close(cx, move |_, cx: &mut App| {
            closing.update(cx, |app, cx| app.overlay_closed(split, cx));
            true
        });
        Self {
            split,
            app,
            _changed: changed,
        }
    }
}

impl Render for OverlayWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let split = self.split;
        self.app
            .update(cx, |app, cx| app.overlay_contents(split, window, cx))
    }
}

fn overlay_hit(position: Point<Pixels>, window: &Window, close_visible: bool) -> Hit {
    let size = window.viewport_size();
    rules::hit_test(
        position.x.as_f32(),
        position.y.as_f32(),
        size.width.as_f32(),
        size.height.as_f32(),
        close_visible,
    )
}

fn cursor_for(hit: Hit) -> CursorStyle {
    match hit {
        Hit::Move => CursorStyle::Arrow,
        Hit::Close => CursorStyle::PointingHand,
        Hit::Resize {
            left,
            right,
            top,
            bottom,
        } => match (left || right, top || bottom) {
            (true, true) if (left && top) || (right && bottom) => {
                CursorStyle::ResizeUpLeftDownRight
            }
            (true, true) => CursorStyle::ResizeUpRightDownLeft,
            (true, false) => CursorStyle::ResizeLeftRight,
            _ => CursorStyle::ResizeUpDown,
        },
    }
}

fn resize_edge(hit: Hit) -> Option<ResizeEdge> {
    let Hit::Resize {
        left,
        right,
        top,
        bottom,
    } = hit
    else {
        return None;
    };
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => ResizeEdge::TopLeft,
        (_, true, true, _) => ResizeEdge::TopRight,
        (true, _, _, true) => ResizeEdge::BottomLeft,
        (_, true, _, true) => ResizeEdge::BottomRight,
        (true, ..) => ResizeEdge::Left,
        (_, true, ..) => ResizeEdge::Right,
        (_, _, true, _) => ResizeEdge::Top,
        _ => ResizeEdge::Bottom,
    })
}

/// Click-through: the mouse goes to the windows below. Only Wayland has
/// a way through GPUI (an empty input region); on Windows it would take
/// unsafe Win32 calls, which the workspace forbids.
#[cfg_attr(
    not(target_os = "linux"),
    expect(unused_variables, reason = "Wayland only")
)]
fn set_click_through(window: &mut Window, on: bool) {
    #[cfg(target_os = "linux")]
    {
        let none: &[Bounds<Pixels>] = &[];
        window.set_input_region(on.then_some(none));
    }
}

/// `QGraphicsDropShadowEffect` on the messages
/// (`/appearance/overlay/shadow*`): where each copy of the text goes and
/// its color. A blur is a few fainter copies around the offset.
fn overlay_shadows(s: &chatterino_settings::Settings) -> Vec<(f32, f32, gpui::Rgba)> {
    if !s.get(&keys::ENABLE_OVERLAY_SHADOW) {
        return Vec::new();
    }
    let [r, g, b] = chatterino_core::theme::parse_color(&s.get(&keys::OVERLAY_SHADOW_COLOR))
        .map_or([0, 0, 0], |[r, g, b, _]| [r, g, b]);
    let opacity = s.get(&keys::OVERLAY_SHADOW_OPACITY).clamp(0, 255) as f32;
    let (x, y) = (
        s.get(&keys::OVERLAY_SHADOW_OFFSET_X) as f32,
        s.get(&keys::OVERLAY_SHADOW_OFFSET_Y) as f32,
    );
    let radius = s.get(&keys::OVERLAY_SHADOW_RADIUS).max(0) as f32;
    let copies: Vec<(f32, f32, f32)> = if radius <= 1.0 {
        vec![(0.0, 0.0, 1.0)]
    } else {
        let d = radius / 4.0;
        vec![
            (0.0, 0.0, 0.6),
            (-d, -d, 0.1),
            (d, -d, 0.1),
            (-d, d, 0.1),
            (d, d, 0.1),
        ]
    };
    copies
        .into_iter()
        .map(|(dx, dy, share)| {
            let alpha = (opacity * share).round() as u8;
            (x + dx, y + dy, theme_color([r, g, b, alpha]))
        })
        .collect()
}
