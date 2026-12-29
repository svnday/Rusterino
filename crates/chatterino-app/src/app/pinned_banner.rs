//! The pinned message banner between a split's header and its messages,
//! and the header button that toggles it.
//!
//! Ported from `widgets/splits/PinnedMessageWidget.cpp`, `SplitBanner.cpp`
//! and `SplitHeader::updatePinButton`.

use std::sync::LazyLock;

use chatterino_core::layout::SplitId;
use chatterino_session::pinned::{
    PinMenuPick, UNPIN_AFTER, banner_text, chat_height_under_banners,
};
use eframe::egui::{self, Color32, RichText, vec2};

use super::ChatterinoApp;
use super::commands::pin;
use crate::chat_view::theme_color as rgba;

/// `SplitHeader`'s `UNSELECTED_BUTTON_LIGHT` / `_DARK`.
const UNSELECTED_LIGHT: Color32 = Color32::from_rgb(0x42, 0x42, 0x42);
const UNSELECTED_DARK: Color32 = Color32::from_rgb(0xc0, 0xc0, 0xc0);
/// `SplitBanner::MUTED_STYLE`.
const MUTED: Color32 = Color32::from_rgb(0xad, 0xad, 0xb8);
/// `messageMaxHeight_`.
const MESSAGE_MAX_HEIGHT: f32 = 110.0;
/// `pinnedMessage-chat.svg` drawn white, so a tint gives its color.
static PIN_ICON: LazyLock<Vec<u8>> = LazyLock::new(|| {
    include_str!("../../../../resources/buttons/pinnedMessage-chat.svg")
        .replace("#424242", "#ffffff")
        .into_bytes()
});

/// Draws `banners` below each other at the top of `area`, scrolling if they
/// don't fit, and returns the height they take.
fn scrolling(
    ui: &mut egui::Ui,
    id: impl egui::AsIdSalt,
    area: egui::Rect,
    banners: impl FnOnce(&mut egui::Ui),
) -> f32 {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt(id));
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .min_scrolled_height(0.0)
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            banners(ui);
        });
    // Not the scroll area's `inner_rect`, which is all of `area`.
    child.min_rect().height()
}

impl ChatterinoApp {
    /// Brings a split's banner up to date with its channel's pin;
    /// returns whether it shows. Call once a frame, before the header.
    pub(super) fn update_pinned_banner(&mut self, split: SplitId, channel: &str) -> bool {
        let banner = self.pinned_banners.entry(split).or_default();
        self.session.update_pinned_banner(banner, channel)
    }

    /// `SplitHeader::pinButton_`: shown while the channel has a pin,
    /// accented while the banner shows. Returns whether it was clicked,
    /// which toggles the banner.
    pub(super) fn pin_button_ui(&self, ui: &mut egui::Ui, channel: &str, shown: bool) -> bool {
        if self.session.services.pinned(channel).is_none() {
            return false;
        }
        let tint = if shown {
            rgba(self.theme.accent)
        } else if self.theme.is_light {
            UNSELECTED_LIGHT
        } else {
            UNSELECTED_DARK
        };
        let icon = egui::Image::from_bytes("bytes://pinned-message-chat.svg", PIN_ICON.as_slice())
            .fit_to_exact_size(vec2(16.0, 16.0))
            .tint(tint);
        ui.add(egui::Button::image(icon).frame(false))
            .on_hover_text("Toggle pinned message")
            .clicked()
    }

    /// Draws the pinned message and the polls at the top of `rect`, which
    /// they share with the chat, and returns their height. They scroll
    /// where they don't fit.
    pub(super) fn banners_ui(
        &mut self,
        ui: &mut egui::Ui,
        split: SplitId,
        channel: &str,
        rect: egui::Rect,
    ) -> f32 {
        let room = rect.height() - chat_height_under_banners(rect.height(), 1.0);
        if room <= 0.0 {
            return 0.0;
        }
        let area = egui::Rect::from_min_size(rect.min, vec2(rect.width(), room));
        scrolling(ui, ("banners", split), area, |ui| {
            self.pinned_banner_ui(ui, split, channel);
            self.poll_banners_ui(ui, split, channel);
        })
    }

    /// Draws the banner, if it shows.
    fn pinned_banner_ui(&mut self, ui: &mut egui::Ui, split: SplitId, channel: &str) {
        if !self.pinned_banners.get(&split).is_some_and(|b| b.visible()) {
            return;
        }
        let Some(pin) = self.session.services.pinned(channel).cloned() else {
            return;
        };
        let is_mod = self
            .session
            .state
            .channel(channel)
            .is_some_and(|c| self.has_mod_rights(c));
        let colors = self.theme.splits.header;
        let text = banner_text(&pin, &self.session.settings);
        let footer = text.footer;
        let countdown = text.countdown;
        let mut pick = None;
        let frame = egui::Frame::new()
            .fill(rgba(colors.background))
            .inner_margin(egui::Margin::symmetric(8, 6));
        let response = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.0;
            // Header row: "Pinned by <user>" [⋮]
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.label(RichText::new("Pinned by ").size(12.5));
                ui.label(RichText::new(&text.pinned_by).size(12.5).strong());
                if is_mod {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.menu_button("⋮", |ui| {
                            if ui.button("Unpin this Message").clicked() {
                                pick = Some(PinMenuPick::Unpin);
                            }
                            ui.menu_button("Unpin After", |ui| {
                                for (i, (label, secs)) in UNPIN_AFTER.into_iter().enumerate() {
                                    if i + 1 == UNPIN_AFTER.len() {
                                        ui.separator();
                                    }
                                    if ui.button(label).clicked() {
                                        pick = Some(PinMenuPick::UnpinAfter(secs));
                                    }
                                }
                            });
                            ui.separator();
                            if ui.button("Hide for Yourself").clicked() {
                                pick = Some(PinMenuPick::Hide);
                            }
                        })
                        .response
                        .on_hover_text("Mod options");
                    });
                }
            });
            // The message, up to `messageMaxHeight_` tall.
            egui::ScrollArea::vertical()
                .id_salt(("pinned-message", split))
                .max_height(MESSAGE_MAX_HEIGHT)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&text.message).size(14.5)).wrap());
                });
            // Footer: [sender · time] ... [countdown]
            ui.horizontal(|ui| {
                ui.label(RichText::new(&footer).size(12.0).color(MUTED));
                if let Some(countdown) = &countdown {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(countdown).size(12.5).color(MUTED));
                    });
                }
            });
        });
        let banner = response.response.rect;
        // `SplitBanner::paintEvent`'s top border and the bottom border.
        let painter = ui.painter();
        let stroke = egui::Stroke::new(1.0, rgba(colors.border));
        painter.hline(banner.x_range(), banner.top() + 0.5, stroke);
        painter.hline(banner.x_range(), banner.bottom() + 0.5, stroke);
        ui.add_space(1.0);

        match pick {
            Some(PinMenuPick::Unpin) => pin::unpin_current(self, channel),
            Some(PinMenuPick::UnpinAfter(secs)) => pin::update_pinned(self, channel, secs),
            Some(PinMenuPick::Hide) => {
                if let Some(banner) = self.pinned_banners.get_mut(&split) {
                    banner.hide();
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banners_take_the_height_they_need() {
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(egui::pos2(10.0, 30.0), vec2(300.0, 400.0));
        for (content, height) in [(0.0, 0.0), (28.0, 28.0), (84.0, 84.0), (900.0, 400.0)] {
            for _ in 0..3 {
                let mut taken = None;
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    taken = Some(scrolling(ui, "banners", area, |ui| {
                        if content > 0.0 {
                            ui.allocate_space(vec2(200.0, content));
                        }
                    }));
                });
                out.textures_delta.clear();
                assert_eq!(taken, Some(height), "{content}");
            }
        }
    }
}
