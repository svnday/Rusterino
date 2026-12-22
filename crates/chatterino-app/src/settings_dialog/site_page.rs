//! What the pages of the sites other than Twitch look like: draws the
//! [`Part`]s of `chatterino_session::settings_pages::parts`.

use chatterino_session::settings_pages::parts::{Button, Part};
use eframe::egui;

use super::view::{self, TITLE_COLOR, rich_label};
use crate::images::ImageStore;

pub const TEXT_COLOR: egui::Color32 = egui::Color32::from_gray(0xbb);
/// Behind fields and the meter.
pub const FIELD_COLOR: egui::Color32 = egui::Color32::from_gray(0x33);
/// Where the texts of the steps start.
const STEP_COLUMN: f32 = 22.0;
/// Where values and fields start.
pub const VALUE_COLUMN: f32 = 150.0;
const PICTURE_SIZE: f32 = 40.0;
/// From here on the meter is a warning.
const NEARLY_USED_UP: f32 = 0.9;

/// Room for the parts of a page, which scrolls.
pub fn page(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.visuals_mut().override_text_color = Some(egui::Color32::WHITE);
            ui.set_width(ui.available_width() - 12.0);
            // Room between the paragraphs.
            ui.spacing_mut().item_spacing.y = 8.0;
            add(ui);
        });
}

/// Draws a part. Returns what the button in it that was clicked does.
pub fn part<A: Copy>(ui: &mut egui::Ui, part: &Part<A>, images: &mut ImageStore) -> Option<A> {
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
        // Only YouTube has them, and draws them itself.
        Part::ClientFields => {}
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

fn button_row<A: Copy>(ui: &mut egui::Ui, buttons: &[Button<A>]) -> Option<A> {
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
