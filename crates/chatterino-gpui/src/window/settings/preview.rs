//! A sample chat window on the "GPUI Customization" page, drawn with the
//! look, colors and font being edited. The main window keeps its look
//! until Save, so this is where edits show. Hovering a part in the color
//! list pulses that part: an outline around areas, the color of text.

use std::time::Duration;

use chatterino_core::theme::Theme;
use gpui::{
    Animation, AnimationExt, AnyElement, Div, Rgba, div, prelude::*, pulsating_between, px,
};

use crate::message::theme_color;

/// The outline drawn around the hovered part.
const MARK: Rgba = Rgba {
    r: 0.31,
    g: 0.76,
    b: 0.97,
    a: 1.0,
};

/// `base` moved `t` of the way to the highlight color.
fn mix(base: Rgba, t: f32) -> Rgba {
    Rgba {
        r: base.r + (MARK.r - base.r) * t,
        g: base.g + (MARK.g - base.g) * t,
        b: base.b + (MARK.b - base.b) * t,
        a: 1.0,
    }
}

/// What [`Sample::render`] draws.
pub(super) struct Sample<'a> {
    pub theme: &'a Theme,
    pub family: &'a str,
    /// The part id the pointer is over in the color list.
    pub hovered: Option<&'static str>,
    /// Reduce motion: a steady outline instead of a pulse.
    pub still: bool,
}

impl Sample<'_> {
    /// `el`, outlined when `parts` holds the hovered part.
    fn mark(&self, el: Div, parts: &[&str], key: &'static str) -> Div {
        let Some(hovered) = self.hovered else {
            return el;
        };
        if !parts.contains(&hovered) {
            return el;
        }
        let outline = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(3.0))
            .border_2()
            .border_color(MARK);
        let outline: AnyElement = if self.still {
            outline.into_any_element()
        } else {
            outline
                .with_animation(
                    gpui::ElementId::Name(format!("preview-pulse-{key}").into()),
                    Animation::new(Duration::from_millis(1400))
                        .repeat()
                        .with_easing(pulsating_between(0.25, 1.0)),
                    |outline, t| outline.border_color(Rgba { a: t, ..MARK }),
                )
                .into_any_element()
        };
        el.relative().child(outline)
    }

    /// Text in `color`, pulsing toward the highlight color when `parts`
    /// holds the hovered part (a box would hide the text's own color).
    fn text(
        &self,
        s: &'static str,
        color: chatterino_core::theme::Rgba,
        parts: &[&str],
        key: &'static str,
    ) -> Div {
        let base = theme_color(color);
        let label = div().text_color(base).child(s);
        if !self.hovered.is_some_and(|h| parts.contains(&h)) {
            return label;
        }
        if self.still {
            return label.text_color(MARK);
        }
        div().child(
            label.with_animation(
                gpui::ElementId::Name(format!("preview-text-{key}").into()),
                Animation::new(Duration::from_millis(1400))
                    .repeat()
                    .with_easing(pulsating_between(0.0, 1.0)),
                move |label, t| label.text_color(mix(base, t)),
            ),
        )
    }

    /// A small colored shape (a line, a dot) whose fill pulses toward the
    /// highlight color when `parts` holds the hovered part: an outline
    /// would be bigger than the shape.
    fn fill(
        &self,
        el: Div,
        color: chatterino_core::theme::Rgba,
        parts: &[&str],
        key: &'static str,
    ) -> Div {
        let base = theme_color(color);
        let el = el.bg(base);
        if !self.hovered.is_some_and(|h| parts.contains(&h)) {
            return el;
        }
        if self.still {
            return el.bg(MARK);
        }
        div().child(
            el.with_animation(
                gpui::ElementId::Name(format!("preview-fill-{key}").into()),
                Animation::new(Duration::from_millis(1400))
                    .repeat()
                    .with_easing(pulsating_between(0.0, 1.0)),
                move |el, t| el.bg(mix(base, t)),
            ),
        )
    }

    fn tab(&self, name: &'static str, selected: bool, live: bool) -> Div {
        let t = &self.theme.tabs;
        let colors = if selected { &t.selected } else { &t.regular };
        let tab = div()
            .px(px(10.0))
            .pt(px(4.0))
            .flex()
            .flex_col()
            .bg(theme_color(colors.backgrounds.regular))
            .child(
                div()
                    .pb(px(3.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(self.text(
                        name,
                        colors.text,
                        if selected { &[] } else { &["tab_text"] },
                        name,
                    ))
                    // The live dot.
                    .when(live, |row| {
                        row.child(self.fill(
                            div().size(px(6.0)).rounded_full(),
                            t.live_indicator,
                            &["accent"],
                            "live-dot",
                        ))
                    }),
            )
            .child(self.fill(
                div().h(px(2.0)),
                colors.line.regular,
                if selected { &["accent"] } else { &[] },
                name,
            ));
        if selected {
            self.mark(tab, &["selected_tab"], "selected-tab")
        } else {
            tab
        }
    }

    fn row(&self, alternate: bool) -> Div {
        let m = &self.theme.messages.backgrounds;
        div()
            .flex()
            .flex_wrap()
            .gap(px(5.0))
            .px(px(8.0))
            .py(px(3.0))
            .bg(theme_color(if alternate { m.alternate } else { m.regular }))
    }

    fn user(name: &'static str, rgb: u32) -> Div {
        div()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(gpui::rgb(rgb))
            .child(format!("{name}:"))
    }

    pub(super) fn render(&self) -> Div {
        let theme = self.theme;
        let text = &theme.messages.text_colors;
        let header = &theme.splits.header;
        let input = &theme.splits.input;
        let system = |s: &'static str| self.text(s, text.system, &["system"], s);
        let said = |s: &'static str, key: &'static str| self.text(s, text.regular, &["text"], key);

        let tabs = self.mark(
            div()
                .flex()
                .items_end()
                .gap(px(1.0))
                .px(px(6.0))
                .pt(px(6.0))
                .bg(theme_color(theme.window.background))
                .child(self.tab("xqc", true, false))
                .child(self.tab("forsen", false, true))
                .child(self.tab("lirik", false, false)),
            &["window"],
            "tab-bar",
        );

        let header_bar = self.mark(
            div()
                .flex()
                .justify_center()
                .py(px(4.0))
                .bg(theme_color(header.background))
                .border_b_1()
                .border_color(theme_color(header.border))
                .child(self.text("xQc", header.focused_text, &["header_text"], "header-text")),
            &["header", "border"],
            "header",
        );

        let messages = div()
            .flex()
            .flex_col()
            .child(
                self.row(false)
                    .child(system("12:01"))
                    .child(Self::user("forsen_fan", 0x9acd32))
                    .child(said("good morning chat", "text-1")),
            )
            .child(
                self.mark(
                    self.row(true)
                        .child(system("12:01"))
                        .child(Self::user("PogChamp99", 0x1e90ff))
                        .child(said("look at this", "text-2"))
                        .child(
                            self.text("https://example.com/clip", text.link, &["link"], "link")
                                .underline(),
                        ),
                    &["alternate"],
                    "alternate",
                ),
            )
            .child(
                self.row(false)
                    .child(self.fill(
                        div().w(px(3.0)).h(px(16.0)),
                        theme.accent,
                        &["accent"],
                        "mention-mark",
                    ))
                    .child(system("12:02"))
                    .child(Self::user("modcat", 0xff69b4))
                    .child(said("@you hi there!", "text-3")),
            )
            .child(
                self.row(true)
                    .child(system("12:02"))
                    .child(system("spammer has been timed out for 10s.")),
            );

        let chat = self.mark(
            div()
                .flex()
                .bg(theme_color(theme.messages.backgrounds.regular))
                .child(div().flex_1().min_w_0().child(messages))
                .child(
                    div()
                        .w(px(8.0))
                        .flex()
                        .flex_col()
                        .px(px(2.0))
                        .py(px(4.0))
                        .child(self.fill(
                            div().h(px(40.0)).rounded(px(2.0)),
                            theme.scrollbars.thumb,
                            &["scrollbar"],
                            "scrollbar",
                        )),
                ),
            &["chat"],
            "chat",
        );

        let input_box = self.mark(
            div()
                .m(px(6.0))
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(theme_color(header.border))
                .bg(theme_color(input.background))
                .child(self.text("Hello chat|", input.text, &["input_text"], "input-text")),
            &["input", "border"],
            "input",
        );

        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(6.0))
            .border_1()
            .border_color(gpui::rgb(0x444444))
            .font_family(self.family.to_owned())
            .text_size(px(13.0))
            .child(tabs)
            .child(header_bar)
            .child(chat)
            .child(
                div()
                    .bg(theme_color(theme.messages.backgrounds.regular))
                    .child(input_box),
            )
    }
}
