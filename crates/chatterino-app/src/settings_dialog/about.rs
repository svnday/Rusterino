//! The About page.
//!
//! Ported from `widgets/settingspages/AboutPage.cpp` and the version
//! strings of `common/Version.cpp`. The licenses group lists what this Rust
//! build ships instead of the C++ libraries (Qt, Boost, ...), which it
//! doesn't use; icons, emoji data and Unicode data are shared.

use eframe::egui;

use super::view::{self, PageContext};
pub use chatterino_session::settings_pages::about::*;

include!(concat!(env!("OUT_DIR"), "/avatars.rs"));

/// What the shared About model needs from this binary.
pub fn register_build_info() {
    set_build_info(BuildInfo {
        build_string: build_string(),
        avatars: AVATARS,
    });
}

/// `Version::buildString`: "Rusterino 0.1.0 (commit abc1234) built with
/// rustc 1.x".
pub fn build_string() -> String {
    let mut s = format!("Rusterino {}", env!("CARGO_PKG_VERSION"));
    if cfg!(debug_assertions) {
        s.push_str(" DEBUG");
    }
    let hash = env!("CHATTERINO_GIT_HASH");
    s.push_str(&format!(
        " (commit <a href=\"https://github.com/svnday/rusterino/commit/{hash}\">{hash}</a>"
    ));
    s.push_str(if env!("CHATTERINO_GIT_MODIFIED") == "1" {
        " modified)"
    } else {
        ")"
    });
    s.push_str(" built with ");
    s.push_str(env!("CHATTERINO_RUSTC_VERSION"));
    s
}

#[derive(Default)]
pub struct AboutPage {
    /// The license shown in a window ("show license").
    license: Option<usize>,
}

impl AboutPage {
    pub fn show(&mut self, ui: &mut egui::Ui, ctx: &PageContext) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                ui.add(
                    egui::Image::from_bytes("bytes://settings/aboutlogo.png", LOGO)
                        .max_width(PIXMAP_WIDTH),
                );

                group(ui, "Version", |ui| {
                    for line in version_lines(ctx.settings_dir.as_deref()) {
                        view::rich_label(ui, &line, egui::Color32::WHITE);
                    }
                    // Not in C++ (it only has the tab bar button): the
                    // updater's state, and a way to look again.
                    ui.add_space(4.0);
                    // Wrapped: an error can be long.
                    ui.horizontal_wrapped(|ui| {
                        let snap = crate::updates::snapshot();
                        let text = crate::updates::status_text(&snap);
                        if !text.is_empty() {
                            ui.label(text.replace("\n\n", " "));
                        }
                        if let Some(label) = snap.install_label() {
                            if ui.link(label).clicked() {
                                crate::updates::install();
                            }
                        } else if !matches!(
                            snap.status,
                            crate::updates::Status::Searching | crate::updates::Status::Downloading
                        ) && ui.link("Check for updates").clicked()
                        {
                            crate::updates::recheck();
                        }
                    });
                });

                group(ui, "About Chatterino...", |ui| {
                    for line in about_lines() {
                        view::rich_label(ui, &line, egui::Color32::WHITE);
                    }
                });

                group(ui, "Open source software used...", |ui| {
                    egui::Grid::new("about-licenses").show(ui, |ui| {
                        for (i, (name, website, _)) in LICENSES.iter().enumerate() {
                            ui.hyperlink_to(*name, *website);
                            if ui.link("show license").clicked() {
                                self.license = Some(i);
                            }
                            ui.end_row();
                        }
                    });
                });

                group(ui, "Attributions...", |ui| {
                    for line in ATTRIBUTIONS {
                        view::rich_label(ui, line, egui::Color32::WHITE);
                    }
                });

                group(ui, "People", |ui| {
                    // FlowLayout: boxes wrap; a header starts a new line.
                    let mut row: Vec<(&str, &str, Option<&str>)> = Vec::new();
                    let flush = |ui: &mut egui::Ui, row: &mut Vec<(&str, &str, Option<&str>)>| {
                        if row.is_empty() {
                            return;
                        }
                        ui.horizontal_wrapped(|ui| {
                            for (name, url, avatar) in row.drain(..) {
                                person(ui, name, url, avatar);
                            }
                        });
                    };
                    for c in contributors(CONTRIBUTORS) {
                        match c {
                            Contributor::Header(h) => {
                                flush(ui, &mut row);
                                ui.add_space(20.0);
                                ui.label(egui::RichText::new(h).size(26.0).strong());
                                ui.add_space(8.0);
                            }
                            Contributor::Person { name, url, avatar } => {
                                row.push((name, url, avatar));
                            }
                        }
                    }
                    flush(ui, &mut row);
                });
            });

        if let Some(i) = self.license {
            let (name, _, text) = LICENSES[i];
            let mut open = true;
            egui::Window::new(format!("Rusterino - License for {name}"))
                .id(egui::Id::unique("about-license"))
                .open(&mut open)
                .default_size([500.0, 400.0])
                .show(ui.ctx(), |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let mut text = text;
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .desired_width(f32::INFINITY)
                                .font(egui::TextStyle::Monospace),
                        );
                    });
                });
            if !open {
                self.license = None;
            }
        }
    }
}

/// A `QGroupBox`.
fn group(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(8.0);
    ui.label(egui::RichText::new(title).color(egui::Color32::WHITE));
    egui::Frame::group(ui.style())
        .inner_margin(8)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// One contributor: a 64x64 avatar above the linked name.
fn person(ui: &mut egui::Ui, name: &str, url: &str, avatar: Option<&str>) {
    ui.allocate_ui(egui::vec2(100.0, 90.0), |ui| {
        ui.vertical_centered(|ui| {
            let (file, bytes) = avatar_bytes(avatar);
            ui.add(
                egui::Image::from_bytes(format!("bytes://avatars/{file}"), bytes)
                    .fit_to_exact_size(egui::vec2(64.0, 64.0)),
            );
            ui.hyperlink_to(name, url).on_hover_text(url);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_avatar_is_embedded() {
        for c in contributors(CONTRIBUTORS) {
            if let Contributor::Person {
                avatar: Some(a), ..
            } = c
            {
                assert!(AVATARS.iter().any(|(n, _)| *n == a), "missing avatar {a}");
            }
        }
    }

    #[test]
    fn build_string_names_commit() {
        assert!(build_string().starts_with("Rusterino "));
        assert!(build_string().contains("(commit <a href="));
        assert!(running_string().starts_with("Running on "));
    }
}
