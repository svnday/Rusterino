//! The followed channels window (`FollowedChannelsWindow`): the channels
//! the logged in user follows, live ones with viewers, uptime, category
//! and title, a search box, and a menu for each row. Loading, filtering
//! and sorting are `chatterino_session::followed_channels`, as in egui.

use chatterino_core::followed_channels::{self as model, Column, Entry};
use chatterino_session::commands::CommandHost;
use chatterino_session::followed_channels::{self as data, FollowedChannels};
use chatterino_session::streamer_mode;
use chatterino_session::user_card::CardAction;
use chatterino_settings::keys;
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, Focusable, MouseButton, MouseDownEvent, Pixels,
    Point, SharedString, Subscription, Window, anchored, deferred, div, prelude::*, px,
};

use super::ChatWindow;
use super::dialogs::Dialog;
use super::manage::PromptKind;
use crate::input::{Cancelled, ChatInput, InputEvent, Submit};
use crate::message::theme_color;

const WINDOW_SIZE: (f32, f32) = (750.0, 450.0);
const ROW_HEIGHT: f32 = 20.0;

/// Each column's left edge and width; the title takes the rest.
const COLUMNS: [(Column, f32, f32); 5] = [
    (Column::Channel, 0.0, 140.0),
    (Column::Viewers, 140.0, 70.0),
    (Column::Uptime, 210.0, 70.0),
    (Column::Category, 280.0, 140.0),
    (Column::Title, 420.0, 0.0),
];

pub(super) struct FollowedDialog {
    data: FollowedChannels,
    search: Entity<ChatInput>,
    /// The row menu: its channel and where it opened.
    menu: Option<(String, Point<Pixels>)>,
    focus: bool,
    _events: [Subscription; 3],
}

impl FollowedDialog {
    pub(super) fn title(&self) -> String {
        "Followed Channels".to_owned()
    }

    /// Escape closes the row menu first.
    pub(super) fn escape(&mut self) -> bool {
        self.menu.take().is_none()
    }
}

/// What a row's menu or a double click asks for.
#[derive(Clone)]
enum RowAction {
    OpenLink(String),
    OpenIncognito(String),
    OpenStream(String),
    CopyLink(String),
    OpenSplit(String),
    OpenTab(String),
    Streamlink(String),
}

impl ChatWindow {
    fn followed_env(&self) -> data::Env<'_> {
        data::Env {
            runtime: &self.session.runtime,
            helix: &self.session.helix,
            user_id: self.session.account.as_ref().map(|a| a.user_id.as_str()),
            repaint: &self.session.repaint,
        }
    }

    /// `Window::showFollowedChannels`: opens the window, or brings it to
    /// the front with the keys in its search box.
    // Reached from the hotkeys and the split menu.
    pub fn open_followed_channels(&mut self, cx: &mut Context<Self>) {
        let open = self
            .dialogs
            .open
            .iter_mut()
            .find(|(_, open)| matches!(open.dialog, Dialog::Followed(_)));
        if let Some((&id, open)) = open {
            if let Dialog::Followed(followed) = &mut open.dialog {
                followed.focus = true;
            }
            self.raise_dialog(id, cx);
            cx.notify();
            return;
        }
        let id = self.dialogs.next_id();
        let colors = self.input_colors();
        let search = cx.new(|cx| ChatInput::new(colors, cx));
        let edited = cx.subscribe(&search, move |this, input, event: &InputEvent, cx| {
            if *event == InputEvent::Edited
                && let Some(Dialog::Followed(followed)) = this.dialogs.get_mut(id)
            {
                followed.data.query = input.read(cx).text().to_owned();
                cx.notify();
            }
        });
        // Enter empties the field: the search stays.
        let submitted = cx.subscribe(&search, |_, input, Submit(text), cx| {
            let text = text.clone();
            input.update(cx, |input, cx| {
                input.set_text_and_cursor(&text, usize::MAX, cx)
            });
        });
        // Escape closes the row menu first.
        let cancelled = cx.subscribe(&search, move |this, _, _: &Cancelled, cx| {
            if let Some(Dialog::Followed(followed)) = this.dialogs.get_mut(id)
                && !followed.escape()
            {
                cx.notify();
                return;
            }
            this.close_dialog(id, cx);
        });
        let mut followed = FollowedDialog {
            data: FollowedChannels::default(),
            search,
            menu: None,
            focus: true,
            _events: [edited, submitted, cancelled],
        };
        followed.data.load(&self.followed_env());
        self.open_dialog(id, Dialog::Followed(Box::new(followed)), WINDOW_SIZE, cx);
    }

    /// Takes in answers and refreshes what is due.
    pub(super) fn poll_followed(&mut self, cx: &mut Context<Self>) {
        let env = data::Env {
            runtime: &self.session.runtime,
            helix: &self.session.helix,
            user_id: self.session.account.as_ref().map(|a| a.user_id.as_str()),
            repaint: &self.session.repaint,
        };
        let mut changed = false;
        for open in self.dialogs.open.values_mut() {
            if let Dialog::Followed(followed) = &mut open.dialog {
                changed |= followed.data.update(&env);
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn followed_action(&mut self, id: u64, action: RowAction, cx: &mut Context<Self>) {
        if let Some(Dialog::Followed(followed)) = self.dialogs.get_mut(id) {
            followed.menu = None;
        }
        match action {
            RowAction::OpenLink(url) => cx.open_url(&url),
            RowAction::OpenIncognito(url) => {
                chatterino_session::incognito::open_private(&url);
            }
            // `openStreamUrl`.
            RowAction::OpenStream(url) => {
                chatterino_session::incognito::open_stream(&url);
            }
            RowAction::CopyLink(url) => cx.write_to_clipboard(ClipboardItem::new_string(url)),
            // `openChannelInNewSplit`: a new split in the selected tab.
            RowAction::OpenSplit(channel) => {
                self.apply_channel(PromptKind::AddSplit(None), &channel);
                self.layout_changed(cx);
            }
            RowAction::OpenTab(channel) => {
                self.card_action(CardAction::OpenChannelInTab(channel), cx);
            }
            RowAction::Streamlink(channel) => CommandHost::open_streamlink(self, &channel),
        }
        cx.notify();
    }

    pub(super) fn render_followed(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hide_counts = streamer_mode::hides(
            &self.session.settings,
            &keys::STREAMER_MODE_HIDE_VIEWER_COUNT_AND_DURATION,
        );
        let logged_in = self.session.account.is_some();
        let Some(Dialog::Followed(followed)) = self.dialogs.get_mut(id) else {
            return div().into_any_element();
        };
        if std::mem::take(&mut followed.focus) {
            window.focus(&followed.search.focus_handle(cx), cx);
        }
        let Some(Dialog::Followed(followed)) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return div().into_any_element();
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let entries = followed.data.entries(now);
        let status = followed.data.status(logged_in, entries.len());
        let theme = &self.theme;
        let border = theme_color(theme.splits.header.border);
        let text = theme_color(theme.window.text);
        let weak = theme_color(theme.messages.text_colors.system);
        let selected_bg = theme_color(theme.messages.selection);

        let button = |id: &'static str, label: String| {
            div()
                .id(id)
                .flex_none()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(border)
                .cursor_pointer()
                .child(label)
        };
        let query_empty = followed.data.query.is_empty();
        let search = div()
            .relative()
            .w(px(300.0))
            .px(px(6.0))
            .py(px(4.0))
            .border_1()
            .border_color(border)
            .bg(theme_color(theme.splits.input.background))
            .child(followed.search.clone())
            .when(query_empty, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(6.0))
                        .top(px(4.0))
                        .text_color(theme_color(theme.messages.text_colors.chat_placeholder))
                        .child("Search channels"),
                )
            });
        let offline = if followed.data.show_offline {
            "☑ Show offline channels"
        } else {
            "☐ Show offline channels"
        };
        let toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .p(px(6.0))
            .child(search)
            .child(
                button("followed-offline", offline.to_owned()).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(Dialog::Followed(f)) = this.dialogs.get_mut(id) {
                            f.data.show_offline = !f.data.show_offline;
                            cx.notify();
                        }
                    },
                )),
            )
            .child(
                button("followed-refresh", "Refresh".to_owned()).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if this.session.account.is_none() {
                            return;
                        }
                        let env = data::Env {
                            runtime: &this.session.runtime,
                            helix: &this.session.helix,
                            user_id: this.session.account.as_ref().map(|a| a.user_id.as_str()),
                            repaint: &this.session.repaint,
                        };
                        if let Some(Dialog::Followed(f)) =
                            this.dialogs.open.get_mut(&id).map(|o| &mut o.dialog)
                        {
                            f.data.load(&env);
                        }
                        cx.notify();
                    },
                )),
            );

        let header = COLUMNS.iter().fold(
            div()
                .relative()
                .flex_none()
                .h(px(ROW_HEIGHT))
                .line_height(px(ROW_HEIGHT))
                .border_b_1()
                .border_color(border),
            |header, &(column, left, width)| {
                let cell = div()
                    .id(("followed-header", column as usize))
                    .absolute()
                    .top_0()
                    .left(px(left + 6.0))
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .child(followed.data.header(column))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Dialog::Followed(f)) = this.dialogs.get_mut(id) {
                            f.data.sort_by(column);
                            cx.notify();
                        }
                    }));
                header.child(if width > 0.0 {
                    cell.w(px(width - 6.0))
                } else {
                    cell.right_0()
                })
            },
        );

        let selected = followed.data.selected.clone();
        let rows = entries.iter().enumerate().map(|(index, entry)| {
            let is_selected = selected.as_deref() == Some(entry.id.as_str());
            followed_row(
                index,
                entry,
                now,
                hide_counts,
                if entry.live.is_some() { text } else { weak },
                is_selected.then_some(selected_bg),
                id,
                cx,
            )
        });
        let table = div()
            .id(("followed-rows", id))
            .flex_1()
            .overflow_y_scroll()
            .children(rows);

        let menu = followed
            .menu
            .as_ref()
            .map(|(channel, at)| self.followed_menu(id, channel, *at, cx));
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .text_size(px(13.0))
            .bg(theme_color(self.theme.window.background))
            .text_color(text)
            .child(toolbar)
            .when(!status.is_empty(), |d| {
                d.child(div().px(px(8.0)).pb(px(4.0)).child(status))
            })
            .child(header)
            .child(table)
            .children(menu)
            .into_any_element()
    }

    /// `FollowedChannelsWindow::showContextMenu`.
    fn followed_menu(
        &self,
        id: u64,
        channel: &str,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let url = format!("https://twitch.tv/{channel}");
        let player = format!("https://player.twitch.tv/?channel={channel}&parent=twitch.tv");
        let mut items = vec![Some(("Open link", RowAction::OpenLink(url.clone())))];
        if chatterino_session::incognito::supported() {
            items.push(Some((
                "Open link incognito",
                RowAction::OpenIncognito(url.clone()),
            )));
        }
        items.extend([
            Some(("Copy link", RowAction::CopyLink(url))),
            None,
            Some((
                "Open in new split",
                RowAction::OpenSplit(channel.to_owned()),
            )),
            Some(("Open in new tab", RowAction::OpenTab(channel.to_owned()))),
            None,
            Some(("Open player in browser", RowAction::OpenStream(player))),
            Some((
                "Open in streamlink",
                RowAction::Streamlink(channel.to_owned()),
            )),
        ]);
        // Only with a `customURIScheme`.
        if let Some(url) = chatterino_session::toasts::reaction_url(
            chatterino_settings::enums::ToastReaction::OpenInCustomPlayer,
            channel,
            &self
                .session
                .settings
                .get(&chatterino_settings::keys::CUSTOM_URI_SCHEME),
        ) {
            items.push(Some(("Open in custom player", RowAction::OpenLink(url))));
        }
        let border = theme_color(self.theme.splits.header.border);
        let hover = theme_color(self.theme.messages.selection);
        let panel = items.into_iter().enumerate().fold(
            div()
                .min_w(px(180.0))
                .py(px(4.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(border)
                .bg(theme_color(self.theme.splits.header.background))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            |panel, (index, item)| match item {
                None => panel.child(div().my(px(3.0)).h(px(1.0)).bg(border)),
                Some((label, action)) => panel.child(
                    div()
                        .id(("followed-menu", index))
                        .px(px(10.0))
                        .py(px(3.0))
                        .cursor_pointer()
                        .hover(move |d| d.bg(hover))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.followed_action(id, action.clone(), cx);
                        })),
                ),
            },
        );
        // A click beside the menu closes it.
        let backdrop = div()
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if let Some(Dialog::Followed(f)) = this.dialogs.get_mut(id) {
                        f.menu = None;
                        cx.notify();
                    }
                }),
            )
            .child(anchored().position(at).snap_to_window().child(panel));
        deferred(backdrop).with_priority(1).into_any_element()
    }
}

/// One row: a click selects it, a double click opens the channel in a
/// new tab (`activated`), a right click opens its menu.
#[allow(clippy::too_many_arguments)]
fn followed_row(
    index: usize,
    entry: &Entry,
    now: i64,
    hide_counts: bool,
    color: gpui::Rgba,
    background: Option<gpui::Rgba>,
    dialog: u64,
    cx: &mut Context<ChatWindow>,
) -> AnyElement {
    let cells = COLUMNS.iter().map(|&(column, left, width)| {
        let hidden = hide_counts && matches!(column, Column::Viewers | Column::Uptime);
        let text = if hidden {
            String::new()
        } else {
            model::cell(entry, column, now)
        };
        let cell = div()
            .absolute()
            .top_0()
            .left(px(left + 6.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(SharedString::from(text));
        if width > 0.0 {
            cell.w(px(width - 10.0))
        } else {
            cell.right(px(6.0))
        }
    });
    let (id, login) = (entry.id.clone(), entry.login.clone());
    let (select_id, menu_login) = (id.clone(), login.clone());
    div()
        .id(("followed-row", index))
        .relative()
        .h(px(ROW_HEIGHT))
        .line_height(px(ROW_HEIGHT))
        .text_color(color)
        .when_some(background, |row, bg| row.bg(bg))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if let Some(Dialog::Followed(f)) = this.dialogs.get_mut(dialog) {
                    f.data.selected = Some(id.clone());
                }
                if event.click_count == 2 {
                    this.followed_action(dialog, RowAction::OpenTab(login.clone()), cx);
                }
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if let Some(Dialog::Followed(f)) = this.dialogs.get_mut(dialog) {
                    f.data.selected = Some(select_id.clone());
                    f.menu = Some((menu_login.clone(), event.position));
                }
                cx.notify();
            }),
        )
        .children(cells)
        .into_any_element()
}
