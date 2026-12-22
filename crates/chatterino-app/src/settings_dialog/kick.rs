//! The Kick page: signing in and out. What it says and does is in
//! `chatterino_session::settings_pages::kick`; this draws it.

use chatterino_session::kick_account::KickAccount;
pub use chatterino_session::settings_pages::kick::*;
use eframe::egui;

use super::site_page;
use crate::images::ImageStore;

/// Draws the page.
pub fn show(
    ui: &mut egui::Ui,
    state: &mut PageState,
    account: &mut KickAccount,
    images: &mut ImageStore,
) {
    let mut clicked = None;
    site_page::page(ui, "kick-page", |ui| {
        for (n, part) in parts(account, state).iter().enumerate() {
            if n > 0 && matches!(part, Part::Title(_)) {
                ui.add_space(16.0);
            }
            if let Some(action) = site_page::part(ui, part, images) {
                clicked = Some(action);
            }
        }
    });
    if let Some(action) = clicked {
        if let Some(text) = state.run(account, action) {
            ui.ctx().copy_text(text);
        }
        // The page was drawn before this changed it.
        ui.ctx().request_repaint();
    }
}
