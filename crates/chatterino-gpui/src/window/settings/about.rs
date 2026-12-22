//! The About page.
//!
//! Ported from `widgets/settingspages/AboutPage.cpp`, like the egui page;
//! the texts, licenses and contributors are in
//! `chatterino_session::settings_pages::about`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use chatterino_session::settings_pages::about::{
    ATTRIBUTIONS, CONTRIBUTORS, Contributor, LICENSES, LOGO, PIXMAP_WIDTH, about_lines,
    avatar_bytes, contributors, version_lines,
};
use chatterino_session::settings_pages::view::PageContext;
use gpui::{
    AnyElement, Context, Div, Image, ImageFormat, SharedString, div, img, prelude::*, px, rgba,
};

use super::SettingsWindow;
use super::widgets::{color, *};

/// An embedded image; avatars are PNG or JPEG. Cached, so a render
/// doesn't copy and hash every avatar again.
fn image(bytes: &'static [u8]) -> Arc<Image> {
    thread_local! {
        static CACHE: RefCell<HashMap<usize, Arc<Image>>> = RefCell::default();
    }
    CACHE.with_borrow_mut(|cache| {
        cache
            .entry(bytes.as_ptr() as usize)
            .or_insert_with(|| {
                let format = if bytes.starts_with(&[0xff, 0xd8]) {
                    ImageFormat::Jpeg
                } else if bytes.starts_with(b"GIF8") {
                    ImageFormat::Gif
                } else {
                    ImageFormat::Png
                };
                Arc::new(Image::from_bytes(format, bytes.to_vec()))
            })
            .clone()
    })
}

/// A `QGroupBox`: its title above a framed box.
fn group(title: &'static str, content: Div) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .mt(px(8.0))
        .child(title)
        .child(
            content
                .p(px(8.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(color(BORDER)),
        )
}

impl SettingsWindow {
    /// `AboutPage`.
    pub(super) fn about_page(
        &mut self,
        page_ctx: &PageContext,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut version = div().flex().flex_col();
        for (i, line) in version_lines(page_ctx.settings_dir.as_deref())
            .into_iter()
            .enumerate()
        {
            version = version.child(if line.is_empty() {
                div().h(px(10.0)).into_any_element()
            } else {
                rich_text(("version", i), &line, TEXT).into_any_element()
            });
        }

        // Not in C++ (it only has the tab bar button), as in egui: the
        // updater's state, and a way to look again.
        {
            use chatterino_session::updates::{self, Status};
            let snap = updates::snapshot();
            let text = updates::status_text(&snap).replace("\n\n", " ");
            let (label, install) = match (snap.install_label(), snap.status) {
                (Some(label), _) => (Some(label), true),
                (None, Status::Searching | Status::Downloading) => (None, false),
                (None, _) => (Some("Check for updates"), false),
            };
            version = version.child(
                div()
                    .mt(px(4.0))
                    .flex()
                    .gap(px(8.0))
                    .when(!text.is_empty(), |d| {
                        // `min_w_0`: long texts (an error) wrap.
                        d.child(div().min_w_0().text_color(color(TEXT)).child(text))
                    })
                    .children(label.map(|label| {
                        div()
                            .id("about-update")
                            .flex_none()
                            .text_color(color(LINK))
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if install {
                                    updates::install();
                                } else {
                                    updates::recheck();
                                }
                                cx.notify();
                            }))
                            .child(label)
                    })),
            );
        }

        let mut about = div().flex().flex_col();
        for (i, line) in about_lines().iter().enumerate() {
            about = about.child(rich_text(("about", i), line, TEXT));
        }

        let mut licenses = div().flex().flex_col().gap(px(2.0));
        for (i, (name, website, _)) in LICENSES.iter().enumerate() {
            licenses = licenses.child(
                div()
                    .flex()
                    .gap(px(16.0))
                    .child(
                        div()
                            .id(("license-site", i))
                            .w(px(180.0))
                            .text_color(color(LINK))
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .on_click(move |_, _, cx| cx.open_url(website))
                            .child(*name),
                    )
                    .child(
                        div()
                            .id(("license-show", i))
                            .text_color(color(LINK))
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.license = Some(i);
                                cx.notify();
                            }))
                            .child("show license"),
                    ),
            );
        }

        let mut attributions = div().flex().flex_col();
        for (i, line) in ATTRIBUTIONS.iter().enumerate() {
            attributions = attributions.child(rich_text(("attribution", i), line, TEXT));
        }

        // FlowLayout: boxes wrap; a header starts a new line.
        let mut people = div().flex().flex_col();
        let mut row = div().flex().flex_wrap();
        let mut row_empty = true;
        for (i, c) in contributors(CONTRIBUTORS).into_iter().enumerate() {
            match c {
                Contributor::Header(h) => {
                    if !row_empty {
                        people = people.child(row);
                        row = div().flex().flex_wrap();
                        row_empty = true;
                    }
                    people = people.child(
                        div()
                            .mt(px(20.0))
                            .mb(px(8.0))
                            .text_size(px(26.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(h.to_owned()),
                    );
                }
                Contributor::Person { name, url, avatar } => {
                    let (_, bytes) = avatar_bytes(avatar);
                    let url = url.to_owned();
                    let link = url.clone();
                    row = row.child(
                        div()
                            .w(px(100.0))
                            .h(px(90.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(img(image(bytes)).id(("avatar", i)).size(px(64.0)))
                            .child(
                                div()
                                    .id(("person", i))
                                    .text_color(color(LINK))
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .tooltip(tip(url))
                                    .on_click(move |_, _, cx| cx.open_url(&link))
                                    .child(name.to_owned()),
                            ),
                    );
                    row_empty = false;
                }
            }
        }
        if !row_empty {
            people = people.child(row);
        }

        div()
            .id("about-page")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .pr(px(8.0))
            .child(
                // 1261 x 264, scaled to `PIXMAP_WIDTH`.
                img(image(LOGO))
                    .flex_none()
                    .w(px(PIXMAP_WIDTH))
                    .h(px(PIXMAP_WIDTH * 264.0 / 1261.0))
                    .object_fit(gpui::ObjectFit::Contain),
            )
            .child(group("Version", version))
            .child(group("About Chatterino...", about))
            .child(group("Open source software used...", licenses))
            .child(group("Attributions...", attributions))
            .child(group("People", people))
            .into_any_element()
    }

    /// The license window ("show license"), over the settings.
    pub(super) fn license_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (name, _, text) = LICENSES.get(self.license?)?;
        let panel = div()
            .w(px(560.0))
            .h(px(440.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(color(BORDER))
            .bg(color(WINDOW_BG))
            .child(SharedString::from(format!(
                "Rusterino - License for {name}"
            )))
            .child(
                div()
                    .id("license-text")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(6.0))
                    .bg(color(PAGE_BG))
                    .font_family(if cfg!(windows) {
                        "Consolas"
                    } else {
                        "DejaVu Sans Mono"
                    })
                    .text_size(px(12.0))
                    .children(text.lines().map(|l| {
                        div()
                            .min_h(px(14.0))
                            .child(SharedString::from(l.to_owned()))
                    })),
            )
            .child(div().flex().justify_end().child(
                button("license-close", "Close", true).on_click(cx.listener(|this, _, _, cx| {
                    this.license = None;
                    cx.notify();
                })),
            ));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0000_0080))
                .occlude()
                .child(panel),
        )
    }
}
