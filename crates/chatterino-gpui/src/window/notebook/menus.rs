//! The tab bar's menus: a tab's right-click menu (`NotebookTab`'s
//! menu), the tab bar's own (`SplitNotebook::addNotebookActionsToMenu`),
//! a tab group's, and the list a click on a group opens; with what their
//! entries do.

use chatterino_core::notebook::{self as nb, CloseScope};
use chatterino_core::tab_groups;
use chatterino_session::tab_group_colors;
use chatterino_settings::enums::NotebookTabVisibility;
use chatterino_settings::keys;
use gpui::{Context, Pixels, Point};

use super::super::confirm::{button, cancel};
use super::super::manage::PromptKind;
use super::super::menu::MenuEntry;
use super::{ChatWindow, group_name_of, group_uid_of, tab_location};

/// "Tab visibility": what the entries pick.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum VisibilityChoice {
    All,
    LiveOnly,
    Hidden,
}

impl ChatWindow {
    /// The tab group whose strip item has this uid, in the current
    /// window.
    pub(in crate::window) fn group_name(&self, group: u64) -> Option<String> {
        group_name_of(group, &self.window().tabs)
    }

    fn tab_uid_index(&self, uid: u64) -> Option<usize> {
        self.window().tabs.iter().position(|t| t.uid.0 == uid)
    }

    /// Which of the current window's tabs the strip shows (the selected
    /// one always).
    pub(in crate::window) fn visible_tabs(&self) -> Vec<bool> {
        let visibility = self.filter_visibility();
        self.tab_infos()
            .iter()
            .map(|t| nb::is_tab_shown(visibility, t.selected, t.always_show, t.live.live))
            .collect()
    }

    /// Right click on a tab.
    pub(super) fn open_tab_menu(&mut self, uid: u64, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(index) = self.tab_uid_index(uid) else {
            return;
        };
        let mut entries = self.tab_menu(index, false);
        entries.push(MenuEntry::Separator);
        entries.extend(self.notebook_menu());
        self.open_menu(at, entries, cx);
    }

    /// Right click between the tabs.
    pub(super) fn open_notebook_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let entries = self.notebook_menu();
        self.open_menu(at, entries, cx);
    }

    /// Right click on a group's strip item, or its open header.
    pub(super) fn open_group_menu(
        &mut self,
        name: &str,
        expanded: bool,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let mut entries = self.group_menu(name, expanded);
        entries.push(MenuEntry::Separator);
        entries.extend(self.notebook_menu());
        self.open_menu(at, entries, cx);
    }

    /// The tab at `index`'s own entries. `flat` (as a submenu, which
    /// can't hold submenus) puts the submenus' entries inline.
    fn tab_menu(&self, index: usize, flat: bool) -> Vec<MenuEntry> {
        let tab = &self.window().tabs[index];
        let uid = tab.uid.0;
        let visible = self.visible_tabs();
        let vertical = self
            .look
            .tab_location()
            .unwrap_or_else(|| tab_location(self.session.settings.get(&keys::TAB_DIRECTION)))
            .is_vertical();
        let many = visible.iter().filter(|v| **v).count() > 1;
        let close_many: Vec<MenuEntry> = [
            CloseScope::AllVisible,
            CloseScope::Before,
            CloseScope::After,
            CloseScope::Others,
        ]
        .into_iter()
        .map(|scope| {
            let (label, _) = scope.texts(vertical);
            MenuEntry::item(label, move |this, cx| this.ask_close_tabs(uid, scope, cx))
                .enabled(nb::close_scope_enabled(&visible, index, scope))
        })
        .collect();
        let (highlights, always_show) = (tab.highlights_enabled, tab.always_show);
        let close_many = if flat {
            close_many
        } else {
            vec![MenuEntry::submenu("Close Multiple Tabs", close_many).enabled(many)]
        };
        let groups = if flat {
            let mut entries = vec![MenuEntry::Separator];
            entries.extend(self.group_entries(uid));
            entries.push(MenuEntry::Separator);
            entries
        } else {
            let mut entries = Vec::new();
            let picks = self.picks_for(uid);
            let grouped = picks.iter().any(|&p| {
                let tabs = &self.window().tabs;
                tabs.iter().any(|t| t.uid.0 == p && t.group.is_some())
            });
            let picks = picks.len();
            if picks > 1 {
                if grouped {
                    entries.push(MenuEntry::item(
                        format!("Remove {picks} Chats from Groups"),
                        move |this, cx| this.set_picks_group(uid, None, cx),
                    ));
                }
                entries.push(MenuEntry::submenu(
                    format!("Move {picks} Chats to Group"),
                    self.group_entries(uid),
                ));
            } else {
                if tab.group.is_some() {
                    entries.push(MenuEntry::item("Remove from Group", move |this, cx| {
                        this.set_tab_group(uid, None, cx);
                    }));
                }
                entries.push(MenuEntry::submenu("Move to Group", self.group_entries(uid)));
            }
            entries
        };
        let mut entries = vec![
            MenuEntry::item("Rename Tab…", move |this, cx| {
                if let Some(index) = this.tab_uid_index(uid) {
                    this.open_prompt(PromptKind::RenameTab(index), cx);
                }
            }),
            MenuEntry::item("Close Tab", move |this, cx| {
                if let Some(index) = this.tab_uid_index(uid) {
                    this.close_tab(index, cx);
                }
            }),
        ];
        entries.extend(
            close_many
                .into_iter()
                .map(|e| if many { e } else { e.enabled(false) }),
        );
        entries.extend([
            MenuEntry::item("Popup Tab", move |this, cx| {
                if let Some(index) = this.tab_uid_index(uid) {
                    this.popup_tab_window(index);
                    cx.notify();
                }
            }),
            MenuEntry::item("Duplicate Tab", move |this, cx| this.duplicate_tab(uid, cx)),
        ]);
        if self.picks_for(uid).len() > 1 {
            entries.push(MenuEntry::item(
                "View Selected Tabs Side by Side",
                move |this, cx| this.view_picks_together(uid, cx),
            ));
        }
        entries.extend(groups);
        entries.extend([
            MenuEntry::item("Mark Tab as Unread on New Messages", move |this, cx| {
                this.set_tab_flag(uid, cx, |tab| tab.highlights_enabled = !highlights);
            })
            .checked(highlights),
            MenuEntry::item("Show tab while offline", move |this, cx| {
                this.set_tab_flag(uid, cx, |tab| tab.always_show = !always_show);
            })
            .checked(always_show),
        ]);
        entries
    }

    /// "Move to Group": the other groups, then a new one, then out. When
    /// the tab is one of several Ctrl+click picks, every pick moves.
    fn group_entries(&self, uid: u64) -> Vec<MenuEntry> {
        let tabs = &self.window().tabs;
        let picks = self.picks_for(uid);
        let groups: Vec<Option<String>> = picks
            .iter()
            .map(|&p| {
                tabs.iter()
                    .find(|t| t.uid.0 == p)
                    .and_then(|t| t.group.clone())
            })
            .collect();
        // The one group all of them are already in, if any.
        let current = match groups.first() {
            Some(first) if groups.iter().all(|g| g == first) => first.clone(),
            _ => None,
        };
        let any_grouped = groups.iter().any(Option::is_some);
        let names = tab_groups::group_names(tabs);
        let mut entries: Vec<MenuEntry> = names
            .iter()
            .map(|name| {
                let group = name.clone();
                MenuEntry::item(name.clone(), move |this, cx| {
                    this.set_picks_group(uid, Some(group.clone()), cx);
                })
                .enabled(current.as_ref() != Some(name))
            })
            .collect();
        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        entries.push(MenuEntry::item("New Group…", move |this, cx| {
            this.open_prompt(PromptKind::NewGroup(uid), cx);
        }));
        entries.push(
            MenuEntry::item("Remove from Group", move |this, cx| {
                this.set_picks_group(uid, None, cx);
            })
            .enabled(any_grouped),
        );
        entries
    }

    /// `SplitNotebook::addNotebookActionsToMenu`.
    fn notebook_menu(&self) -> Vec<MenuEntry> {
        let settings = &self.session.settings;
        let locked = settings.get(&keys::LOCK_NOTEBOOK_LAYOUT);
        let top_most = settings.get(&keys::WINDOW_TOP_MOST);
        let shown = if self.tabs_hidden() {
            VisibilityChoice::Hidden
        } else if settings.get(&keys::TAB_VISIBILITY) == NotebookTabVisibility::LiveOnly {
            VisibilityChoice::LiveOnly
        } else {
            VisibilityChoice::All
        };
        let visibility = [
            ("Show all tabs", VisibilityChoice::All),
            ("Only show live tabs", VisibilityChoice::LiveOnly),
            ("Hide all tabs", VisibilityChoice::Hidden),
        ]
        .into_iter()
        .map(|(label, choice)| {
            MenuEntry::item(label, move |this, cx| this.set_tab_visibility(choice, cx))
                .checked(shown == choice)
        })
        .collect();
        vec![
            MenuEntry::item("Lock Tab Layout", move |this, cx| {
                this.session
                    .settings
                    .set_for_good(&keys::LOCK_NOTEBOOK_LAYOUT, !locked);
                cx.notify();
            })
            .checked(locked),
            MenuEntry::item("Top most window", move |this, cx| {
                this.session
                    .settings
                    .set_for_good(&keys::WINDOW_TOP_MOST, !top_most);
                cx.notify();
            })
            .checked(top_most),
            MenuEntry::item("Sort Tabs Alphabetically", |this, cx| {
                if !this.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT) {
                    nb::sort_alphabetically(&mut this.window_mut().tabs);
                    this.session.save_layout();
                    cx.notify();
                }
            })
            .enabled(!locked),
            MenuEntry::submenu("Tab visibility", visibility),
        ]
    }

    /// A group's own entries.
    fn group_menu(&self, name: &str, expanded: bool) -> Vec<MenuEntry> {
        let (label, open) = if expanded {
            ("Collapse Group", false)
        } else {
            ("Show Tabs in Tab Bar", true)
        };
        let group = group_uid_of(name);
        let n = name.to_owned();
        let expand = MenuEntry::item(label, move |this, cx| this.expand_group(&n, open, cx));
        let n = name.to_owned();
        let ungroup = MenuEntry::item("Ungroup", move |this, cx| {
            tab_groups::ungroup(&mut this.window_mut().tabs, &n);
            let window = this.window().uid.0;
            if let Some(expanded) = this.notebook.expanded.get_mut(&window) {
                expanded.remove(&n);
            }
            this.session.save_layout();
            cx.notify();
        });
        let n = name.to_owned();
        let close = MenuEntry::item("Close Group", move |this, cx| {
            let name = n.clone();
            let shown = this.visible_tabs();
            this.confirm(
                "Close Group",
                tab_groups::close_group_question(&this.window().tabs, &name, &shown),
                vec![
                    button("OK", move |this, cx| this.close_group(&name, cx)),
                    cancel("Cancel"),
                ],
                cx,
            );
        });
        let saved = self.session.settings.get(&keys::TAB_GROUP_COLORS);
        let chosen = tab_groups::chosen_color(&saved, name);
        let mut colors = vec![
            MenuEntry::item("Automatic", {
                let n = name.to_owned();
                move |this, cx| this.set_group_color(&n, None, cx)
            })
            .checked(chosen.is_none()),
        ];
        let names = tab_groups::PALETTE.iter().map(|(color, _)| *color);
        for color in std::iter::once(tab_groups::NO_COLOR).chain(names) {
            let n = name.to_owned();
            colors.push(
                MenuEntry::item(color, move |this, cx| {
                    this.set_group_color(&n, Some(color), cx)
                })
                .checked(chosen.as_deref() == Some(color)),
            );
        }
        let n = name.to_owned();
        let together = MenuEntry::item("View Together", move |this, cx| {
            this.view_group_together(&n, cx);
        });
        vec![
            expand,
            together,
            // Off in the settings: no group has a color to change.
            MenuEntry::submenu("Group Color", colors)
                .enabled(self.session.settings.get(&keys::SHOW_TAB_GROUP_COLORS)),
            MenuEntry::item("Rename Group…", move |this, cx| {
                this.open_prompt(PromptKind::RenameGroup(group), cx);
            }),
            ungroup,
            close,
        ]
    }

    /// A click on a tab in a group's list: pin it beside the group (and
    /// show it), or put it back into the group's item.
    pub(super) fn toggle_pin(&mut self, uid: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_uid_index(uid) else {
            return;
        };
        let tab = &mut self.window_mut().tabs[index];
        tab.pinned = !tab.pinned;
        let pinned = tab.pinned;
        if pinned {
            // Pinning shows the group's pinned tabs again.
            if let Some(group) = tab.group.clone() {
                let window = self.window().uid.0;
                self.notebook.collapsed.remove(&(window, group));
            }
            self.select_tab(index, cx);
        }
        self.session.save_layout();
        cx.notify();
    }

    /// "Collapse group": every pinned tab of it goes back into its item.
    pub(super) fn unpin_group(&mut self, name: &str, cx: &mut Context<Self>) {
        for tab in &mut self.window_mut().tabs {
            if tab.group.as_deref() == Some(name) {
                tab.pinned = false;
            }
        }
        self.session.save_layout();
        cx.notify();
    }

    fn set_group_color(&mut self, name: &str, color: Option<&str>, cx: &mut Context<Self>) {
        tab_group_colors::set(&mut self.session.settings, name, color);
        cx.notify();
    }

    pub(super) fn expand_group(&mut self, name: &str, open: bool, cx: &mut Context<Self>) {
        let window = self.window().uid.0;
        let expanded = self.notebook.expanded.entry(window).or_default();
        if open {
            expanded.insert(name.to_owned());
        } else {
            expanded.remove(name);
        }
        cx.notify();
    }

    /// The X or a middle click: "Remove this tab".
    pub(super) fn ask_close_tab(&mut self, uid: u64, cx: &mut Context<Self>) {
        self.confirm(
            "Remove this tab",
            "Are you sure that you want to remove this tab?",
            vec![
                button("Yes", move |this, cx| {
                    if let Some(index) = this.tab_uid_index(uid) {
                        this.close_tab(index, cx);
                    }
                }),
                cancel("No"),
            ],
            cx,
        );
    }

    /// "Close Multiple Tabs", after asking.
    fn ask_close_tabs(&mut self, uid: u64, scope: CloseScope, cx: &mut Context<Self>) {
        let vertical = self
            .look
            .tab_location()
            .unwrap_or_else(|| tab_location(self.session.settings.get(&keys::TAB_DIRECTION)))
            .is_vertical();
        let (title, text) = scope.texts(vertical);
        self.confirm(
            title,
            text,
            vec![
                button("Yes", move |this, cx| {
                    let Some(index) = this.tab_uid_index(uid) else {
                        return;
                    };
                    let visible = this.visible_tabs();
                    // Highest index first, so the others keep their places.
                    for i in nb::tabs_to_close(&visible, index, scope) {
                        this.remove_tab(i);
                    }
                    this.layout_changed(cx);
                }),
                cancel("No"),
            ],
            cx,
        );
    }

    /// Only the tabs the group shows, like "Close Multiple Tabs".
    fn close_group(&mut self, name: &str, cx: &mut Context<Self>) {
        let shown = self.visible_tabs();
        for i in tab_groups::shown_members_descending(&self.window().tabs, name, &shown) {
            self.remove_tab(i);
        }
        self.layout_changed(cx);
    }

    /// `Notebook::duplicatePage`: a copy right after the tab.
    fn duplicate_tab(&mut self, uid: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_uid_index(uid) else {
            return;
        };
        let original = self.window().tabs[index].clone();
        let copy = nb::duplicate(&original, &mut self.session.ids);
        self.tab_highlights.copy_tab(uid, copy.uid.0);
        self.window_mut().tabs.insert(index + 1, copy);
        self.layout_changed(cx);
    }

    fn set_tab_flag(
        &mut self,
        uid: u64,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut chatterino_core::layout::Tab),
    ) {
        if let Some(tab) = self.window_mut().tabs.iter_mut().find(|t| t.uid.0 == uid) {
            change(tab);
            self.session.save_layout();
            cx.notify();
        }
    }

    /// "View Selected Tabs Side by Side": a tab with the Ctrl+click picks
    /// (`uid` among them) side by side.
    pub(in crate::window) fn view_picks_together(&mut self, uid: u64, cx: &mut Context<Self>) {
        let picks = self.picks_for(uid);
        self.notebook.multi = None;
        let mut tabs = std::mem::take(&mut self.window_mut().tabs);
        let at = tab_groups::view_picks_together(&mut tabs, &picks, &mut self.session.ids);
        self.window_mut().tabs = tabs;
        if let Some(at) = at {
            self.select_tab(at, cx);
            self.layout_changed(cx);
        }
    }

    /// "View Together": a tab with every chat of the group side by side.
    pub(in crate::window) fn view_group_together(&mut self, name: &str, cx: &mut Context<Self>) {
        let mut tabs = std::mem::take(&mut self.window_mut().tabs);
        let at = tab_groups::view_together(&mut tabs, name, &mut self.session.ids);
        self.window_mut().tabs = tabs;
        if let Some(at) = at {
            self.select_tab(at, cx);
            self.layout_changed(cx);
        }
    }

    /// Moves a tab into a group or out of it. A locked layout keeps the
    /// tab where it is.
    pub(in crate::window) fn set_tab_group(
        &mut self,
        uid: u64,
        group: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_uid_index(uid) else {
            return;
        };
        self.session.forget_ended_group_colors();
        if self.session.settings.get(&keys::LOCK_NOTEBOOK_LAYOUT) {
            tab_groups::set_group_in_place(&mut self.window_mut().tabs, index, group);
        } else {
            tab_groups::set_group(&mut self.window_mut().tabs, index, group);
        }
        self.session.save_layout();
        cx.notify();
    }

    /// The "New Group…" prompt's answer.
    pub(in crate::window) fn move_to_new_group(
        &mut self,
        uid: u64,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let name = match text.trim() {
            "" => tab_groups::new_group_name(&self.window().tabs),
            name => name.to_owned(),
        };
        self.set_picks_group(uid, Some(name), cx);
    }

    /// The tabs a menu opened on `uid` acts on: all of this window's
    /// Ctrl+click picks when `uid` is one of two or more, else just it.
    pub(in crate::window) fn picks_for(&self, uid: u64) -> Vec<u64> {
        let window = self.window().uid.0;
        self.multi_with(window, uid).unwrap_or_else(|| vec![uid])
    }

    /// `set_tab_group` for the tab and, when it is one of several
    /// Ctrl+click picks, every other pick too (left to right).
    pub(in crate::window) fn set_picks_group(
        &mut self,
        uid: u64,
        group: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut picks = self.picks_for(uid);
        if picks.len() > 1 {
            let tabs = &self.window().tabs;
            picks.sort_by_key(|&p| tabs.iter().position(|t| t.uid.0 == p));
            self.notebook.multi = None;
        }
        for pick in picks {
            self.set_tab_group(pick, group.clone(), cx);
        }
    }

    /// The "Rename Group…" prompt's answer; an open group stays open.
    pub(in crate::window) fn rename_group(&mut self, group: u64, text: &str) {
        let Some(from) = self.group_name(group) else {
            return;
        };
        let window = self.window().uid;
        if self.session.rename_tab_group(window, &from, text)
            && let Some(expanded) = self.notebook.expanded.get_mut(&window.0)
            && expanded.remove(&from)
        {
            expanded.insert(text.trim().to_owned());
        }
    }

    /// Whether "Hide all tabs" is on in the current window.
    pub(super) fn tabs_hidden(&self) -> bool {
        self.notebook.tabs_hidden.contains(&self.window().uid.0)
    }

    /// The `setTabVisibility` hotkey: `on`, `off`, `toggle` (the
    /// default) or `liveOnly`.
    pub(in crate::window) fn tab_visibility_hotkey(
        &mut self,
        arg: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let choice = match arg.unwrap_or("toggle") {
            "on" => VisibilityChoice::All,
            "off" => VisibilityChoice::Hidden,
            "liveOnly" => VisibilityChoice::LiveOnly,
            // SplitNotebook::toggleTabVisibility.
            "toggle" if self.tabs_hidden() => VisibilityChoice::All,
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
        self.set_tab_visibility(choice, cx);
    }

    /// The "Tab visibility" entries and the hotkey.
    fn set_tab_visibility(&mut self, choice: VisibilityChoice, cx: &mut Context<Self>) {
        let hide = choice == VisibilityChoice::Hidden;
        self.session.settings.set_for_good(
            &keys::TAB_VISIBILITY,
            if choice == VisibilityChoice::LiveOnly {
                NotebookTabVisibility::LiveOnly
            } else {
                NotebookTabVisibility::AllTabs
            },
        );
        let window = self.window().uid.0;
        if hide {
            self.notebook.tabs_hidden.insert(window);
        } else {
            self.notebook.tabs_hidden.remove(&window);
        }
        // SplitNotebook::setShowTabs: a note when tabs get hidden.
        if hide
            && self
                .session
                .settings
                .get(&keys::INFORM_ON_TAB_VISIBILITY_TOGGLE)
        {
            self.confirm(
                "Rusterino - hidden tabs",
                "You've just hidden your tabs. You can show them again by right-clicking \
                 the tab area and picking \"Tab visibility\".",
                vec![
                    cancel("OK"),
                    button("Don't show again", |this, _| {
                        this.session
                            .settings
                            .set_for_good(&keys::INFORM_ON_TAB_VISIBILITY_TOGGLE, false);
                    }),
                ],
                cx,
            );
        }
        cx.notify();
    }
}
