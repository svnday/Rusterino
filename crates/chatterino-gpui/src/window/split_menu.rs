//! The split header's main menu (`SplitHeader::createMainMenu`) and what
//! its entries and the split hotkeys do in the GPUI window. Which entries
//! there are and most of what they do is shared with egui in
//! `chatterino_session::split_menu`.

use chatterino_core::Message;
use chatterino_core::layout::{Split, SplitId};
use chatterino_core::split_menu::{MenuAction, MenuEntry};
use chatterino_session::commands;
use chatterino_session::pinned::{PinMenuPick, UNPIN_AFTER};
use chatterino_session::room_modes::RoomMode;
use chatterino_session::split_menu::{SplitCommand, split_channel_name};
use chatterino_settings::hotkeys::Hotkeys;
use gpui::{
    Context, Div, MouseButton, Pixels, Point, SharedString, anchored, deferred, div, prelude::*, px,
};

use super::ChatWindow;
use super::manage::PromptKind;
use crate::message::theme_color;

const MENU_WIDTH: f32 = 230.0;

/// What a menu row does when picked.
#[derive(Debug, Clone, Copy)]
enum Pick {
    Split(MenuAction),
    /// `createChatModeMenu`'s entries.
    RoomMode(RoomMode),
    /// The pinned message banner's mod menu.
    Pin(PinMenuPick),
}

/// One row of an open menu.
enum Row {
    Item {
        label: String,
        shortcut: String,
        checked: Option<bool>,
        pick: Pick,
    },
    Separator,
    Submenu {
        label: String,
        rows: Vec<Row>,
    },
}

impl Row {
    fn from_entry(entry: MenuEntry) -> Self {
        match entry {
            MenuEntry::Item {
                label,
                shortcut,
                action,
                checked,
            } => Self::Item {
                label,
                shortcut,
                checked,
                pick: Pick::Split(action),
            },
            MenuEntry::Separator => Self::Separator,
            MenuEntry::Submenu { label, entries } => Self::Submenu {
                label,
                rows: entries.into_iter().map(Self::from_entry).collect(),
            },
        }
    }
}

/// The open menu.
pub(super) struct OpenMenu {
    split: SplitId,
    rows: Vec<Row>,
    /// Where it opened, in window coordinates.
    at: Point<Pixels>,
    /// The submenu that is unfolded, by its row.
    submenu: Option<usize>,
}

impl ChatWindow {
    /// Opens a split's main menu at `at`: from its "⋮" button or a right
    /// click on the header.
    pub(super) fn open_split_menu(
        &mut self,
        split: SplitId,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.split_by_id(split).cloned() else {
            return;
        };
        let hotkeys = Hotkeys::load(&mut self.session.settings);
        self.split_menu = Some(OpenMenu {
            split,
            rows: self
                .session
                .split_menu_entries(&found, &hotkeys)
                .into_iter()
                .map(Row::from_entry)
                .collect(),
            at,
            submenu: None,
        });
        cx.notify();
    }

    /// `SplitHeader::modeButton_`'s menu, for moderators: the room modes,
    /// checked while on.
    pub(super) fn open_room_mode_menu(
        &mut self,
        split: SplitId,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(channel) = self
            .split_by_id(split)
            .and_then(split_channel_name)
            .and_then(|name| self.session.state.channel(&name))
        else {
            return;
        };
        let rows = RoomMode::ALL
            .into_iter()
            .map(|mode| Row::Item {
                label: mode.label().to_owned(),
                shortcut: String::new(),
                checked: Some(mode.is_on(&channel.room_state)),
                pick: Pick::RoomMode(mode),
            })
            .collect();
        self.split_menu = Some(OpenMenu {
            split,
            rows,
            at,
            submenu: None,
        });
        cx.notify();
    }

    /// `PinnedMessageWidget`'s mod menu: unpin now or later, or hide
    /// the banner for yourself.
    pub(super) fn open_pin_menu(
        &mut self,
        split: SplitId,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let item = |label: &str, pick| Row::Item {
            label: label.to_owned(),
            shortcut: String::new(),
            checked: None,
            pick: Pick::Pin(pick),
        };
        let mut after = Vec::new();
        for (i, (label, secs)) in UNPIN_AFTER.into_iter().enumerate() {
            if i + 1 == UNPIN_AFTER.len() {
                after.push(Row::Separator);
            }
            after.push(item(label, PinMenuPick::UnpinAfter(secs)));
        }
        let rows = vec![
            item("Unpin this Message", PinMenuPick::Unpin),
            Row::Submenu {
                label: "Unpin After".to_owned(),
                rows: after,
            },
            Row::Separator,
            item("Hide for Yourself", PinMenuPick::Hide),
        ];
        self.split_menu = Some(OpenMenu {
            split,
            rows,
            at,
            submenu: None,
        });
        cx.notify();
    }

    fn menu_pick(&mut self, split: SplitId, pick: Pick, cx: &mut Context<Self>) {
        match pick {
            Pick::Split(action) => self.split_menu_action(split, action, cx),
            Pick::Pin(pick) => {
                self.split_menu = None;
                self.pin_menu_picked(split, pick, cx);
            }
            Pick::RoomMode(mode) => {
                self.split_menu = None;
                self.room_mode_picked(split, mode, cx);
                cx.notify();
            }
        }
    }

    /// Runs what was picked in the room mode menu: the mode's command,
    /// or for slow and followers only mode a question for the value.
    fn room_mode_picked(&mut self, split: SplitId, mode: RoomMode, cx: &mut Context<Self>) {
        let on = self
            .split_by_id(split)
            .and_then(split_channel_name)
            .and_then(|name| self.session.state.channel(&name))
            .is_some_and(|c| mode.is_on(&c.room_state));
        match mode.command(on) {
            Some(command) => {
                self.run_line(split, &command, cx);
            }
            None => self.open_prompt(PromptKind::RoomMode(split, mode), cx),
        }
    }

    /// Runs a command line in a split's channel like `run_command`:
    /// unlike sending from the input, a reply being written stays.
    fn run_line(&mut self, split: SplitId, line: &str, cx: &mut Context<Self>) {
        let Some(channel) = self.split_by_id(split).and_then(split_channel_name) else {
            return;
        };
        self.command_channel.clone_from(&channel);
        commands::run_input(self, &channel, split, line, None);
        if let Some(text) = self.copied.take() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
        self.sync_views(cx);
        cx.notify();
    }

    /// The slow or followers only prompt's answer.
    pub(super) fn room_mode_prompt_done(
        &mut self,
        split: SplitId,
        mode: RoomMode,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let text = text.trim();
        let command = if mode == RoomMode::Slow {
            // `QInputDialog::getInt(…, 10, 0, 500)`.
            match text.parse::<i32>() {
                Ok(seconds) => format!("/slow {}", seconds.clamp(0, 500)),
                Err(_) => return,
            }
        } else {
            format!("/followers {text}")
        };
        self.run_line(split, &command, cx);
    }

    /// Runs a menu entry (or `SplitHeader`'s middle click) for a split.
    pub(super) fn split_menu_action(
        &mut self,
        split: SplitId,
        action: MenuAction,
        cx: &mut Context<Self>,
    ) {
        self.split_menu = None;
        let Some(found) = self.split_by_id(split).cloned() else {
            return;
        };
        if let Some(command) = self.session.split_menu_action(&found, action) {
            self.split_command(&found, command, cx);
        }
        cx.notify();
    }

    /// A split hotkey (`Split::addShortcuts`) for `split`.
    pub(super) fn split_hotkey(
        &mut self,
        split: SplitId,
        name: &str,
        args: &[String],
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.split_by_id(split).cloned() else {
            return;
        };
        if let Some(command) = self.session.split_hotkey(&found, name, args) {
            self.split_command(&found, command, cx);
        }
        cx.notify();
    }

    /// A multi-channel split sends to another of its chats now.
    pub(super) fn context_changed(&mut self, split: SplitId, cx: &mut Context<Self>) {
        self.session.save_layout();
        // The message being answered is in the chat it sent to before.
        self.set_reply(split, None, cx);
        self.sync_views(cx);
    }

    /// What the session hands back for the window to do.
    fn split_command(&mut self, split: &Split, command: SplitCommand, cx: &mut Context<Self>) {
        let id = split.id;
        match command {
            SplitCommand::ChangeChannel => self.open_prompt(PromptKind::ChangeChannel(id), cx),
            SplitCommand::Close => self.close_split(id, cx),
            SplitCommand::SetContext(index) => {
                let changed = self
                    .split_mut(id)
                    .and_then(|split| split.multi.as_mut())
                    .filter(|multi| index < multi.children.len())
                    .map(|multi| multi.active = index)
                    .is_some();
                if changed {
                    self.context_changed(id, cx);
                }
            }
            SplitCommand::SetModerationMode(on) => {
                if let Some(split) = self.split_mut(id) {
                    split.moderation_mode = on;
                }
                self.session.save_layout();
            }
            // The line runs in the split's own channel.
            SplitCommand::Run { line, .. } => {
                self.run_line(id, &line, cx);
            }
            // `ChannelView::clearMessages`: what is shown so far goes away.
            SplitCommand::ClearMessages => {
                let next = self
                    .shown_channel(id)
                    .and_then(|channel| channel.messages.iter().map(|m| m.seq + 1).max());
                if let (Some(next), Some(view)) = (next, self.splits.get_mut(&id)) {
                    view.index.hide_before(next);
                    // The list starts over from what is left.
                    view.seen = None;
                    self.sync_views(cx);
                }
            }
            // GPUI moves splits by dragging their header, without
            // egui's <Ctrl+Alt> mode.
            SplitCommand::ExplainMoving => self.confirm(
                "Moving",
                "Drag a split by its header to move it to another place in the tab \
                 or into another window.",
                vec![super::confirm::cancel("OK")],
                cx,
            ),
            SplitCommand::ExplainSplitting => self.confirm(
                "Splitting",
                "Drag a split by its header onto an edge of another split to put them \
                 side by side or above each other.",
                vec![super::confirm::cancel("OK")],
                cx,
            ),
            SplitCommand::Search => self.open_search(Some(id), cx),
            SplitCommand::ChatterList => self.open_chatter_list(id, cx),
            SplitCommand::FollowedChannels => self.open_followed_channels(cx),
            SplitCommand::Popup => self.popup_split_window(id),
            SplitCommand::PopupOverlay => self.show_overlay(id, cx),
            SplitCommand::ToggleOverlayInertia(arg) => {
                self.toggle_overlay_inertia(id, arg.as_deref(), cx);
            }
            SplitCommand::SetFilters => self.open_filter_picker(id, cx),
        }
    }

    /// A system message in the split's channel.
    pub(super) fn split_notice(&mut self, split: SplitId, text: &str) {
        let name = self.split_by_id(split).and_then(split_channel_name);
        if let Some(channel) = name.and_then(|name| self.session.state.channel_mut(&name)) {
            channel.push(Message::system(text));
        }
    }

    pub(super) fn split_by_id(&self, id: SplitId) -> Option<&Split> {
        self.session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .find(|split| split.id == id)
    }

    pub(super) fn split_mut(&mut self, id: SplitId) -> Option<&mut Split> {
        self.session
            .layout
            .windows
            .iter_mut()
            .flat_map(|window| &mut window.tabs)
            .find_map(|tab| tab.splits.split_mut(id))
    }

    /// The open menu, over everything else; a click outside closes it.
    pub(super) fn split_menu_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let menu = self.split_menu.as_ref()?;
        let header = &self.theme.splits.header;
        let hover = theme_color(self.theme.tabs.regular.backgrounds.hover);
        let mut panel = div()
            .id("split-menu")
            .w(px(MENU_WIDTH))
            .flex()
            .flex_col()
            .py(px(4.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(theme_color(header.border))
            .bg(theme_color(header.background))
            .text_size(px(12.0))
            .text_color(theme_color(header.text))
            .shadow_md()
            .occlude();
        let split = menu.split;
        for (row, entry) in menu.rows.iter().enumerate() {
            panel = match entry {
                Row::Separator => panel.child(separator(header.border)),
                Row::Submenu { label, rows } => {
                    let open = menu.submenu == Some(row);
                    let arrow = if open { "▾" } else { "▸" };
                    let mut children = vec![
                        menu_row(("submenu", row), label, arrow, None, hover).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(menu) = &mut this.split_menu {
                                    menu.submenu = (menu.submenu != Some(row)).then_some(row);
                                }
                                cx.notify();
                            }),
                        ),
                    ];
                    if open {
                        for (i, entry) in rows.iter().enumerate() {
                            if matches!(entry, Row::Separator) {
                                children.push(
                                    separator(header.border).id(("sub-separator", row * 100 + i)),
                                );
                            }
                            if let Row::Item {
                                label,
                                shortcut,
                                checked,
                                pick,
                            } = entry
                            {
                                let pick = *pick;
                                children.push(
                                    menu_row(
                                        ("sub-item", row * 100 + i),
                                        label,
                                        shortcut,
                                        *checked,
                                        hover,
                                    )
                                    .pl(px(22.0))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| this.menu_pick(split, pick, cx),
                                    )),
                                );
                            }
                        }
                    }
                    panel.children(children)
                }
                Row::Item {
                    label,
                    shortcut,
                    checked,
                    pick,
                } => {
                    let pick = *pick;
                    panel.child(
                        menu_row(("item", row), label, shortcut, *checked, hover).on_click(
                            cx.listener(move |this, _, _, cx| this.menu_pick(split, pick, cx)),
                        ),
                    )
                }
            };
        }
        let backdrop = div()
            .id("split-menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.split_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.split_menu = None;
                    cx.notify();
                }),
            )
            .child(anchored().position(menu.at).snap_to_window().child(panel));
        Some(deferred(backdrop).with_priority(1))
    }
}

fn separator(color: chatterino_core::theme::Rgba) -> Div {
    div().my(px(3.0)).h(px(1.0)).w_full().bg(theme_color(color))
}

/// One row: a check mark for checkable entries, the label and the
/// hotkey on the right.
fn menu_row(
    id: impl Into<gpui::ElementId>,
    label: &str,
    right: &str,
    checked: Option<bool>,
    hover: gpui::Rgba,
) -> gpui::Stateful<Div> {
    let check = match checked {
        Some(true) => "✓",
        _ => "",
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .px(px(8.0))
        .py(px(3.0))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(div().w(px(14.0)).flex_none().child(check))
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .child(SharedString::from(label.to_owned())),
        )
        .child(
            div()
                .flex_none()
                .pl(px(10.0))
                .opacity(0.7)
                .child(SharedString::from(right.to_owned())),
        )
}
