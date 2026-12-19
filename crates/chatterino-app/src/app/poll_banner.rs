//! The poll and prediction banners between a split's header (and pinned
//! message) and its messages. What they say comes from
//! `chatterino_session::polls`; read-only, with an "Open on Twitch"
//! button.
//!
//! Ported from Moltorino's `PollBanner` and `PredictionBanner`.

use chatterino_core::layout::SplitId;
use chatterino_session::polls::PollBanner;
use chatterino_session::split_menu::open_url;
use eframe::egui::{self, Color32, RichText, vec2};

use super::ChatterinoApp;
use crate::chat_view::theme_color as rgba;

/// `SplitBanner::MUTED_STYLE`.
const MUTED: Color32 = Color32::from_rgb(0xad, 0xad, 0xb8);
/// A result bar's height.
const BAR_HEIGHT: f32 = 4.0;

impl ChatterinoApp {
    /// Draws the split's poll and prediction banners at the top of `rect`
    /// and returns their height; 0 when none shows.
    pub(super) fn poll_banners_ui(
        &mut self,
        ui: &mut egui::Ui,
        split: SplitId,
        channel: &str,
        rect: egui::Rect,
    ) -> f32 {
        let dismissed = self.dismissed_polls.entry(split).or_default();
        let banners: Vec<PollBanner> = self
            .session
            .poll_banners(channel)
            .into_iter()
            .filter(|b| !dismissed.contains(&b.key))
            .collect();
        let mut top = rect.top();
        for banner in banners {
            if top >= rect.bottom() - 20.0 {
                break;
            }
            let area = egui::Rect::from_min_max(egui::pos2(rect.left(), top), rect.max);
            top += self.poll_banner_ui(ui, split, &banner, area);
        }
        top - rect.top()
    }

    fn poll_banner_ui(
        &mut self,
        ui: &mut egui::Ui,
        split: SplitId,
        banner: &PollBanner,
        rect: egui::Rect,
    ) -> f32 {
        let colors = self.theme.splits.header;
        let accent = rgba(self.theme.accent);
        let track = rgba(colors.border);
        let mut close = false;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt((
            "poll-banner",
            split,
            &banner.key,
        )));
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        let frame = egui::Frame::new()
            .fill(rgba(colors.background))
            .inner_margin(egui::Margin::symmetric(8, 6));
        let response = frame.show(&mut child, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.0;
            // "Poll  ⏱ 01:23" ... [Open on Twitch] [✕]
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(banner.heading)
                        .size(12.5)
                        .strong()
                        .color(accent),
                );
                ui.label(RichText::new(&banner.status).size(12.0).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(RichText::new("✕").size(12.0)).frame(false))
                        .on_hover_text("Hide")
                        .clicked()
                    {
                        close = true;
                    }
                    if ui
                        .add(egui::Button::new(
                            RichText::new("Open on Twitch").size(12.0),
                        ))
                        .on_hover_text(&banner.url)
                        .clicked()
                    {
                        open_url(&banner.url);
                    }
                });
            });
            ui.add(egui::Label::new(RichText::new(&banner.title).size(14.0).strong()).wrap());
            for row in &banner.rows {
                ui.horizontal(|ui| {
                    let label = if row.winner {
                        format!("✓ {}", row.label)
                    } else {
                        row.label.clone()
                    };
                    let mut text = RichText::new(label).size(13.0);
                    if row.winner {
                        text = text.strong();
                    }
                    ui.add(egui::Label::new(text).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(&row.detail).size(12.0).color(MUTED));
                    });
                });
                let (bar, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), BAR_HEIGHT),
                    egui::Sense::hover(),
                );
                let painter = ui.painter();
                painter.rect_filled(bar, 2.0, track);
                let fill = row.color.map_or(accent, rgba);
                let mut done = bar;
                done.set_width(bar.width() * row.fraction.clamp(0.0, 1.0));
                if done.width() > 0.0 {
                    painter.rect_filled(done, 2.0, fill);
                }
            }
            ui.label(RichText::new(&banner.footer).size(12.0).color(MUTED));
        });
        let outer = response.response.rect;
        let painter = ui.painter_at(rect);
        let stroke = egui::Stroke::new(1.0, rgba(colors.border));
        painter.hline(outer.x_range(), outer.top() + 0.5, stroke);
        painter.hline(outer.x_range(), outer.bottom() + 0.5, stroke);
        if close {
            self.dismissed_polls
                .entry(split)
                .or_default()
                .insert(banner.key.clone());
        }
        (outer.height() + 1.0).min(rect.height().max(0.0))
    }
}
