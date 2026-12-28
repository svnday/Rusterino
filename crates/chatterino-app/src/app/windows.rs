//! Popup windows (`WindowType::Popup`): more windows next to the main one,
//! each with its own tabs and splits, saved in `window-layout.json`.
//!
//! Every window is an entry of [`WindowLayout::windows`]. While a window
//! is drawn, `active_window` points at it, so the notebook and split code
//! (`window()`, `selected_tab_index()`, …) works on that window's tabs.
//! Popups are egui immediate viewports (one OS window each), drawn after
//! the main window in the same frame.
//!
//! Ported from `singletons/WindowManager.cpp` (`createWindow`,
//! `openInPopup`, `getLastSelectedWindow`) and `widgets/Window.cpp`.

use std::collections::HashSet;

use chatterino_core::layout::{
    Direction, Docked, Landing, ResizeHandle, SplitId, Window, WindowUid,
};
use chatterino_core::popup_window;
use chatterino_core::tab_history::TabHistory;
use chatterino_session::browser::BrowserEvent;
use chatterino_session::hotkeys::Sequence;
use chatterino_settings::Size;
use chatterino_settings::keys;
use eframe::egui;

use super::keyboard::Keys;
use super::notebook::NotebookUi;
use super::{ChatterinoApp, SplitDrag};

/// What a window keeps while the app runs. The window being drawn has its
/// values in the app's own fields; the others wait here.
#[derive(Default)]
pub(super) struct WindowUi {
    notebook: NotebookUi,
    pub(super) keys: Keys,
    /// The keys of its hotkeys pressed so far.
    hotkey_sequence: Sequence,
    /// The divider being dragged.
    dragging: Option<ResizeHandle>,
    /// Each notebook has its own tab history (`Notebook::tabHistory_`).
    tab_history: TabHistory,
    /// Where the popup opened and its first size, in points. The builder
    /// keeps them so egui doesn't move the window back every frame.
    position: Option<egui::Pos2>,
    size: egui::Vec2,
    maximized: bool,
    minimized: bool,
}

impl WindowUi {
    /// A split docked over a browser: no tabs, and a size the browser
    /// side replaces at once.
    fn docked(zoom: f32) -> Self {
        Self {
            notebook: NotebookUi::without_tabs(),
            size: egui::vec2(340.0, 600.0) / zoom,
            ..Self::default()
        }
    }
}

/// The viewport of a popup window.
fn viewport_id(uid: WindowUid) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("chatterino.popup", uid.0))
}

impl ChatterinoApp {
    /// The window being drawn (or acted on): its tabs are the notebook.
    pub(super) fn window(&self) -> &Window {
        self.session
            .layout
            .windows
            .get(self.active_window)
            .or_else(|| self.session.layout.windows.iter().find(|w| w.main))
            .expect("there is always a main window")
    }

    pub(super) fn window_mut(&mut self) -> &mut Window {
        if self.active_window >= self.session.layout.windows.len() {
            self.active_window = self.session.layout.main_index().unwrap_or(0);
        }
        &mut self.session.layout.windows[self.active_window]
    }

    /// Runs `f` on the main window (`WindowManager::getMainWindow`), from
    /// whichever window is being drawn.
    pub(super) fn in_main_window<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.active_window;
        self.active_window = self.session.layout.main_index().unwrap_or(0);
        let result = f(self);
        self.active_window = before.min(self.session.layout.windows.len().saturating_sub(1));
        result
    }

    /// The window being drawn shows the channel and filter dialogs and the
    /// quick switcher, and takes the window hotkeys: the selected window
    /// (`WindowManager::getLastSelectedWindow`), or the one such a dialog
    /// opened in while it stays open.
    pub(super) fn shows_window_dialogs(&self) -> bool {
        self.window().uid.0 == self.dialogs_window
    }

    /// A dialog that belongs to the window it opened in is open.
    fn window_dialog_open(&self) -> bool {
        self.channel_dialog.is_some()
            || self.select_filters.is_some()
            || self.quick_switcher.is_open()
    }

    /// `WindowManager::createWindow(WindowType::Popup)` and `show`: the
    /// new window opens at `lastPopupSize` and takes the focus.
    fn open_popup(&mut self, window: Window) {
        let Size { width, height } = self.session.settings.get(&keys::LAST_POPUP_SIZE);
        let default = keys::LAST_POPUP_SIZE.default();
        let (width, height) = if width > 0 && height > 0 {
            (width, height)
        } else {
            (default.width, default.height)
        };
        let uid = window.uid.0;
        let ui = WindowUi {
            // Saved sizes are in logical pixels; egui points shrink with zoom.
            size: egui::vec2(width as f32, height as f32) / self.ctx.zoom_factor(),
            ..WindowUi::default()
        };
        self.window_uis.insert(uid, ui);
        self.focused = window.tabs[0].splits.splits().first().map(|s| s.id);
        self.focus_input = self.focused.into_iter().collect();
        self.session.layout.windows.push(window);
        self.selected_window = uid;
        self.sync_channels();
        // Opened from inside another popup's pass: draw it next frame.
        self.ctx.request_repaint();
    }

    /// The main window's selected split (`SplitContainer::getSelectedSplit`
    /// of its selected tab): the focused one if it is there, else the
    /// first.
    pub(super) fn main_selected_split(&mut self) -> Option<SplitId> {
        let focused = self.focused;
        self.in_main_window(|app| {
            let tab = &app.window().tabs[app.selected_tab_index()];
            let splits = tab.splits.splits();
            focused
                .filter(|f| splits.iter().any(|s| s.id == *f))
                .or_else(|| splits.first().map(|s| s.id))
        })
    }

    /// `Split::popup`: the split's channel in a new popup window.
    pub(super) fn popup_split(&mut self, id: SplitId) {
        let Some(split) = self.find_split(id).cloned() else {
            return;
        };
        let window = popup_window::from_split(&split, &mut self.session.ids);
        self.open_popup(window);
    }

    /// `SplitContainer::popup`: a copy of a tab of the current window in a
    /// new popup window.
    pub(super) fn popup_tab(&mut self, uid: u64) {
        let Some(tab) = self.window().tabs.iter().find(|t| t.uid.0 == uid).cloned() else {
            return;
        };
        let window = popup_window::from_tab(&tab, &mut self.session.ids);
        self.open_popup(window);
    }

    /// `WindowManager::openInPopup`.
    pub(super) fn open_in_popup(&mut self, channel: &str) {
        let window = popup_window::for_channel(channel, &mut self.session.ids);
        self.open_popup(window);
    }

    /// The `popup` window hotkey: `split` pops the focused split out,
    /// `window` the selected tab.
    pub(super) fn popup_hotkey(&mut self, arg: Option<&str>, split: Option<SplitId>) {
        match arg {
            Some("split") => {
                if let Some(id) = split {
                    self.popup_split(id);
                }
            }
            Some("window") => {
                let index = self.selected_tab_index();
                if let Some(uid) = self.window().tabs.get(index).map(|t| t.uid.0) {
                    self.popup_tab(uid);
                }
            }
            None => tracing::warn!(
                "popup action called without arguments. Takes only one: \"split\" or \"window\"."
            ),
            Some(_) => tracing::warn!(r#"Invalid popup target. Use "split" or "window"."#),
        }
    }

    /// The window the user last focused (`Window::event` on
    /// `WindowActivate`). The focused split follows into that window.
    pub(super) fn track_selected_window(&mut self, ctx: &egui::Context) {
        let windows: Vec<(u64, egui::ViewportId)> = self
            .session
            .layout
            .windows
            .iter()
            .map(|w| {
                let id = if w.main {
                    egui::ViewportId::ROOT
                } else {
                    viewport_id(w.uid)
                };
                (w.uid.0, id)
            })
            .collect();
        // A click or a key press in a window selects it, like the focus
        // change that comes with it (some window managers report no focus).
        let used = |i: &egui::InputState| {
            i.pointer.any_pressed()
                || i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        };
        let focused = windows
            .iter()
            .find(|(_, id)| ctx.input_for(*id, used))
            .or_else(|| {
                windows
                    .iter()
                    .find(|(_, id)| ctx.input_for(*id, |i| i.viewport().focused == Some(true)))
            });
        let selected = match focused {
            Some((uid, _)) => *uid,
            None if windows.iter().any(|(uid, _)| *uid == self.selected_window) => {
                self.selected_window
            }
            None => self
                .session
                .layout
                .windows
                .iter()
                .find(|w| w.main)
                .map_or(0, |w| w.uid.0),
        };
        let dialogs_alive = windows.iter().any(|(uid, _)| *uid == self.dialogs_window);
        if !self.window_dialog_open() || !dialogs_alive {
            self.dialogs_window = selected;
        }
        // First: a drop or a new popup selects a window directly.
        if self.window_order.first() != Some(&selected) {
            self.window_order.retain(|u| *u != selected);
            self.window_order.insert(0, selected);
        }
        if selected == self.selected_window {
            return;
        }
        self.selected_window = selected;
        let Some(index) = self
            .session
            .layout
            .windows
            .iter()
            .position(|w| w.uid.0 == selected)
        else {
            return;
        };
        let before = self.active_window;
        self.active_window = index;
        let tab = &self.window().tabs[self.selected_tab_index().min(self.window().tabs.len() - 1)];
        let splits = tab.splits.splits();
        if !self
            .focused
            .is_some_and(|f| splits.iter().any(|s| s.id == f))
        {
            let keys = self
                .window_uis
                .get(&selected)
                .map_or(&self.keys, |ui| &ui.keys);
            self.focused = keys.split_among(splits.iter().map(|s| s.id));
        }
        self.active_window = before;
    }

    /// Swaps a window's runtime state with the app's fields.
    fn swap_window_ui(&mut self, ui: &mut WindowUi) {
        std::mem::swap(&mut self.notebook, &mut ui.notebook);
        std::mem::swap(&mut self.keys, &mut ui.keys);
        std::mem::swap(&mut self.hotkey_sequence, &mut ui.hotkey_sequence);
        std::mem::swap(&mut self.dragging, &mut ui.dragging);
        std::mem::swap(&mut self.tab_history, &mut ui.tab_history);
    }

    /// The browser extension's requests (`NativeMessagingServer`): dock a
    /// split over a browser window, show another channel in it, or close
    /// it.
    pub(super) fn browser_extension_events(&mut self) {
        for event in self.session.browser.poll(&self.session.settings) {
            match event {
                BrowserEvent::Dock {
                    key,
                    title,
                    channel,
                } => {
                    if let Some(index) = self.session.layout.docked_index(key) {
                        let window = &mut self.session.layout.windows[index];
                        if let Some(channel) = channel
                            && let Some(split) = popup_window::show_in_docked(window, &channel)
                        {
                            self.chat_view.start_over(split);
                            self.end_reply(split);
                            self.sync_channels();
                        }
                        continue;
                    }
                    let window = popup_window::docked(
                        channel.as_deref().unwrap_or_default(),
                        Docked { key, title },
                        &mut self.session.ids,
                    );
                    self.window_uis
                        .insert(window.uid.0, WindowUi::docked(self.ctx.zoom_factor()));
                    self.session.layout.windows.push(window);
                    self.sync_channels();
                }
                BrowserEvent::Undock { key } => {
                    if let Some(index) = self.session.layout.docked_index(key) {
                        let uid = self.session.layout.windows[index].uid;
                        self.close_popup(uid);
                    }
                }
            }
        }
    }

    /// Draws every popup window in its own OS window. Closed ones leave
    /// the layout (`WindowManager::closePopup`) and remember their size in
    /// `lastPopupSize` (`Window::closeEvent`).
    pub(super) fn popup_windows_ui(&mut self, ctx: &egui::Context) {
        let main = self.active_window;
        let top_most = self.session.settings.get(&keys::WINDOW_TOP_MOST);
        let zoom = ctx.zoom_factor();
        let mut closed = Vec::new();
        for uid in self.session.layout.popup_uids() {
            let Some(index) = self.session.layout.index_of(uid) else {
                continue;
            };
            let docked = self.session.layout.windows[index].docked.clone();
            let mut state = self.window_uis.remove(&uid.0).unwrap_or_else(|| {
                if docked.is_some() {
                    return WindowUi::docked(zoom);
                }
                // A popup restored from the saved layout
                // (`WindowManager::initialize`).
                let window = &self.session.layout.windows[index];
                let mut ui = WindowUi::default();
                let Size { width, height } = self.session.settings.get(&keys::LAST_POPUP_SIZE);
                ui.size = egui::vec2(width.max(100) as f32, height.max(100) as f32) / zoom;
                if let Some([x, y, w, h]) = window.geometry {
                    // -1 is C++'s "no geometry".
                    if x != -1 && y != -1 {
                        ui.position = Some(egui::pos2(x as f32, y as f32) / zoom);
                    }
                    if w > 0 && h > 0 {
                        ui.size = egui::vec2(w as f32, h as f32) / zoom;
                    }
                }
                ui.maximized = window.state.as_deref() == Some("maximized");
                ui.minimized = window.state.as_deref() == Some("minimized");
                ui
            });
            let mut builder = egui::ViewportBuilder::default()
                .with_title(self.title.clone())
                .with_inner_size(state.size)
                .with_min_inner_size([200.0, 150.0])
                .with_app_id("chatterino")
                .with_icon(self.window_icon.clone())
                .with_maximized(state.maximized)
                .with_decorations(!super::custom_frame())
                .with_window_level(if top_most {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                });
            if let Some(position) = state.position {
                builder = builder.with_position(position);
            }
            if let Some(docked) = &docked {
                // `AttachedWindow`: frameless, not in the taskbar, and
                // opened without taking the focus from the browser. The
                // browser side finds it by its title and moves it.
                builder = egui::ViewportBuilder::default()
                    .with_title(docked.title.clone())
                    .with_inner_size(state.size)
                    .with_min_inner_size([50.0, 50.0])
                    .with_app_id("chatterino")
                    .with_icon(self.window_icon.clone())
                    .with_decorations(false)
                    .with_taskbar(false)
                    .with_active(false);
            }
            self.active_window = index;
            self.swap_window_ui(&mut state);
            // Restored minimized: once, as the builder has no such option.
            let minimize = std::mem::take(&mut state.minimized);
            let mut close = false;
            ctx.show_viewport_immediate(viewport_id(uid), builder, |ui, _class| {
                if minimize {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                self.drag_takes_keys(ui.ctx());
                self.take_window_hotkeys(ui.ctx());
                if docked.is_none() {
                    self.title_bar_panel(ui, false);
                }
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| self.notebook_ui(ui));
                if self.shows_window_dialogs() {
                    self.window_dialogs_ui(ui.ctx());
                } else {
                    self.track_keys(ui.ctx());
                }
                self.notebook_dialogs_ui(ui.ctx());
                let info = ui.input(|i| i.viewport().clone());
                close = info.close_requested();
                if docked.is_some() {
                    // Placed by the browser side; not saved.
                    return;
                }
                let window = &mut self.session.layout.windows[index];
                // In logical pixels like C++; the place only where the
                // platform tells it (not on Wayland).
                let size = info
                    .inner_rect
                    .map_or_else(|| ui.ctx().content_rect().size(), |r| r.size())
                    * zoom;
                if info.minimized != Some(true) && info.maximized != Some(true) {
                    let [x, y] = info.outer_rect.map_or([-1, -1], |r| {
                        [
                            (r.min.x * zoom).round() as i64,
                            (r.min.y * zoom).round() as i64,
                        ]
                    });
                    window.geometry = Some([x, y, size.x.round() as i64, size.y.round() as i64]);
                }
                window.state = match (info.minimized, info.maximized) {
                    (Some(true), _) => Some("minimized".to_owned()),
                    (_, Some(true)) => Some("maximized".to_owned()),
                    _ => None,
                };
            });
            self.swap_window_ui(&mut state);
            if close {
                closed.push(uid);
            } else {
                self.window_uis.insert(uid.0, state);
            }
        }
        self.active_window = main;
        for uid in closed {
            self.close_popup(uid);
        }
    }

    /// `Window::closeEvent` and `WindowManager::closePopup` for a popup.
    fn close_popup(&mut self, uid: WindowUid) {
        let Some(index) = self.session.layout.index_of(uid) else {
            return;
        };
        let window = self.session.layout.windows.remove(index);
        if let Some(docked) = &window.docked {
            self.session.browser.closed(docked.key);
        }
        self.window_order.retain(|u| *u != uid.0);
        if window.docked.is_none()
            && let Some([_, _, w, h]) = window.geometry
            && w > 0
            && h > 0
        {
            self.session.settings.set_for_good(
                &keys::LAST_POPUP_SIZE,
                Size {
                    width: w as i32,
                    height: h as i32,
                },
            );
        }
        let gone: HashSet<SplitId> = window
            .tabs
            .iter()
            .flat_map(|t| t.splits.splits())
            .map(|s| s.id)
            .collect();
        self.window_uis.remove(&uid.0);
        self.active_window = self.session.layout.main_index().unwrap_or(0);
        if self.selected_window == uid.0 {
            self.selected_window = self.window().uid.0;
        }
        if self.focused.is_some_and(|f| gone.contains(&f)) {
            let tab = &self.window().tabs[self.selected_tab_index()];
            let splits = tab.splits.splits();
            self.focused = self.keys.split_among(splits.iter().map(|s| s.id));
        }
        self.sync_channels();
    }

    /// The viewport a window is drawn in.
    pub(super) fn viewport_of(&self, uid: u64) -> egui::ViewportId {
        match self.session.layout.windows.iter().find(|w| w.uid.0 == uid) {
            Some(w) if !w.main => viewport_id(w.uid),
            _ => egui::ViewportId::ROOT,
        }
    }

    /// Where the mouse is on the screen while a split is dragged, and the
    /// one window under it. The window the drag started in keeps the mouse
    /// until the button is let go, so the other windows can't tell where it
    /// is themselves.
    pub(super) fn update_drag_pointer(&mut self, ctx: &egui::Context) {
        let Some(origin) = self.split_drag.as_ref().map(|d| d.window) else {
            return;
        };
        let pointer = screen_pointer(ctx, self.viewport_of(origin));
        // Front to back: the window the drag started in (it has the focus),
        // then the others from the last focused.
        let mut order = vec![origin];
        order.extend(self.window_order.iter().copied().filter(|u| *u != origin));
        order.extend(
            self.session
                .layout
                .windows
                .iter()
                .map(|w| w.uid.0)
                .filter(|u| !order.contains(u))
                .collect::<Vec<_>>(),
        );
        let zoom = ctx.zoom_factor();
        let over = pointer.and_then(|(phys, _)| {
            order.into_iter().find(|uid| {
                ctx.input_for(self.viewport_of(*uid), |i| {
                    let ppp = i.viewport().native_pixels_per_point? * zoom;
                    let rect = i.viewport().inner_rect?;
                    Some(rect.contains(egui::pos2(phys.x / ppp, phys.y / ppp)))
                })
                .unwrap_or(false)
            })
        });
        if let Some(drag) = &mut self.split_drag {
            drag.pointer = pointer.map(|(phys, _)| phys);
            drag.over = over;
            // The OS says the button is up: a mouse-up egui missed (e.g.
            // after Alt+Tab) still ends the drag.
            if pointer.is_some_and(|(_, down)| !down) {
                drag.ended.get_or_insert(false);
            }
        }
    }

    /// The dragged split's mouse position in the window being drawn, if
    /// the mouse is over this window and not over one in front of it.
    pub(super) fn drag_pointer_in(&self, ui: &egui::Ui) -> Option<egui::Pos2> {
        let drag = self.split_drag.as_ref()?;
        let here = self.window().uid.0;
        let Some(phys) = drag.pointer else {
            // Unknown on the screen: only the window it started in knows.
            return (drag.window == here)
                .then(|| ui.input(|i| i.pointer.latest_pos()))
                .flatten();
        };
        if drag.over != Some(here) {
            return None;
        }
        // Each window converts with its own scale (monitors can differ).
        let zoom = ui.ctx().zoom_factor();
        ui.input(|i| {
            let ppp = i.viewport().native_pixels_per_point? * zoom;
            let origin = i.viewport().inner_rect?.min;
            Some(egui::pos2(phys.x / ppp - origin.x, phys.y / ppp - origin.y))
        })
    }

    /// A dragged split has the keyboard, as in Qt (`DoDragDrop` on Windows,
    /// `QBasicDrag::eventFilter` on Linux): Escape ends the drag and the
    /// other keys do nothing, so no hotkey closes or moves what is dragged
    /// or dropped on. For a window's pass, before anything in it reads the
    /// keys.
    pub(super) fn drag_takes_keys(&mut self, ctx: &egui::Context) {
        let Some(drag) = &mut self.split_drag else {
            return;
        };
        ctx.input_mut(|i| {
            if i.key_pressed(egui::Key::Escape) {
                drag.ended = Some(true);
            }
            i.events.retain(|event| {
                use egui::Event::{Copy, Cut, Ime, Key, Paste, PasteImage, Text};
                let typed = matches!(event, Copy | Cut | Ime(_) | Text(_));
                let pasted = matches!(event, Paste(_) | PasteImage(_));
                !typed && !pasted && !matches!(event, Key { pressed: true, .. })
            });
        });
        // egui has read Tab and the arrows already.
        ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    }

    /// Ends a drag the origin window saw end this frame, once every window
    /// has said where the split would land (`ui` calls it last).
    pub(super) fn end_split_drag(&mut self) {
        let Some(drag) = self.split_drag.take_if(|d| d.ended.is_some()) else {
            return;
        };
        // Wherever it ends up, it wasn't drawn meanwhile, so egui took the
        // keys from it (`SplitContainer::addSplit` gives them back).
        self.focus_input = HashSet::from([drag.split]);
        if drag.ended == Some(false) {
            self.finish_split_drag(drag);
        }
    }

    /// Where the dragged split would land in the window being drawn, or
    /// `None` when the mouse isn't over a place in it.
    pub(super) fn set_drop_hover(&mut self, target: Option<(Option<Vec<usize>>, Direction)>) {
        let window = self.window();
        let (here, tab) = (window.uid, self.selected_tab_index());
        let Some(tab) = window.tabs.get(tab).map(|t| t.uid) else {
            return;
        };
        let Some(drag) = &mut self.split_drag else {
            return;
        };
        // Once the button is up the last preview stands; so does another
        // window's while the mouse can't be placed on the screen.
        if drag.ended.is_some() {
            return;
        }
        let placed = drag.pointer.is_some() || drag.window == here.0;
        match target {
            Some((node, direction)) => {
                drag.hover = Some(Landing {
                    window: here,
                    tab,
                    node,
                    direction,
                });
            }
            None => {
                drag.hover.take_if(|h| placed && h.window.0 == here.0);
            }
        }
    }

    /// The mouse button was let go: the split lands where the drop
    /// preview was, in whichever window (`DropOverlay::dropEvent`), or
    /// stays where it was.
    fn finish_split_drag(&mut self, drag: SplitDrag) {
        let Some(landing) = drag.hover else {
            return;
        };
        if !self.session.layout.move_split(drag.split, &landing) {
            return;
        }
        self.focused = Some(drag.split);
        let uid = landing.window.0;
        if uid != drag.window {
            // The window it landed in comes to the front with it.
            self.selected_window = uid;
            self.dialogs_window = uid;
            self.ctx
                .send_viewport_cmd_to(self.viewport_of(uid), egui::ViewportCommand::Focus);
            // In the window it left, the first split takes the keys over
            // (`SplitContainer::releaseSplit`).
            let windows = &self.session.layout.windows;
            let left = windows.iter().find(|w| w.uid.0 == drag.window);
            let tab = left.and_then(|w| w.tabs.iter().find(|t| t.selected).or(w.tabs.first()));
            let first = tab.and_then(|t| t.splits.splits().first().map(|s| s.id));
            self.focus_input.extend(first);
        }
        self.sync_channels();
    }
}

/// The mouse on the screen in physical pixels, and whether the left button
/// is down (`None` where only egui knows). On Windows from the OS, so it is
/// known over every window; elsewhere from the window that has the mouse.
#[cfg(windows)]
fn screen_pointer(_ctx: &egui::Context, _viewport: egui::ViewportId) -> Option<(egui::Pos2, bool)> {
    use device_query::{DeviceQuery, DeviceState};
    let mouse = DeviceState::new().get_mouse();
    let (x, y) = mouse.coords;
    // device_query numbers the buttons from 1 (left).
    let down = mouse.button_pressed.get(1).copied().unwrap_or(true);
    Some((egui::pos2(x as f32, y as f32), down))
}

#[cfg(not(windows))]
fn screen_pointer(ctx: &egui::Context, viewport: egui::ViewportId) -> Option<(egui::Pos2, bool)> {
    let zoom = ctx.zoom_factor();
    ctx.input_for(viewport, |i| {
        let local = i.pointer.latest_pos()?;
        let origin = i.viewport().inner_rect?.min;
        let ppp = i.viewport().native_pixels_per_point? * zoom;
        Some(((origin + local.to_vec2()) * ppp, true))
    })
}
