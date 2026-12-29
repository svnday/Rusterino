//! The searchable list of settings used by the General page and others,
//! ported from `widgets/settingspages/GeneralPageView.cpp` and
//! `SettingWidget.cpp`.
//!
//! A page is a list of [`Item`]s. Titles start groups; every other item
//! belongs to the group above it. [`filter`] decides which items stay
//! visible for a search query with the same rules as
//! `GeneralPageView::filterElements`, and [`PageView::show`] draws them with
//! the navigation list of group titles on the right.

use chatterino_settings::Settings;
use eframe::egui;

pub use chatterino_session::settings_pages::view::*;

/// The accent used for titles (`settings.qss`: `#4FC3F7`).
pub const TITLE_COLOR: egui::Color32 = egui::Color32::from_rgb(0x4f, 0xc3, 0xf7);
/// Description text (`#999`).
pub const DESCRIPTION_COLOR: egui::Color32 = egui::Color32::from_rgb(0x99, 0x99, 0x99);
/// Navigation links (`#A6DDF4`), and the highlighted one (`#00ABF4`).
const NAV_COLOR: egui::Color32 = egui::Color32::from_rgb(0xa6, 0xdd, 0xf4);
const NAV_ACTIVE_COLOR: egui::Color32 = egui::Color32::from_rgb(0x00, 0xab, 0xf4);

/// The width of the navigation list.
const NAV_WIDTH: f32 = 150.0;

/// Per-page UI state that lasts between frames.
#[derive(Default)]
pub struct PageView {
    /// The text in editable dropdowns, by item, and what it was filled
    /// with.
    edits: std::collections::HashMap<usize, (String, FilledText)>,
    /// A navigation link was clicked: scroll to this title.
    scroll_to: Option<usize>,
    /// The currently highlighted navigation entry.
    active_group: usize,
}

impl PageView {
    /// Draws the page. Returns the actions its buttons asked for.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        items: &[Item],
        query: &str,
        settings: &mut Settings,
        ctx: &PageContext,
        navigation: bool,
    ) -> Vec<Action> {
        let filtered =
            chatterino_session::settings_pages::view::filter_with(items, query, settings);
        let mut actions = Vec::new();

        // Labels are white in the C++ dialog (`settings.qss`).
        ui.visuals_mut().override_text_color = Some(egui::Color32::WHITE);
        // Each in a place of its own: what doesn't fit on the page scrolls,
        // and doesn't take the navigation's width.
        let area = ui.available_rect_before_wrap();
        let nav_width = if navigation { NAV_WIDTH } else { 0.0 };
        let (rest, nav) = area.split_left_right_at_x(area.right() - nav_width);
        let page = rest.with_max_x(rest.right() - 16.0);
        let mut page_ui = ui.new_child(egui::UiBuilder::new().max_rect(page));
        let scroll = egui::ScrollArea::both()
            .id_salt("general-page")
            .auto_shrink(false)
            .show(&mut page_ui, |ui| {
                ui.set_width(page.width() - 12.0);
                let visible = |n: usize| filtered.visible[n];
                self.items(ui, items, visible, settings, ctx, &mut actions)
            });
        // `updateNavigationHighlighting`: the first group whose title
        // hasn't scrolled out of view.
        let top = scroll.inner_rect.top();
        let tops = &scroll.inner;
        self.active_group = tops
            .iter()
            .position(|(_, y)| *y + 24.0 > top)
            .map(|p| tops[p].0)
            .or_else(|| tops.last().map(|(n, _)| *n))
            .unwrap_or(0);

        if navigation {
            let mut nav_ui = ui.new_child(egui::UiBuilder::new().max_rect(nav));
            egui::ScrollArea::vertical()
                .id_salt("general-navigation")
                .auto_shrink(false)
                .show(&mut nav_ui, |ui| {
                    ui.add_space(6.0);
                    for (n, item) in items.iter().enumerate() {
                        match item {
                            Item::NavigationSpacing => ui.add_space(24.0),
                            Item::Title(text) if filtered.visible[n] => {
                                let color = if self.active_group == n {
                                    NAV_ACTIVE_COLOR
                                } else {
                                    NAV_COLOR
                                };
                                let r = ui
                                    .add(
                                        egui::Label::new(
                                            egui::RichText::new(text).size(15.0).color(color),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                if r.clicked() {
                                    self.scroll_to = Some(n);
                                }
                            }
                            _ => {}
                        }
                    }
                });
        }
        ui.advance_cursor_after_rect(area);
        actions
    }

    /// Draws the visible items without scrolling, for a page that scrolls
    /// them along with other things. Returns the titles drawn and their
    /// tops.
    pub fn items(
        &mut self,
        ui: &mut egui::Ui,
        items: &[Item],
        visible: impl Fn(usize) -> bool,
        settings: &mut Settings,
        ctx: &PageContext,
        actions: &mut Vec<Action>,
    ) -> Vec<(usize, f32)> {
        let mut title_tops = Vec::new();
        for (n, item) in items.iter().enumerate() {
            if !visible(n) {
                continue;
            }
            if let Item::Title(text) = item {
                if !title_tops.is_empty() {
                    ui.add_space(16.0);
                }
                let r = title(ui, text);
                title_tops.push((n, r.rect.top()));
                if self.scroll_to == Some(n) {
                    r.scroll_to_me(Some(egui::Align::TOP));
                    self.scroll_to = None;
                }
                continue;
            }
            self.item(ui, n, item, settings, ctx, actions);
        }
        title_tops
    }

    fn item(
        &mut self,
        ui: &mut egui::Ui,
        n: usize,
        item: &Item,
        settings: &mut Settings,
        ctx: &PageContext,
        actions: &mut Vec<Action>,
    ) {
        match item {
            Item::Title(_) | Item::NavigationSpacing => {}
            Item::Subtitle(text) => {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!("{text}:"))
                        .size(16.0)
                        .color(TITLE_COLOR),
                );
            }
            Item::Description(text) => rich_label(ui, text, DESCRIPTION_COLOR),
            Item::Separator => {
                ui.separator();
            }
            Item::Widget(w) => {
                let enabled = w.enabled_if.as_ref().is_none_or(|c| c(settings));
                if let Some(desc) = &w.description {
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(10.0);
                        rich_label(ui, desc, DESCRIPTION_COLOR);
                    });
                }
                self.widget(ui, n, w, enabled, settings, ctx, actions);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn widget(
        &mut self,
        ui: &mut egui::Ui,
        n: usize,
        w: &Widget,
        enabled: bool,
        settings: &mut Settings,
        ctx: &PageContext,
        actions: &mut Vec<Action>,
    ) {
        let hint = |ui: &mut egui::Ui| {
            if let Some(tip) = &w.tooltip {
                hint_icon(ui, tip);
            }
        };
        match &w.kind {
            Kind::Check { get, set } => {
                ui.horizontal(|ui| {
                    let mut value = get(settings);
                    let r = ui.add_enabled(enabled, egui::Checkbox::new(&mut value, &w.label));
                    if r.changed() {
                        set(settings, value);
                    }
                    if let Some(tip) = &w.tooltip {
                        r.on_hover_text(tip);
                    }
                    hint(ui);
                });
            }
            Kind::Dropdown {
                items,
                get,
                set,
                editable,
            } => {
                row(ui, &w.label, hint, |ui| {
                    ui.add_enabled_ui(enabled, |ui| {
                        let selected = get(settings);
                        let text = match &selected {
                            Selected::Index(i) => items.get(*i).cloned().unwrap_or_default(),
                            Selected::Text(t) => t.clone(),
                        };
                        if *editable {
                            self.editable_dropdown(ui, n, items, &text, settings, set);
                        } else {
                            egui::ComboBox::from_id_salt(("dropdown", n))
                                .selected_text(&text)
                                .width(120.0)
                                .show_ui(ui, |ui| {
                                    for (i, item) in items.iter().enumerate() {
                                        let is = matches!(selected, Selected::Index(s) if s == i)
                                            || matches!(&selected, Selected::Text(t) if t == item);
                                        if ui.selectable_label(is, item).clicked() && !is {
                                            set(
                                                settings,
                                                DropdownArgs {
                                                    value: item,
                                                    index: Some(i),
                                                },
                                            );
                                        }
                                    }
                                });
                        }
                    });
                });
            }
            Kind::IntInput {
                setting,
                min,
                max,
                step,
                suffix,
            } => {
                row(ui, &w.label, hint, |ui| {
                    let mut value = settings.get(setting);
                    let r = ui.add_enabled(
                        enabled,
                        egui::DragValue::new(&mut value)
                            .range(*min..=*max)
                            .speed(f64::from(*step) * 0.2)
                            .suffix(*suffix),
                    );
                    if r.changed() {
                        settings.set(setting, value.clamp(*min, *max));
                    }
                });
            }
            Kind::LineEdit {
                setting,
                placeholder,
            } => {
                ui.horizontal(|ui| {
                    ui.label(format!("{}:", w.label));
                    hint(ui);
                    let mut value = settings.get(setting);
                    let r = ui.add_enabled(
                        enabled,
                        egui::TextEdit::singleline(&mut value)
                            .hint_text(placeholder.as_str())
                            .desired_width(f32::INFINITY),
                    );
                    // `textChanged`: every edit is saved.
                    if r.changed() {
                        settings.set(setting, value);
                    }
                });
            }
            Kind::Color { setting } => {
                row(ui, &w.label, hint, |ui| {
                    let mut color = parse_color(&settings.get(setting)).unwrap_or([0, 0, 0, 255]);
                    let r = ui.add_enabled_ui(enabled, |ui| {
                        ui.color_edit_button_srgba_unmultiplied(&mut color)
                    });
                    if r.inner.changed() {
                        settings.set(setting, color_to_hex_argb(color));
                    }
                });
            }
            Kind::Buttons(buttons) => {
                ui.horizontal(|ui| {
                    for (text, action) in buttons {
                        if ui.add_enabled(enabled, egui::Button::new(*text)).clicked() {
                            actions.push(*action);
                        }
                    }
                });
            }
            Kind::Preset { items, apply } => {
                row(ui, &w.label, hint, |ui| {
                    ui.add_enabled_ui(enabled, |ui| {
                        egui::ComboBox::from_id_salt(("preset", n))
                            .selected_text("Select...")
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                for (i, item) in items.iter().enumerate() {
                                    if ui.selectable_label(false, *item).clicked() {
                                        apply(settings, i);
                                    }
                                }
                            });
                    });
                });
            }
            Kind::DynamicLabel(text) => {
                let (text, tip) = text(settings, ctx);
                ui.horizontal_wrapped(|ui| {
                    if !w.label.is_empty() {
                        ui.label(format!("{}:", w.label));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("✏").on_hover_text("Change font").clicked() {
                                actions.push(Action::OpenFontDialog);
                            }
                            ui.label(&text);
                        });
                    } else {
                        let r = ui.label(egui::RichText::new(&text).color(DESCRIPTION_COLOR));
                        if !tip.is_empty() {
                            r.on_hover_text(tip);
                        }
                    }
                });
            }
        }
    }

    fn editable_dropdown(
        &mut self,
        ui: &mut egui::Ui,
        n: usize,
        items: &[String],
        current: &str,
        settings: &mut Settings,
        set: &dyn Fn(&mut Settings, DropdownArgs<'_>),
    ) {
        // Laid out right to left: the arrow first, then the text box.
        let mut picked = None;
        egui::ComboBox::from_id_salt(("editable", n))
            .selected_text("")
            .width(16.0)
            .show_ui(ui, |ui| {
                for (i, item) in items.iter().enumerate() {
                    if ui.selectable_label(item == current, item).clicked() {
                        picked = Some(i);
                    }
                }
            });
        if let Some(i) = picked {
            set(
                settings,
                DropdownArgs {
                    value: &items[i],
                    index: Some(i),
                },
            );
            self.edits.remove(&n);
            return;
        }
        let new = || (current.to_owned(), FilledText::new(current));
        let (edit, filled) = self.edits.entry(n).or_insert_with(new);
        let r = ui.add(egui::TextEdit::singleline(edit).desired_width(96.0));
        if r.lost_focus() {
            if !filled.entered(edit) || *edit == current {
                return;
            }
            let index = items.iter().position(|i| i == edit);
            set(settings, DropdownArgs { value: edit, index });
        } else if filled.refill(edit, r.has_focus(), current) {
            current.clone_into(edit);
        }
    }
}

/// The heading of a group.
pub fn title(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.label(
        egui::RichText::new(format!("{text}:"))
            .size(24.0)
            .color(TITLE_COLOR),
    )
}

/// Label on the left, control on the right (the C++ `QHBoxLayout` with a
/// stretch between them).
fn row(
    ui: &mut egui::Ui,
    label: &str,
    hint: impl FnOnce(&mut egui::Ui),
    control: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        ui.label(format!("{label}:"));
        hint(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
    });
}

/// The `hint.svg` icon next to settings with a tooltip.
fn hint_icon(ui: &mut egui::Ui, tooltip: &str) {
    ui.add(
        egui::Image::new(egui::include_image!(
            "../../../../resources/settings/hint.svg"
        ))
        .fit_to_exact_size(egui::vec2(14.0, 14.0))
        .sense(egui::Sense::hover()),
    )
    .on_hover_text(tooltip);
}

/// Something to know beforehand: a box with a warning color at its left.
pub fn note(ui: &mut egui::Ui, heading: &str, rich: &str) {
    let color = ui.visuals().warn_fg_color;
    let shown = egui::Frame::new()
        .fill(egui::Color32::from_gray(0x33))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(egui::RichText::new(heading).color(color).strong());
            rich_label(ui, rich, egui::Color32::WHITE);
        });
    let edge = shown.response.rect;
    ui.painter()
        .rect_filled(edge.with_max_x(edge.left() + 2.0), 0.0, color);
}

/// Draws text with `<a href>` links as clickable hyperlinks.
pub fn rich_label(ui: &mut egui::Ui, rich: &str, color: egui::Color32) {
    let segments = rich_segments(rich);
    if segments.len() == 1 && segments[0].1.is_none() {
        ui.add(egui::Label::new(egui::RichText::new(&segments[0].0).color(color)).wrap());
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (text, link) in segments {
            match link {
                Some(url) => {
                    ui.hyperlink_to(text, url);
                }
                // A lone space between links would be trimmed away.
                None if text.trim().is_empty() => {
                    ui.add_space(4.0 * text.chars().count() as f32);
                }
                None => {
                    ui.label(egui::RichText::new(text).color(color));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The texts of the General page in a window of this size, with where
    /// they are and how many lines they take.
    fn texts(width: f32, height: f32) -> Vec<(String, egui::Rect, usize)> {
        let ctx = egui::Context::default();
        let items = chatterino_session::settings_pages::general::layout();
        let mut view = PageView::default();
        let mut settings = Settings::default();
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let page = PageContext::default();
                view.show(ui, &items, "", &mut settings, &page, true);
            });
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        fn collect(shape: &egui::Shape, texts: &mut Vec<(String, egui::Rect, usize)>) {
            match shape {
                egui::Shape::Vec(all) => all.iter().for_each(|shape| collect(shape, texts)),
                egui::Shape::Text(text) => {
                    let galley = &text.galley;
                    let rect = galley.rect.translate(text.pos.to_vec2());
                    texts.push((galley.text().to_owned(), rect, galley.rows.len()));
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &shapes {
            collect(&clipped.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn a_narrow_page_leaves_the_navigation_its_width() {
        // The dialog as it opens, at zoom 1.4 in the same window, and as
        // narrow as it gets; without the tabs and margins.
        for width in [747.0, 485.0, 332.0] {
            let texts = texts(width, 500.0);
            // The titles on the page end in a colon.
            for name in ["Interface", "Emotes", "Messages"] {
                let link = texts.iter().find(|(text, ..)| text == name);
                let (_, rect, lines) = link.unwrap_or_else(|| panic!("{name} at {width}"));
                assert_eq!(*lines, 1, "{name} at {width}");
                assert_eq!(rect.left(), width - NAV_WIDTH, "{name} at {width}");
            }
        }
    }
}
