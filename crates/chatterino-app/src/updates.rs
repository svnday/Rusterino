//! The update button and its popup in the egui tab bar. The updater itself
//! is `chatterino_session::updates`.

use eframe::egui;

pub use chatterino_session::updates::*;

/// The running build, from the build script.
pub fn current_build() -> Build {
    Build {
        commit: env!("CHATTERINO_GIT_FULL_HASH"),
        commit_time: env!("CHATTERINO_GIT_COMMIT_TIME").parse().unwrap_or(0),
    }
}

/// The update button and its popup (`initUpdateButton` + `UpdateDialog`),
/// drawn into `rect` of the tab bar.
pub fn button_ui(ui: &mut egui::Ui, rect: egui::Rect, open: &mut bool) {
    let snap = snapshot();
    let image = if snap.status.is_error() {
        egui::include_image!("../../../resources/buttons/updateError-darkMode.svg")
    } else {
        egui::include_image!("../../../resources/buttons/update-darkMode.svg")
    };
    let button = ui
        .put(
            rect,
            egui::Button::image(
                egui::Image::new(image)
                    .fit_to_exact_size((rect.size() - egui::vec2(8.0, 8.0)).max(egui::Vec2::ZERO)),
            )
            .frame_when_inactive(false),
        )
        .on_hover_text("Update");
    if button.clicked() {
        *open = !*open;
    }
    if !*open {
        return;
    }
    let mut close = false;
    let area = egui::Area::new(egui::Id::unique("update-dialog"))
        .order(egui::Order::Foreground)
        .fixed_pos(button.rect.left_bottom())
        .pivot(egui::Align2::RIGHT_TOP)
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(250.0);
                ui.label(status_text(&snap));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if let Some(text) = snap.install_label()
                        && ui.button(text).clicked()
                    {
                        install();
                        close = true;
                    }
                    if ui.button("Dismiss").clicked() {
                        dismiss();
                        close = true;
                    }
                });
            });
        });
    // `WindowDeactivateAction::Delete`: clicking elsewhere closes it.
    if close || (area.response.clicked_elsewhere() && !button.clicked()) {
        *open = false;
    }
}
