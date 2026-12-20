//! Rounded popup windows (Settings > GPUI Customization > "Rounded popup
//! windows", off by default): the user card, search and chatter list open
//! as borderless, transparent windows. The app draws what Windows would:
//! a rounded panel with a soft shadow in a transparent margin, a small
//! header that drags the window and holds the close button, and strips
//! around the edge that resize it.
//!
//! A dialog is rounded or not for as long as it is open, so changing the
//! setting only affects popups opened after it.

use chatterino_settings::keys;
use gpui::{
    AnyElement, Context, CursorStyle, IntoElement as _, MouseButton, ResizeEdge, Window,
    WindowBackgroundAppearance, WindowControlArea, WindowDecorations, WindowOptions, div,
    prelude::*, px,
};

use super::ChatWindow;
use super::polish::{POPUP_RADIUS, popup_shadow};
use crate::message::theme_color;

/// Transparent room around the panel, for the shadow and the resize
/// strips.
pub(super) const MARGIN: f32 = 14.0;
/// The header's height.
const HEADER: f32 = 34.0;
/// How wide the resize strips are, measured from the window's edge.
const GRIP: f32 = 10.0;
/// The panel's corner radius (a little rounder than menus).
const RADIUS: f32 = POPUP_RADIUS + 4.0;

impl ChatWindow {
    /// Whether new dialogs open rounded.
    pub(super) fn rounded_popups(&self) -> bool {
        self.session.settings.get(&keys::ROUNDED_POPUPS)
    }

    /// Turns the options of a dialog window into a borderless one.
    pub(super) fn make_rounded(options: &mut WindowOptions) {
        options.titlebar = None;
        options.is_movable = true;
        options.is_resizable = true;
        options.app_owns_titlebar_drag = true;
        options.window_background = WindowBackgroundAppearance::Transparent;
        options.window_decorations = Some(WindowDecorations::Client);
    }

    /// Wraps a dialog's contents: the panel, its header and the resize
    /// strips.
    pub(super) fn rounded_frame(
        &mut self,
        id: u64,
        title: String,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let background = theme_color(self.theme.window.background);
        let text = theme_color(self.theme.window.text);
        let border = theme_color(self.theme.splits.header.border);
        let _ = cx;
        let header = div()
            .flex_none()
            .h(px(HEADER))
            .w_full()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .id(("rounded-drag", id))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .px(px(14.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.5))
                    .text_color(text)
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                    .child(title),
            )
            .child(
                div()
                    .id(("rounded-close", id))
                    .flex_none()
                    .mx(px(8.0))
                    .size(px(24.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(text)
                    .cursor(CursorStyle::PointingHand)
                    .hover(|d| {
                        d.bg(gpui::rgb(0x00e5_484d))
                            .text_color(gpui::rgb(0x00ff_ffff))
                    })
                    .window_control_area(WindowControlArea::Close)
                    .on_click(|_, window, _| window.remove_window())
                    .child("\u{2715}"),
            );
        let panel = div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(RADIUS))
            .bg(background)
            .border_1()
            .border_color(border)
            .child(header)
            .child(div().flex_1().min_h_0().child(content));
        let panel = div().size_full().p(px(MARGIN)).child(
            div()
                .size_full()
                .rounded(px(RADIUS))
                .shadow(popup_shadow())
                .child(panel),
        );
        div()
            .size_full()
            .relative()
            .child(panel)
            .children(resize_strips(id))
            .into_any_element()
    }
}

/// The eight strips around the window's edge that start a resize.
fn resize_strips(id: u64) -> Vec<gpui::Stateful<gpui::Div>> {
    use ResizeEdge::{Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight};
    let edges = [
        (Top, CursorStyle::ResizeUpDown),
        (Bottom, CursorStyle::ResizeUpDown),
        (Left, CursorStyle::ResizeLeftRight),
        (Right, CursorStyle::ResizeLeftRight),
        (TopLeft, CursorStyle::ResizeUpLeftDownRight),
        (BottomRight, CursorStyle::ResizeUpLeftDownRight),
        (TopRight, CursorStyle::ResizeUpRightDownLeft),
        (BottomLeft, CursorStyle::ResizeUpRightDownLeft),
    ];
    edges
        .into_iter()
        .enumerate()
        .map(|(n, (edge, cursor))| {
            let strip = div().id(("rounded-edge", id * 8 + n as u64)).absolute();
            let strip = match edge {
                Top => strip
                    .top_0()
                    .left(px(GRIP))
                    .right(px(GRIP))
                    .h(px(GRIP / 2.0)),
                Bottom => strip.bottom_0().left(px(GRIP)).right(px(GRIP)).h(px(GRIP)),
                Left => strip
                    .left_0()
                    .top(px(GRIP))
                    .bottom(px(GRIP))
                    .w(px(GRIP / 2.0)),
                Right => strip.right_0().top(px(GRIP)).bottom(px(GRIP)).w(px(GRIP)),
                TopLeft => strip.top_0().left_0().size(px(GRIP)),
                TopRight => strip.top_0().right_0().size(px(GRIP)),
                BottomLeft => strip.bottom_0().left_0().size(px(GRIP)),
                BottomRight => strip.bottom_0().right_0().size(px(GRIP)),
            };
            strip.cursor(cursor).on_mouse_down(
                MouseButton::Left,
                move |_, window: &mut Window, _| {
                    window.start_window_resize(edge);
                },
            )
        })
        .collect()
}
