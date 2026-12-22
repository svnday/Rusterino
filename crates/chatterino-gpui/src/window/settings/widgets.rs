//! The small controls the settings pages are made of: GPUI has no
//! widgets, so checkboxes, buttons, tooltips and linked text are drawn
//! here, in the colors of the C++ `settings.qss`.

use chatterino_session::settings_pages::view::rich_segments;
use gpui::{
    AnyView, App, Div, ElementId, FontWeight, Rgba, SharedString, Stateful, Window, div,
    prelude::*, px, rgb,
};

/// `settings.qss`: titles and the selected tab (`#4FC3F7`).
pub const TITLE: u32 = 0x4fc3f7;
/// Descriptions (`#999`).
pub const DESCRIPTION: u32 = 0x999999;
/// Navigation links (`#A6DDF4`) and the highlighted one (`#00ABF4`).
pub const NAV: u32 = 0xa6ddf4;
pub const NAV_ACTIVE: u32 = 0x00abf4;
/// The page's background (`#222`) and the window's around it.
pub const PAGE_BG: u32 = 0x222222;
pub const WINDOW_BG: u32 = 0x333333;
/// Inputs and buttons.
pub const CONTROL_BG: u32 = 0x3a3a3a;
pub const CONTROL_HOVER: u32 = 0x4a4a4a;
pub const BORDER: u32 = 0x555555;
pub const TEXT: u32 = 0xffffff;
pub const LINK: u32 = 0x4fc3f7;
pub const WARNING: u32 = 0xffb74d;

pub fn color(hex: u32) -> Rgba {
    rgb(hex)
}

/// A tooltip's view: wrapped text in a dark box.
pub struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(360.0))
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(3.0))
            .border_1()
            .border_color(color(BORDER))
            .bg(color(0x2b2b2b))
            .text_size(px(12.0))
            .text_color(color(TEXT))
            .child(self.0.clone())
    }
}

/// Builds a tooltip showing `text`, for `.tooltip(..)`.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

/// A push button.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    button_in(id, label, enabled, [CONTROL_BG, CONTROL_HOVER, BORDER])
}

/// A push button for the next thing to do, which stands out.
pub fn primary_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    button_in(id, label, true, [0x1e5a75, 0x27749a, TITLE])
}

/// `colors`: the background, the same under the pointer, and the border.
fn button_in(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    [background, hover, border]: [u32; 3],
) -> Stateful<Div> {
    let hover = color(hover);
    div()
        .id(id)
        .flex_none()
        .px(px(10.0))
        .py(px(3.0))
        .rounded(px(3.0))
        .border_1()
        .border_color(color(border))
        .bg(color(background))
        .when(enabled, |b| b.cursor_pointer().hover(move |s| s.bg(hover)))
        .when(!enabled, |b| b.opacity(0.5))
        .child(label.into())
}

/// A checkbox and its label; the caller adds the click.
pub fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    enabled: bool,
) -> Stateful<Div> {
    let mark = div()
        .flex_none()
        .size(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(2.0))
        .border_1()
        .border_color(color(if checked { TITLE } else { BORDER }))
        .bg(color(if checked { 0x1e5a75 } else { CONTROL_BG }))
        .text_size(px(11.0))
        .when(checked, |m| m.child("✓"));
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.0))
        .when(enabled, |c| c.cursor_pointer())
        .when(!enabled, |c| c.opacity(0.5))
        .child(mark)
        .child(label.into())
}

/// The `hint.svg` "?" next to settings with a tooltip.
pub fn hint(id: impl Into<ElementId>, text: &str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(color(DESCRIPTION))
        .text_size(px(10.0))
        .text_color(color(DESCRIPTION))
        .child("?")
        .tooltip(tip(text.to_owned()))
}

/// Text with `<a href>` links; a click on a link opens it.
pub fn rich_text(id: impl Into<ElementId>, rich: &str, text_color: u32) -> Stateful<Div> {
    let segments = rich_segments(rich);
    let out = div().id(id).text_color(color(text_color));
    // Plain text wraps by itself; only text with links is laid out piece
    // by piece.
    if segments.iter().all(|(_, link)| link.is_none()) {
        return out.child(rich.to_owned());
    }
    let mut out = out.flex().flex_wrap();
    for (i, (text, link)) in segments.into_iter().enumerate() {
        match link {
            Some(url) => {
                out = out.child(
                    div()
                        .id(("link", i))
                        .text_color(color(LINK))
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .child(text),
                );
            }
            // Word by word, so the line wraps; spaces are kept as
            // non-breaking ones, which a flex item doesn't trim.
            None => {
                for (row, line) in text.split('\n').enumerate() {
                    if row > 0 {
                        // A full-width empty piece breaks the line.
                        out = out.child(div().w_full());
                    }
                    for word in line.split_inclusive(' ') {
                        out = out.child(div().child(word.replace(' ', "\u{a0}")));
                    }
                }
            }
        }
    }
    out
}

/// Something to know beforehand: a box with a warning color at its left.
pub fn note(id: impl Into<ElementId>, heading: &'static str, rich: &str) -> Div {
    div()
        .px(px(10.0))
        .py(px(8.0))
        .border_l_2()
        .border_color(color(WARNING))
        .bg(color(CONTROL_BG))
        .child(
            div()
                .text_color(color(WARNING))
                .font_weight(FontWeight::BOLD)
                .child(heading),
        )
        .child(rich_text(id, rich, TEXT))
}

/// A one-line text field's frame; the [`crate::input::ChatInput`] goes in it.
pub fn field_frame(id: impl Into<ElementId>, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .px(px(5.0))
        .py(px(2.0))
        .rounded(px(3.0))
        .border_1()
        .border_color(color(BORDER))
        .bg(color(CONTROL_BG))
        .line_height(px(18.0))
        .when(!enabled, |f| f.opacity(0.5))
}
