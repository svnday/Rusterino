//! The YouTube page: the user's own Google project, the sign-in and the
//! day's quota. What it says and does is in
//! `chatterino_session::settings_pages::youtube`; this draws it.

pub use chatterino_session::settings_pages::youtube::*;
use chatterino_session::youtube_account::YouTubeAccount;
use chatterino_settings::Settings;
use eframe::egui;

use super::view::{self, PageContext, PageView, TITLE_COLOR, rich_label};
use crate::images::ImageStore;

const TEXT_COLOR: egui::Color32 = egui::Color32::from_gray(0xbb);
/// Behind the fields and the quota's bar.
const FIELD_COLOR: egui::Color32 = egui::Color32::from_gray(0x33);
/// Where the texts of the steps start.
const STEP_COLUMN: f32 = 22.0;
/// Where values and fields start.
const VALUE_COLUMN: f32 = 150.0;
const PICTURE_SIZE: f32 = 40.0;
/// From here on the quota's bar is a warning.
const NEARLY_USED_UP: f32 = 0.9;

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
        egui::ScrollArea::vertical()
            .id_salt("youtube-page")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.visuals_mut().override_text_color = Some(egui::Color32::WHITE);
                ui.set_width(ui.available_width() - 12.0);
                // Room between the paragraphs of the guide.
                ui.spacing_mut().item_spacing.y = 8.0;
                let parts = parts(account, settings, &self.state, chrono::Utc::now());
                for (n, part) in parts.iter().enumerate() {
                    if n > 0 && matches!(part, Part::Title(_)) {
                        ui.add_space(16.0);
                    }
                    if let Some(action) = self.part(ui, part, images) {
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

    fn part(&mut self, ui: &mut egui::Ui, part: &Part, images: &mut ImageStore) -> Option<Action> {
        match part {
            Part::Title(text) => {
                view::title(ui, text);
            }
            Part::Text(text) => paragraph(ui, text, TEXT_COLOR),
            Part::Note(heading, text) => view::note(ui, heading, text),
            Part::Step(n, text) => {
                columns(ui, STEP_COLUMN, &format!("{n}."), |ui| {
                    paragraph(ui, text, egui::Color32::WHITE);
                });
            }
            Part::Value(name, value) => {
                columns(ui, VALUE_COLUMN, &format!("{name}:"), |ui| {
                    ui.add(egui::Label::new(value).wrap());
                });
            }
            Part::ClientFields => return self.client_fields(ui),
            Part::Channel {
                title,
                handle,
                picture,
            } => channel(ui, title, handle.as_deref(), picture.as_deref(), images),
            Part::Notice { text, is_error } => {
                let color = if *is_error {
                    ui.visuals().error_fg_color
                } else {
                    TEXT_COLOR
                };
                paragraph(ui, text, color);
            }
            Part::Meter(used) => {
                let color = if *used > NEARLY_USED_UP {
                    ui.visuals().warn_fg_color
                } else {
                    TITLE_COLOR
                };
                let size = egui::vec2(ui.available_width(), 4.0);
                let (bar, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                let done = bar.with_max_x(bar.left() + bar.width() * used);
                ui.painter().rect_filled(bar, 2.0, FIELD_COLOR);
                ui.painter().rect_filled(done, 2.0, color);
            }
            Part::Buttons(buttons) => return button_row(ui, buttons),
        }
        None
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

/// Text with links, as high as plain text: a line of links would leave room
/// for buttons, and no longer be level with the number beside it.
fn paragraph(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 0.0;
        rich_label(ui, text, color);
    });
}

/// `left` in a column `width` wide, so that what is next to it lines up
/// with the rows above and below.
fn columns(ui: &mut egui::Ui, width: f32, left: &str, right: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.label(egui::RichText::new(left).color(TEXT_COLOR));
        });
        ui.vertical(right);
    });
}

fn channel(
    ui: &mut egui::Ui,
    title: &str,
    handle: Option<&str>,
    picture: Option<&str>,
    images: &mut ImageStore,
) {
    ui.horizontal_wrapped(|ui| {
        if let Some(url) = picture {
            let size = egui::Vec2::splat(PICTURE_SIZE);
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let mut movie = images.movie();
            if let Some(image) = images.get(url) {
                movie
                    .frame(image)
                    .image(size)
                    .corner_radius(PICTURE_SIZE / 2.0)
                    .paint_at(ui, rect);
                movie.schedule(ui.ctx());
            }
        }
        ui.label(egui::RichText::new(title).size(16.0).strong());
        if let Some(handle) = handle {
            ui.label(egui::RichText::new(handle).color(view::DESCRIPTION_COLOR));
        }
    });
}

fn button_row(ui: &mut egui::Ui, buttons: &[Button]) -> Option<Action> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        for button in buttons {
            let mut widget = egui::Button::new(button.label);
            if button.primary {
                widget = widget.stroke(egui::Stroke::new(1.0, TITLE_COLOR));
            }
            let mut response = ui.add(widget);
            if let Some(tip) = button.tooltip {
                response = response.on_hover_text(tip);
            }
            if response.clicked() {
                clicked = Some(button.action);
            }
        }
    });
    clicked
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
