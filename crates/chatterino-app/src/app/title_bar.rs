//! The custom window frame on Windows (`BaseWindow` with
//! `hasCustomWindowFrame`): the window has no system title bar; ours shows
//! the title, the main window's buttons (`Window::addCustomTitlebarButtons`:
//! streamer mode, account, update, settings) and minimize, maximize and
//! close (`TitleBarButtons`). Dragging it moves the window (with Windows'
//! snapping), double-clicking it maximizes, and the window edges resize.

use chatterino_settings::keys;
use eframe::egui::{self, Color32, CursorIcon, Rect, ResizeDirection, Sense, pos2, vec2};

use super::ChatterinoApp;
use crate::settings_dialog::Preference;

/// Set to use the custom frame outside Windows too (for testing).
const CUSTOM_FRAME_ENV: &str = "RUSTERINO_CUSTOM_FRAME";

/// `BaseWindow::supportsCustomWindowFrame`: on Windows.
pub fn custom_frame() -> bool {
    cfg!(windows) || std::env::var_os(CUSTOM_FRAME_ENV).is_some()
}

/// `addTitleBarButton` / `addTitleBarLabel`: 30 px high.
pub const TITLE_BAR_HEIGHT: f32 = 30.0;
/// How far in from the window edge a press resizes the window.
const RESIZE_BORDER: f32 = 4.0;
/// Room left for the title, where the window is dragged from, when
/// deciding whether another button fits.
const MIN_DRAG_WIDTH: f32 = 48.0;

/// `TitleBarButtonStyle`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Style {
    Minimize,
    Maximize,
    Unmaximize,
    Close,
}

/// `TitleBarButtons::setSmallSize`/`setRegularSize`: 30 or 46 px wide,
/// by whether the window is narrower than 300 px.
/// Icons in the title bar's buttons.
const ICON_SIZE: f32 = 16.0;

fn system_button_width(window_width: f32) -> f32 {
    if window_width < 300.0 { 30.0 } else { 46.0 }
}

/// What a title bar asks the app to do.
#[derive(Default)]
struct Clicks {
    settings: bool,
    streamer: bool,
    gpui: bool,
}

impl ChatterinoApp {
    /// A panel with the title bar at the top of the window, when the window
    /// has the custom frame. `main` adds the main window's buttons.
    pub(super) fn title_bar_panel(&mut self, ui: &mut egui::Ui, main: bool) {
        if !custom_frame() {
            return;
        }
        egui::Panel::top(("title-bar", main))
            .exact_size(TITLE_BAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.title_bar_ui(ui, main));
    }

    fn title_bar_ui(&mut self, ui: &mut egui::Ui, main: bool) {
        resize_borders(ui);
        let full = ui.max_rect();
        let bar = Rect::from_min_size(full.min, vec2(full.width(), TITLE_BAR_HEIGHT));
        let ctx = ui.ctx().clone();
        let window = &self.theme.window;
        let background = crate::chat_view::theme_color(window.background);
        let text = crate::chat_view::theme_color(window.text);
        ui.painter().rect_filled(bar, 0.0, background);

        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        let button_width = system_button_width(full.width());
        // From the right: close, maximize, minimize.
        let mut right = bar.right();
        let left = bar.left();
        let top = bar.top();
        let next = |right: &mut f32, width: f32| {
            *right -= width;
            Rect::from_min_size(pos2(*right, top), vec2(width, TITLE_BAR_HEIGHT))
        };
        // Whether a button of this width still leaves room to drag.
        let fits = |right: f32, width: f32| right - width >= left + MIN_DRAG_WIDTH;
        let styles = [
            Style::Close,
            if maximized {
                Style::Unmaximize
            } else {
                Style::Maximize
            },
            Style::Minimize,
        ];
        for style in styles {
            let rect = next(&mut right, button_width);
            if system_button(ui, rect, style, text, background).clicked() {
                let command = match style {
                    Style::Close => egui::ViewportCommand::Close,
                    Style::Maximize => egui::ViewportCommand::Maximized(true),
                    Style::Unmaximize => egui::ViewportCommand::Maximized(false),
                    Style::Minimize => egui::ViewportCommand::Minimized(true),
                };
                ctx.send_viewport_cmd(command);
            }
        }

        let mut clicks = Clicks::default();
        if main {
            // `insertWidget(1, ...)`: settings ends up nearest the system
            // buttons, then update, account and streamer mode.
            if !self.session.settings.get(&keys::HIDE_PREFERENCES_BUTTON)
                && fits(right, TITLE_BAR_HEIGHT)
            {
                let rect = next(&mut right, TITLE_BAR_HEIGHT);
                let response = ui
                    .put(
                        rect.shrink(3.0),
                        egui::Button::image(
                            egui::Image::new(egui::include_image!(
                                "../../../../resources/buttons/settings-darkMode.svg"
                            ))
                            .fit_to_exact_size(egui::vec2(ICON_SIZE, ICON_SIZE)),
                        )
                        .frame_when_inactive(false),
                    )
                    .on_hover_text("Settings");
                clicks.settings = response.clicked();
            }
            let update = crate::updates::snapshot();
            if update.status.shows_button() && !update.dismissed && fits(right, TITLE_BAR_HEIGHT) {
                let rect = next(&mut right, TITLE_BAR_HEIGHT);
                crate::updates::button_ui(ui, rect.shrink(3.0), &mut self.notebook.update_popup);
            } else {
                self.notebook.update_popup = false;
            }
            if !self.session.settings.get(&keys::HIDE_USER_BUTTON) {
                let label = self
                    .session
                    .account
                    .as_ref()
                    .map_or("Log in".to_owned(), |a| a.login.clone());
                let font = egui::TextStyle::Button.resolve(ui.style());
                let width = ui
                    .painter()
                    .layout_no_wrap(label, font, Color32::PLACEHOLDER)
                    .size()
                    .x
                    + 2.0 * ui.spacing().button_padding.x
                    + 8.0;
                // `setMinimumWidth(20 * scale)`; narrower than its name
                // in a narrow window.
                let room = right - left - MIN_DRAG_WIDTH;
                let rect = next(&mut right, width.max(20.0).min(room.max(20.0)).ceil());
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(rect).layout(
                        egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                    ),
                    |ui| {
                        // A flat label button like `LabelButton`.
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
                        self.account_button(ui);
                    },
                );
            }
            if crate::streamer_mode::is_active(&self.session.settings)
                && fits(right, TITLE_BAR_HEIGHT)
            {
                let rect = next(&mut right, TITLE_BAR_HEIGHT);
                let response = ui
                    .put(
                        rect.shrink(3.0),
                        egui::Button::image(
                            egui::Image::new(egui::include_image!(
                                "../../../../resources/buttons/streamerModeEnabledDark.svg"
                            ))
                            .fit_to_exact_size(egui::vec2(ICON_SIZE, ICON_SIZE)),
                        )
                        .frame_when_inactive(false),
                    )
                    .on_hover_text("Streamer Mode");
                clicks.streamer = response.clicked();
            }
        }

        if main {
            // GPUI is the default renderer: someone still on egui gets a
            // way back (the way to egui is in the settings).
            let label = "Switch to GPUI";
            let font = egui::TextStyle::Button.resolve(ui.style());
            let width = ui
                .painter()
                .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER)
                .size()
                .x
                + 2.0 * ui.spacing().button_padding.x
                + 8.0;
            if fits(right, width) {
                let rect = next(&mut right, width.ceil());
                let response = ui
                    .put(rect.shrink2(vec2(0.0, 3.0)), egui::Button::new(label))
                    .on_hover_text("Restart Rusterino with the GPUI renderer");
                clicks.gpui = response.clicked();
            }
        }

        // The rest is the title and where the window is dragged from.
        let drag_rect = bar.with_max_x(right);
        let drag = ui.interact(
            drag_rect,
            ui.scope_id().with("title-bar-drag"),
            Sense::click_and_drag(),
        );
        if drag.double_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        } else if drag.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        // `themeChangedEvent`: #ccc on dark themes, #333 on light ones.
        let title_color = if self.theme.is_light {
            Color32::from_gray(0x33)
        } else {
            Color32::from_gray(0xcc)
        };
        let font = egui::TextStyle::Body.resolve(ui.style());
        // One line, cut off where the buttons start.
        let galley = ui
            .painter()
            .layout_no_wrap(self.title.clone(), font, title_color);
        let pos = pos2(
            drag_rect.left() + 8.0,
            drag_rect.center().y - galley.size().y / 2.0,
        );
        ui.painter()
            .with_clip_rect(drag_rect)
            .galley(pos, galley, title_color);

        if clicks.settings {
            self.open_settings(Preference::None);
        }
        if clicks.gpui {
            self.session
                .settings
                .set_for_good(&keys::RENDERER, chatterino_settings::enums::Renderer::Gpui);
            // The setting may say it already, with egui for this run only.
            if self.session.settings.save() != chatterino_settings::SaveResult::Failed {
                self.restart_into_gpui();
            } else {
                self.session
                    .settings
                    .set_for_good(&keys::RENDERER, chatterino_settings::enums::Renderer::Egui);
            }
        }
        if clicks.streamer {
            self.open_settings(Preference::StreamerMode);
        }
    }
}

/// `TitleBarButton`: a minimize, maximize, restore or close glyph in the
/// window's text color, with a hover highlight (`DimButton`).
fn system_button(
    ui: &mut egui::Ui,
    rect: Rect,
    style: Style,
    color: Color32,
    background: Color32,
) -> egui::Response {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("title-button", style as u8)),
        Sense::click(),
    );
    let painter = ui.painter();
    if response.hovered() {
        // `Button::setMouseEffectColor(window.text)`.
        painter.rect_filled(rect, 0.0, color.gamma_multiply(0.15));
    }
    let x_d = (TITLE_BAR_HEIGHT / 3.0).round();
    let center = rect.center().x.round();
    let left = center - (x_d / 2.0).floor();
    let top = rect.top() + x_d;
    let stroke = egui::Stroke::new(1.0, color);
    // Pixel centers, so 1 px lines stay sharp.
    let px = |x: f32, y: f32| pos2(x + 0.5, y + 0.5);
    match style {
        Style::Minimize => {
            let y = rect.top() + (x_d * 3.0 / 2.0).floor();
            painter.rect_filled(
                Rect::from_min_size(pos2(left, y), vec2(x_d, 1.0)),
                0.0,
                color,
            );
        }
        Style::Maximize => {
            painter.rect_stroke(
                Rect::from_min_max(px(left, top), px(left + x_d - 1.0, top + x_d - 1.0)),
                0.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        Style::Unmaximize => {
            let d2 = (x_d / 5.0).floor();
            let d3 = (x_d * 4.0 / 5.0).floor();
            painter.rect_stroke(
                Rect::from_min_max(px(left + d2, top), px(left + d2 + d3, top + d3)),
                0.0,
                stroke,
                egui::StrokeKind::Middle,
            );
            let front = Rect::from_min_max(px(left, top + d2), px(left + d3, top + d2 + d3));
            let fill = if response.hovered() {
                background.blend(color.gamma_multiply(0.15))
            } else {
                background
            };
            painter.rect_filled(front, 0.0, fill);
            painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Middle);
        }
        Style::Close => {
            let (a, b) = (px(left, top), px(left + x_d - 1.0, top + x_d - 1.0));
            painter.line_segment([a, b], stroke);
            painter.line_segment([pos2(b.x, a.y), pos2(a.x, b.y)], stroke);
        }
    }
    response
}

/// The direction a press at `pos` resizes a window filling `screen`, if
/// it is on the border.
fn resize_direction(pos: egui::Pos2, screen: Rect) -> Option<ResizeDirection> {
    let left = pos.x < screen.left() + RESIZE_BORDER;
    let right = pos.x >= screen.right() - RESIZE_BORDER;
    let top = pos.y < screen.top() + RESIZE_BORDER;
    let bottom = pos.y >= screen.bottom() - RESIZE_BORDER;
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (_, true, true, _) => ResizeDirection::NorthEast,
        (true, _, _, true) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::West,
        (_, true, ..) => ResizeDirection::East,
        (_, _, true, _) => ResizeDirection::North,
        (_, _, _, true) => ResizeDirection::South,
        _ => return None,
    })
}

fn resize_cursor(direction: ResizeDirection) -> CursorIcon {
    match direction {
        ResizeDirection::North => CursorIcon::ResizeNorth,
        ResizeDirection::South => CursorIcon::ResizeSouth,
        ResizeDirection::East => CursorIcon::ResizeEast,
        ResizeDirection::West => CursorIcon::ResizeWest,
        ResizeDirection::NorthEast => CursorIcon::ResizeNorthEast,
        ResizeDirection::NorthWest => CursorIcon::ResizeNorthWest,
        ResizeDirection::SouthEast => CursorIcon::ResizeSouthEast,
        ResizeDirection::SouthWest => CursorIcon::ResizeSouthWest,
    }
}

/// `WM_NCHITTEST`'s border hits: the window edges resize it, except while
/// maximized. The edges are areas above everything else, so a press there
/// reaches no button, tab or message underneath.
fn resize_borders(ui: &egui::Ui) {
    let ctx = ui.ctx();
    let viewport = ctx.viewport_id();
    let (maximized, screen) =
        ui.input(|i| (i.viewport().maximized.unwrap_or(false), i.viewport_rect()));
    if maximized {
        return;
    }
    let b = RESIZE_BORDER;
    let strips = [
        screen.with_max_y(screen.top() + b),
        screen.with_min_y(screen.bottom() - b),
        screen.with_max_x(screen.left() + b),
        screen.with_min_x(screen.right() - b),
    ];
    for (n, strip) in strips.into_iter().enumerate() {
        egui::Area::new(egui::Id::unique(("resize-border", viewport, n)))
            .order(egui::Order::Foreground)
            .fixed_pos(strip.min)
            .constrain(false)
            .interactable(true)
            .show(ctx, |ui| {
                let response = ui.allocate_rect(
                    Rect::from_min_size(strip.min, strip.size()),
                    Sense::click_and_drag(),
                );
                let pos = ui.input(|i| i.pointer.interact_pos());
                let Some(direction) = pos.and_then(|p| resize_direction(p, screen)) else {
                    return;
                };
                if response.hovered() || response.is_pointer_button_down_on() {
                    ctx.set_cursor_icon(resize_cursor(direction));
                }
                if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed())
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_resize_and_corners_resize_both_ways() {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0));
        assert_eq!(resize_direction(pos2(200.0, 150.0), screen), None);
        assert_eq!(
            resize_direction(pos2(1.0, 150.0), screen),
            Some(ResizeDirection::West)
        );
        assert_eq!(
            resize_direction(pos2(399.0, 299.0), screen),
            Some(ResizeDirection::SouthEast)
        );
        assert_eq!(
            resize_direction(pos2(200.0, 0.0), screen),
            Some(ResizeDirection::North)
        );
    }

    #[test]
    fn system_buttons_shrink_in_narrow_windows() {
        assert_eq!(system_button_width(250.0), 30.0);
        assert_eq!(system_button_width(600.0), 46.0);
    }
}
