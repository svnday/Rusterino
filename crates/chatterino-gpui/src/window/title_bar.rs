//! The custom window frame on Windows (`BaseWindow` with
//! `hasCustomWindowFrame`), like egui's: chat windows have no system title
//! bar; ours shows the title and minimize, maximize and close
//! (`TitleBarButtons`). Windows itself handles them: the title is the
//! caption (dragging, snapping, double-click to maximize) and the buttons
//! are its caption buttons (`WindowControlArea`), so snap layouts work too.
//! The window keeps its resize borders.
//!
//! The main window's buttons (update, streamer mode, account, settings)
//! move up here from the tab bar, as in egui.
//!
//! The bar follows the zoom, as `BaseWindow`'s does.

use gpui::{Context, Div, Rgba, Window, WindowControlArea, div, prelude::*, px, rgba};

use chatterino_core::layout::Rect;

use super::ChatWindow;
use super::zoom::zoomed;
use crate::message::theme_color;

/// Set to use the custom frame outside Windows too (for testing).
const CUSTOM_FRAME_ENV: &str = "RUSTERINO_CUSTOM_FRAME";

/// `addTitleBarButton` / `addTitleBarLabel`: 30 px high at zoom 1.
const HEIGHT: f32 = 30.0;
/// The bar shrinks no further than this: Windows resizes the window from
/// its top 8 pixels, and the rest has to stay big enough to click.
const MIN_ZOOM: f32 = 0.5;
/// What the buttons leave to drag the window by.
const MIN_DRAG_WIDTH: f32 = 40.0;

/// `BaseWindow::supportsCustomWindowFrame`: on Windows.
pub(crate) fn custom_frame() -> bool {
    cfg!(windows) || std::env::var_os(CUSTOM_FRAME_ENV).is_some()
}

/// How much of the window the title bar takes at `zoom`.
pub(super) fn title_height(zoom: f32) -> f32 {
    if custom_frame() {
        bar_height(zoom)
    } else {
        0.0
    }
}

fn bar_height(zoom: f32) -> f32 {
    (HEIGHT * zoom.max(MIN_ZOOM)).round()
}

/// `TitleBarButtons::setSmallSize`: how wide the system buttons are at
/// zoom 1. Narrow windows get 30 px.
fn system_button_width(width: f32, zoom: f32) -> f32 {
    if width / zoom < 300.0 { 30.0 } else { 46.0 }
}

/// The zoom for the bar's buttons, `used` wide at `zoom`: less in a window
/// with only `room` for them (`BaseWindow` can't get that narrow), but not
/// below 1.
fn buttons_zoom(zoom: f32, used: f32, room: f32) -> f32 {
    zoom.min((zoom * room / used).max(1.0))
}

/// What the window asks the system for: no title bar of its own with the
/// custom frame.
pub(crate) fn titlebar(title: &str) -> gpui::TitlebarOptions {
    gpui::TitlebarOptions {
        title: Some(title.to_owned().into()),
        appears_transparent: custom_frame(),
        ..Default::default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Minimize,
    Maximize,
    Close,
}

impl ChatWindow {
    /// The title bar over a chat window, with the custom frame.
    pub(super) fn title_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        if !custom_frame() {
            return None;
        }
        let colors = &self.theme.window;
        let background = theme_color(colors.background);
        let text = theme_color(colors.text);
        // `themeChangedEvent`: #ccc on dark themes, #333 on light ones.
        let title = if self.theme.is_light {
            rgba(0x3333_33ff)
        } else {
            rgba(0xcccc_ccff)
        };
        let width = window.bounds().size.width.as_f32();
        let height = bar_height(self.style.zoom);
        let z = zoomed(self.style.zoom.max(MIN_ZOOM));
        // The main window's own buttons sit left of the system ones, as
        // in egui (`addTitleBarButton`).
        let mut zoom = self.style.zoom.max(MIN_ZOOM);
        let button_width = system_button_width(width, zoom);
        let (mut window_buttons, mut account) = self.window_buttons(zoom, window, cx);
        let used = window_buttons.iter().map(|(w, _)| w).sum::<f32>() + 3.0 * button_width * zoom;
        let fitting = buttons_zoom(zoom, used, width - MIN_DRAG_WIDTH);
        if fitting < zoom {
            zoom = fitting;
            (window_buttons, account) = self.window_buttons(zoom, window, cx);
        }
        let button_width = button_width * zoom;
        let maximized = window.is_maximized();
        let buttons: Vec<_> = [Button::Minimize, Button::Maximize, Button::Close]
            .into_iter()
            .map(|button| system_button(button, maximized, button_width, zoom, text, cx))
            .collect();
        let mut right = width - 3.0 * button_width;
        let mut placed = Vec::with_capacity(window_buttons.len());
        for (i, (w, element)) in window_buttons.into_iter().enumerate().rev() {
            right -= w;
            if account == Some(i) {
                self.set_account_button_rect(Rect::new(right, 0.0, w, height));
            }
            placed.push(
                div()
                    .flex_none()
                    .w(px(w))
                    .h_full()
                    .flex()
                    .items_center()
                    // The size their widths were measured at.
                    .text_size(px(super::notebook::TAB_FONT_SIZE * zoom))
                    .child(element),
            );
        }
        placed.reverse();
        Some(
            div()
                .flex_none()
                .h(px(height))
                .w_full()
                .flex()
                .bg(self.chrome(background))
                .child(
                    div()
                        .id("title-bar-drag")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .pl(z(8.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(z(13.0))
                        .text_color(title)
                        .window_control_area(WindowControlArea::Drag)
                        // Elsewhere (the env var on Linux) the app moves
                        // and maximizes the window itself.
                        .on_mouse_down(gpui::MouseButton::Left, |event, window, _| {
                            if event.click_count == 2 {
                                window.zoom_window();
                            } else {
                                window.start_window_move();
                            }
                        })
                        .child(crate::WINDOW_TITLE),
                )
                // Cut off on the left when they don't fit all the same (a
                // long connection status keeps its width).
                .child(
                    div()
                        .flex_none()
                        .max_w(px((width - 3.0 * button_width - MIN_DRAG_WIDTH).max(0.0)))
                        .h_full()
                        .flex()
                        .justify_end()
                        .overflow_hidden()
                        .children(placed),
                )
                .children(buttons),
        )
    }
}

/// `TitleBarButton`: a minimize, maximize/restore or close glyph in the
/// window's text color, with a hover highlight (red for close).
fn system_button(
    button: Button,
    maximized: bool,
    width: f32,
    zoom: f32,
    color: Rgba,
    cx: &mut Context<ChatWindow>,
) -> gpui::Stateful<Div> {
    let hover = Rgba { a: 0.15, ..color };
    let (area, glyph, id) = match button {
        Button::Minimize => (WindowControlArea::Min, "\u{2014}", "title-min"),
        Button::Maximize if maximized => (WindowControlArea::Max, "\u{2750}", "title-max"),
        Button::Maximize => (WindowControlArea::Max, "\u{25a1}", "title-max"),
        Button::Close => (WindowControlArea::Close, "\u{2715}", "title-close"),
    };
    let close = button == Button::Close;
    div()
        .id(id)
        .flex_none()
        .w(px(width))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0 * zoom))
        .text_color(color)
        .when(close, |d| {
            d.hover(|s| s.bg(rgba(0xe811_23ff)).text_color(rgba(0xffff_ffff)))
        })
        .when(!close, |d| d.hover(move |s| s.bg(hover)))
        .window_control_area(area)
        // On Windows the system handles the press (`HTCLOSE` and so on)
        // and these never run.
        .on_click(cx.listener(move |_, _, window, _| match button {
            Button::Minimize => window.minimize_window(),
            Button::Maximize => window.zoom_window(),
            Button::Close => window.remove_window(),
        }))
        .child(glyph)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_follows_the_zoom_but_stays_clickable() {
        assert_eq!(bar_height(1.0), 30.0);
        assert_eq!(bar_height(1.4), 42.0);
        assert_eq!(bar_height(0.5), 15.0);
        assert_eq!(bar_height(0.2), 15.0);
    }

    #[test]
    fn narrow_windows_get_small_system_buttons() {
        assert_eq!(system_button_width(300.0, 1.0), 46.0);
        assert_eq!(system_button_width(299.0, 1.0), 30.0);
        // `calcButtonsSizes` compares the width at zoom 1.
        assert_eq!(system_button_width(500.0, 2.0), 30.0);
        assert_eq!(system_button_width(200.0, 0.5), 46.0);
    }

    #[test]
    fn the_buttons_zoom_only_as_far_as_they_fit() {
        assert_eq!(buttons_zoom(2.0, 400.0, 860.0), 2.0);
        assert_eq!(buttons_zoom(2.0, 400.0, 300.0), 1.5);
        // Never below zoom 1, unless zoomed out.
        assert_eq!(buttons_zoom(2.0, 400.0, 100.0), 1.0);
        assert_eq!(buttons_zoom(0.5, 100.0, 50.0), 0.5);
    }
}
