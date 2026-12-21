//! The tab bar (`Notebook`, `SplitNotebook`, `NotebookTab`): drawing the
//! tabs, their right-click menu, renaming, closing with confirmation,
//! dragging to reorder, and the tab hotkeys. The rules live in
//! `chatterino_core::notebook`.

use chatterino_core::layout::{Rect as CoreRect, SplitTree, Tab};
use chatterino_core::notebook::{self as nb, CloseScope, LiveStatus, Visibility};
use chatterino_core::notebook_layout::{self as nl, TAB_HEIGHT, TabLocation};
use chatterino_core::tab_groups::{self, Drag, StripItem};
use chatterino_core::tab_highlight::HighlightState;
use chatterino_settings::enums::{
    NotebookTabLocation, NotebookTabVisibility, TabGroupLabel, TabStyle,
};
use chatterino_settings::hotkeys::Category;
use chatterino_settings::keys;
use eframe::egui::{self, Color32, Rect, Sense, Stroke, pos2, vec2};

use super::{ChatterinoApp, rgba, split_channel_names};
use crate::settings_dialog::Preference;

/// Wheel movement, in points, that switches one tab (a trackpad's small
/// deltas add up to it, like Qt's 120 per notch).
const WHEEL_STEP: f32 = 40.0;

/// The tab bar's state between frames.
#[derive(Default)]
pub struct NotebookUi {
    rename: Option<Rename>,
    confirm: Option<Confirm>,
    /// The tab or group being dragged to a new place, and its size.
    dragging: Option<(Dragged, egui::Vec2)>,
    /// Where the dragged tab or group lands if let go now, and the rect of
    /// the item it is over.
    drop: Option<(tab_groups::Drop, Rect)>,
    /// The drag started on a chat in a group's panel (its click pins).
    from_panel: bool,
    /// The open group panel's popup and where it was drawn.
    panel: Option<(egui::Id, Rect)>,
    /// The group whose panel is open. Kept here rather than in egui's
    /// popup memory, which holds one popup at a time: a chat's right-click
    /// menu would close the panel and itself.
    panel_open: Option<String>,
    /// Groups whose pinned tabs are hidden for now (pins are kept).
    collapsed: std::collections::HashSet<String>,
    /// The tab groups shown open in the strip, until the app restarts.
    expanded: std::collections::HashSet<String>,
    /// The tab whose X the last press was on (`mouseDownX_`).
    pressed_x: Option<u64>,
    /// Wheel movement not yet turned into a tab switch (`mouseWheelDelta_`).
    wheel_delta: f32,
    /// "Hide all tabs" (`showTabs_`), until the app restarts.
    tabs_hidden: bool,
    /// The update button's popup is open (`UpdateDialog`).
    pub(super) update_popup: bool,
    /// The "You've just hidden your tabs." message is open.
    hidden_info: bool,
    /// Each window's tab changes that Ctrl+Z can undo, by window uid.
    undo: std::collections::HashMap<u64, chatterino_core::tab_undo::TabUndo>,
    /// The note under the tabs saying what just changed.
    toast: Option<TabToast>,
    /// Tabs picked with Ctrl+click (by window uid, tab uids), to group,
    /// move or ungroup together.
    multi: Option<(u64, Vec<u64>)>,
}

/// "Grouped xqc and soda · Undo": shown for a few seconds after a tab
/// change (or an undo), while Ctrl+Z undoes.
struct TabToast {
    window: u64,
    text: String,
    can_undo: bool,
    until: std::time::Instant,
}

/// How long the toast shows.
const TOAST_TIME: std::time::Duration = std::time::Duration::from_secs(6);

/// What is being dragged in the strip.
#[derive(Clone, PartialEq)]
enum Dragged {
    Tab(u64),
    Group(String),
}

/// The "Rename Tab" dialog (`NotebookTab::showRenameDialog`), also used
/// to name tab groups.
struct Rename {
    target: RenameTarget,
    text: String,
    placeholder: String,
    focus: bool,
}

enum RenameTarget {
    Tab(u64),
    Group(String),
    /// "New Group…" for this tab.
    NewGroup(u64),
}

impl RenameTarget {
    fn title(&self) -> &'static str {
        match self {
            Self::Tab(_) => "Rename Tab",
            Self::Group(_) => "Rename Group",
            Self::NewGroup(_) => "New Group",
        }
    }
}

/// A `QMessageBox::question` before tabs are closed.
struct Confirm {
    title: String,
    text: String,
    close: Close,
}

enum Close {
    One(u64),
    Group(String),
    Many(u64, CloseScope),
}

/// What a tab bar interaction asked for, run once drawing is done.
enum Event {
    Select(usize),
    Rename(u64),
    SetGroup(u64, Option<String>),
    NewGroup(u64),
    RenameGroup(String),
    GroupColor(String, Option<&'static str>),
    /// Pin a tab beside its group, or put it back.
    TogglePin(u64),
    /// Put the group's pinned tabs back into its item.
    Unpin(String),
    Ungroup(String),
    CloseGroup(String),
    /// Show a group's tabs in the strip, or collapse it again.
    Expand(String, bool),
    /// "View Together": a tab with the group's chats side by side.
    Together(String),
    /// "View Selected Tabs Side by Side" from this pick's menu.
    TogetherPicks(u64),
    Close(u64),
    /// "Close Tab" in the menu closes without asking.
    CloseNow(u64),
    CloseMany(u64, CloseScope),
    Duplicate(u64),
    /// "Popup Tab" (`SplitContainer::popup`).
    Popup(u64),
    Highlights(u64, bool),
    AlwaysShow(u64, bool),
    Visibility(VisibilityChoice),
    Lock(bool),
    TopMost(bool),
    Sort,
    Add,
    Settings,
    /// The streamer mode icon opens its settings page.
    StreamerModeSettings,
}

/// What a tab shows, gathered before drawing.
#[derive(Clone)]
struct TabInfo {
    uid: u64,
    title: String,
    selected: bool,
    highlight: HighlightState,
    live: LiveStatus,
    highlights_enabled: bool,
    always_show: bool,
    /// Pinned beside its group's item.
    pinned: bool,
    group: Option<String>,
    /// Set for a tab group's item in the strip.
    is_group: bool,
    /// How many Ctrl+click picks its menu acts on (2 or more), else 0.
    picks: usize,
    /// Whether any of those picks is in a group.
    picks_grouped: bool,
}

/// The "Tab visibility" entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VisibilityChoice {
    /// "Show all tabs".
    All,
    /// "Only show live tabs".
    LiveOnly,
    /// "Hide all tabs".
    Hidden,
}

/// What the tab and notebook menus show.
struct MenuInfo {
    close_shortcut: String,
    popup_shortcut: String,
    locked: bool,
    top_most: bool,
    visibility: Visibility,
    /// The `setTabVisibility` shortcuts for on, liveOnly and off.
    visibility_shortcuts: [String; 3],
    /// Tabs on a side: "Top"/"Bottom" instead of "Left"/"Right".
    vertical: bool,
    /// The tab groups in use.
    groups: Vec<String>,
    /// The colors chosen for tab groups (the setting's JSON).
    group_colors: String,
}

impl NotebookUi {
    /// A docked split's window shows no tabs.
    pub(super) fn without_tabs() -> Self {
        Self {
            tabs_hidden: true,
            ..Self::default()
        }
    }
}

impl ChatterinoApp {
    /// `/appearance/tabVisibility` plus "Hide all tabs".
    fn tab_visibility(&self) -> Visibility {
        if self.notebook.tabs_hidden {
            Visibility::Hidden
        } else {
            self.filter_visibility()
        }
    }

    /// The setting alone, which picks the `tabVisibilityFilter_`.
    fn filter_visibility(&self) -> Visibility {
        match self.session.settings.get(&keys::TAB_VISIBILITY) {
            NotebookTabVisibility::LiveOnly => Visibility::LiveOnly,
            _ => Visibility::All,
        }
    }

    /// `Notebook::getVisibleTabCount` and friends: the tabs the filter
    /// shows (the selected one always). Hidden tabs still count here,
    /// like in the C++.
    fn visible_tabs_of(&self, tabs: &[TabInfo]) -> Vec<bool> {
        let visibility = self.filter_visibility();
        tabs.iter()
            .map(|t| nb::is_tab_shown(visibility, t.selected, t.always_show, t.live.live))
            .collect()
    }

    fn visible_tabs(&self) -> Vec<bool> {
        self.visible_tabs_of(&self.tab_infos())
    }

    /// `selectNextTab` / `selectPreviousTab`, skipping tabs the filter
    /// hides.
    pub(super) fn select_neighbor_tab(&mut self, forward: bool) {
        let passes = self.filter_passes();
        if let Some(i) = nb::neighbor(&passes, self.selected_tab_index(), forward) {
            self.select_tab(i);
        }
    }

    /// Which tabs the `tabVisibilityFilter_` lets through.
    pub(super) fn filter_passes(&self) -> Vec<bool> {
        let visibility = self.filter_visibility();
        self.tab_infos()
            .iter()
            .map(|t| nb::passes_filter(visibility, t.always_show, t.live.live))
            .collect()
    }

    /// The "Tab visibility" entries and the `setTabVisibility` hotkey.
    pub(super) fn set_tab_visibility(&mut self, choice: VisibilityChoice) {
        let hide = choice == VisibilityChoice::Hidden;
        self.session.settings.set(
            &keys::TAB_VISIBILITY,
            if choice == VisibilityChoice::LiveOnly {
                NotebookTabVisibility::LiveOnly
            } else {
                NotebookTabVisibility::AllTabs
            },
        );
        // SplitNotebook::setShowTabs: a message when tabs get hidden.
        if hide
            && self
                .session
                .settings
                .get(&keys::INFORM_ON_TAB_VISIBILITY_TOGGLE)
        {
            self.notebook.hidden_info = true;
        }
        self.notebook.tabs_hidden = hide;
    }

    /// The `setTabVisibility` hotkey: `on`, `off`, `toggle` (the
    /// default) or `liveOnly`.
    pub(super) fn tab_visibility_hotkey(&mut self, arg: Option<&str>) {
        let choice = match arg.unwrap_or("toggle") {
            "on" => VisibilityChoice::All,
            "off" => VisibilityChoice::Hidden,
            "liveOnly" => VisibilityChoice::LiveOnly,
            // SplitNotebook::toggleTabVisibility.
            "toggle" if self.notebook.tabs_hidden => VisibilityChoice::All,
            "toggle" => VisibilityChoice::Hidden,
            "toggleLiveOnly" => {
                tracing::warn!("toggleLiveOnly is no longer a valid argument for setTabVisibility");
                return;
            }
            other => {
                tracing::warn!(
                    "Invalid argument for setTabVisibility hotkey: {other}. Use \"on\", \"off\", \"toggle\", or \"liveOnly\"."
                );
                return;
            }
        };
        self.set_tab_visibility(choice);
    }

    fn tab_infos(&self) -> Vec<TabInfo> {
        self.window()
            .tabs
            .iter()
            .map(|tab| {
                let names = tab
                    .splits
                    .splits()
                    .into_iter()
                    .flat_map(split_channel_names);
                let picks = self.multi_with(tab.uid.0).unwrap_or_default();
                let picks_grouped = picks.iter().any(|&p| {
                    self.window()
                        .tabs
                        .iter()
                        .any(|t| t.uid.0 == p && t.group.is_some())
                });
                let live = LiveStatus::of(names.filter_map(|name| {
                    self.session
                        .state
                        .channel(&name)
                        .map(|c| (c.live.status.live, c.live.status.rerun))
                }));
                TabInfo {
                    uid: tab.uid.0,
                    title: tab.title(),
                    selected: tab.selected,
                    highlight: self.tab_highlights.state(tab.uid.0),
                    live,
                    highlights_enabled: tab.highlights_enabled,
                    always_show: tab.always_show,
                    pinned: tab.pinned,
                    group: tab.group.clone(),
                    is_group: false,
                    picks: picks.len(),
                    picks_grouped,
                }
            })
            .collect()
    }

    /// The notebook: the tabs on their side of the window, the settings
    /// and account buttons, the divider line, and the selected tab's
    /// splits in the rest (`Notebook::performLayout`).
    pub(super) fn notebook_ui(&mut self, ui: &mut egui::Ui) {
        self.watch_last_read(ui.ctx());
        let area = ui.available_rect_before_wrap();
        ui.painter().rect_filled(area, 0.0, ui.visuals().panel_fill);
        let location = tab_location(self.session.settings.get(&keys::TAB_DIRECTION));
        let tabs = self.tab_infos();
        let visible = self.visible_tabs_of(&tabs);
        let menu = MenuInfo {
            close_shortcut: self
                .hotkeys
                .display_sequence(Category::Window, "removeTab", None)
                .to_string(),
            popup_shortcut: self
                .hotkeys
                .display_sequence(Category::Window, "popup", Some(&["window"]))
                .to_string(),
            locked: self.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT),
            top_most: self.session.settings.get(&keys::WINDOW_TOP_MOST),
            visibility: self.tab_visibility(),
            visibility_shortcuts: ["on", "liveOnly", "off"].map(|arg| {
                self.hotkeys
                    .display_sequence(Category::Window, "setTabVisibility", Some(&[arg]))
                    .to_string()
            }),
            vertical: location.is_vertical(),
            groups: tab_groups::group_names(&self.window().tabs),
            group_colors: self.session.settings.get(&keys::TAB_GROUP_COLORS),
        };
        let style = TabStyleInfo {
            location,
            show_x: self.session.settings.get(&keys::SHOW_TAB_CLOSE_BUTTON),
            show_live: self.session.settings.get(&keys::SHOW_TAB_LIVE),
            group_colors: self.session.settings.get(&keys::TAB_GROUP_COLORS),
            compact: self.session.settings.get(&keys::TAB_STYLE) == TabStyle::Compact,
            focused: ui.input(|i| i.viewport().focused.unwrap_or(true)),
            font: egui::TextStyle::Body.resolve(ui.style()),
        };
        let label = self.session.settings.get(&keys::TAB_GROUP_LABEL);
        let rename_on_click = !self
            .session
            .settings
            .get(&keys::DISABLE_TAB_RENAMING_ON_CLICK);
        let dragging_split = self.dragging_split_here();

        // The shown tabs, measured (`minimumTabWidth`).
        // The strip: shown tabs, with each tab group as one item.
        let groups: Vec<Option<&str>> = tabs.iter().map(|t| t.group.as_deref()).collect();
        // Groups that closed or emptied are no longer open.
        self.notebook.expanded.retain(|n| menu.groups.contains(n));
        let expanded = &self.notebook.expanded;
        let strip = tab_groups::expand_groups(tab_groups::strip_items(&groups, &visible), |n| {
            expanded.contains(n)
        });
        self.notebook.collapsed.retain(|n| menu.groups.contains(n));
        let collapsed = &self.notebook.collapsed;
        let strip = tab_groups::pin_items(strip, |i| {
            tabs[i].pinned
                && !tabs[i]
                    .group
                    .as_ref()
                    .is_some_and(|g| collapsed.contains(g))
        });
        let items: Vec<(StripItem, TabInfo)> = strip
            .into_iter()
            .map(|item| {
                let info = match &item {
                    StripItem::Tab(i) => tabs[*i].clone(),
                    StripItem::Group { name, members } => {
                        let pins = members.iter().any(|&i| tabs[i].pinned);
                        let hidden = self.notebook.collapsed.contains(name);
                        group_info(name, members, &tabs, label, pins.then_some(hidden))
                    }
                    StripItem::GroupHeader { name, .. } => header_info(name),
                };
                (item, info)
            })
            .collect();
        let divider = if style.compact { 1.5 } else { 1.0 };
        let galleys: Vec<_> = items
            .iter()
            .map(|(_, info)| {
                ui.painter().layout_no_wrap(
                    info.title.clone(),
                    style.font.clone(),
                    Color32::PLACEHOLDER,
                )
            })
            .collect();
        let widths: Vec<f32> = galleys
            .iter()
            .zip(&items)
            .map(|(g, (_, info))| {
                let x = style.show_x && !info.is_group;
                let extra = if x { 32.0 } else { 16.0 } / divider;
                (g.size().x + extra).floor().clamp(TAB_HEIGHT, 150.0)
            })
            .collect();
        // The notebook's own buttons: settings, then the account. Only the
        // main window has them, and only without the custom frame, whose
        // title bar has them instead (`Window::addCustomTitlebarButtons`).
        let main = self.window().main && !super::custom_frame();
        let show_settings = main && !self.session.settings.get(&keys::HIDE_PREFERENCES_BUTTON);
        let show_user = main && !self.session.settings.get(&keys::HIDE_USER_BUTTON);
        let mut buttons = Vec::new();
        if show_user {
            let label = self
                .session
                .account
                .as_ref()
                .map_or("Log in".to_owned(), |a| a.login.clone());
            let text = ui
                .painter()
                .layout_no_wrap(label, style.font.clone(), Color32::PLACEHOLDER);
            buttons.push((text.size().x + 2.0 * ui.spacing().button_padding.x + 4.0).ceil());
        }
        if show_settings {
            buttons.push(TAB_HEIGHT);
        }
        // The update button (`initUpdateButton`), while there is an update
        // or an error to show.
        let update = crate::updates::snapshot();
        let show_update = main && update.status.shows_button() && !update.dismissed;
        if show_update {
            buttons.push(TAB_HEIGHT);
        } else if !super::custom_frame() {
            // With the custom frame the title bar owns the popup.
            self.notebook.update_popup = false;
        }
        // SplitNotebook's streamer mode icon, shown while streamer mode is
        // on (`updateStreamerModeIcon`).
        let show_streamer = main && crate::streamer_mode::is_active(&self.session.settings);
        if show_streamer {
            buttons.push(TAB_HEIGHT);
        }
        let layout = nl::layout(&nl::LayoutInput {
            location,
            width: area.width(),
            height: area.height(),
            tab_widths: &widths,
            buttons: &buttons,
            show_tabs: !self.notebook.tabs_hidden,
            grow_lines: self
                .session
                .settings
                .get(&keys::GROW_WRAPPED_NOTEBOOK_LINES),
        });
        let to_egui = |r: CoreRect| {
            Rect::from_min_size(pos2(area.left() + r.x, area.top() + r.y), vec2(r.w, r.h))
        };
        let page = to_egui(layout.page);
        let strip = match location {
            TabLocation::Top => area.with_max_y(page.top()),
            TabLocation::Bottom => area.with_min_y(page.bottom()),
            TabLocation::Left => area.with_max_x(page.left()),
            TabLocation::Right => area.with_min_x(page.right()),
        };
        let mut events = Vec::new();

        // The notebook's own menu, for a right click between the tabs
        // (`Notebook::mousePressEvent`). Registered first so the tabs
        // on top of it win.
        let response = ui.interact(strip, ui.scope_id().with("notebook-bg"), Sense::click());
        response.context_menu(|ui| notebook_menu_ui(ui, &menu, &mut events));
        // `Notebook::wheelEvent`: the wheel over the tabs switches tabs.
        if response.contains_pointer() {
            self.notebook.wheel_delta += ui.input(|i| {
                i.events
                    .iter()
                    .map(|e| match e {
                        // A mouse wheel notch is a whole step.
                        egui::Event::MouseWheel { unit, delta, .. } => match unit {
                            egui::MouseWheelUnit::Point => delta.y,
                            _ => delta.y * WHEEL_STEP,
                        },
                        _ => 0.0,
                    })
                    .sum::<f32>()
            });
        }

        // The buttons, in the order they were measured.
        let mut button_rects = layout.buttons.iter().map(|r| to_egui(*r));
        if show_user && let Some(rect) = button_rects.next() {
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(egui::Layout::centered_and_justified(
                        egui::Direction::LeftToRight,
                    )),
                |ui| self.account_button(ui),
            );
        }
        if show_settings && let Some(rect) = button_rects.next() {
            let response = ui
                .put(
                    rect,
                    egui::Button::image(egui::include_image!(
                        "../../../../resources/buttons/settings-darkMode.svg"
                    ))
                    .frame_when_inactive(false),
                )
                .on_hover_text("Settings");
            if response.clicked() {
                events.push(Event::Settings);
            }
            response.context_menu(|ui| notebook_menu_ui(ui, &menu, &mut events));
        }
        if show_update && let Some(rect) = button_rects.next() {
            crate::updates::button_ui(ui, rect, &mut self.notebook.update_popup);
        }
        if show_streamer && let Some(rect) = button_rects.next() {
            let response = ui
                .put(
                    rect,
                    egui::Button::image(egui::include_image!(
                        "../../../../resources/buttons/streamerModeEnabledDark.svg"
                    ))
                    .frame_when_inactive(false),
                )
                .on_hover_text("Streamer Mode");
            if response.clicked() {
                events.push(Event::StreamerModeSettings);
            }
        }

        // The open group panel records itself while it draws.
        self.notebook.panel = None;
        for (((item, tab), rect), galley) in items.iter().zip(&layout.tabs).zip(galleys) {
            let rect = to_egui(*rect);
            if let StripItem::Group { name, members } = item {
                self.group_ui(
                    ui,
                    GroupItem {
                        name,
                        members,
                        info: tab,
                        tabs: &tabs,
                        visible: &visible,
                        menu: &menu,
                    },
                    rect,
                    galley,
                    &style,
                    &mut events,
                );
                continue;
            }
            if let StripItem::GroupHeader { name, members } = item {
                let response = self.tab_ui(ui, tab, rect, galley, &style, &mut events);
                if response.clicked() {
                    events.push(Event::Expand(name.clone(), false));
                }
                if let Some(&first) = members.first() {
                    self.drag_over(ui, rect, first, false, &menu);
                }
                let response = response.on_hover_text("Collapse group");
                response.context_menu(|ui| group_menu_ui(ui, name, true, &menu, &mut events));
                continue;
            }
            let &StripItem::Tab(i) = item else {
                continue;
            };
            let response = self.tab_ui(ui, tab, rect, galley, &style, &mut events);
            // mousePressEvent: a press selects the tab; Ctrl+click picks
            // tabs to act on together.
            let pressed = response.hovered() && ui.input(|i| i.pointer.primary_pressed());
            let ctrl = ui.input(|i| i.modifiers.command);
            if pressed && ctrl {
                self.toggle_multi(tab.uid);
            } else if pressed && !self.in_multi(tab.uid) {
                self.notebook.multi = None;
            }
            let pressed = pressed && !ctrl;
            if self.in_multi(tab.uid) {
                let accent = rgba(self.theme.tabs.selected.line.regular);
                ui.painter()
                    .rect_filled(rect, 2.0, accent.gamma_multiply(0.15));
                ui.painter().rect_stroke(
                    rect,
                    2.0,
                    egui::Stroke::new(2.0, accent),
                    egui::StrokeKind::Inside,
                );
            }
            // NotebookTab::dragEnterEvent: dragging a split over a tab
            // opens it.
            if pressed || (dragging_split && response.contains_pointer()) {
                events.push(Event::Select(i));
            }
            if response.double_clicked() && rename_on_click {
                events.push(Event::Rename(tab.uid));
            }
            if response.middle_clicked() {
                // A pinned tab goes back into its group; others close.
                if tab.pinned {
                    events.push(Event::TogglePin(tab.uid));
                } else {
                    events.push(Event::Close(tab.uid));
                }
            }
            self.drag_over(ui, rect, i, true, &menu);
            response.context_menu(|ui| {
                tab_menu_ui(ui, tab, i, &visible, &menu, &mut events);
            });
        }
        if let Some(rect) = layout.add_button
            && add_button(ui, to_egui(rect), &self.theme.tabs).clicked()
        {
            events.push(Event::Add);
        }
        // Notebook::paintEvent: the divider lines.
        for line in &layout.lines {
            ui.painter()
                .rect_filled(to_egui(*line), 0.0, rgba(self.theme.tabs.divider_line));
        }
        // The dragged tab follows the pointer; where it would land shows as
        // an outline (grouping) or a bar (before or after the tab).
        if let Some((dragged, size)) = &self.notebook.dragging {
            let pointer = ui.input(|i| i.pointer.latest_pos());
            let press = ui.input(|i| i.pointer.press_origin());
            let moving = matches!((pointer, press), (Some(p), Some(o)) if p.distance(o) > 4.0);
            // Off the item it was worked out for: no drop.
            if !pointer.is_some_and(|p| self.notebook.drop.is_some_and(|(_, r)| r.contains(p))) {
                self.notebook.drop = None;
            }
            if moving {
                let accent = rgba(self.theme.tabs.selected.line.regular);
                let painter = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    ui.scope_id().with("tab-drag"),
                ));
                // The tab's own place fades.
                for ((item, tab), rect) in items.iter().zip(&layout.tabs) {
                    let this = match (dragged, item) {
                        (Dragged::Tab(uid), StripItem::Tab(_)) => tab.uid == *uid,
                        (Dragged::Group(name), StripItem::Group { name: n, .. }) => n == name,
                        _ => false,
                    };
                    if this {
                        ui.painter().rect_filled(
                            to_egui(*rect),
                            0.0,
                            rgba(self.theme.window.background).gamma_multiply(0.65),
                        );
                    }
                }
                let merge = match self.notebook.drop {
                    Some((tab_groups::Drop::Merge(_), r)) => {
                        painter.rect_filled(r, 3.0, accent.gamma_multiply(0.18));
                        painter.rect_stroke(
                            r,
                            3.0,
                            egui::Stroke::new(2.0, accent),
                            egui::StrokeKind::Inside,
                        );
                        true
                    }
                    Some((tab_groups::Drop::Insert { after, .. }, r)) => {
                        // Across a row of the group panel; beside a tab
                        // of a strip along the top or bottom.
                        let row = self
                            .notebook
                            .panel
                            .is_some_and(|(_, panel)| panel.contains(r.center()));
                        let bar = if r.width() >= r.height() && !row {
                            let x = if after { r.right() } else { r.left() };
                            Rect::from_min_max(pos2(x - 1.5, r.top()), pos2(x + 1.5, r.bottom()))
                        } else {
                            let y = if after { r.bottom() } else { r.top() };
                            Rect::from_min_max(pos2(r.left(), y - 1.5), pos2(r.right(), y + 1.5))
                        };
                        painter.rect_filled(bar, 1.5, accent);
                        false
                    }
                    None => false,
                };
                let picked = self.multi_count();
                let title = match dragged {
                    Dragged::Tab(uid) if picked > 1 && self.in_multi(*uid) => {
                        Some(format!("{picked} chats"))
                    }
                    Dragged::Tab(uid) => tabs.iter().find(|t| t.uid == *uid).map(|t| t.title.clone()),
                    Dragged::Group(name) => items
                        .iter()
                        .find(|(item, _)| matches!(item, StripItem::Group { name: n, .. } if n == name))
                        .map(|(_, info)| info.title.clone()),
                };
                if let (Some(p), Some(title)) = (pointer, title) {
                    // Hung off the pointer away from the strip, so the strip
                    // (and the drop marker) stays in view.
                    let offset = match style.location {
                        TabLocation::Top => vec2(0.0, size.y * 0.8),
                        TabLocation::Bottom => vec2(0.0, -size.y * 0.8),
                        TabLocation::Left => vec2(size.x * 0.6, 0.0),
                        TabLocation::Right => vec2(-size.x * 0.6, 0.0),
                    };
                    let ghost = Rect::from_center_size(p + offset, *size);
                    let selected = &self.theme.tabs.selected;
                    painter.rect_filled(
                        ghost.translate(vec2(2.0, 3.0)),
                        4.0,
                        Color32::from_black_alpha(60),
                    );
                    painter.rect_filled(
                        ghost,
                        4.0,
                        rgba(selected.backgrounds.regular).gamma_multiply(0.85),
                    );
                    painter.rect_stroke(
                        ghost,
                        4.0,
                        egui::Stroke::new(if merge { 2.0 } else { 1.0 }, accent),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        ghost.center(),
                        egui::Align2::CENTER_CENTER,
                        title,
                        style.font.clone(),
                        rgba(selected.text),
                    );
                    // What letting go does, under the copy.
                    if let Dragged::Tab(uid) = dragged
                        && let Some(from) = self.tab_index_of(*uid)
                    {
                        let rects: Vec<Rect> = layout.tabs.iter().map(|r| to_egui(*r)).collect();
                        let band = rects.iter().fold(Rect::NOTHING, |a, r| a.union(*r));
                        let in_band = match style.location {
                            TabLocation::Top | TabLocation::Bottom => {
                                p.y >= band.top() && p.y <= band.bottom()
                            }
                            TabLocation::Left | TabLocation::Right => {
                                p.x >= band.left() && p.x <= band.right()
                            }
                        };
                        let over_tab = rects.iter().any(|r| r.contains(p));
                        let out_of_panel = self.notebook.from_panel
                            && !self.notebook.panel.is_some_and(|(_, r)| r.contains(p));
                        let loose = !over_tab && (in_band || out_of_panel);
                        let drop = self.notebook.drop.map(|(d, _)| d);
                        if let Some(hint) = tab_groups::drop_hint(
                            &self.window().tabs,
                            &Drag::Tab(from),
                            drop,
                            loose,
                        ) {
                            let galley = painter.layout_no_wrap(
                                hint,
                                egui::FontId::proportional(style.font.size - 1.0),
                                Color32::WHITE,
                            );
                            let x = ghost.left().min(area.right() - galley.size().x - 14.0);
                            let pill = Rect::from_min_size(
                                pos2(x.max(area.left() + 2.0), ghost.bottom() + 4.0),
                                galley.size() + vec2(12.0, 4.0),
                            );
                            painter.rect_filled(pill, 3.0, accent);
                            painter.galley(pill.min + vec2(6.0, 2.0), galley, Color32::WHITE);
                        }
                    }
                }
                ui.ctx().request_repaint();
            }
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            let dropped = self.notebook.drop.take();
            if let (Some((dragged, _)), Some((drop, _))) = (&self.notebook.dragging, dropped)
                && !self.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT)
            {
                let many = match dragged {
                    Dragged::Tab(uid) => self.multi_with(*uid),
                    Dragged::Group(_) => None,
                };
                let core_drag = match dragged {
                    Dragged::Tab(uid) => self.tab_index_of(*uid).map(Drag::Tab),
                    Dragged::Group(name) => Some(Drag::Group(name.clone())),
                };
                if let Some(uids) = many {
                    tab_groups::apply_drop_many(&mut self.window_mut().tabs, &uids, drop);
                    self.notebook.multi = None;
                    self.session.save_layout();
                } else if let Some(core_drag) = core_drag {
                    tab_groups::apply_drop(&mut self.window_mut().tabs, &core_drag, drop);
                }
            }
            // Let go on empty tab bar space: a grouped chat leaves its group.
            if let Some((Dragged::Tab(uid), _)) = &self.notebook.dragging
                && dropped.is_none()
                && let Some(p) = ui.input(|i| i.pointer.latest_pos())
                && let Some(from) = self.tab_index_of(*uid)
                && self.window().tabs[from].group.is_some()
                && !self.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT)
            {
                let rects: Vec<Rect> = layout.tabs.iter().map(|r| to_egui(*r)).collect();
                let band = rects.iter().fold(Rect::NOTHING, |a, r| a.union(*r));
                let in_band = match style.location {
                    TabLocation::Top | TabLocation::Bottom => {
                        p.y >= band.top() && p.y <= band.bottom()
                    }
                    TabLocation::Left | TabLocation::Right => {
                        p.x >= band.left() && p.x <= band.right()
                    }
                };
                if in_band && !rects.iter().any(|r| r.contains(p)) {
                    match self.multi_with(*uid) {
                        Some(uids) => {
                            tab_groups::ungroup_many(&mut self.window_mut().tabs, &uids);
                            self.notebook.multi = None;
                            self.session.save_layout();
                        }
                        None => events.push(Event::SetGroup(*uid, None)),
                    }
                }
            }
            // Pulled out of its group's panel and let go anywhere else (not
            // on a tab): the chat leaves its group, and the panel closes.
            if self.notebook.from_panel
                && let Some((Dragged::Tab(uid), _)) = &self.notebook.dragging
                && let Some(p) = ui.input(|i| i.pointer.latest_pos())
                && !self.notebook.panel.is_some_and(|(_, r)| r.contains(p))
            {
                let on_tab = layout.tabs.iter().any(|r| to_egui(*r).contains(p));
                let removed = events
                    .iter()
                    .any(|e| matches!(e, Event::SetGroup(u, None) if u == uid));
                if dropped.is_none() && !on_tab && !removed {
                    events.push(Event::SetGroup(*uid, None));
                }
                self.notebook.panel_open = None;
            }
            self.notebook.from_panel = false;
            self.notebook.dragging = None;
            self.notebook.pressed_x = None;
        }

        // Notebook::scrollTabs: one tab per wheel notch.
        if self.notebook.wheel_delta.abs() >= WHEEL_STEP {
            let up = self.notebook.wheel_delta > 0.0;
            self.notebook.wheel_delta = 0.0;
            self.select_neighbor_tab(!up);
        }

        for event in events {
            self.tab_event(event);
        }

        self.observe_tab_changes();
        // Ctrl+Z while the toast shows undoes the tab change (taken before
        // the message input sees it).
        if self.tab_undo_ready()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z))
        {
            self.undo_tab_change();
        }

        self.perf.part("tabs");
        ui.scope_builder(egui::UiBuilder::new().max_rect(page), |ui| {
            self.split_container(ui);
        });
        if self.multi_count() > 0
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.notebook.multi = None;
        }
        if !self.multi_bar_ui(ui, page) {
            self.tab_toast_ui(ui, page);
        }
        self.perf.part("chats");
    }

    /// Adds a tab to the Ctrl+click picks, or takes it out. The first
    /// pick also takes the selected tab.
    fn toggle_multi(&mut self, uid: u64) {
        let window = self.window().uid.0;
        // The open tab counts as picked too, like in a browser, when it
        // sits beside the clicked one (both loose, or the same group).
        let tabs = &self.window().tabs;
        let group_of = |uid: u64| tabs.iter().find(|t| t.uid.0 == uid).map(|t| &t.group);
        let selected = tabs
            .iter()
            .find(|t| t.selected)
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
    }

    fn in_multi(&self, uid: u64) -> bool {
        let window = self.window().uid.0;
        self.notebook
            .multi
            .as_ref()
            .is_some_and(|(w, picks)| *w == window && picks.contains(&uid))
    }

    fn multi_count(&self) -> usize {
        let window = self.window().uid.0;
        match &self.notebook.multi {
            Some((w, picks)) if *w == window => picks.len(),
            _ => 0,
        }
    }

    /// The picks when `uid` is among two or more of them.
    fn multi_with(&self, uid: u64) -> Option<Vec<u64>> {
        let window = self.window().uid.0;
        match &self.notebook.multi {
            Some((w, picks)) if *w == window && picks.len() > 1 && picks.contains(&uid) => {
                Some(picks.clone())
            }
            _ => None,
        }
    }

    /// "3 chats picked · Group them · Remove from groups · Clear", at the
    /// bottom of the page while two or more tabs are picked. Returns
    /// whether it showed.
    fn multi_bar_ui(&mut self, ui: &egui::Ui, page: Rect) -> bool {
        let window = self.window().uid.0;
        let open: Vec<u64> = self.window().tabs.iter().map(|t| t.uid.0).collect();
        if let Some((w, picks)) = &mut self.notebook.multi
            && *w == window
        {
            picks.retain(|u| open.contains(u));
        }
        let picks = match &self.notebook.multi {
            Some((w, picks)) if *w == window && picks.len() > 1 => picks.clone(),
            _ => return false,
        };
        let grouped = self
            .window()
            .tabs
            .iter()
            .any(|t| picks.contains(&t.uid.0) && t.group.is_some());
        let theme = self.theme.tabs;
        let accent = rgba(theme.selected.line.regular);
        let text = rgba(theme.regular.text);
        let (mut group, mut ungroup, mut together, mut clear) = (false, false, false, false);
        egui::Area::new(ui.scope_id().with(("tab-multi", window)))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(pos2(page.center().x, page.bottom() - 52.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .fill(rgba(self.theme.window.background))
                    .stroke(egui::Stroke::new(1.0, accent))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let link = |ui: &mut egui::Ui, label: &str| {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(label).color(accent))
                                        .sense(Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            };
                            ui.label(
                                egui::RichText::new(format!("{} chats picked", picks.len()))
                                    .color(text),
                            );
                            group = link(ui, "Group them");
                            if grouped {
                                ungroup = link(ui, "Remove from groups");
                            }
                            together = link(ui, "Side by side");
                            clear = link(ui, "Clear");
                            ui.label(
                                egui::RichText::new("Drag one to move them all")
                                    .color(text.gamma_multiply(0.5)),
                            );
                        });
                    });
            });
        if group {
            tab_groups::group_many(&mut self.window_mut().tabs, &picks);
        }
        if ungroup {
            tab_groups::ungroup_many(&mut self.window_mut().tabs, &picks);
        }
        if group || ungroup {
            self.session.save_layout();
        }
        if together {
            self.view_picks_together(picks[0]);
        }
        if group || ungroup || clear {
            self.notebook.multi = None;
        }
        true
    }

    /// Notes this window's tabs for undo; a change shows the toast.
    fn observe_tab_changes(&mut self) {
        let uid = self.window().uid.0;
        let colors = self.session.settings.get(&keys::TAB_GROUP_COLORS);
        let mut undo = self.notebook.undo.remove(&uid).unwrap_or_default();
        let what = undo.observe(&self.window().tabs, &colors);
        self.notebook.undo.insert(uid, undo);
        if let Some(what) = what {
            self.show_tab_toast(uid, what, true);
        }
    }

    fn show_tab_toast(&mut self, window: u64, text: String, can_undo: bool) {
        self.notebook.toast = Some(TabToast {
            window,
            text,
            can_undo,
            until: std::time::Instant::now() + TOAST_TIME,
        });
    }

    fn tab_undo_ready(&self) -> bool {
        let uid = self.window().uid.0;
        self.notebook
            .toast
            .as_ref()
            .is_some_and(|t| t.window == uid && t.can_undo && t.until > std::time::Instant::now())
    }

    /// Undoes the window's last tab change.
    fn undo_tab_change(&mut self) {
        let uid = self.window().uid.0;
        let Some(mut undo) = self.notebook.undo.remove(&uid) else {
            return;
        };
        let undone = undo.undo(&mut self.window_mut().tabs);
        let more = undo.can_undo();
        self.notebook.undo.insert(uid, undo);
        let Some(undone) = undone else {
            return;
        };
        self.session
            .settings
            .set(&keys::TAB_GROUP_COLORS, undone.colors);
        self.session.save_layout();
        self.show_tab_toast(uid, format!("Undid: {}", undone.what), more);
    }

    /// The toast, centred at the bottom of the page.
    fn tab_toast_ui(&mut self, ui: &egui::Ui, page: Rect) {
        let uid = self.window().uid.0;
        let Some(toast) = self.notebook.toast.as_ref().filter(|t| t.window == uid) else {
            return;
        };
        let left = toast
            .until
            .saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            self.notebook.toast = None;
            return;
        }
        ui.ctx().request_repaint_after(left);
        let (text, can_undo) = (toast.text.clone(), toast.can_undo);
        let theme = self.theme.tabs;
        let accent = rgba(theme.selected.line.regular);
        let mut undo = false;
        egui::Area::new(ui.scope_id().with(("tab-toast", uid)))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(pos2(page.center().x, page.bottom() - 52.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .fill(rgba(self.theme.window.background))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&text).color(rgba(theme.regular.text)));
                            if can_undo {
                                ui.add_space(6.0);
                                undo = ui
                                    .add(
                                        egui::Label::new(egui::RichText::new("Undo").color(accent))
                                            .sense(Sense::click()),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked();
                                ui.label(
                                    egui::RichText::new("Ctrl+Z")
                                        .color(rgba(theme.regular.text).gamma_multiply(0.5)),
                                );
                            }
                        });
                    });
            });
        if undo {
            self.undo_tab_change();
        }
    }

    /// One `NotebookTab`, drawn like `NotebookTab::paintEvent`.
    fn tab_ui(
        &mut self,
        ui: &mut egui::Ui,
        tab: &TabInfo,
        rect: Rect,
        galley: std::sync::Arc<egui::Galley>,
        style: &TabStyleInfo,
        events: &mut Vec<Event>,
    ) -> egui::Response {
        let theme = &self.theme.tabs;
        let location = style.location;
        let colors = if tab.selected {
            theme.selected
        } else {
            match tab.highlight {
                HighlightState::Highlighted => theme.highlighted,
                HighlightState::NewMessage => theme.new_message,
                HighlightState::None => theme.regular,
            }
        };
        // A group holding the selected tab still shows its other tabs'
        // unread state in its text.
        let text_color = rgba(match tab.highlight {
            HighlightState::Highlighted if tab.is_group => theme.highlighted.text,
            HighlightState::NewMessage if tab.is_group => theme.new_message.text,
            _ => colors.text,
        });
        let divider: f32 = if style.compact { 1.5 } else { 1.0 };
        let response = ui.interact(
            rect,
            ui.scope_id().with(("notebook-tab", tab.uid)),
            Sense::click_and_drag(),
        );
        let hovered = response.contains_pointer();

        // getXRect.
        let x_size: f32 = 16.0;
        let reducer = if style.compact { 4.0 } else { 0.0 };
        let center_adjustment = if location == TabLocation::Top {
            (x_size / 3.0).floor()
        } else {
            (x_size / 2.0).floor()
        };
        let mut x_rect = Rect::from_min_size(
            pos2(
                rect.right() - 1.0 - (20.0 - reducer),
                rect.top() + ((rect.height() - 1.0) / 2.0).floor() - center_adjustment,
            ),
            vec2(x_size, x_size),
        );
        if tab.selected {
            x_rect = translate_for(x_rect, location, 1.0);
        }
        let draw_x = style.show_x && !tab.is_group && (hovered || tab.selected);
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let over_x = draw_x && pointer.is_some_and(|p| x_rect.contains(p));

        // mousePressEvent: a press selects the tab and starts a drag.
        if response.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
            self.notebook.pressed_x = over_x.then_some(tab.uid);
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            let dragged = match &tab.group {
                Some(name) if tab.is_group => Dragged::Group(name.clone()),
                _ => Dragged::Tab(tab.uid),
            };
            self.notebook.dragging = Some((dragged, rect.size()));
        }
        // mouseReleaseEvent: pressing and releasing on the X asks to close
        // the tab.
        if ui.input(|i| i.pointer.primary_released())
            && self.notebook.pressed_x == Some(tab.uid)
            && over_x
        {
            events.push(Event::Close(tab.uid));
        }

        let painter = ui.painter_at(rect);
        // The unselected tab sits back from the page by a pixel.
        let offset = if tab.selected { 0.0 } else { 1.0 };
        let bg_rect = match location {
            TabLocation::Top => rect.with_min_y(rect.top() + offset),
            TabLocation::Left => rect.with_min_x(rect.left() + offset),
            TabLocation::Right => rect.with_max_x(rect.right() - offset),
            TabLocation::Bottom => rect.with_max_y(rect.bottom() - offset),
        };
        painter.rect_filled(
            bg_rect,
            0.0,
            rgba(if hovered && !tab.selected {
                colors.hover_background(self.theme.is_light)
            } else if style.focused {
                colors.backgrounds.regular
            } else {
                colors.backgrounds.unfocused
            }),
        );
        let line = if let Some(group) = tab.group.as_deref() {
            // Each group has its own color.
            tab_groups::group_color(&style.group_colors, group)
        } else if hovered {
            colors.line.hover
        } else if style.focused {
            colors.line.regular
        } else {
            colors.line.unfocused
        };
        let t = if tab.selected { 2.0 } else { 1.0 };
        let line_rect = match location {
            TabLocation::Top => bg_rect.with_max_y(bg_rect.top() + t),
            TabLocation::Left => bg_rect.with_max_x(bg_rect.left() + t),
            TabLocation::Right => bg_rect.with_min_x(bg_rect.right() - t),
            TabLocation::Bottom => bg_rect.with_min_y(bg_rect.bottom() - t),
        };
        painter.rect_filled(line_rect, 0.0, rgba(line));

        // The live indicator: live wins over rerun.
        if style.show_live && (tab.live.live || tab.live.rerun) {
            let color = if tab.live.live {
                theme.live_indicator
            } else {
                theme.rerun_indicator
            };
            let dot = translate_for(
                Rect::from_min_size(pos2(rect.right() - 7.0, rect.top() + 4.0), vec2(4.0, 4.0)),
                location,
                if tab.selected { 0.0 } else { -1.0 },
            );
            painter.circle_filled(dot.center(), 2.0, rgba(color));
        }

        // The title: centered, or left-aligned and cut when too long.
        let text_offset = (4.0 / divider).floor();
        let mut text_rect = translate_for(
            Rect::from_min_max(
                pos2(rect.left() + text_offset, rect.top()),
                pos2(rect.right() - text_offset, rect.top() + TAB_HEIGHT),
            ),
            location,
            if tab.selected { -1.0 } else { -2.0 },
        );
        if draw_x {
            text_rect.max.x -= TAB_HEIGHT / 2.0;
        }
        let x = if galley.size().x > text_rect.width() {
            text_rect.left()
        } else {
            text_rect.center().x - galley.size().x / 2.0
        };
        let y = text_rect.center().y - galley.size().y / 2.0;
        painter
            .with_clip_rect(text_rect.intersect(rect))
            .galley(pos2(x, y), galley, text_color);

        if draw_x {
            if over_x {
                let shade = Color32::from_black_alpha(64);
                painter.rect_filled(x_rect, 0.0, shade);
                if self.notebook.pressed_x == Some(tab.uid)
                    && ui.input(|i| i.pointer.primary_down())
                {
                    painter.rect_filled(x_rect, 0.0, shade);
                }
            }
            let a = 4.0;
            let stroke = Stroke::new(1.0, text_color);
            painter.line_segment(
                [
                    x_rect.left_top() + vec2(a, a),
                    x_rect.right_bottom() - vec2(a, a),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    x_rect.right_top() + vec2(-a, a),
                    x_rect.left_bottom() + vec2(a, -a),
                ],
                stroke,
            );
        }
        response
    }

    fn tab_event(&mut self, event: Event) {
        match event {
            Event::Select(i) => self.select_tab(i),
            Event::Rename(uid) => {
                if let Some(tab) = self.tab_by_uid(uid) {
                    self.notebook.rename = Some(Rename {
                        target: RenameTarget::Tab(uid),
                        text: tab.custom_title.clone().unwrap_or_default(),
                        placeholder: tab.splits.title(),
                        focus: true,
                    });
                }
            }
            Event::SetGroup(uid, group) => self.set_picks_group(uid, group),
            Event::NewGroup(uid) => {
                let name = tab_groups::new_group_name(&self.window().tabs);
                self.notebook.rename = Some(Rename {
                    target: RenameTarget::NewGroup(uid),
                    text: name.clone(),
                    placeholder: name,
                    focus: true,
                });
            }
            Event::RenameGroup(name) => {
                self.notebook.rename = Some(Rename {
                    target: RenameTarget::Group(name.clone()),
                    text: name.clone(),
                    placeholder: name,
                    focus: true,
                });
            }
            Event::GroupColor(name, color) => {
                let saved = self.session.settings.get(&keys::TAB_GROUP_COLORS);
                let new = tab_groups::with_group_color(&saved, &name, color);
                self.session.settings.set(&keys::TAB_GROUP_COLORS, new);
            }
            Event::TogglePin(uid) => {
                if let Some(index) = self.tab_index_of(uid) {
                    let tab = &mut self.window_mut().tabs[index];
                    tab.pinned = !tab.pinned;
                    if tab.pinned {
                        if let Some(g) = tab.group.clone() {
                            self.notebook.collapsed.remove(&g);
                        }
                        self.select_tab(index);
                    }
                }
            }
            Event::Unpin(name) => {
                for tab in &mut self.window_mut().tabs {
                    if tab.group.as_deref() == Some(name.as_str()) {
                        tab.pinned = false;
                    }
                }
            }
            Event::Ungroup(name) => {
                tab_groups::ungroup(&mut self.window_mut().tabs, &name);
                self.notebook.expanded.remove(&name);
            }
            Event::Expand(name, open) => {
                if open {
                    self.notebook.expanded.insert(name);
                } else {
                    self.notebook.expanded.remove(&name);
                }
            }
            Event::CloseGroup(name) => {
                self.notebook.confirm = Some(Confirm {
                    title: "Close Group".to_owned(),
                    text: format!(
                        "Are you sure you want to close all tabs in the group \"{name}\"?"
                    ),
                    close: Close::Group(name),
                });
            }
            Event::Close(uid) => {
                self.notebook.confirm = Some(Confirm {
                    title: "Remove this tab".to_owned(),
                    text: "Are you sure that you want to remove this tab?".to_owned(),
                    close: Close::One(uid),
                });
            }
            Event::CloseNow(uid) => {
                if let Some(i) = self.tab_index_of(uid) {
                    self.close_tab(i);
                }
            }
            Event::CloseMany(uid, scope) => {
                let vertical =
                    tab_location(self.session.settings.get(&keys::TAB_DIRECTION)).is_vertical();
                let (title, text) = scope.texts(vertical);
                self.notebook.confirm = Some(Confirm {
                    title,
                    text,
                    close: Close::Many(uid, scope),
                });
            }
            Event::Together(name) => self.view_group_together(&name),
            Event::TogetherPicks(uid) => self.view_picks_together(uid),
            Event::Duplicate(uid) => self.duplicate_tab(uid),
            Event::Popup(uid) => self.popup_tab(uid),
            Event::Highlights(uid, on) => {
                if let Some(tab) = self.tab_by_uid_mut(uid) {
                    tab.highlights_enabled = on;
                }
            }
            Event::AlwaysShow(uid, on) => {
                if let Some(tab) = self.tab_by_uid_mut(uid) {
                    tab.always_show = on;
                }
            }
            Event::Visibility(choice) => self.set_tab_visibility(choice),
            Event::Lock(on) => self.session.settings.set(&keys::LOCK_NOTEBOOK_LAYOUT, on),
            Event::TopMost(on) => self.session.settings.set(&keys::WINDOW_TOP_MOST, on),
            Event::Sort => {
                // The menu entry is disabled while the layout is locked.
                if !self.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT) {
                    nb::sort_alphabetically(&mut self.window_mut().tabs);
                }
            }
            Event::Add => self.new_tab(),
            Event::Settings => self.open_settings(Preference::None),
            Event::StreamerModeSettings => self.open_settings(Preference::StreamerMode),
        }
    }

    fn tab_by_uid(&self, uid: u64) -> Option<&Tab> {
        self.window().tabs.iter().find(|t| t.uid.0 == uid)
    }

    fn tab_by_uid_mut(&mut self, uid: u64) -> Option<&mut Tab> {
        self.window_mut().tabs.iter_mut().find(|t| t.uid.0 == uid)
    }

    /// `Notebook::rearrangePage`: does nothing while the layout is locked.
    fn rearrange_tab(&mut self, from: usize, to: usize) {
        if self.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT) {
            return;
        }
        nb::move_item(&mut self.window_mut().tabs, from, to);
    }

    /// `Notebook::duplicatePage`: a copy right after the tab, not
    /// selected, with the same highlight state.
    /// "View Selected Tabs Side by Side": a tab with the Ctrl+click picks
    /// (`uid` among them) side by side.
    fn view_picks_together(&mut self, uid: u64) {
        let picks = self.multi_with(uid).unwrap_or_else(|| vec![uid]);
        self.notebook.multi = None;
        let mut tabs = std::mem::take(&mut self.window_mut().tabs);
        let at = tab_groups::view_picks_together(&mut tabs, &picks, &mut self.session.ids);
        self.window_mut().tabs = tabs;
        if let Some(at) = at {
            self.sync_channels();
            self.select_tab(at);
        }
    }

    /// "View Together": a tab with every chat of the group side by side.
    fn view_group_together(&mut self, name: &str) {
        let mut tabs = std::mem::take(&mut self.window_mut().tabs);
        let at = tab_groups::view_together(&mut tabs, name, &mut self.session.ids);
        self.window_mut().tabs = tabs;
        if let Some(at) = at {
            self.sync_channels();
            self.select_tab(at);
        }
    }

    fn duplicate_tab(&mut self, uid: u64) {
        let Some(index) = self.tab_index_of(uid) else {
            return;
        };
        let original = self.window().tabs[index].clone();
        let copy = nb::duplicate(&original, &mut self.session.ids);
        let new_uid = copy.uid.0;
        self.window_mut().tabs.insert(index + 1, copy);
        self.tab_highlights.copy_tab(uid, new_uid);
        self.sync_channels();
    }

    /// `Notebook::removePage`: picks the tab to select first, like a web
    /// browser (the next visible tab, else the previous one).
    pub(super) fn close_tab(&mut self, index: usize) {
        if index >= self.window().tabs.len() {
            return;
        }
        let visible = self.visible_tabs();
        let was_selected = self.window().tabs[index].selected;
        let next = nb::selection_after_remove(&visible, index);
        let uid = self.window_mut().tabs.remove(index).uid.0;
        // A group left with one tab ends.
        tab_groups::dissolve_lone_groups(&mut self.window_mut().tabs);
        self.tab_history.remove_page(uid);
        let window = self.window_mut();
        // The Rust layout always keeps one tab.
        if window.tabs.is_empty() {
            window.tabs.push(Tab::new(SplitTree::default()));
        }
        if was_selected {
            let next = next.unwrap_or(0);
            for (i, tab) in window.tabs.iter_mut().enumerate() {
                tab.selected = i == next;
            }
            self.focused = window.tabs[next].splits.splits().first().map(|s| s.id);
        }
        self.sync_channels();
    }

    /// "Close Multiple Tabs".
    fn close_tabs(&mut self, uid: u64, scope: CloseScope) {
        let Some(index) = self.tab_index_of(uid) else {
            return;
        };
        let visible = self.visible_tabs();
        // Highest index first, so the others keep their places.
        for i in nb::tabs_to_close(&visible, index, scope) {
            self.close_tab(i);
        }
    }

    /// The `moveTab` hotkey.
    pub(super) fn move_selected_tab(&mut self, arg: Option<&str>) {
        let Some(arg) = arg else {
            tracing::warn!(
                "moveTab shortcut called without arguments. Takes only one argument: new index (number, \"next\" or \"previous\")"
            );
            return;
        };
        let selected = self.selected_tab_index();
        match nb::move_target(selected, self.window().tabs.len(), arg) {
            Ok(Some(to)) => self.rearrange_tab(selected, to),
            Ok(None) => {}
            Err(err) => tracing::warn!("{err}"),
        }
    }

    /// The `removeTab` hotkey: closes the selected tab without asking.
    pub(super) fn remove_selected_tab(&mut self) {
        self.close_tab(self.selected_tab_index());
    }

    /// The rename or close dialog is open: like Qt's modal dialogs, it
    /// keeps hotkeys from the window.
    pub(super) fn notebook_modal_open(&self) -> bool {
        self.notebook.rename.is_some()
            || self.notebook.confirm.is_some()
            || self.notebook.hidden_info
    }

    /// The rename and close-confirmation dialogs.
    pub(super) fn notebook_dialogs_ui(&mut self, ctx: &egui::Context) {
        if self.notebook.hidden_info {
            self.hidden_tabs_info_ui(ctx);
        }
        if let Some(rename) = &mut self.notebook.rename {
            let mut done = None;
            let modal = egui::Modal::new(egui::Id::unique("rename-tab")).show(ctx, |ui| {
                ui.set_min_width(250.0);
                ui.heading(rename.target.title());
                ui.label("Name:");
                let edit = egui::TextEdit::singleline(&mut rename.text)
                    .hint_text(rename.placeholder.as_str())
                    .desired_width(250.0);
                let mut output = edit.show(ui);
                if rename.focus {
                    rename.focus = false;
                    output.response.request_focus();
                    // `selectAll`.
                    let all = egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(rename.text.chars().count()),
                    );
                    output.state.cursor.set_char_range(Some(all));
                    output.state.store(ui.ctx(), output.response.id);
                }
                let enter =
                    output.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() || enter {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
            if modal.should_close() && done.is_none() {
                done = Some(false);
            }
            if let Some(accepted) = done {
                let rename = self.notebook.rename.take().expect("open above");
                if accepted {
                    match rename.target {
                        RenameTarget::Tab(uid) => {
                            if let Some(tab) = self.tab_by_uid_mut(uid) {
                                tab.custom_title = nb::renamed_title(&rename.text);
                            }
                        }
                        RenameTarget::Group(from) => {
                            if tab_groups::rename_group(
                                &mut self.window_mut().tabs,
                                &from,
                                &rename.text,
                            ) {
                                let saved = self.session.settings.get(&keys::TAB_GROUP_COLORS);
                                let new =
                                    tab_groups::rename_group_color(&saved, &from, &rename.text);
                                self.session.settings.set(&keys::TAB_GROUP_COLORS, new);
                                if self.notebook.expanded.remove(&from) {
                                    let to = rename.text.trim().to_owned();
                                    self.notebook.expanded.insert(to);
                                }
                            }
                        }
                        RenameTarget::NewGroup(uid) => {
                            let name = rename.text.trim();
                            let name = if name.is_empty() {
                                rename.placeholder.as_str()
                            } else {
                                name
                            };
                            let name = name.to_owned();
                            self.set_picks_group(uid, Some(name));
                        }
                    }
                }
            }
        }

        if let Some(confirm) = &self.notebook.confirm {
            let mut done = None;
            let modal = egui::Modal::new(egui::Id::unique("close-tabs")).show(ctx, |ui| {
                ui.heading(confirm.title.as_str());
                ui.label(confirm.text.as_str());
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    // Yes is the default button.
                    if ui.button("Yes").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
            if modal.should_close() && done.is_none() {
                done = Some(false);
            }
            if let Some(yes) = done {
                let confirm = self.notebook.confirm.take().expect("open above");
                if yes {
                    match confirm.close {
                        Close::One(uid) => {
                            if let Some(i) = self.tab_index_of(uid) {
                                self.close_tab(i);
                            }
                        }
                        Close::Many(uid, scope) => self.close_tabs(uid, scope),
                        Close::Group(name) => {
                            // Only the tabs the group shows, like "Close
                            // Multiple Tabs". Highest index first, so the
                            // others keep their places.
                            let visible = self.visible_tabs();
                            for i in tab_groups::members_descending(&self.window().tabs, &name) {
                                if visible[i] {
                                    self.close_tab(i);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

impl ChatterinoApp {
    /// `SplitNotebook::showTabVisibilityInfoPopup`.
    fn hidden_tabs_info_ui(&mut self, ctx: &egui::Context) {
        let mut sequence = String::new();
        for args in [&[][..], &["toggle"], &["on"]] {
            sequence = self
                .hotkeys
                .display_sequence(Category::Window, "setTabVisibility", Some(args))
                .to_string();
            if !sequence.is_empty() {
                break;
            }
        }
        let hotkey_info = if sequence.is_empty() {
            "(currently unbound)".to_owned()
        } else {
            format!("({sequence})")
        };
        let mut done = None;
        let modal = egui::Modal::new(egui::Id::unique("hidden-tabs")).show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.heading("Rusterino - hidden tabs");
            ui.label("You've just hidden your tabs.");
            ui.label(format!(
                "You can toggle tabs by using the keyboard shortcut {hotkey_info} or right-clicking the tab area and selecting \"Toggle visibility of tabs\"."
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                // Ok is the default button.
                if ui.button("OK").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    done = Some(false);
                }
                if ui.button("Don't show again").clicked() {
                    done = Some(true);
                }
            });
        });
        if modal.should_close() && done.is_none() {
            done = Some(false);
        }
        if let Some(dont_show) = done {
            self.notebook.hidden_info = false;
            if dont_show {
                self.session
                    .settings
                    .set(&keys::INFORM_ON_TAB_VISIBILITY_TOGGLE, false);
            }
        }
    }
}

struct TabStyleInfo {
    location: TabLocation,
    show_x: bool,
    show_live: bool,
    compact: bool,
    focused: bool,
    font: egui::FontId,
    /// The colors chosen for tab groups (the setting's JSON).
    group_colors: String,
}

/// The tab's right-click menu (`NotebookTab::NotebookTab`).
fn tab_menu_ui(
    ui: &mut egui::Ui,
    tab: &TabInfo,
    index: usize,
    visible: &[bool],
    menu: &MenuInfo,
    events: &mut Vec<Event>,
) {
    if ui.button("Rename Tab…").clicked() {
        events.push(Event::Rename(tab.uid));
        ui.close();
    }
    if ui
        .add(egui::Button::new("Close Tab").shortcut_text(menu.close_shortcut.as_str()))
        .clicked()
    {
        events.push(Event::CloseNow(tab.uid));
        ui.close();
    }
    let many = visible.iter().filter(|v| **v).count() > 1;
    ui.add_enabled_ui(many, |ui| {
        ui.menu_button("Close Multiple Tabs", |ui| {
            for scope in [
                CloseScope::AllVisible,
                CloseScope::Before,
                CloseScope::After,
                CloseScope::Others,
            ] {
                let (label, _) = scope.texts(menu.vertical);
                let enabled = nb::close_scope_enabled(visible, index, scope);
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    events.push(Event::CloseMany(tab.uid, scope));
                    ui.close();
                }
            }
        });
    });
    if ui
        .add(egui::Button::new("Popup Tab").shortcut_text(menu.popup_shortcut.as_str()))
        .clicked()
    {
        events.push(Event::Popup(tab.uid));
        ui.close();
    }
    if ui.button("Duplicate Tab").clicked() {
        events.push(Event::Duplicate(tab.uid));
        ui.close();
    }
    if tab.picks > 1 && ui.button("View Selected Tabs Side by Side").clicked() {
        events.push(Event::TogetherPicks(tab.uid));
        ui.close();
    }
    if tab.picks > 1 {
        let label = format!("Remove {} Chats from Groups", tab.picks);
        if tab.picks_grouped && ui.button(label).clicked() {
            events.push(Event::SetGroup(tab.uid, None));
            ui.close();
        }
    } else if tab.group.is_some() && ui.button("Remove from Group").clicked() {
        events.push(Event::SetGroup(tab.uid, None));
        ui.close();
    }
    group_submenu_ui(ui, tab, menu, events);
    let mut highlights = tab.highlights_enabled;
    if ui
        .checkbox(&mut highlights, "Mark Tab as Unread on New Messages")
        .clicked()
    {
        events.push(Event::Highlights(tab.uid, highlights));
        ui.close();
    }
    let mut always_show = tab.always_show;
    if ui
        .checkbox(&mut always_show, "Show tab while offline")
        .on_hover_text("Show the tab while offline even if \"Only show live tabs\" is selected")
        .clicked()
    {
        events.push(Event::AlwaysShow(tab.uid, always_show));
        ui.close();
    }
    ui.separator();
    notebook_menu_ui(ui, menu, events);
}

/// `SplitNotebook::addNotebookActionsToMenu`.
fn notebook_menu_ui(ui: &mut egui::Ui, menu: &MenuInfo, events: &mut Vec<Event>) {
    let mut locked = menu.locked;
    if ui.checkbox(&mut locked, "Lock Tab Layout").clicked() {
        events.push(Event::Lock(locked));
        ui.close();
    }
    let mut top_most = menu.top_most;
    if ui.checkbox(&mut top_most, "Top most window").clicked() {
        events.push(Event::TopMost(top_most));
        ui.close();
    }
    if ui
        .add_enabled(!menu.locked, egui::Button::new("Sort Tabs Alphabetically"))
        .clicked()
    {
        events.push(Event::Sort);
        ui.close();
    }
    ui.menu_button("Tab visibility", |ui| {
        let entries = [
            ("Show all tabs", VisibilityChoice::All, Visibility::All),
            (
                "Only show live tabs",
                VisibilityChoice::LiveOnly,
                Visibility::LiveOnly,
            ),
            (
                "Hide all tabs",
                VisibilityChoice::Hidden,
                Visibility::Hidden,
            ),
        ];
        for ((label, choice, state), shortcut) in
            entries.into_iter().zip(&menu.visibility_shortcuts)
        {
            let mut on = menu.visibility == state;
            let response = ui.checkbox(&mut on, label);
            let response = if shortcut.is_empty() {
                response
            } else {
                response.on_hover_text(shortcut.as_str())
            };
            if response.clicked() {
                events.push(Event::Visibility(choice));
                ui.close();
            }
        }
    });
}

fn tab_location(location: NotebookTabLocation) -> TabLocation {
    match location {
        NotebookTabLocation::Top => TabLocation::Top,
        NotebookTabLocation::Left => TabLocation::Left,
        NotebookTabLocation::Right => TabLocation::Right,
        NotebookTabLocation::Bottom => TabLocation::Bottom,
    }
}

/// `translateRectForLocation`: moves a rect toward the page side by
/// `amount` (negative moves it away).
fn translate_for(rect: Rect, location: TabLocation, amount: f32) -> Rect {
    rect.translate(match location {
        TabLocation::Top => vec2(0.0, -amount),
        TabLocation::Left => vec2(-amount, 0.0),
        TabLocation::Right => vec2(amount, 0.0),
        TabLocation::Bottom => vec2(0.0, amount),
    })
}

/// The notebook's "+" button (`NotebookButton::Plus`).
fn add_button(
    ui: &mut egui::Ui,
    rect: Rect,
    tabs: &chatterino_core::theme::Tabs,
) -> egui::Response {
    let response = ui.interact(rect, ui.scope_id().with("notebook-add"), Sense::click());
    let painter = ui.painter_at(rect);
    let color = rgba(tabs.regular.text);
    if response.hovered() {
        painter.rect_filled(rect, 0.0, color.gamma_multiply(0.15));
    }
    let c = rect.center();
    let a = 6.0;
    let stroke = Stroke::new(1.0, color);
    painter.line_segment([pos2(c.x - a, c.y), pos2(c.x + a, c.y)], stroke);
    painter.line_segment([pos2(c.x, c.y - a), pos2(c.x, c.y + a)], stroke);
    response.on_hover_text("Add new tab")
}

/// The strip item of a tab group: its name (and the selected tab's title
/// when it holds the selected tab), the strongest highlight of its tabs,
/// and live when one of them is.
fn group_info(
    name: &str,
    members: &[usize],
    tabs: &[TabInfo],
    label: TabGroupLabel,
    pinned: Option<bool>,
) -> TabInfo {
    let selected = members.iter().find(|&&i| tabs[i].selected);
    // The selected tab's own state is cleared; the others' still show.
    let live_count = members.iter().filter(|&&i| tabs[i].live.live).count();
    let mut title = label.format(name, members.len(), live_count);
    // The arrow shows only while tabs are pinned: ◂ collapses them, ▸
    // shows them again.
    title = match pinned {
        Some(false) => title.replace(" ▾", " ◂"),
        Some(true) => title.replace(" ▾", " ▸"),
        None => title.replace(" ▾", ""),
    };
    TabInfo {
        uid: group_uid(name),
        title,
        selected: selected.is_some(),
        highlight: members
            .iter()
            .filter(|&&i| !tabs[i].selected)
            .map(|&i| tabs[i].highlight)
            .max()
            .unwrap_or_default(),
        // No live dot on a group: a big one almost always has a streamer live.
        live: LiveStatus::default(),
        highlights_enabled: true,
        always_show: false,
        pinned: false,
        group: Some(name.to_owned()),
        is_group: true,
        picks: 0,
        picks_grouped: false,
    }
}

/// The header of a group shown open in the strip: a click collapses it.
fn header_info(name: &str) -> TabInfo {
    TabInfo {
        uid: group_uid(name) ^ 1,
        title: format!("{name} ◂"),
        selected: false,
        highlight: HighlightState::None,
        live: LiveStatus::default(),
        highlights_enabled: true,
        always_show: false,
        pinned: false,
        group: Some(name.to_owned()),
        is_group: true,
        picks: 0,
        picks_grouped: false,
    }
}

/// An id for a group's strip item that no tab uses (tab uids count up
/// from zero).
fn group_uid(name: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish() | (1 << 63)
}

/// What a group's strip item needs.
struct GroupItem<'a> {
    name: &'a str,
    members: &'a [usize],
    info: &'a TabInfo,
    tabs: &'a [TabInfo],
    visible: &'a [bool],
    menu: &'a MenuInfo,
}

impl ChatterinoApp {
    /// A tab group's item: a click lists its tabs, a right click opens the
    /// group menu.
    #[allow(clippy::too_many_arguments)]
    fn group_ui(
        &mut self,
        ui: &mut egui::Ui,
        group: GroupItem,
        rect: Rect,
        galley: std::sync::Arc<egui::Galley>,
        style: &TabStyleInfo,
        events: &mut Vec<Event>,
    ) {
        let response = self.tab_ui(ui, group.info, rect, galley, style, events);
        // No hints while something is dragged: the drag says its own.
        let response = if self.notebook.dragging.is_none() {
            let pinned = group.members.iter().any(|&i| group.tabs[i].pinned);
            response.on_hover_text(tab_groups::group_item_hint(
                group.name,
                group.members.len(),
                pinned,
            ))
        } else {
            response
        };
        let rename_on_click = !self
            .session
            .settings
            .get(&keys::DISABLE_TAB_RENAMING_ON_CLICK);
        if response.double_clicked() && rename_on_click {
            events.push(Event::RenameGroup(group.name.to_owned()));
        }
        // A tab or group dragged over a group passes the whole group.
        if let Some(&first) = group.members.first() {
            self.drag_over(ui, rect, first, false, group.menu);
        }
        // Its own id: the context menu below closes popups with the default
        // id when the item is clicked.
        let popup_id = response.id.with("group-tabs");
        // The arrow (right end) collapses or shows the pinned tabs; the
        // name opens the list.
        let has_pins = group.members.iter().any(|&i| group.tabs[i].pinned);
        let on_arrow = response.clicked()
            && has_pins
            && ui
                .input(|i| i.pointer.interact_pos())
                .is_some_and(|p| p.x > rect.right() - 22.0);
        if on_arrow {
            let name = group.name.to_owned();
            if !self.notebook.collapsed.remove(&name) {
                self.notebook.collapsed.insert(name);
            }
        }
        let mut open = self.notebook.panel_open.as_deref() == Some(group.name);
        if on_arrow {
            open = false;
        } else if response.clicked() {
            open = !open;
        }
        if !on_arrow {
            let theme = self.theme.tabs;
            let window_bg = rgba(self.theme.window.background);
            egui::Popup::menu(&response)
                .id(popup_id)
                .open_bool(&mut open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    // The chats as rows styled like tabs.
                    let widest = group
                        .members
                        .iter()
                        .map(|&i| {
                            ui.painter()
                                .layout_no_wrap(
                                    group.tabs[i].title.clone(),
                                    style.font.clone(),
                                    Color32::PLACEHOLDER,
                                )
                                .size()
                                .x
                                + 40.0
                        })
                        .fold(0.0, f32::max);
                    let row_width = rect.width().max(260.0).max(widest.min(320.0));
                    ui.set_min_width(row_width);
                    ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
                    let pointer = ui.input(|i| i.pointer.latest_pos());
                    let press = ui.input(|i| i.pointer.press_origin());
                    let moving =
                        matches!((pointer, press), (Some(p), Some(o)) if p.distance(o) > 4.0);
                    let dragged = match &self.notebook.dragging {
                        Some((Dragged::Tab(uid), _)) => Some(*uid),
                        _ => None,
                    };
                    ui.vertical(|ui| {
                        for &i in group.members {
                            let tab = &group.tabs[i];
                            let colors = if tab.pinned {
                                theme.selected
                            } else {
                                match tab.highlight {
                                    HighlightState::Highlighted => theme.highlighted,
                                    HighlightState::NewMessage => theme.new_message,
                                    HighlightState::None => theme.regular,
                                }
                            };
                            let galley = ui.painter().layout_no_wrap(
                                tab.title.clone(),
                                style.font.clone(),
                                rgba(colors.text),
                            );
                            // The ghost is tab sized, not row wide.
                            let ghost = vec2((galley.size().x + 26.0).clamp(48.0, 180.0), 26.0);
                            let (chip, chip_response) = ui.allocate_exact_size(
                                vec2(row_width, 26.0),
                                Sense::click_and_drag(),
                            );
                            let chip_response = if dragged.is_none() {
                                chip_response.on_hover_text(tab_groups::panel_chat_hint(tab.pinned))
                            } else {
                                chip_response
                            };
                            let painter = ui.painter();
                            let bg = if chip_response.hovered() && !tab.pinned {
                                colors.backgrounds.hover
                            } else {
                                colors.backgrounds.regular
                            };
                            painter.rect_filled(chip, 3.0, rgba(bg));
                            let line = if tab.pinned {
                                theme.selected.line.regular
                            } else {
                                colors.line.regular
                            };
                            painter.rect_filled(chip.with_max_y(chip.top() + 2.0), 0.0, rgba(line));
                            painter.with_clip_rect(chip.shrink2(vec2(8.0, 0.0))).galley(
                                pos2(chip.left() + 10.0, chip.center().y - galley.size().y / 2.0),
                                galley,
                                Color32::PLACEHOLDER,
                            );
                            if style.show_live && (tab.live.live || tab.live.rerun) {
                                let color = if tab.live.live {
                                    theme.live_indicator
                                } else {
                                    theme.rerun_indicator
                                };
                                painter.circle_filled(
                                    pos2(chip.right() - 11.0, chip.center().y),
                                    3.0,
                                    rgba(color),
                                );
                            }
                            // The chat being dragged fades.
                            if moving && dragged == Some(tab.uid) {
                                painter.rect_filled(chip, 3.0, window_bg.gamma_multiply(0.65));
                            }
                            if chip_response.drag_started_by(egui::PointerButton::Primary) {
                                self.notebook.dragging = Some((Dragged::Tab(tab.uid), ghost));
                                self.notebook.from_panel = true;
                            }
                            // Ctrl+click picks chats here too.
                            let ctrl = ui.input(|i| i.modifiers.command);
                            if chip_response.clicked() && ctrl {
                                self.toggle_multi(tab.uid);
                            } else if chip_response.clicked() {
                                if !self.in_multi(tab.uid) {
                                    self.notebook.multi = None;
                                }
                                events.push(Event::TogglePin(tab.uid));
                            }
                            if self.in_multi(tab.uid) {
                                let accent = rgba(theme.selected.line.regular);
                                let painter = ui.painter();
                                painter.rect_filled(chip, 3.0, accent.gamma_multiply(0.15));
                                painter.rect_stroke(
                                    chip,
                                    3.0,
                                    egui::Stroke::new(2.0, accent),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            // Where a drag over this chat lands: within its
                            // own group above or below it, from elsewhere
                            // into the group.
                            if let (Some(from), Some(p)) = (dragged, pointer)
                                && from != tab.uid
                                && chip.contains(p)
                            {
                                let same = group
                                    .tabs
                                    .iter()
                                    .any(|t| t.uid == from && t.group == tab.group);
                                let drop = if same {
                                    tab_groups::Drop::Insert {
                                        target: i,
                                        after: p.y >= chip.center().y,
                                    }
                                } else {
                                    tab_groups::Drop::Merge(i)
                                };
                                self.notebook.drop = Some((drop, chip));
                            }
                            // Above the panel, which a click inside raises.
                            let menu = egui::Popup::context_menu(&chip_response).show(|ui| {
                                tab_menu_ui(ui, tab, i, group.visible, group.menu, events);
                            });
                            if let Some(menu) = menu {
                                ui.ctx().move_to_top(menu.response.layer_id);
                            }
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if group.members.iter().any(|&i| group.tabs[i].pinned)
                            && ui.button("Collapse group").clicked()
                        {
                            events.push(Event::Unpin(group.name.to_owned()));
                        }
                        if ui.button("Side by side").clicked() {
                            events.push(Event::Together(group.name.to_owned()));
                            ui.close();
                        }
                        if ui.button("Show tabs in the tab bar").clicked() {
                            events.push(Event::Expand(group.name.to_owned(), true));
                            ui.close();
                        }
                    });
                    self.notebook.panel = Some((popup_id, ui.min_rect()));
                });
        }
        if open {
            self.notebook.panel_open = Some(group.name.to_owned());
        } else if self.notebook.panel_open.as_deref() == Some(group.name) {
            self.notebook.panel_open = None;
        }
        response.context_menu(|ui| group_menu_ui(ui, group.name, false, group.menu, events));
    }

    /// `NotebookTab::mouseMoveEvent`: works out where the dragged tab or
    /// group lands if let go over this item (`target` is a tab of it); the
    /// tabs stay put until then.
    fn drag_over(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        target: usize,
        is_tab: bool,
        menu: &MenuInfo,
    ) {
        let Some((dragged, _)) = &self.notebook.dragging else {
            return;
        };
        let Some(p) = ui.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        if menu.locked || !rect.contains(p) {
            return;
        }
        // Along the strip: left/right on a top or bottom bar, else up/down.
        let fraction = if rect.width() >= rect.height() {
            (p.x - rect.left()) / rect.width()
        } else {
            (p.y - rect.top()) / rect.height()
        };
        let tabs = &self.window().tabs;
        let Some(target_tab) = tabs.get(target) else {
            return;
        };
        let insert = tab_groups::Drop::Insert {
            target,
            after: fraction >= 0.5,
        };
        let drop = match dragged {
            Dragged::Tab(uid) => {
                let same_group = tabs
                    .iter()
                    .find(|t| t.uid.0 == *uid)
                    .is_some_and(|d| d.group.is_some() && d.group == target_tab.group);
                let shift = ui.input(|i| i.modifiers.shift);
                if target_tab.uid.0 == *uid {
                    None
                } else if (shift || tab_groups::in_middle(fraction)) && !(same_group && !is_tab) {
                    // The middle of a tab or group (or anywhere with Shift)
                    // groups; a tab's own group item doesn't.
                    (!same_group).then_some(tab_groups::Drop::Merge(target))
                } else {
                    Some(insert)
                }
            }
            Dragged::Group(name) => {
                (target_tab.group.as_deref() != Some(name.as_str())).then_some(insert)
            }
        };
        self.notebook.drop = drop.map(|d| (d, rect));
    }

    /// `set_tab_group` for the tab and, when it is one of several
    /// Ctrl+click picks, every other pick too (left to right).
    fn set_picks_group(&mut self, uid: u64, group: Option<String>) {
        let Some(mut picks) = self.multi_with(uid) else {
            self.set_tab_group(uid, group);
            return;
        };
        let tabs = &self.window().tabs;
        picks.sort_by_key(|&p| tabs.iter().position(|t| t.uid.0 == p));
        self.notebook.multi = None;
        for pick in picks {
            self.set_tab_group(pick, group.clone());
        }
    }

    /// Moves a tab into a group or out of it, keeping it selected.
    pub(super) fn set_tab_group(&mut self, uid: u64, group: Option<String>) {
        let Some(index) = self.tab_index_of(uid) else {
            return;
        };
        // A locked layout keeps the tab where it is.
        if self.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT) {
            self.window_mut().tabs[index].group = group;
            tab_groups::dissolve_lone_groups(&mut self.window_mut().tabs);
            return;
        }
        tab_groups::set_group(&mut self.window_mut().tabs, index, group);
    }
}

/// A group's right-click menu, on its strip item or its open header.
fn group_menu_ui(
    ui: &mut egui::Ui,
    name: &str,
    expanded: bool,
    menu: &MenuInfo,
    events: &mut Vec<Event>,
) {
    let (label, open) = if expanded {
        ("Collapse Group", false)
    } else {
        ("Show Tabs in Tab Bar", true)
    };
    if ui.button(label).clicked() {
        events.push(Event::Expand(name.to_owned(), open));
        ui.close();
    }
    if ui.button("View Together").clicked() {
        events.push(Event::Together(name.to_owned()));
        ui.close();
    }
    ui.menu_button("Group Color", |ui| {
        let chosen = tab_groups::chosen_color(&menu.group_colors, name);
        if ui
            .add_enabled(chosen.is_some(), egui::Button::new("Automatic"))
            .clicked()
        {
            events.push(Event::GroupColor(name.to_owned(), None));
            ui.close();
        }
        for (color, c4) in tab_groups::PALETTE {
            let text = egui::RichText::new(color).color(rgba(c4));
            if ui
                .add_enabled(chosen.as_deref() != Some(color), egui::Button::new(text))
                .clicked()
            {
                events.push(Event::GroupColor(name.to_owned(), Some(color)));
                ui.close();
            }
        }
    });
    if ui.button("Rename Group…").clicked() {
        events.push(Event::RenameGroup(name.to_owned()));
        ui.close();
    }
    if ui.button("Ungroup").clicked() {
        events.push(Event::Ungroup(name.to_owned()));
        ui.close();
    }
    if ui.button("Close Group").clicked() {
        events.push(Event::CloseGroup(name.to_owned()));
        ui.close();
    }
    ui.separator();
    notebook_menu_ui(ui, menu, events);
}

/// "Move to Group" in the tab menu.
fn group_submenu_ui(ui: &mut egui::Ui, tab: &TabInfo, menu: &MenuInfo, events: &mut Vec<Event>) {
    let title = match tab.picks {
        n if n > 1 => format!("Move {n} Chats to Group"),
        _ => "Move to Group".to_owned(),
    };
    ui.menu_button(title, |ui| {
        for name in &menu.groups {
            let current = tab.picks < 2 && tab.group.as_ref() == Some(name);
            if ui
                .add_enabled(!current, egui::Button::new(name.as_str()))
                .clicked()
            {
                events.push(Event::SetGroup(tab.uid, Some(name.clone())));
                ui.close();
            }
        }
        if !menu.groups.is_empty() {
            ui.separator();
        }
        if ui.button("New Group…").clicked() {
            events.push(Event::NewGroup(tab.uid));
            ui.close();
        }
        if ui
            .add_enabled(
                tab.group.is_some() || tab.picks_grouped,
                egui::Button::new("Remove from Group"),
            )
            .clicked()
        {
            events.push(Event::SetGroup(tab.uid, None));
            ui.close();
        }
    });
}
