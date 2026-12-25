//! Popup windows: the extra OS windows next to the main one, each with
//! its own tabs and splits, saved in `window-layout.json` as
//! `"type": "popup"` (`WindowType::Popup`).
//!
//! One [`ChatWindow`] owns the session and draws every window: a popup's
//! root view only holds it and asks it to draw that window. Which window
//! a click or key belongs to is set before any other handler runs (the
//! capture phase), so the tab and split code works on "the current
//! window" without knowing there are several.
//!
//! Ported from `Split::popup`, `SplitContainer::popup`,
//! `WindowManager::openInPopup` / `closePopup` and `Window::closeEvent`;
//! what goes in a new window comes from `chatterino_core::popup_window`.

use std::collections::HashMap;

use chatterino_core::layout::{self, SplitId, WindowLayout, WindowUid};
use chatterino_core::popup_window;
use chatterino_settings::Size;
use chatterino_settings::keys;
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, IntoElement, Render, Window,
    WindowBounds, WindowId, WindowOptions, div, point, prelude::*, px, size,
};

use super::ChatWindow;

/// Popup windows can't get smaller than this.
const MIN_SIZE: (f32, f32) = (200.0, 150.0);
/// The main window's size the first time, and its minimum.
const MAIN_SIZE: Size = Size {
    width: 420,
    height: 640,
};
const MAIN_MIN_SIZE: (f32, f32) = (240.0, 200.0);

/// Which window is which.
#[derive(Default)]
pub(super) struct Windows {
    /// The uid of the window being drawn, else of the selected one;
    /// `None` is the main window.
    current: Option<u64>,
    /// The window last activated, clicked or typed in.
    selected: Option<u64>,
    /// The window the open prompt belongs to.
    prompt: Option<u64>,
    /// The popups that have an OS window (`None` while it opens), by uid.
    open: HashMap<u64, Option<AnyWindowHandle>>,
    /// The main window closes or the app quits: popups closing now stay
    /// in the saved layout, to open again next time.
    closing_all: bool,
}

impl Windows {
    /// The main window's uid.
    pub(super) fn main(&self, layout: &WindowLayout) -> WindowUid {
        layout
            .main_index()
            .map_or(WindowUid(0), |i| layout.windows[i].uid)
    }

    /// The index of the current window in the layout.
    fn index(&self, layout: &WindowLayout) -> usize {
        self.current
            .and_then(|uid| layout.index_of(WindowUid(uid)))
            .or_else(|| layout.main_index())
            .unwrap_or(0)
    }

    /// Whether the window being drawn is the one last clicked or typed
    /// in: the one that gets the keys.
    fn drawing_selected(&self, layout: &WindowLayout) -> bool {
        self.is_selected(layout, layout.windows[self.index(layout)].uid.0)
    }

    /// Whether the window `uid` is the one last clicked or typed in.
    fn is_selected(&self, layout: &WindowLayout, uid: u64) -> bool {
        let selected = self.selected.map(WindowUid);
        let selected = selected.filter(|uid| layout.index_of(*uid).is_some());
        selected.unwrap_or_else(|| self.main(layout)).0 == uid
    }
}

impl ChatWindow {
    /// The window being drawn or clicked.
    pub(super) fn window(&self) -> &layout::Window {
        let index = self.windows.index(&self.session.layout);
        &self.session.layout.windows[index]
    }

    pub(super) fn window_mut(&mut self) -> &mut layout::Window {
        let index = self.windows.index(&self.session.layout);
        &mut self.session.layout.windows[index]
    }

    /// Whether the window being drawn should take the keys.
    pub(super) fn drawing_selected(&self) -> bool {
        self.windows.drawing_selected(&self.session.layout)
    }

    /// Whether the open prompt belongs to the window being drawn.
    pub(super) fn drawing_prompt_window(&self) -> bool {
        let layout = &self.session.layout;
        let index = |w: Option<u64>| {
            w.and_then(|uid| layout.index_of(WindowUid(uid)))
                .or_else(|| layout.main_index())
        };
        index(self.windows.current) == index(self.windows.prompt)
    }

    /// The prompt that is opening belongs to the current window.
    pub(super) fn prompt_opened(&mut self) {
        self.windows.prompt = self.windows.current;
    }

    /// Draws the window `uid`: everything [`Self::window_contents`] draws,
    /// for that window, and makes clicks and keys in it work on it.
    pub(super) fn render_in(
        &mut self,
        uid: WindowUid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.open_popups(cx);
        // Slides and pulses are timed by the clock; this only asks for a
        // frame per display refresh (120/144 Hz) while one runs.
        let sliding = self.slide_frames();
        let pulsing = self.pulse_frames();
        let flashing = self.flash_frames();
        let tabs_moving = self.tab_motion.running();
        if sliding || pulsing || flashing || tabs_moving {
            window.request_animation_frame();
        }
        self.windows.current = Some(uid.0);
        let started = self.perf.draw_start();
        let contents = self.window_contents(window, cx);
        // Before the current window changes back: only the main window's
        // has the account and settings buttons.
        let title_bar = if self.window().docked.is_some() {
            None
        } else {
            self.title_bar(window, cx)
        };
        self.perf.drawn(started);
        self.windows.current = self.windows.selected;
        let id = uid.0;
        let follow = self.follow_mouse(id, cx);
        div()
            .size_full()
            .capture_any_mouse_down(cx.listener(move |this, _, _, _| this.select_window(id)))
            .capture_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                // The first listener hears keys the drag took for itself.
                if this.dragged_split().is_some() {
                    return;
                }
                this.select_window(id);
                if this.zoom_keys(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(cx.listener(
                |this, event: &gpui::ModifiersChangedEvent, _, cx| {
                    this.pause_modifiers_changed(event.modifiers, cx);
                },
            ))
            .child(Self::zoom_wheel(Some(id), cx))
            .child(contents)
            // Over the contents' top, which the notebook leaves free.
            .children(title_bar.map(|bar| bar.absolute().top_0().left_0()))
            .children(follow)
    }

    /// A window became the active one (`Window::event` on
    /// `WindowActivate`): keys typed now belong to it. One whose keys go
    /// nowhere yet (a restored popup) hands them to its input.
    fn window_activated(&mut self, uid: WindowUid, window: &Window, cx: &mut Context<Self>) {
        self.watch_last_read(uid.0, Some(window.is_window_active()));
        if !window.is_window_active() {
            return;
        }
        self.select_window(uid.0);
        if window.focused(cx).is_none() {
            self.focus_input = true;
        }
        cx.notify();
    }

    /// Runs `f` with `uid` as the current window (the window a menu or
    /// question belongs to, or the one under the mouse); nothing when
    /// that window is gone.
    pub(super) fn with_window<R>(&mut self, uid: u64, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        self.session.layout.index_of(WindowUid(uid))?;
        self.windows.current = Some(uid);
        let out = f(self);
        // Outside drawing the current window is the selected one.
        self.windows.current = self.windows.selected;
        Some(out)
    }

    /// The user clicked or typed in this window.
    pub(super) fn select_window(&mut self, uid: u64) {
        if !self.windows.is_selected(&self.session.layout, uid) {
            self.close_window_menus();
        }
        self.windows.selected = Some(uid);
        self.windows.current = Some(uid);
    }

    /// The message and split menus show in the selected window, and close
    /// when another one is used, like Qt's.
    fn close_window_menus(&mut self) {
        self.menu = None;
        self.split_menu = None;
    }

    /// The window `uid` comes to the front and gets the keys.
    pub(super) fn raise_window(&mut self, uid: WindowUid, cx: &mut Context<Self>) {
        self.select_window(uid.0);
        let handle = if self.window().main {
            self.window_handle
        } else {
            self.popup_handle(uid)
        };
        if let Some(handle) = handle {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            });
        }
    }

    /// `Split::popup`: the split's channel in a new popup window.
    pub(super) fn popup_split_window(&mut self, id: SplitId) {
        let split = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .find_map(|tab| tab.splits.splits().into_iter().find(|s| s.id == id))
            .cloned();
        if let Some(split) = split {
            let window = popup_window::from_split(&split, &mut self.session.ids);
            self.add_popup(window);
        }
    }

    /// `SplitContainer::popup`: a copy of the current window's tab at
    /// `index` in a new popup window.
    pub(super) fn popup_tab_window(&mut self, index: usize) {
        if let Some(tab) = self.window().tabs.get(index).cloned() {
            let window = popup_window::from_tab(&tab, &mut self.session.ids);
            self.add_popup(window);
        }
    }

    /// `WindowManager::openInPopup`: a Twitch channel in a new popup
    /// window.
    pub(super) fn popup_channel(&mut self, channel: &str) {
        let window = popup_window::for_channel(channel, &mut self.session.ids);
        self.add_popup(window);
    }

    /// `WindowManager::createWindow(WindowType::Popup)`: the window joins
    /// the layout now; its OS window opens on the next draw, as commands
    /// that ask for one have no GPUI context to open it with. It takes
    /// the keys.
    fn add_popup(&mut self, window: layout::Window) {
        let uid = window.uid.0;
        self.focus_split = window.tabs[0].splits.splits().first().map(|s| s.id);
        self.session.layout.windows.push(window);
        self.select_window(uid);
        self.focus_input = true;
        self.session.sync_channels(std::iter::empty());
        self.session.save_layout();
    }

    /// Opens an OS window for each popup in the layout that has none:
    /// the ones restored from `window-layout.json`
    /// (`WindowManager::initialize`) and the ones just added.
    fn open_popups(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<usize> = (0..self.session.layout.windows.len())
            .filter(|&i| {
                let window = &self.session.layout.windows[i];
                !window.main && !self.windows.open.contains_key(&window.uid.0)
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        self.session.layout.ensure_tabs();
        let last = self.session.settings.get(&keys::LAST_POPUP_SIZE);
        let top_most = self.session.settings.get(&keys::WINDOW_TOP_MOST);
        let background = self.window_background();
        let this = cx.entity();
        for index in missing {
            let window = &self.session.layout.windows[index];
            let uid = window.uid;
            let fallback = if last.width > 0 && last.height > 0 {
                last
            } else {
                keys::LAST_POPUP_SIZE.default()
            };
            let mut options = match &window.docked {
                Some(docked) => docked_options(&docked.title, cx),
                None => window_options(window, fallback, MIN_SIZE, top_most, cx),
            };
            options.window_background = background;
            let app = this.clone();
            let opened = cx.open_window(options, move |window, cx| {
                cx.new(|cx| PopupWindow::new(uid, app, window, cx))
            });
            let this = cx.weak_entity();
            cx.spawn(async move |_, cx| match opened.await {
                Ok(handle) => {
                    this.update(cx, |this, cx| {
                        // Unless it closed while it opened.
                        if let Some(open) = this.windows.open.get_mut(&uid.0) {
                            *open = Some(handle.into());
                        }
                        // The main window did: nothing else would close it.
                        if this.closing_all() {
                            close_windows(vec![handle.into()], cx);
                        }
                    })
                    .ok();
                }
                Err(err) => {
                    tracing::error!("could not open a popup window: {err:#}");
                    // Not kept as a window that isn't there.
                    this.update(cx, |this, cx| this.popup_closed(uid, cx)).ok();
                }
            })
            .detach();
            // Not opened twice while it opens.
            self.windows.open.insert(uid.0, None);
        }
    }

    /// `Window::closeEvent` and `WindowManager::closePopup`: the popup
    /// leaves the layout, its size becomes `lastPopupSize`.
    pub(super) fn popup_closed(&mut self, uid: WindowUid, cx: &mut Context<Self>) {
        self.windows.open.remove(&uid.0);
        let Some(index) = self.session.layout.index_of(uid) else {
            return;
        };
        let window = self.session.layout.windows.remove(index);
        if let Some(docked) = &window.docked {
            self.session.browser.closed(docked.key);
        }
        if window.docked.is_none()
            && let Some([_, _, w, h]) = window.geometry
            && w > 0
            && h > 0
        {
            self.session.settings.set(
                &keys::LAST_POPUP_SIZE,
                Size {
                    width: w as i32,
                    height: h as i32,
                },
            );
        }
        let gone = |w: Option<u64>| w == Some(uid.0);
        if gone(self.windows.selected) {
            self.windows.selected = None;
            self.windows.current = None;
            self.focus_split = None;
            self.close_window_menus();
        }
        if gone(self.windows.prompt) {
            self.prompt = None;
            self.windows.prompt = None;
        }
        // Its menu and question go with it.
        self.forget_window_overlays(uid.0);
        self.notebook.forget_window(uid.0);
        self.layout_changed(cx);
    }

    /// The main window opened: its place and size are kept like a
    /// popup's, and closing it closes the popups too, so the app quits
    /// with them still in the layout (`Window::closeEvent` on the main
    /// window quits).
    pub(crate) fn main_window_opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let uid = self.windows.main(&self.session.layout);
        self.window_moved(uid, window);
        cx.observe_window_bounds(window, move |this, window, _| {
            this.window_moved(uid, window)
        })
        .detach();
        cx.observe_window_activation(window, move |this, window, cx| {
            this.window_activated(uid, window, cx);
        })
        .detach();
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let popups = this
                .update(cx, |this, _| this.close_all())
                .unwrap_or_default();
            close_windows(popups, cx);
            true
        });
        // GPUI skips the "should close" handlers when a window is removed
        // by the app (the title bar's X off Windows), or when it can't
        // reach the app at that moment: it closes the window anyway.
        // Every closed window comes through here, so a popup closed any
        // way leaves the layout instead of opening again next start.
        let main = window.window_handle().window_id();
        let this = cx.weak_entity();
        cx.on_window_closed(move |cx, closed| {
            let this = this.clone();
            // Later: the app may be in the middle of an update.
            cx.defer(move |cx| {
                let popups = this
                    .update(cx, |this, cx| this.os_window_closed(closed, main, cx))
                    .unwrap_or_default();
                close_windows(popups, cx);
            });
        })
        .detach();
    }

    /// The main window closes or the app quits: the popups' OS windows to
    /// close, which stay in the layout, and the overlays'. Any of them left
    /// open would keep the app running.
    fn close_all(&mut self) -> Vec<AnyWindowHandle> {
        self.app_quits();
        let popups = self.windows.open.values().flatten().copied();
        popups.chain(self.overlays.handles()).collect()
    }

    /// Whether every window is closing.
    pub(super) fn closing_all(&self) -> bool {
        self.windows.closing_all
    }

    /// The app is about to quit: popups closing from now on stay in the
    /// layout.
    pub(super) fn app_quits(&mut self) {
        self.windows.closing_all = true;
    }

    /// An OS window is gone. A popup's leaves the layout unless the app
    /// is closing; the main window's takes the popups with it. Returns
    /// the windows still to close.
    fn os_window_closed(
        &mut self,
        closed: WindowId,
        main: WindowId,
        cx: &mut Context<Self>,
    ) -> Vec<AnyWindowHandle> {
        if closed == main {
            return self.close_all();
        }
        if self.windows.closing_all {
            return Vec::new();
        }
        let uid = self
            .windows
            .open
            .iter()
            .find(|(_, handle)| handle.is_some_and(|h| h.window_id() == closed))
            .map(|(uid, _)| *uid);
        if let Some(uid) = uid {
            self.popup_closed(WindowUid(uid), cx);
        }
        Vec::new()
    }

    /// The OS window of popup `uid`, once it has opened.
    pub(super) fn popup_handle(&self, uid: WindowUid) -> Option<AnyWindowHandle> {
        self.windows.open.get(&uid.0).copied().flatten()
    }

    /// Keeps a window's place, size and maximized state in the layout, in
    /// logical pixels like C++.
    fn window_moved(&mut self, uid: WindowUid, window: &Window) {
        let Some(index) = self.session.layout.index_of(uid) else {
            return;
        };
        let saved = &mut self.session.layout.windows[index];
        if saved.docked.is_some() {
            // Placed by the browser side; not saved.
            return;
        }
        // Maximized, the place and size stay what they were before, as
        // some platforms report the maximized ones.
        let bounds = match window.window_bounds() {
            WindowBounds::Windowed(bounds) => bounds,
            WindowBounds::Maximized(_) => {
                saved.state = Some("maximized".to_owned());
                return;
            }
            WindowBounds::Fullscreen(_) => return,
        };
        saved.state = None;
        saved.geometry = Some([
            bounds.origin.x.as_f32().round() as i64,
            bounds.origin.y.as_f32().round() as i64,
            bounds.size.width.as_f32().round() as i64,
            bounds.size.height.as_f32().round() as i64,
        ]);
    }
}

impl ChatWindow {
    /// How the main window opens: where it was last time.
    pub(crate) fn main_window_options(&self, cx: &App) -> WindowOptions {
        let layout = &self.session.layout;
        let top_most = self.session.settings.get(&keys::WINDOW_TOP_MOST);
        let mut options = match layout.main_index() {
            Some(main) => window_options(
                &layout.windows[main],
                MAIN_SIZE,
                MAIN_MIN_SIZE,
                top_most,
                cx,
            ),
            None => window_options(
                &layout::Window::main(Vec::new()),
                MAIN_SIZE,
                MAIN_MIN_SIZE,
                top_most,
                cx,
            ),
        };
        options.window_background = self.window_background();
        options
    }

    /// The backdrop every window opens with (Mica, Prism or opaque), so
    /// popped-out windows look like the main one: the see-through theme
    /// colors are drawn for that backdrop.
    pub(crate) fn window_background(&self) -> gpui::WindowBackgroundAppearance {
        let look = super::looks::Look::from_setting(&chatterino_session::theme_colors::base_look(
            &self.session.settings,
        ));
        super::polish::backdrop(
            self.mica(),
            super::polish::Prism::from_settings(look, &self.session.settings),
        )
    }
}

/// Where a window opens: its saved place and size, else `fallback` in
/// the middle of the screen.
fn window_options(
    window: &layout::Window,
    fallback: Size,
    min: (f32, f32),
    top_most: bool,
    cx: &App,
) -> WindowOptions {
    let (mut width, mut height) = (fallback.width, fallback.height);
    let mut origin = None;
    if let Some([x, y, w, h]) = window.geometry {
        if w > 0 && h > 0 {
            (width, height) = (w as i32, h as i32);
        }
        // -1 is C++'s "no geometry". A place on a screen that is gone
        // isn't used (`BaseWindow`'s `isOnScreen` check).
        let saved = point(px(x as f32), px(y as f32));
        if x != -1 && y != -1 && cx.displays().iter().any(|d| d.bounds().contains(&saved)) {
            origin = Some(saved);
        }
    }
    let window_size = size(
        px((width as f32).max(min.0)),
        px((height as f32).max(min.1)),
    );
    let bounds = match origin {
        Some(origin) => Bounds::new(origin, window_size),
        None => Bounds::centered(None, window_size, cx),
    };
    let window_bounds = if window.state.as_deref() == Some("maximized") {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    };
    WindowOptions {
        window_bounds: Some(window_bounds),
        window_min_size: Some(size(px(min.0), px(min.1))),
        titlebar: Some(super::title_bar::titlebar(crate::WINDOW_TITLE)),
        kind: if top_most {
            gpui::WindowKind::Floating
        } else {
            gpui::WindowKind::Normal
        },
        app_id: Some("chatterino".to_owned()),
        // GPUI draws a window that is not the active one at 30 fps by
        // default, which also made the mouse wheel glide at 30 fps while
        // reading chat from another app. Frames are only drawn when
        // something changed, so this costs nothing at rest.
        inactive_frame_interval: None,
        ..Default::default()
    }
}

/// `AttachedWindow`: a split docked over a browser window opens
/// frameless, outside the taskbar and without taking the focus. The
/// browser side finds it by its title and puts it in place.
fn docked_options(title: &str, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(340.0), px(600.0)),
            cx,
        ))),
        window_min_size: Some(size(px(50.0), px(50.0))),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(title.to_owned().into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        focus: false,
        kind: gpui::WindowKind::PopUp,
        is_movable: false,
        app_id: Some("chatterino".to_owned()),
        // GPUI draws a window that is not the active one at 30 fps by
        // default, which also made the mouse wheel glide at 30 fps while
        // reading chat from another app. Frames are only drawn when
        // something changed, so this costs nothing at rest.
        inactive_frame_interval: None,
        ..Default::default()
    }
}

/// Closes OS windows without asking.
pub(super) fn close_windows(windows: Vec<AnyWindowHandle>, cx: &mut App) {
    for window in windows {
        window
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
}

/// A popup window's root: draws through the [`ChatWindow`].
struct PopupWindow {
    uid: WindowUid,
    app: Entity<ChatWindow>,
    _subscriptions: [gpui::Subscription; 3],
}

impl PopupWindow {
    fn new(
        uid: WindowUid,
        app: Entity<ChatWindow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Whatever changes in the app may change what this window shows.
        let changed = cx.observe(&app, |_, _, cx| cx.notify());
        let moved = cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
            let uid = this.uid;
            this.app.update(cx, |app, _| app.window_moved(uid, window));
        });
        let activated = cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            let uid = this.uid;
            this.app
                .update(cx, |app, cx| app.window_activated(uid, window, cx));
        });
        let closing = app.clone();
        window.on_window_should_close(cx, move |_, cx| {
            closing.update(cx, |app, cx| app.popup_closed(uid, cx));
            true
        });
        app.update(cx, |app, _| app.window_moved(uid, window));
        Self {
            uid,
            app,
            _subscriptions: [changed, moved, activated],
        }
    }
}

impl Render for PopupWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let uid = self.uid;
        self.app
            .update(cx, |app, cx| app.render_in(uid, window, cx))
    }
}
