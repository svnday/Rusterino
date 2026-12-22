//! The poll and prediction banners under a split's header and pinned
//! message. What they say comes from `chatterino_session::polls`;
//! read-only, with an "Open on Twitch" button.
//!
//! Ported from Moltorino's `PollBanner` and `PredictionBanner`.

use chatterino_core::layout::{Split, SplitId};
use chatterino_session::polls::PollBanner;
use chatterino_session::split_menu::split_channel_name;
use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px, relative};

use super::ChatWindow;
use super::header::text_tooltip;
use super::zoom::zoomed;
use crate::message::theme_color;

/// `SplitBanner::MUTED_STYLE`.
const MUTED: u32 = 0xadadb8;
/// A result bar's height.
const BAR_HEIGHT: f32 = 4.0;

impl ChatWindow {
    /// Brings the shown channels' banners up to date. Called every tick.
    pub(super) fn update_poll_banners(&mut self) {
        let mut channels: Vec<String> = self
            .session
            .layout
            .windows
            .iter()
            .filter_map(|window| {
                let tabs = &window.tabs;
                tabs.iter().find(|t| t.selected).or(tabs.first())
            })
            .flat_map(|tab| tab.splits.splits())
            .filter(|split| split.kind == "twitch")
            .filter_map(split_channel_name)
            .collect();
        channels.sort();
        channels.dedup();
        self.poll_banners.clear();
        for channel in channels {
            let banners = self.session.poll_banners(&channel);
            if !banners.is_empty() {
                self.poll_banners.insert(channel, banners);
            }
        }
        let live: std::collections::HashSet<SplitId> = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|w| &w.tabs)
            .flat_map(|t| t.splits.splits())
            .map(|s| s.id)
            .collect();
        self.dismissed_polls.retain(|id, _| live.contains(id));
    }

    /// The split's banners, while any shows.
    pub(super) fn poll_banners(&self, split: &Split, cx: &mut Context<Self>) -> Vec<Div> {
        if split.kind != "twitch" {
            return Vec::new();
        }
        let Some(channel) = split_channel_name(split) else {
            return Vec::new();
        };
        let Some(banners) = self.poll_banners.get(&channel) else {
            return Vec::new();
        };
        let dismissed = self.dismissed_polls.get(&split.id);
        banners
            .iter()
            .filter(|b| !dismissed.is_some_and(|d| d.contains(&b.key)))
            .map(|b| self.poll_banner(split.id, b, cx))
            .collect()
    }

    fn poll_banner(&self, split: SplitId, banner: &PollBanner, cx: &mut Context<Self>) -> Div {
        let z = zoomed(self.style.zoom);
        let colors = self.theme.splits.header;
        let accent = theme_color(self.theme.accent);
        let track = theme_color(colors.border);
        let hover = theme_color(colors.border);
        let key = banner.key.clone();
        let url = banner.url.clone();
        let tooltip = SharedString::from(banner.url.clone());
        let header = div()
            .flex()
            .items_center()
            .gap(z(6.0))
            .child(
                div()
                    .text_size(z(12.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(accent)
                    .child(banner.heading),
            )
            .child(
                div()
                    .text_size(z(12.0))
                    .text_color(gpui::rgb(MUTED))
                    // Gives way to the buttons in a narrow split; then
                    // "Open on Twitch" does.
                    .min_w_0()
                    .flex_shrink(1000.0)
                    .truncate()
                    .child(SharedString::from(banner.status.clone())),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id(SharedString::from(format!("poll-open-{split:?}-{key}")))
                    .min_w_0()
                    .truncate()
                    .px(z(6.0))
                    .py(z(1.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(theme_color(colors.border))
                    .text_size(z(12.0))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .tooltip(move |_, cx| text_tooltip(tooltip.clone(), cx))
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .child("Open on Twitch"),
            )
            .child(
                div()
                    .id(SharedString::from(format!("poll-close-{split:?}-{key}")))
                    .flex_none()
                    .px(z(4.0))
                    .rounded(px(3.0))
                    .text_size(z(12.0))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .tooltip(|_, cx| text_tooltip("Hide".into(), cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dismissed_polls
                            .entry(split)
                            .or_default()
                            .insert(key.clone());
                        cx.notify();
                    }))
                    .child("✕"),
            );
        let title = div()
            .text_size(z(14.0))
            .font_weight(FontWeight::BOLD)
            .child(SharedString::from(banner.title.clone()));
        let rows = banner.rows.iter().map(|row| {
            let label = if row.winner {
                format!("✓ {}", row.label)
            } else {
                row.label.clone()
            };
            let name_width = (label.chars().count() as f32 * 9.0).min(60.0);
            let fill = row.color.map_or(accent, theme_color);
            div()
                .flex()
                .flex_col()
                .gap(z(2.0))
                .child(
                    div()
                        .flex()
                        .gap(z(6.0))
                        .text_size(z(13.0))
                        .child(
                            div()
                                .flex_1()
                                // In a narrow split the name keeps room
                                // for about its first 7 letters.
                                .min_w(z(name_width))
                                .truncate()
                                .when(row.winner, |d| d.font_weight(FontWeight::BOLD))
                                .child(SharedString::from(label)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(z(12.0))
                                .text_color(gpui::rgb(MUTED))
                                .child(SharedString::from(row.detail.clone())),
                        ),
                )
                .child(
                    div()
                        .h(z(BAR_HEIGHT))
                        .w_full()
                        .rounded(px(2.0))
                        .bg(track)
                        .child(
                            div()
                                .h_full()
                                .w(relative(row.fraction.clamp(0.0, 1.0)))
                                .rounded(px(2.0))
                                .bg(fill),
                        ),
                )
        });
        let footer = div()
            .text_size(z(12.0))
            .text_color(gpui::rgb(MUTED))
            .child(SharedString::from(banner.footer.clone()));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(z(3.0))
            .px(z(8.0))
            .py(z(6.0))
            .font_family(self.style.font.clone())
            .line_height(relative(1.3))
            .text_color(theme_color(colors.text))
            .bg(theme_color(colors.background))
            .border_t_1()
            .border_b_1()
            .border_color(theme_color(colors.border))
            .child(header)
            .child(title)
            .children(rows)
            .child(footer)
    }
}
