//! Dialogs in windows of their own: user cards, search, reply threads,
//! user notes and the emote picker are top-level windows in C++
//! (`BasePopup`, `DraggablePopup`), so they can leave the main window, sit
//! on another monitor and stay open while the main window is minimized.
//! Each is an egui immediate viewport.

use std::hash::Hash;

use chatterino_session::hotkeys::{PopupHotkey, PressedInPopup, Sequence};
use chatterino_settings::hotkeys::Hotkey;
use eframe::egui;

use crate::settings_dialog::hotkeys::take_presses;

/// Where the app keeps the "Always on top" setting for dialog windows
/// (`BaseWindow` applies `windowTopMost` to every window).
const TOP_MOST: &str = "chatterino.dialogs-top-most";

/// Sets "Always on top" for the dialog windows; called once a frame.
pub fn set_top_most(ctx: &egui::Context, top_most: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(TOP_MOST), top_most));
}

/// What a dialog window keeps between frames.
#[derive(Debug, Default, Clone)]
pub struct DialogWindow {
    /// Where it opens on the screen, in points of the window it was opened
    /// from: a first guess for the window builder.
    position: Option<egui::Pos2>,
    /// The same place in physical pixels, applied with the dialog's own
    /// scale once it knows it (monitors can have different DPI).
    place: Option<egui::Pos2>,
    /// It had the focus: losing it now is a focus-out.
    focused: bool,
    /// Always on top, whatever the setting says.
    on_top: bool,
    /// Asks for the focus once it is shown.
    raise: bool,
}

impl DialogWindow {
    /// A window opening `offset` points up and left of the mouse cursor
    /// (`showAndMoveTo(QCursor::pos() - offset)`), wherever the cursor is.
    /// Without a known cursor the system places it.
    pub fn at_cursor(ctx: &egui::Context, offset: egui::Vec2) -> Self {
        match cursor(ctx) {
            Some((position, scale)) => {
                let position = position - offset;
                Self {
                    position: Some(position),
                    place: Some((position.to_vec2() * scale).to_pos2()),
                    ..Self::default()
                }
            }
            None => Self::default(),
        }
    }
}

impl DialogWindow {
    /// Keeps the window above always-on-top windows (a message box over
    /// the overlay) and gives it the focus when it shows.
    pub fn on_top(mut self) -> Self {
        self.on_top = true;
        self.raise = true;
        self
    }

    /// Where to ask for the window when building it.
    pub fn builder_position(&self) -> Option<egui::Pos2> {
        self.position
    }

    /// Inside the window's viewport: moves it to the cursor position it
    /// opened at, with this window's own scale, once that is known.
    pub fn place(&mut self, ctx: &egui::Context) {
        let Some(place) = self.place else {
            return;
        };
        let zoom = ctx.zoom_factor();
        let Some(ppp) = ctx.input(|i| i.viewport().native_pixels_per_point) else {
            return;
        };
        let position = (place.to_vec2() / (ppp * zoom)).to_pos2();
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
        self.position = Some(position);
        self.place = None;
    }
}

/// What happened to the window this frame.
#[derive(Debug, Default, Clone, Copy)]
pub struct Shown {
    /// The window's close button.
    pub close_requested: bool,
    /// Escape while it has the focus and no menu is open (the "delete"
    /// popup hotkey).
    pub escape: bool,
    /// It lost the focus to another window (`focusOutEvent`), for the
    /// "close when it loses focus" settings.
    pub focus_lost: bool,
    /// The window's inner size in points, for dialogs that keep their size.
    pub size: Option<egui::Vec2>,
}

impl Shown {
    /// Closed with the close button or Escape.
    pub fn close(&self) -> bool {
        self.close_requested || self.escape
    }
}

/// Takes the popup window hotkeys pressed in a user card or a reply window
/// out of its input. Call it before the text boxes are drawn, and not while
/// a menu or a question in the window is open: those have the keys then.
/// This renderer doesn't scroll by pages.
pub fn take_hotkeys(
    ui: &egui::Ui,
    hotkeys: &[Hotkey],
    sequence: &mut Sequence,
) -> Vec<PopupHotkey> {
    let typing = ui.memory(|m| m.focused().is_some());
    let mut pressed = Vec::new();
    ui.input_mut(|i| {
        if !i.focused {
            sequence.reset();
        }
        take_presses(&mut i.events, |press, held| {
            match sequence.press_in_popup(hotkeys, press, held, typing) {
                PressedInPopup::Run(PopupHotkey::ScrollPage { .. }) | PressedInPopup::Nothing => {
                    false
                }
                PressedInPopup::Run(hotkey) => {
                    pressed.push(hotkey);
                    true
                }
                PressedInPopup::Taken => true,
            }
        });
    });
    pressed
}

/// Draws `add` in a window of its own titled `title`.
pub fn show(
    ctx: &egui::Context,
    key: impl Hash + std::fmt::Debug,
    title: &str,
    size: egui::Vec2,
    min_size: egui::Vec2,
    state: &mut DialogWindow,
    mut add: impl FnMut(&mut egui::Ui),
) -> Shown {
    let top_most = ctx.data(|d| {
        d.get_temp::<bool>(egui::Id::unique(TOP_MOST))
            .unwrap_or(false)
    });
    let mut builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_min_inner_size(min_size)
        .with_app_id("chatterino")
        .with_icon(crate::window_icon())
        .with_window_level(if top_most || state.on_top {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        });
    if let Some(position) = state.position {
        builder = builder.with_position(position);
    }
    let id = egui::ViewportId::from_hash_of(("chatterino.dialog", key));
    ctx.show_viewport_immediate(id, builder, |ui, class| {
        if class == egui::ViewportClass::EmbeddedWindow {
            // Backends without windows: egui draws it as an inner window.
            add(ui);
            return Shown::default();
        }
        egui::CentralPanel::default().show(ui, |ui| add(ui));
        let menu_open = ui.ctx().any_popup_open();
        let (close_requested, escape, focused, size) = ui.input(|i| {
            (
                i.viewport().close_requested(),
                i.key_pressed(egui::Key::Escape),
                i.viewport().focused,
                i.viewport().inner_rect.map(|r| r.size()),
            )
        });
        state.place(ui.ctx());
        if std::mem::take(&mut state.raise) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        let focus_lost = state.focused && focused == Some(false);
        if let Some(focused) = focused {
            state.focused = focused;
        }
        Shown {
            close_requested,
            escape: escape && !menu_open && focused != Some(false),
            focus_lost,
            size,
        }
    })
}

/// The mouse on the screen, in points of the window that has it, and that
/// window's pixels per point.
fn cursor(ctx: &egui::Context) -> Option<(egui::Pos2, f32)> {
    let zoom = ctx.zoom_factor();
    let viewports: Vec<egui::ViewportId> = ctx.input(|i| i.raw.viewports.keys().copied().collect());
    viewports.into_iter().find_map(|id| {
        ctx.input_for(id, |i| {
            if !i.pointer.has_pointer() {
                return None;
            }
            let local = i.pointer.latest_pos()?;
            let scale = i.viewport().native_pixels_per_point.unwrap_or(1.0) * zoom;
            Some((i.viewport().inner_rect?.min + local.to_vec2(), scale))
        })
    })
}
