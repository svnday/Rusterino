//! The tab bar (`Notebook`, `SplitNotebook`, `NotebookTab`): the tabs on
//! their side of the window, wrapped into rows, the "+" button, the
//! window's own buttons and the divider line, with the selected tab's
//! splits in the rest (`Notebook::performLayout`, laid out by
//! `chatterino_core::notebook_layout`).
//!
//! Tabs are reordered by dragging, hidden by the visibility setting
//! ("live only") or all at once, and tab groups (a Rust addition) show as
//! one item that opens in the strip.
//!
//! The strip follows the zoom like C++ (`scale()`): the constants here are
//! at zoom 1, and [`zoomed`] makes them pixels. The buttons in the custom
//! frame's title bar don't.

use std::collections::{HashMap, HashSet};

use chatterino_core::layout::{Rect, Split};
use chatterino_core::notebook::{self as nb, LiveStatus, Visibility};
use chatterino_core::notebook_layout::{
    self as nl, NameMargins, NotebookLayout, TAB_LOGO, TAB_LOGO_GAP, TabLocation, tab_height,
};
use chatterino_core::platform::Platform;
use chatterino_core::tab_groups::{self, StripItem};
use chatterino_core::tab_highlight::HighlightState;
use chatterino_core::theme::TabColors;
use chatterino_settings::enums::{
    NotebookTabLocation, NotebookTabVisibility, TabGroupLabel, TabStyle,
};
use chatterino_settings::keys;
use gpui::{
    AnyElement, ClickEvent, Context, Div, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, ScrollEvent, SharedString, Window, div, img, point, prelude::*, px,
};

mod menus;
mod panel;

use super::ChatWindow;
use super::looks::TabShape;

/// The widest the connection status in the tab bar gets.
const STATUS_MAX_WIDTH: f32 = 140.0;
use super::manage::PromptKind;
use super::zoom::zoomed;
use crate::message::theme_color;

/// The tabs' text size.
pub(super) const TAB_FONT_SIZE: f32 = 12.0;
/// Wheel movement, in pixels, that switches one tab.
const WHEEL_STEP: f32 = 20.0;

/// The tab bars' state between frames.
#[derive(Default)]
pub(super) struct Notebook {
    /// The windows (by uid) with "Hide all tabs" on (`showTabs_`), until
    /// the app restarts.
    tabs_hidden: HashSet<u64>,
    /// The tab groups shown open in each window's strip (by window uid),
    /// until the app restarts.
    expanded: HashMap<u64, HashSet<String>>,
    /// Groups whose pinned tabs are hidden for now (by window uid and
    /// group name): the pins stay, the arrow shows them again.
    collapsed: HashSet<(u64, String)>,
    /// Each window's tab strip and tab rects, for where a drag was let go.
    bars: std::collections::HashMap<u64, (Rect, Vec<Rect>)>,
    /// Where each window's page (its splits) starts, by window uid.
    pages: HashMap<u64, Point<Pixels>>,
    /// The tab or group being dragged to a new place.
    drag: Option<TabDrag>,
    /// Wheel movement not yet turned into a tab switch.
    wheel: f32,
    /// Where the account button is in the main window.
    account_button: Option<Rect>,
    /// The group whose panel (its chats as small tabs) is open.
    panel: Option<panel::OpenPanel>,
    /// The panel a press outside just closed: the same press on its group
    /// doesn't open it again.
    panel_closed: Option<(String, std::time::Instant)>,
    /// Where the open panel was drawn, by window.
    panel_rect: Option<(u64, Rect)>,
    /// Tabs picked with Ctrl+click (by window uid, tab uids), to group,
    /// move or ungroup together.
    multi: Option<(u64, Vec<u64>)>,
}

/// A tab or group being dragged in its window's strip.
pub(super) struct TabDrag {
    window: u64,
    dragged: Dragged,
    /// The dragged item's size: only that much of a target counts
    /// (`Notebook::tabAt`), so a small tab over a big one doesn't swap
    /// back and forth.
    size: (f32, f32),
    /// Where it lands if let go now, and the rect of the item it is over.
    drop: Option<(tab_groups::Drop, Rect)>,
    /// Where the press was and where the pointer is now (window points):
    /// once it has moved a little, a copy of the tab follows the pointer.
    start: (f32, f32),
    pointer: (f32, f32),
    title: SharedString,
    /// The zoom `size` was worked out at: a group's panel can have less
    /// than the tabs.
    zoom: f32,
    /// Picked up from a group's panel: a click (no drag) pins it.
    from_panel: bool,
}

impl TabDrag {
    /// Whether the pointer has moved far enough to count as a drag.
    fn moving(&self) -> bool {
        let (dx, dy) = (self.pointer.0 - self.start.0, self.pointer.1 - self.start.1);
        dx * dx + dy * dy > 16.0
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Dragged {
    /// A tab, by uid.
    Tab(u64),
    /// A whole group, by name.
    Group(String),
}

/// What a press on a strip item picks up; `uid` is the item's own.
fn dragged_by(item: &StripItem, uid: u64) -> Dragged {
    match item {
        StripItem::Tab(_) => Dragged::Tab(uid),
        StripItem::Group { name, .. } | StripItem::GroupHeader { name, .. } => {
            Dragged::Group(name.clone())
        }
    }
}

/// What a tab shows.
#[derive(Clone)]
struct TabInfo {
    uid: u64,
    title: String,
    selected: bool,
    /// Unread state (`NotebookTab::highlightState_`).
    highlight: HighlightState,
    live: LiveStatus,
    always_show: bool,
    /// Pinned beside its group's item.
    pinned: bool,
    group: Option<String>,
    /// Set for a tab group's item in the strip.
    is_group: bool,
    /// The logos before its name; empty unless they are turned on.
    logos: Vec<Platform>,
}

impl TabInfo {
    /// How much room the name and the logos take.
    fn label_width(&self, zoom: f32, window: &mut Window) -> f32 {
        let logos = self.logos.len() as f32 * (TAB_LOGO + TAB_LOGO_GAP) * zoom;
        text_width(&self.title, zoom, window) + logos
    }

    /// The logos and the name, cut at the end when there isn't room.
    fn label(&self, zoom: f32) -> impl Iterator<Item = AnyElement> {
        let z = zoomed(zoom);
        let logos = self.logos.iter().map(|&platform| {
            img(super::header::platform_logo(platform))
                .flex_none()
                .size(z(TAB_LOGO))
                .mr(z(TAB_LOGO_GAP))
                .into_any_element()
        });
        // In a box that can shrink: centered text that is too long would lose
        // its start as well as its end.
        let title = div()
            .min_w_0()
            .overflow_hidden()
            .child(SharedString::from(self.title.clone()))
            .into_any_element();
        logos.chain([title]).collect::<Vec<_>>().into_iter()
    }
}

/// A window's tab bar, laid out.
pub(super) struct NotebookView {
    location: TabLocation,
    layout: NotebookLayout,
    items: Vec<(StripItem, TabInfo)>,
    buttons: Vec<AnyElement>,
    /// Which of the buttons is the account button.
    account_button: Option<usize>,
    /// The notebook's size (the window's, less the title bar).
    size: (f32, f32),
    /// Where the notebook starts: below the custom frame's title bar.
    top: f32,
    /// How much bigger than at zoom 1 the tabs are.
    zoom: f32,
    show_x: bool,
    show_live: bool,
    compact: bool,
    /// "Center tab names": how wide each item's logos and name are.
    centered: Option<Vec<f32>>,
    /// Whether the window is active: tabs of inactive windows use the
    /// theme's "unfocused" colors.
    focused: bool,
    /// The open group panel, if it is in this window.
    panel: Option<panel::PanelView>,
}

impl Notebook {
    /// Forgets the hidden pins of the window's groups that ended or were
    /// renamed; `names` are the ones it has.
    fn keep_collapsed(&mut self, window: u64, names: &[String]) {
        self.collapsed
            .retain(|(uid, name)| *uid != window || names.contains(name));
    }

    /// A window closed.
    pub(super) fn forget_window(&mut self, uid: u64) {
        self.tabs_hidden.remove(&uid);
        self.keep_collapsed(uid, &[]);
    }
}

impl NotebookView {
    /// Where the splits go, in the window.
    pub(super) fn page(&self) -> Rect {
        self.layout.page
    }
}

impl ChatWindow {
    /// The setting alone, which picks the `tabVisibilityFilter_`.
    fn filter_visibility(&self) -> Visibility {
        match self.session.settings.get(&keys::TAB_VISIBILITY) {
            NotebookTabVisibility::LiveOnly => Visibility::LiveOnly,
            _ => Visibility::All,
        }
    }

    /// Where the page starts in the window `uid`.
    pub(super) fn page_origin(&self, uid: u64) -> Point<Pixels> {
        self.notebook
            .pages
            .get(&uid)
            .copied()
            .unwrap_or_else(|| point(px(0.0), px(tab_height(self.style.zoom))))
    }

    /// Whether `at` is on the tab strip of the window `uid`.
    pub(super) fn over_tab_strip(&self, uid: u64, at: Point<Pixels>) -> bool {
        self.notebook
            .bars
            .get(&uid)
            .is_some_and(|(strip, _)| contains(strip, (at.x.into(), at.y.into())))
    }

    /// The current window's tabs, as the strip shows them.
    fn tab_infos(&self) -> Vec<TabInfo> {
        let logos = self.session.settings.get(&keys::SHOW_TAB_PLATFORM_LOGO);
        let held = self.dragged_split();
        self.window()
            .tabs
            .iter()
            .map(|tab| {
                let splits = tab.splits.without(held);
                let names = splits.splits().into_iter().flat_map(split_channels);
                let live = LiveStatus::of(names.filter_map(|name| {
                    self.session
                        .state
                        .channel(&name)
                        .map(|c| (c.live.status.live, c.live.status.rerun))
                }));
                TabInfo {
                    uid: tab.uid.0,
                    title: tab.title_with(&splits),
                    selected: tab.selected,
                    highlight: self.tab_highlights.state(tab.uid.0),
                    live,
                    always_show: tab.always_show,
                    pinned: tab.pinned,
                    group: tab.group.clone(),
                    is_group: false,
                    logos: if logos {
                        splits.platforms()
                    } else {
                        Vec::new()
                    },
                }
            })
            .collect()
    }

    /// Which tabs the `tabVisibilityFilter_` lets through.
    pub(super) fn filter_passes(&self) -> Vec<bool> {
        let visibility = self.filter_visibility();
        self.tab_infos()
            .iter()
            .map(|t| nb::passes_filter(visibility, t.always_show, t.live.live))
            .collect()
    }

    /// `selectNextTab` / `selectPreviousTab`, skipping tabs the filter
    /// hides.
    pub(super) fn select_neighbor_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        let passes = self.filter_passes();
        if let Some(i) = nb::neighbor(&passes, self.selected_tab(), forward) {
            self.select_tab(i, cx);
        }
    }

    /// The window's own buttons at the end of the tab rows, with their
    /// widths: only the main window has them.
    fn notebook_buttons(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<(f32, AnyElement)>, Option<usize>) {
        // With the custom frame they are in the title bar.
        if super::title_bar::custom_frame() {
            return (Vec::new(), None);
        }
        self.window_buttons(self.style.zoom, window, cx)
    }

    /// The main window's buttons (update, streamer mode, connection
    /// status, account, settings), each with its width at `zoom`,
    /// and which is the account button.
    pub(super) fn window_buttons(
        &mut self,
        zoom: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<(f32, AnyElement)>, Option<usize>) {
        let z = zoomed(zoom);
        let mut buttons = Vec::new();
        if !self.window().main {
            return (buttons, None);
        }
        // The update button and the streamer mode icon (window/updates.rs).
        for button in self.tab_bar_buttons(zoom, cx) {
            buttons.push((
                26.0 * zoom,
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(button)
                    .into_any_element(),
            ));
        }
        let state = &self.session.state;
        if !state.connected && !state.status.is_empty() {
            let status = state.status.clone();
            // Capped, so a long error doesn't push the buttons over the
            // tabs in a narrow window; the full text is its tooltip. The
            // title bar makes its buttons fit itself.
            let widest = if super::title_bar::custom_frame() {
                STATUS_MAX_WIDTH * zoom
            } else {
                STATUS_MAX_WIDTH
            };
            let width = (text_width(&status, zoom, window) + 16.0 * zoom).min(widest);
            let tooltip = SharedString::from(status.clone());
            buttons.push((
                width,
                div()
                    .id("connection-status")
                    .flex()
                    .items_center()
                    .size_full()
                    .px(z(8.0))
                    .overflow_hidden()
                    .text_color(theme_color(self.theme.messages.text_colors.system))
                    .tooltip(move |_, cx| super::header::text_tooltip(tooltip.clone(), cx))
                    .child(div().min_w_0().truncate().child(SharedString::from(status)))
                    .into_any_element(),
            ));
        }
        let account = self
            .session
            .account
            .as_ref()
            .map_or("Log in".to_owned(), |a| a.login.clone());
        // `hideUserButton` / `hidePreferencesButton`.
        let mut account_button = None;
        if !self.session.settings.get(&keys::HIDE_USER_BUTTON) {
            account_button = Some(buttons.len());
            buttons.push((
                text_width(&account, zoom, window) + 16.0 * zoom,
                div()
                    .size_full()
                    .child(self.account_button(z(8.0), cx))
                    .into_any_element(),
            ));
        }
        if !self.session.settings.get(&keys::HIDE_PREFERENCES_BUTTON) {
            buttons.push((
                text_width("⚙", zoom, window) + 16.0 * zoom,
                div()
                    .size_full()
                    .child(self.settings_button(z(8.0), cx))
                    .into_any_element(),
            ));
        }
        (buttons, account_button)
    }

    /// Where the account button was drawn, for its popup.
    pub(super) fn set_account_button_rect(&mut self, rect: Rect) {
        self.notebook.account_button = Some(rect);
    }

    /// Where a popup `width` wide goes under the account button.
    pub(super) fn account_popup_origin(&self, width: f32) -> Point<Pixels> {
        let button = self.notebook.account_button;
        let left = button.map_or(0.0, |rect| (rect.x + rect.w - width).max(0.0));
        let top = if super::title_bar::custom_frame() {
            // The bar the button is in. It may have another height than
            // when the button was last drawn.
            super::title_bar::title_height(self.style.zoom)
        } else {
            button.map_or_else(|| tab_height(self.style.zoom), |rect| rect.y + rect.h)
        };
        point(px(left), px(top))
    }

    /// Lays out the current window's tab bar in a window this big.
    pub(super) fn notebook_layout(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> NotebookView {
        let zoom = self.style.zoom;
        let s = &self.session.settings;
        let location = self
            .look
            .tab_location()
            .unwrap_or_else(|| tab_location(s.get(&keys::TAB_DIRECTION)));
        let show_x = s.get(&keys::SHOW_TAB_CLOSE_BUTTON);
        let show_live = s.get(&keys::SHOW_TAB_LIVE);
        let compact = s.get(&keys::TAB_STYLE) == TabStyle::Compact;
        let grow_lines = s.get(&keys::GROW_WRAPPED_NOTEBOOK_LINES);
        let visibility = self.filter_visibility();
        let uid = self.window().uid.0;
        let tabs = self.tab_infos();
        let label = self.session.settings.get(&keys::TAB_GROUP_LABEL);
        let shown: Vec<bool> = tabs
            .iter()
            .map(|t| nb::is_tab_shown(visibility, t.selected, t.always_show, t.live.live))
            .collect();
        // The strip: shown tabs, each tab group as one item unless open.
        let groups: Vec<Option<&str>> = tabs.iter().map(|t| t.group.as_deref()).collect();
        let names = tab_groups::group_names(&self.window().tabs);
        let expanded = self.notebook.expanded.entry(uid).or_default();
        // Groups that closed or emptied are no longer open.
        expanded.retain(|n| names.contains(n));
        let expanded = expanded.clone();
        let strip = tab_groups::expand_groups(tab_groups::strip_items(&groups, &shown), |n| {
            expanded.contains(n)
        });
        self.notebook.keep_collapsed(uid, &names);
        let collapsed = self.notebook.collapsed.clone();
        let strip = tab_groups::pin_items(strip, |i| {
            tabs[i].pinned
                && !tabs[i]
                    .group
                    .as_ref()
                    .is_some_and(|g| collapsed.contains(&(uid, g.clone())))
        });
        let items: Vec<(StripItem, TabInfo)> = strip
            .into_iter()
            .map(|item| {
                let info = match &item {
                    StripItem::Tab(i) => tabs[*i].clone(),
                    StripItem::Group { name, members } => {
                        let pins = members.iter().any(|&i| tabs[i].pinned);
                        let hidden = collapsed.contains(&(uid, name.clone()));
                        group_info(name, members, &tabs, label, pins.then_some(hidden))
                    }
                    StripItem::GroupHeader { name, .. } => header_info(name),
                };
                (item, info)
            })
            .collect();
        // `minimumTabWidth`.
        let divider = if compact { 1.5 } else { 1.0 };
        let center = s.get(&keys::CENTER_TAB_NAMES);
        let names: Vec<f32> = items
            .iter()
            .map(|(_, info)| info.label_width(zoom, window))
            .collect();
        let widths: Vec<f32> = items
            .iter()
            .zip(&names)
            .map(|((_, info), name)| {
                let x = show_x && !info.is_group;
                let mut extra: f32 = if x { 32.0 } else { 16.0 } * zoom / divider;
                if center {
                    let margins = NameMargins::new(compact, x, zoom);
                    extra = extra.max(margins.centered_extra(zoom));
                }
                (name + extra)
                    .floor()
                    .clamp(tab_height(zoom), (150.0 * zoom).floor())
            })
            .collect();
        let (buttons, account_button) = self.notebook_buttons(window, cx);
        let (button_widths, buttons): (Vec<f32>, Vec<AnyElement>) = buttons.into_iter().unzip();
        // The custom frame's title bar sits above everything. A split
        // docked over a browser has neither it nor tabs.
        let docked = self.window().docked.is_some();
        let top = if docked {
            0.0
        } else {
            super::title_bar::title_height(zoom)
        };
        let height = (height - top).max(0.0);
        let mut layout = nl::layout(&nl::LayoutInput {
            location,
            width,
            height,
            // A docked split's empty strip only takes room from the chat.
            scale: if docked { 1.0 } else { zoom },
            tab_widths: &widths,
            buttons: &button_widths,
            show_tabs: !self.tabs_hidden() && !docked,
            grow_lines,
        });
        shift_down(&mut layout, top);
        self.notebook
            .pages
            .insert(uid, point(px(layout.page.x), px(layout.page.y)));
        let mut view = NotebookView {
            location,
            layout,
            items,
            buttons,
            account_button,
            size: (width, height),
            top,
            zoom,
            show_x,
            show_live,
            compact,
            centered: center.then_some(names),
            focused: window.is_window_active(),
            panel: None,
        };
        view.panel = self.panel_layout(&view, &tabs, window);
        view
    }

    /// The tab bar around `page` (the selected tab's splits).
    pub(super) fn notebook(
        &mut self,
        mut view: NotebookView,
        page: Div,
        cx: &mut Context<Self>,
    ) -> Div {
        let uid = self.window().uid.0;
        let z = zoomed(view.zoom);
        self.notebook
            .bars
            .insert(uid, (strip_rect(&view), view.layout.tabs.clone()));
        let theme = &self.theme.tabs;
        let mut root = div()
            .size_full()
            .relative()
            // The window's color, like egui's panel: it shows in the
            // pixel between tabs, which tells them apart.
            .bg(self.backdrop_fill(theme_color(self.theme.window.background)));
        // `Notebook::wheelEvent`: the wheel over the tab rows switches
        // tabs. Behind the tabs, so they still get their clicks.
        root = root.child(
            place(strip_rect(&view))
                .id("tab-strip")
                .on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
                    // The window under the mouse, which may not be the
                    // selected one.
                    this.with_window(uid, |this| this.tab_wheel(event, window, cx));
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        this.open_notebook_menu(event.position, cx);
                    }),
                ),
        );
        for (i, (rect, element)) in view
            .layout
            .buttons
            .iter()
            .zip(std::mem::take(&mut view.buttons))
            .enumerate()
        {
            if view.account_button == Some(i) {
                self.notebook.account_button = Some(*rect);
            }
            root = root.child(
                place(*rect)
                    .id(("notebook-button", i))
                    .text_size(z(TAB_FONT_SIZE))
                    .child(element),
            );
        }
        // Tabs slide into new places and the selected line glides
        // (tab_motion.rs); clicks still use the real places.
        // A press on a tab counts as a drag only once it moves.
        let dragging = self.notebook.drag.as_ref().is_some_and(|d| d.moving());
        let animate = !super::polish::reduce_motion(&self.session.settings) && !dragging;
        let shown: Vec<(u64, Rect, bool)> = view
            .items
            .iter()
            .zip(&view.layout.tabs)
            .map(|((_, info), rect)| (info.uid, *rect, info.selected))
            .collect();
        let drawn = self.tab_motion.places(uid, &shown, animate);
        for (i, ((item, info), rect)) in view.items.iter().zip(drawn).enumerate() {
            root = root.child(self.tab_element(i, uid, item, info, rect, &view, cx));
        }
        if let Some(line) = self.gliding_tab_line(uid, &view) {
            root = root.child(line);
        }
        if let Some(rect) = view.layout.add_button {
            let hover = theme_color(theme.regular.backgrounds.hover);
            root = root.child(
                place(rect)
                    .id("new-tab")
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(z(14.0))
                    .text_color(theme_color(theme.regular.text))
                    .hover(move |style| style.bg(hover))
                    .cursor_pointer()
                    .on_click(
                        cx.listener(|this, _, _, cx| this.open_prompt(PromptKind::NewTab, cx)),
                    )
                    .child("+"),
            );
        }
        // Notebook::paintEvent: the divider lines.
        for line in &view.layout.lines {
            root = root.child(place(*line).bg(theme_color(theme.divider_line)));
        }
        let mut root = root.child(place(view.layout.page).child(page));
        // The open group's panel, over the page.
        match view.panel.take() {
            Some(panel) => {
                for element in self.panel_elements(panel, cx) {
                    root = root.child(element);
                }
            }
            None => self.notebook.panel_rect = None,
        }
        if let Some(bar) = self.multi_bar(view.layout.page, cx) {
            root = root.child(bar);
        }
        // The dragged tab follows the pointer; where it would land shows
        // as an outline (grouping) or a bar (before or after the tab).
        match &self.notebook.drag {
            Some(d) if d.window == uid && d.moving() => {
                let accent = theme_color(self.theme.tabs.selected.line.regular);
                let merge = match d.drop {
                    Some((drop, rect)) if contains(&rect, d.pointer) => {
                        let marker = match drop {
                            tab_groups::Drop::Merge(_) => place(rect)
                                .rounded(px(3.0))
                                .border_2()
                                .border_color(accent)
                                .bg(accent.opacity(0.18)),
                            tab_groups::Drop::Insert { after, .. } => {
                                // Across a row of the group panel; beside
                                // a tab of a strip along the top or bottom.
                                let centre = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
                                let row = self.on_panel(uid, centre);
                                let bar = if rect.w >= rect.h && !row {
                                    let x = if after { rect.x + rect.w } else { rect.x };
                                    Rect {
                                        x: x - 1.5,
                                        y: rect.y,
                                        w: 3.0,
                                        h: rect.h,
                                    }
                                } else {
                                    let y = if after { rect.y + rect.h } else { rect.y };
                                    Rect {
                                        x: rect.x,
                                        y: y - 1.5,
                                        w: rect.w,
                                        h: 3.0,
                                    }
                                };
                                place(bar).rounded(px(1.5)).bg(accent)
                            }
                        };
                        root = root.child(marker);
                        matches!(drop, tab_groups::Drop::Merge(_))
                    }
                    _ => false,
                };
                let (w, h) = d.size;
                let z = zoomed(d.zoom);
                // Hung off the pointer away from the strip, so the strip
                // (and the drop marker) stays in view.
                let (dx, dy) = ghost_offset(view.location, w, h);
                let ghost = Rect {
                    x: d.pointer.0 - w / 2.0 + dx,
                    y: d.pointer.1 - h / 2.0 + dy,
                    w,
                    h,
                };
                // What letting go does, under the copy.
                let pos = d.pointer;
                let tabs = &self.window().tabs;
                let hint = match &d.dragged {
                    Dragged::Tab(dragged) => {
                        let drop = d
                            .drop
                            .filter(|(_, r)| contains(r, pos))
                            .map(|(drop, _)| drop);
                        let (on_strip, over_tab) = self.notebook.bars.get(&uid).map_or(
                            (false, false),
                            |(strip, rects)| {
                                (contains(strip, pos), rects.iter().any(|r| contains(r, pos)))
                            },
                        );
                        let loose = !self.tabs_locked()
                            && !over_tab
                            && (on_strip || (d.from_panel && !self.on_panel(uid, pos)));
                        tabs.iter().position(|t| t.uid.0 == *dragged).and_then(|i| {
                            tab_groups::drop_hint(tabs, &tab_groups::Drag::Tab(i), drop, loose)
                        })
                    }
                    Dragged::Group(_) => None,
                };
                let selected = &self.theme.tabs.selected;
                if let Some(hint) = hint {
                    let accent = theme_color(selected.line.regular);
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(ghost.x.min(view.size.0 - 180.0 * d.zoom).max(2.0)))
                            .top(px(ghost.y + ghost.h) + z(4.0))
                            .px(z(6.0))
                            .py(z(2.0))
                            .rounded(px(3.0))
                            .bg(accent)
                            .text_color(gpui::white())
                            .text_size(z(TAB_FONT_SIZE - 1.0))
                            .whitespace_nowrap()
                            .child(SharedString::from(hint)),
                    );
                }
                root.child(
                    place(ghost)
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(z(6.0))
                        .rounded(px(4.0))
                        .opacity(0.85)
                        .shadow_md()
                        .bg(theme_color(selected.backgrounds.regular))
                        .text_color(theme_color(selected.text))
                        .text_size(z(TAB_FONT_SIZE))
                        .border_1()
                        .when(merge, |g| g.border_2())
                        .border_color(theme_color(selected.line.regular))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(d.title.clone()),
                )
            }
            _ => root,
        }
    }

    /// Adds a tab to the Ctrl+click picks, or takes it out. The first
    /// pick also takes the selected tab.
    fn toggle_multi(&mut self, uid: u64, cx: &mut Context<Self>) {
        let window = self.window().uid.0;
        // The open tab counts as picked too, like in a browser, when it
        // sits beside the clicked one (both loose, or the same group).
        let tabs = &self.window().tabs;
        let group_of = |uid: u64| tabs.iter().find(|t| t.uid.0 == uid).map(|t| &t.group);
        let selected = tabs
            .get(self.selected_tab())
            .map(|t| t.uid.0)
            .filter(|&s| group_of(s) == group_of(uid));
        let picks = match &mut self.notebook.multi {
            Some((w, picks)) if *w == window => picks,
            _ => {
                let picks = selected.filter(|&s| s != uid).into_iter().collect();
                &mut self.notebook.multi.insert((window, picks)).1
            }
        };
        match picks.iter().position(|&u| u == uid) {
            Some(i) => {
                picks.remove(i);
            }
            None => picks.push(uid),
        }
        if picks.is_empty() {
            self.notebook.multi = None;
        }
        cx.notify();
    }

    pub(super) fn clear_multi(&mut self, cx: &mut Context<Self>) {
        if self.notebook.multi.take().is_some() {
            cx.notify();
        }
    }

    /// Whether the tab is one of this window's Ctrl+click picks.
    pub(super) fn in_multi(&self, uid: u64) -> bool {
        let window = self.window().uid.0;
        self.notebook
            .multi
            .as_ref()
            .is_some_and(|(w, picks)| *w == window && picks.contains(&uid))
    }

    /// Whether this window has Ctrl+click picks.
    pub(super) fn multi_picked(&self) -> bool {
        self.multi_count() > 0
    }

    /// How many tabs this window has picked.
    fn multi_count(&self) -> usize {
        let window = self.window().uid.0;
        match &self.notebook.multi {
            Some((w, picks)) if *w == window => picks.len(),
            _ => 0,
        }
    }

    /// The picks of `window` when `uid` is among two or more of them.
    pub(super) fn multi_with(&self, window: u64, uid: u64) -> Option<Vec<u64>> {
        match &self.notebook.multi {
            Some((w, picks)) if *w == window && picks.len() > 1 && picks.contains(&uid) => {
                Some(picks.clone())
            }
            _ => None,
        }
    }

    /// "3 chats picked · Group them · Remove from groups · Clear", at the
    /// bottom of the page while two or more tabs are picked.
    fn multi_bar(&mut self, page: Rect, cx: &mut Context<Self>) -> Option<AnyElement> {
        let window = self.window().uid.0;
        // Picks of closed tabs go.
        let open: Vec<u64> = self.window().tabs.iter().map(|t| t.uid.0).collect();
        if let Some((w, picks)) = &mut self.notebook.multi
            && *w == window
        {
            picks.retain(|u| open.contains(u));
        }
        let picks = match &self.notebook.multi {
            Some((w, picks)) if *w == window && picks.len() > 1 => picks.clone(),
            _ => return None,
        };
        let grouped = picks.iter().any(|u| {
            self.window()
                .tabs
                .iter()
                .any(|t| t.uid.0 == *u && t.group.is_some())
        });
        let theme = &self.theme.tabs;
        let accent = theme_color(theme.selected.line.regular);
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px(px(6.0))
                .rounded(px(3.0))
                .text_color(accent)
                .cursor_pointer()
                .hover(move |s| s.bg(accent.opacity(0.15)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(label)
        };
        let group_picks = picks.clone();
        let ungroup_picks = picks.clone();
        let first_pick = picks[0];
        let row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(12.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(accent)
            .bg(theme_color(self.theme.window.background))
            .shadow_lg()
            .text_size(px(TAB_FONT_SIZE))
            .text_color(theme_color(theme.regular.text))
            .whitespace_nowrap()
            .occlude()
            .child(SharedString::from(format!("{} chats picked", picks.len())))
            .child(button("multi-group", "Group them").on_click(cx.listener(
                move |this, _, _, cx| {
                    this.session.forget_ended_group_colors();
                    tab_groups::group_many(&mut this.window_mut().tabs, &group_picks);
                    this.notebook.multi = None;
                    this.session.save_layout();
                    cx.notify();
                },
            )))
            .when(grouped, |row| {
                row.child(
                    button("multi-ungroup", "Remove from groups").on_click(cx.listener(
                        move |this, _, _, cx| {
                            tab_groups::ungroup_many(&mut this.window_mut().tabs, &ungroup_picks);
                            this.notebook.multi = None;
                            this.session.save_layout();
                            cx.notify();
                        },
                    )),
                )
            })
            .child(button("multi-together", "Side by side").on_click(
                cx.listener(move |this, _, _, cx| this.view_picks_together(first_pick, cx)),
            ))
            .child(
                button("multi-clear", "Clear")
                    .on_click(cx.listener(|this, _, _, cx| this.clear_multi(cx))),
            )
            .child(div().opacity(0.5).child("Drag one to move them all"));
        Some(
            div()
                .absolute()
                .left(px(page.x))
                .top(px(page.y + page.h - 82.0))
                .w(px(page.w))
                .flex()
                .justify_center()
                .child(row)
                .into_any_element(),
        )
    }

    /// The mouse moved with a tab picked up (anywhere in the window).
    pub(super) fn tab_drag_moved(&mut self, uid: u64, pos: (f32, f32), cx: &mut Context<Self>) {
        if let Some(d) = &mut self.notebook.drag
            && d.window == uid
        {
            let was = d.moving();
            d.pointer = pos;
            if was || d.moving() {
                cx.notify();
            }
        }
    }

    /// One strip item: a tab, a tab group, or an open group's header
    /// (`NotebookTab::paintEvent`).
    #[expect(clippy::too_many_arguments)]
    fn tab_element(
        &self,
        i: usize,
        window_uid: u64,
        item: &StripItem,
        info: &TabInfo,
        rect: Rect,
        view: &NotebookView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom = view.zoom;
        let z = zoomed(zoom);
        let theme = &self.theme.tabs;
        let location = view.location;
        let colors: &TabColors = if info.selected {
            &theme.selected
        } else {
            match info.highlight {
                HighlightState::Highlighted => &theme.highlighted,
                HighlightState::NewMessage => &theme.new_message,
                HighlightState::None => &theme.regular,
            }
        };
        // The unselected tab sits back from the page by a pixel.
        let offset = if info.selected { 0.0 } else { zoom.ceil() };
        let mut bg = div().absolute().size_full();
        bg = match location {
            TabLocation::Top => bg.top(px(offset)),
            TabLocation::Left => bg.left(px(offset)),
            TabLocation::Right => bg.right(px(offset)),
            TabLocation::Bottom => bg.bottom(px(offset)),
        };
        let thickness = px(line_thickness(info.selected, zoom));
        let line = match location {
            TabLocation::Top => div()
                .absolute()
                .top(px(offset))
                .left_0()
                .right_0()
                .h(thickness),
            TabLocation::Bottom => div()
                .absolute()
                .bottom(px(offset))
                .left_0()
                .right_0()
                .h(thickness),
            TabLocation::Left => div()
                .absolute()
                .left(px(offset))
                .top_0()
                .bottom_0()
                .w(thickness),
            TabLocation::Right => div()
                .absolute()
                .right(px(offset))
                .top_0()
                .bottom_0()
                .w(thickness),
        };
        let shape = self
            .look
            .tab_shape(self.session.settings.get(&keys::GPUI_SEPARATED_TABS));
        let (bg, line) = match shape {
            TabShape::Classic => (bg, line),
            _ => modern_tab_parts(shape, zoom),
        };
        let line_hover = theme_color(colors.line.hover);
        let hover_background = theme_color(colors.hover_background(self.theme.is_light));
        let (background, line_color) = if view.focused {
            (colors.backgrounds.regular, colors.line.regular)
        } else {
            (colors.backgrounds.unfocused, colors.line.unfocused)
        };
        // The pill itself marks the selected tab, and a line gliding
        // over from the last selected tab stands in for its own.
        let gliding = shape == TabShape::Classic
            && info.selected
            && self.tab_motion.gliding_line(window_uid).is_some();
        let line_color = if (shape == TabShape::Pill && info.selected) || gliding {
            [0; 4]
        } else {
            line_color
        };
        // Each group has its own color, unless it is turned off: its item
        // and its tabs carry it.
        let settings = &self.session.settings;
        let group_color = info
            .group
            .as_ref()
            .filter(|_| !(shape == TabShape::Pill && info.selected))
            .filter(|_| settings.get(&keys::SHOW_TAB_GROUP_COLORS))
            .and_then(|name| tab_groups::group_color(&settings.get(&keys::TAB_GROUP_COLORS), name));
        let line_color = group_color.unwrap_or(line_color);
        // A group holding the selected tab still shows its other tabs'
        // unread state in its text.
        let text_color = theme_color(match info.highlight {
            HighlightState::Highlighted if info.is_group => theme.highlighted.text,
            HighlightState::NewMessage if info.is_group => theme.new_message.text,
            _ => colors.text,
        });
        // The tab's own place stays, faded, while its copy follows the
        // pointer.
        let faded = self.notebook.drag.as_ref().is_some_and(|d| {
            d.window == window_uid
                && d.moving()
                && match &d.dragged {
                    Dragged::Tab(u) => *u == info.uid,
                    group => *group == dragged_by(item, info.uid),
                }
        });
        let group_name = SharedString::from(format!("tab-{window_uid}-{i}"));
        let draw_x = view.show_x && !info.is_group;
        let mut margins = NameMargins::new(view.compact, draw_x, zoom);
        if let Some(name) = view.centered.as_ref().and_then(|names| names.get(i)) {
            margins.left = margins.centered_left(rect.w, *name);
        }
        // No hints while something is dragged: the drag says its own.
        let hint = match item {
            _ if self.notebook.drag.is_some() => None,
            StripItem::Group { name, members } => {
                let tabs = &self.window().tabs;
                let pinned = members
                    .iter()
                    .any(|&i| tabs.get(i).is_some_and(|t| t.pinned));
                Some(tab_groups::group_item_hint(name, members.len(), pinned))
            }
            _ => None,
        };
        let mut tab = place(rect)
            .when(faded, |t| t.opacity(0.35))
            .id(("notebook-tab", info.uid))
            .when_some(hint, |t, hint| t.tooltip(self.tip(hint)))
            .group(group_name.clone())
            .child(
                bg.bg(self.glass_fill(theme_color(background)))
                    .when(!info.selected, |bg| {
                        bg.group_hover(group_name.clone(), move |s| s.bg(hover_background))
                    }),
            )
            .child(
                line.bg(theme_color(line_color))
                    .group_hover(group_name.clone(), move |s| s.bg(line_hover)),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(margins.left))
                    .right(px(margins.right))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(z(TAB_FONT_SIZE))
                    .text_color(text_color)
                    .children(info.label(zoom)),
            );
        // Picked with Ctrl+click.
        if matches!(item, StripItem::Tab(_)) && self.in_multi(info.uid) {
            let accent = theme_color(theme.selected.line.regular);
            tab = tab.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(2.0))
                    .border_2()
                    .border_color(accent)
                    .bg(accent.opacity(0.15)),
            );
        }
        // The live indicator: live wins over rerun.
        if view.show_live && (info.live.live || info.live.rerun) {
            let color = if info.live.live {
                theme.live_indicator
            } else {
                theme.rerun_indicator
            };
            tab = tab.child(
                div()
                    .absolute()
                    .top(z(4.0) + px(offset))
                    .right(z(3.0))
                    .size(z(4.0))
                    .rounded_full()
                    .bg(theme_color(color)),
            );
        }
        let uid = info.uid;
        if draw_x {
            let shade = gpui::rgba(0x0000_0040);
            tab = tab.child(
                div()
                    .id(("close-tab", uid))
                    .absolute()
                    .text_size(z(TAB_FONT_SIZE))
                    // `getCompactReducer`.
                    .right(z(if view.compact { 1.0 } else { 4.0 }))
                    .top(px((rect.h - 16.0 * zoom) / 2.0 - zoom + offset))
                    .size(z(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(text_color)
                    .when(!info.selected, |x| {
                        x.opacity(0.0)
                            .group_hover(group_name.clone(), |s| s.opacity(1.0))
                    })
                    .hover(move |s| s.bg(shade))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        // The second click of a double click would close
                        // the tab that moved here.
                        if event.click_count() > 1 {
                            return;
                        }
                        this.ask_close_tab(uid, cx);
                    }))
                    .child("×"),
            );
        }
        let size = (rect.w, rect.h);
        let dragged = dragged_by(item, uid);
        // What a drag passing over this item moves to: the first tab of a
        // group or header, else the tab. Inside an open group only its own
        // tabs reorder.
        let target = match item {
            StripItem::Tab(i) => Some(*i),
            StripItem::Group { members, .. } | StripItem::GroupHeader { members, .. } => {
                members.first().copied()
            }
        };
        // Only a tab of an open group keeps drags inside that group;
        // group items and headers are where everything else crosses.
        let is_tab = matches!(item, StripItem::Tab(_));
        let is_group = info.is_group;
        let menu_item = item.clone();
        let click_item = item.clone();
        let title = SharedString::from(info.title.clone());
        let item = item.clone();
        tab.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                // Ctrl+click picks tabs to act on together.
                if event.modifiers.control || event.modifiers.platform {
                    if let StripItem::Tab(_) = item {
                        this.toggle_multi(uid, cx);
                    }
                    return;
                }
                if !this.in_multi(uid) {
                    this.clear_multi(cx);
                }
                // mousePressEvent: a press selects the tab and picks it up.
                let at = (event.position.x.as_f32(), event.position.y.as_f32());
                if let StripItem::Tab(index) = item {
                    this.select_tab(index, cx);
                }
                this.notebook.drag = Some(TabDrag {
                    window: window_uid,
                    dragged: dragged.clone(),
                    size,
                    drop: None,
                    start: at,
                    pointer: at,
                    title: match this.multi_count() {
                        n if n > 1 && this.in_multi(uid) => format!("{n} chats").into(),
                        _ => title.clone(),
                    },
                    zoom,
                    from_panel: false,
                });
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, _, _, cx| {
                if is_group {
                    return;
                }
                // A pinned tab goes back into its group; others close.
                let unpinned = this
                    .window_mut()
                    .tabs
                    .iter_mut()
                    .find(|t| t.uid.0 == uid)
                    .is_some_and(|t| std::mem::take(&mut t.pinned));
                if unpinned {
                    this.session.save_layout();
                    cx.notify();
                } else {
                    this.ask_close_tab(uid, cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                match &menu_item {
                    StripItem::Tab(_) => this.open_tab_menu(uid, event.position, cx),
                    StripItem::Group { name, .. } => {
                        this.open_group_menu(name, false, event.position, cx);
                    }
                    StripItem::GroupHeader { name, .. } => {
                        this.open_group_menu(name, true, event.position, cx);
                    }
                }
            }),
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            this.tab_clicked(&click_item, uid, rect, zoom, event, cx);
        }))
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            if let Some(target) = target {
                this.dragged_over(window_uid, (target, is_tab), rect, event, cx);
            }
        }))
        .into_any_element()
    }

    /// The tab's index in the current window.
    fn tab_index(&self, uid: u64) -> Option<usize> {
        self.window().tabs.iter().position(|t| t.uid.0 == uid)
    }

    /// A click on a strip item: a double click renames a tab; a group
    /// lists its tabs; an open group's header closes it again.
    fn tab_clicked(
        &mut self,
        item: &StripItem,
        uid: u64,
        rect: Rect,
        zoom: f32,
        event: &ClickEvent,
        cx: &mut Context<Self>,
    ) {
        // Not after a drag that let go over the group.
        let moved = match event {
            ClickEvent::Mouse(click) => {
                let d = click.up.position - click.down.position;
                d.x.abs() > px(4.0) || d.y.abs() > px(4.0)
            }
            _ => false,
        };
        match item {
            StripItem::Tab(_) => {}
            _ if moved => return,
            StripItem::Group { name, .. } => {
                // The arrow (the tab's right end) collapses or shows the
                // pinned tabs; the name opens the list.
                let on_arrow = match event {
                    ClickEvent::Mouse(click) => {
                        click.up.position.x.as_f32() > rect.x + rect.w - 22.0 * zoom
                    }
                    _ => false,
                };
                let window = self.window().uid.0;
                let pinned = self
                    .window()
                    .tabs
                    .iter()
                    .any(|t| t.group.as_deref() == Some(name.as_str()) && t.pinned);
                if on_arrow && pinned {
                    let key = (window, name.clone());
                    if !self.notebook.collapsed.remove(&key) {
                        self.notebook.collapsed.insert(key);
                    }
                    cx.notify();
                } else {
                    self.toggle_group_panel(name, cx);
                }
                return;
            }
            StripItem::GroupHeader { name, .. } => {
                self.expand_group(name, false, cx);
                return;
            }
        }
        let renaming = !self
            .session
            .settings
            .get(&keys::DISABLE_TAB_RENAMING_ON_CLICK);
        if event.click_count() >= 2
            && renaming
            && let Some(index) = self.tab_index(uid)
        {
            self.open_prompt(PromptKind::RenameTab(index), cx);
        }
    }

    /// `NotebookTab::mouseMoveEvent`: works out where the dragged tab or
    /// group lands if let go over this item (the tabs stay put until then).
    /// A split dragged over a tab opens it (`NotebookTab::dragEnterEvent`).
    fn dragged_over(
        &mut self,
        window_uid: u64,
        (target, is_tab): (usize, bool),
        rect: Rect,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if !event.dragging() {
            return;
        }
        if self.dragged_split().is_some() {
            // Only a tab opens; a group's item doesn't.
            if is_tab && self.selected_tab() != target && self.window().uid.0 == window_uid {
                self.select_tab(target, cx);
                cx.notify();
            }
            return;
        }
        let Some(drag) = &self.notebook.drag else {
            return;
        };
        if drag.window != window_uid || self.tabs_locked() {
            return;
        }
        let x = event.position.x.as_f32() - rect.x;
        let y = event.position.y.as_f32() - rect.y;
        if x < 0.0 || y < 0.0 || x >= rect.w || y >= rect.h {
            return;
        }
        // Along the strip: left/right on a top or bottom bar, else up/down.
        let fraction = if rect.w >= rect.h {
            x / rect.w
        } else {
            y / rect.h
        };
        let tabs = &self.window().tabs;
        let Some(target_tab) = tabs.get(target) else {
            return;
        };
        let drop = match &drag.dragged {
            Dragged::Tab(uid) => {
                let dragged = tabs.iter().find(|t| t.uid.0 == *uid);
                let same_group =
                    dragged.is_some_and(|d| d.group.is_some() && d.group == target_tab.group);
                if target_tab.uid.0 == *uid {
                    None
                } else if (event.modifiers.shift || tab_groups::in_middle(fraction))
                    && !(same_group && !is_tab)
                {
                    // The middle of a tab or group (or anywhere with Shift)
                    // groups; a tab's own group item doesn't.
                    (!same_group).then_some(tab_groups::Drop::Merge(target))
                } else {
                    Some(tab_groups::Drop::Insert {
                        target,
                        after: fraction >= 0.5,
                    })
                }
            }
            Dragged::Group(name) => (target_tab.group.as_deref() != Some(name.as_str())).then_some(
                tab_groups::Drop::Insert {
                    target,
                    after: fraction >= 0.5,
                },
            ),
        };
        let new = drop.map(|d| (d, rect));
        if let Some(drag) = &mut self.notebook.drag
            && drag.drop != new
        {
            drag.drop = new;
            cx.notify();
        }
    }

    /// "Lock Tab Layout": dragging moves no tabs.
    fn tabs_locked(&self) -> bool {
        self.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT)
    }

    /// The left button came up: a tab drag ends.
    pub(super) fn tab_drag_released(&mut self, pos: (f32, f32), cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.notebook.drag.take() else {
            return false;
        };
        // Too short for a drag is a click. The press can have moved another
        // tab under the pointer, so nothing lands there.
        if !drag.moving() {
            // On a chat in a group's panel it pins it (or puts it back).
            if let Dragged::Tab(uid) = drag.dragged
                && drag.from_panel
            {
                self.with_window(drag.window, |this| this.toggle_pin(uid, cx));
            }
            return true;
        }
        if self.tabs_locked() {
            return true;
        }
        self.session.forget_ended_group_colors();
        let out_of_panel = drag.from_panel && !self.on_panel(drag.window, pos);
        let over_tab = self
            .notebook
            .bars
            .get(&drag.window)
            .is_some_and(|(_, tabs)| tabs.iter().any(|r| contains(r, pos)));
        // Let go over the item the drop was worked out for.
        if let Some((drop, rect)) = drag.drop
            && contains(&rect, pos)
        {
            let dragged = drag.dragged.clone();
            let many = match &dragged {
                Dragged::Tab(uid) => self.multi_with(drag.window, *uid),
                Dragged::Group(_) => None,
            };
            if let Some(uids) = many {
                let changed = self.with_window(drag.window, |this| {
                    tab_groups::apply_drop_many(&mut this.window_mut().tabs, &uids, drop)
                });
                self.notebook.multi = None;
                if changed == Some(true) {
                    self.session.save_layout();
                }
                cx.notify();
                return true;
            }
            let changed = self.with_window(drag.window, |this| {
                let tabs = &mut this.window_mut().tabs;
                let core_drag = match &dragged {
                    Dragged::Tab(uid) => match tabs.iter().position(|t| t.uid.0 == *uid) {
                        Some(i) => tab_groups::Drag::Tab(i),
                        None => return false,
                    },
                    Dragged::Group(name) => tab_groups::Drag::Group(name.clone()),
                };
                tab_groups::apply_drop(tabs, &core_drag, drop)
            });
            if changed == Some(true) {
                self.session.save_layout();
                cx.notify();
            }
        } else if let Dragged::Tab(uid) = drag.dragged
            && self
                .notebook
                .bars
                .get(&drag.window)
                .is_some_and(|(strip, tabs)| {
                    contains(strip, pos) && !tabs.iter().any(|r| contains(r, pos))
                })
            && self
                .with_window(drag.window, |this| {
                    this.window()
                        .tabs
                        .iter()
                        .any(|t| t.uid.0 == uid && t.group.is_some())
                })
                .unwrap_or(false)
        {
            // Let go on empty tab bar: the chat leaves its group.
            match self.multi_with(drag.window, uid) {
                Some(uids) => {
                    self.with_window(drag.window, |this| {
                        tab_groups::ungroup_many(&mut this.window_mut().tabs, &uids);
                    });
                    self.notebook.multi = None;
                    self.session.save_layout();
                    cx.notify();
                }
                None => {
                    self.with_window(drag.window, |this| this.set_tab_group(uid, None, cx));
                }
            }
        } else if out_of_panel
            && !over_tab
            && let Dragged::Tab(uid) = drag.dragged
        {
            // Pulled out of its group's panel and let go anywhere else.
            self.with_window(drag.window, |this| this.set_tab_group(uid, None, cx));
        }
        if out_of_panel {
            self.close_group_panel(cx);
        }
        true
    }

    /// Whether a tab is being dragged.
    pub(super) fn dragging_tab(&self) -> bool {
        self.notebook.drag.is_some()
    }

    /// `Notebook::wheelEvent` / `scrollTabs`: one tab per wheel notch.
    fn tab_wheel(&mut self, event: &ScrollEvent, window: &Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(window.line_height());
        self.notebook.wheel += delta.y.as_f32() + delta.x.as_f32();
        if self.notebook.wheel.abs() >= WHEEL_STEP {
            let up = self.notebook.wheel > 0.0;
            self.notebook.wheel = 0.0;
            self.select_neighbor_tab(!up, cx);
            cx.notify();
        }
    }
}

/// The strip: the side of the window the tabs are on.
fn strip_rect(view: &NotebookView) -> Rect {
    let page = view.layout.page;
    let (w, h) = view.size;
    let top = view.top;
    let (right, bottom) = (page.x + page.w, page.y + page.h);
    match view.location {
        TabLocation::Top => Rect::new(0.0, top, w, page.y - top),
        TabLocation::Bottom => Rect::new(0.0, bottom, w, top + h - bottom),
        TabLocation::Left => Rect::new(0.0, top, page.x, h),
        TabLocation::Right => Rect::new(right, top, w - right, h),
    }
}

/// Moves everything `top` px down (below the title bar).
fn shift_down(layout: &mut nl::NotebookLayout, top: f32) {
    if top == 0.0 {
        return;
    }
    let rects = layout
        .tabs
        .iter_mut()
        .chain(layout.add_button.iter_mut())
        .chain(layout.buttons.iter_mut())
        .chain(layout.lines.iter_mut())
        .chain(std::iter::once(&mut layout.page));
    for rect in rects {
        rect.y += top;
    }
}

/// A div covering `rect`.
fn place(rect: Rect) -> Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
}

/// How wide `text` is in the tabs' font at `zoom`.
fn text_width(text: &str, zoom: f32, window: &mut Window) -> f32 {
    let style = window.text_style();
    let run = style.to_run(text.len());
    window
        .text_system()
        .layout_line(text, px(TAB_FONT_SIZE * zoom), &[run], None)
        .width
        .as_f32()
}

/// How thick a tab's colored line is.
fn line_thickness(selected: bool, zoom: f32) -> f32 {
    (if selected { 2.0 } else { 1.0 } * zoom).ceil()
}

impl ChatWindow {
    /// The selected tab's line while it glides over from the last
    /// selected tab (Classic tabs only; tab_motion.rs).
    fn gliding_tab_line(&self, window_uid: u64, view: &NotebookView) -> Option<Div> {
        let shape = self
            .look
            .tab_shape(self.session.settings.get(&keys::GPUI_SEPARATED_TABS));
        if shape != TabShape::Classic {
            return None;
        }
        let r = self.tab_motion.gliding_line(window_uid)?;
        let thick = line_thickness(true, view.zoom);
        let line = match view.location {
            TabLocation::Top => Rect { h: thick, ..r },
            TabLocation::Bottom => Rect {
                y: r.y + r.h - thick,
                h: thick,
                ..r
            },
            TabLocation::Left => Rect { w: thick, ..r },
            TabLocation::Right => Rect {
                x: r.x + r.w - thick,
                w: thick,
                ..r
            },
        };
        let colors = &self.theme.tabs.selected;
        let color = if view.focused {
            colors.line.regular
        } else {
            colors.line.unfocused
        };
        Some(place(line).bg(theme_color(color)))
    }
}

/// A modern look's tab background (rounded, inset in the tab's box) and
/// its marker line, which the palettes color only for the selected or
/// highlighted tab.
fn modern_tab_parts(shape: TabShape, zoom: f32) -> (Div, Div) {
    let z = zoomed(zoom);
    match shape {
        TabShape::Pill => (
            div()
                .absolute()
                .top(z(3.0))
                .bottom(z(3.0))
                .left(z(2.0))
                .right(z(2.0))
                .rounded(z(7.0)),
            div()
                .absolute()
                .bottom(z(4.0))
                .left(z(12.0))
                .right(z(12.0))
                .h(z(2.0))
                .rounded_full(),
        ),
        TabShape::Rail | TabShape::Classic => (
            div()
                .absolute()
                .top(z(2.0))
                .bottom(z(2.0))
                .left(z(6.0))
                .right(z(4.0))
                .rounded(z(8.0)),
            div()
                .absolute()
                .left(z(1.0))
                .top(z(6.0))
                .bottom(z(6.0))
                .w(z(3.0))
                .rounded_full(),
        ),
    }
}

fn tab_location(location: NotebookTabLocation) -> TabLocation {
    match location {
        NotebookTabLocation::Top => TabLocation::Top,
        NotebookTabLocation::Left => TabLocation::Left,
        NotebookTabLocation::Right => TabLocation::Right,
        NotebookTabLocation::Bottom => TabLocation::Bottom,
    }
}

/// Every channel a split shows, for its tab's live indicator.
fn split_channels(split: &Split) -> Vec<String> {
    match (&split.multi, split.kind.as_str()) {
        (Some(m), "multi") => m.children.clone(),
        _ => super::split_channel_name(split).into_iter().collect(),
    }
}

/// The strip item of a tab group: its name (and the selected tab's title
/// when it holds the selected tab), and live when one of its tabs is.
fn group_info(
    name: &str,
    members: &[usize],
    tabs: &[TabInfo],
    label: TabGroupLabel,
    pinned: Option<bool>,
) -> TabInfo {
    let selected = members.iter().find(|&&i| tabs[i].selected);
    let live = members.iter().filter(|&&i| tabs[i].live.live).count();
    let mut title = label.format(name, members.len(), live);
    // The arrow: ◂ collapses the pinned tabs, ▸ shows them again.
    match pinned {
        Some(false) => title = title.replace(" ▾", " ◂"),
        Some(true) => title = title.replace(" ▾", " ▸"),
        // No pinned tabs: nothing to collapse, so no arrow.
        None => title = title.replace(" ▾", ""),
    }
    TabInfo {
        uid: group_uid_of(name),
        title,
        selected: selected.is_some(),
        // The strongest of its other tabs' (the selected one's is clear).
        highlight: members
            .iter()
            .filter(|&&i| !tabs[i].selected)
            .map(|&i| tabs[i].highlight)
            .max()
            .unwrap_or_default(),
        // No live dot on a group: a big one almost always has a streamer live.
        live: LiveStatus::default(),
        always_show: false,
        pinned: false,
        group: Some(name.to_owned()),
        is_group: true,
        logos: Vec::new(),
    }
}

/// The header of a group shown open in the strip: a click collapses it again.
fn header_info(name: &str) -> TabInfo {
    TabInfo {
        uid: group_uid_of(name),
        title: format!("{name} ◂"),
        selected: false,
        highlight: HighlightState::None,
        live: LiveStatus::default(),
        always_show: false,
        pinned: false,
        group: Some(name.to_owned()),
        is_group: true,
        logos: Vec::new(),
    }
}

/// An id for a group's strip item that no tab uses (tab uids count up
/// from one).
fn group_uid_of(name: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish() | 1 << 63
}

/// The group whose strip item has this uid.
fn group_name_of(uid: u64, tabs: &[chatterino_core::layout::Tab]) -> Option<String> {
    tab_groups::group_names(tabs)
        .into_iter()
        .find(|name| group_uid_of(name) == uid)
}

fn contains(r: &Rect, (x, y): (f32, f32)) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

/// How far the dragged tab's copy sits from the pointer: off the strip's
/// side, toward the page.
fn ghost_offset(location: TabLocation, w: f32, h: f32) -> (f32, f32) {
    match location {
        TabLocation::Top => (0.0, h * 0.8),
        TabLocation::Bottom => (0.0, -h * 0.8),
        TabLocation::Left => (w * 0.6, 0.0),
        TabLocation::Right => (-w * 0.6, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_groups_header_drags_the_group() {
        let (name, members) = ("g".to_owned(), vec![0, 1]);
        let header = StripItem::GroupHeader {
            name: name.clone(),
            members: members.clone(),
        };
        let closed = StripItem::Group { name, members };
        let group = Dragged::Group("g".to_owned());
        assert!(dragged_by(&header, 7) == group);
        assert!(dragged_by(&closed, 7) == group);
        assert!(dragged_by(&StripItem::Tab(0), 7) == Dragged::Tab(7));
    }

    #[test]
    fn hidden_pins_belong_to_a_windows_group() {
        let mut notebook = Notebook::default();
        let hidden = |window, name: &str| (window, name.to_owned());
        notebook.collapsed = HashSet::from([hidden(1, "a"), hidden(1, "b"), hidden(2, "a")]);
        // Another window without a group of that name is drawn.
        notebook.keep_collapsed(3, &[]);
        assert_eq!(notebook.collapsed.len(), 3);
        // "b" ended.
        notebook.keep_collapsed(1, &["a".to_owned()]);
        assert!(notebook.collapsed == HashSet::from([hidden(1, "a"), hidden(2, "a")]));
        notebook.forget_window(1);
        assert!(notebook.collapsed == HashSet::from([hidden(2, "a")]));
    }
}
