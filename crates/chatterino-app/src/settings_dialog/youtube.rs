//! The YouTube page: the user's own Google project, the sign-in and the
//! day's quota. What it says and does is in
//! `chatterino_session::settings_pages::youtube`; this draws it.

pub use chatterino_session::settings_pages::youtube::*;
use chatterino_session::youtube_account::YouTubeAccount;
use chatterino_settings::Settings;
use eframe::egui;

use super::site_page::{self, FIELD_COLOR, TEXT_COLOR, VALUE_COLUMN};
use super::view::{self, PageContext, PageView};
use crate::images::ImageStore;

/// No `Debug`: that would show the secret.
#[derive(Default)]
pub struct YouTubePage {
    state: PageState,
    client_id: String,
    secret: String,
    view: PageView,
}

impl YouTubePage {
    /// Draws the page. Returns what the buttons of its plain settings ask
    /// for.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        account: &mut YouTubeAccount,
        images: &mut ImageStore,
        ctx: &PageContext,
    ) -> Vec<view::Action> {
        let mut clicked = None;
        let mut actions = Vec::new();
        site_page::page(ui, "youtube-page", |ui| {
            let parts = parts(account, settings, &self.state, chrono::Utc::now());
            for (n, part) in parts.iter().enumerate() {
                if n > 0 && matches!(part, Part::Title(_)) {
                    ui.add_space(16.0);
                }
                let action = match part {
                    Part::ClientFields => self.client_fields(ui),
                    part => site_page::part(ui, part, images),
                };
                if let Some(action) = action {
                    clicked = Some(action);
                }
            }
            ui.add_space(16.0);
            let items = items(account.client_id().is_some());
            self.view
                .items(ui, &items, |_| true, settings, ctx, &mut actions);
        });
        if let Some(action) = clicked {
            self.run(ui.ctx(), account, action);
            // The page was drawn before this changed it.
            ui.ctx().request_repaint();
        }
        actions
    }

    /// [`PageState::save_typed`].
    pub fn save_typed(&mut self, account: &mut YouTubeAccount) -> bool {
        self.state
            .save_typed(account, &self.client_id, &self.secret)
    }

    /// Forgets what was typed; call when the dialog closes.
    pub fn close(&mut self, ctx: &egui::Context) {
        self.empty_fields(ctx);
        self.state = PageState::default();
    }

    fn empty_fields(&mut self, ctx: &egui::Context) {
        self.client_id = String::new();
        self.secret = String::new();
        // egui keeps earlier texts of a field for Ctrl+Z.
        for id in [client_id_field(), secret_field()] {
            ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(id));
        }
    }

    fn run(&mut self, ctx: &egui::Context, account: &mut YouTubeAccount, action: Action) {
        let done = match self.state.run(account, action) {
            Some(Effect::ChooseFile) => rfd::FileDialog::new()
                .set_title("Load the file from Google")
                .add_filter("JSON", &["json"])
                .pick_file()
                .is_some_and(|path| self.state.load_file(account, &path)),
            Some(Effect::ReadFields) => self.state.save(account, &self.client_id, &self.secret),
            Some(Effect::Copy(text)) => {
                ctx.copy_text(text);
                false
            }
            None => action == Action::KeepClient,
        };
        if done {
            self.empty_fields(ctx);
        }
    }

    fn client_fields(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut save = false;
        for (name, id, text, hidden) in [
            ("Client ID:", client_id_field(), &mut self.client_id, false),
            ("Client secret:", secret_field(), &mut self.secret, true),
        ] {
            ui.horizontal(|ui| {
                let size = egui::vec2(VALUE_COLUMN, ui.spacing().interact_size.y);
                let layout = egui::Layout::left_to_right(egui::Align::Center);
                let label = ui.allocate_ui_with_layout(size, layout, |ui| {
                    ui.set_min_width(VALUE_COLUMN);
                    ui.label(egui::RichText::new(name).color(TEXT_COLOR))
                });
                // egui neither copies nor cuts from a password field.
                let field = ui
                    .add(
                        egui::TextEdit::singleline(text)
                            .id(id)
                            .password(hidden)
                            .background_color(FIELD_COLOR)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label.inner.id);
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    save = true;
                    // To fix a typo without clicking first.
                    field.request_focus();
                }
            });
        }
        save.then_some(Action::Save)
    }
}

fn client_id_field() -> egui::Id {
    egui::Id::unique("youtube-client-id")
}

fn secret_field() -> egui::Id {
    egui::Id::unique("youtube-client-secret")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_forgets_the_secret() {
        let ctx = egui::Context::default();
        let mut page = YouTubePage {
            secret: "GOCSPX-test".to_owned(),
            ..Default::default()
        };
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            page.client_fields(ui);
        });
        out.textures_delta.clear();
        let has_undo = || egui::text_edit::TextEditState::load(&ctx, secret_field()).is_some();
        assert!(has_undo());
        page.close(&ctx);
        assert!(page.secret.is_empty());
        assert!(!has_undo());
    }
}
