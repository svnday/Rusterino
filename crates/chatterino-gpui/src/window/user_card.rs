//! User cards (`UserInfoPopup`), each in a window of its own: the
//! user's avatar, names, ID, followers, dates, pronouns and roles, the
//! block, ignore, notes, whisper and link buttons, the moderation
//! buttons, the notes preview and the user's messages in the channel.
//!
//! What a card shows and loads is `chatterino_session::user_card`, which
//! the egui renderer's cards use too.

use std::sync::{Arc, OnceLock};

use chatterino_core::Message;
use chatterino_core::layout::SplitId;
use chatterino_core::user_data::notes_preview;
use chatterino_providers::seventv;
use chatterino_session::card_extras::{NameHistory, lurkology_day_url};
use chatterino_session::card_tools::{CardLine, CardTools};
use chatterino_session::commands::{CommandHost, logs_url};
use chatterino_session::split_menu::open_url;
use chatterino_session::streamer_mode;
use chatterino_session::user_card::{
    CardAction, CardInfo, CardLoader, FetchOptions, localize_number, set_whisper_target,
    viewercard_url,
};
use chatterino_settings::keys;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable, ListAlignment, ListState,
    MouseButton, SharedString, Stateful, Subscription, UniformListScrollHandle, Window, div, img,
    list, prelude::*, px, uniform_list,
};

use super::ChatWindow;
use super::dialogs::Dialog;
use super::selection::LocalSelection;
use crate::images::Lookup;
use crate::input::{Cancelled, ChatInput, InputEvent, Submit};
use crate::message::theme_color;

const AVATAR_SIZE: f32 = 100.0;
const CARD_SIZE: (f32, f32) = (420.0, 600.0);
/// Few timeouts left today.
const WARNING: u32 = 0xff_b74d;

/// One open card.
pub(super) struct CardDialog {
    info: CardInfo,
    /// The user's messages, as the list was last told.
    shown: Vec<Arc<Message>>,
    list: ListState,
    /// The block confirmation (`QMessageBox::warning`) is open.
    confirm_block: bool,
    /// So is the one for a ban.
    confirm_ban: bool,
    /// The pin: not closed when it loses focus.
    pinned: bool,
    /// The avatar's right-click menu is open.
    avatar_menu: bool,
    /// The notes editor ("Add notes"), when open.
    notes: Option<NotesEditor>,
    /// The logs view's filter box, made when the view first opens.
    logs_filter: Option<(Entity<ChatInput>, Subscription)>,
    /// The logs view's period list is open.
    logs_periods_menu: bool,
    logs_scroll: UniformListScrollHandle,
    /// The logs view's line count as last drawn: it scrolls to the
    /// bottom when that changes.
    logs_lines: usize,
    /// Text selected in the messages.
    selection: LocalSelection,
}

struct NotesEditor {
    input: Entity<ChatInput>,
    focus: bool,
    _events: [Subscription; 2],
}

impl CardDialog {
    pub(super) fn title(&self) -> String {
        self.info.title.clone()
    }

    pub(super) fn messages(&self) -> super::dialog_messages::Messages<'_> {
        super::dialog_messages::Messages {
            selection: &self.selection,
            list: &self.list,
            shown: &self.shown,
            split: Some(self.info.split),
            channel: Some(&self.info.channel),
            marks: None,
            hide_reply_context: false,
        }
    }

    pub(super) fn selection_mut(&mut self) -> &mut LocalSelection {
        &mut self.selection
    }

    /// Escape closes the notes editor, a confirmation or the avatar menu
    /// first, then the card.
    pub(super) fn escape(&mut self) -> bool {
        if self.notes.take().is_some() {
            return false;
        }
        if std::mem::take(&mut self.confirm_block)
            || std::mem::take(&mut self.confirm_ban)
            || std::mem::take(&mut self.avatar_menu)
            || std::mem::take(&mut self.info.name_history_open)
            || std::mem::take(&mut self.logs_periods_menu)
        {
            return false;
        }
        true
    }

    /// Asks before it blocks or bans.
    pub(super) fn asking(&self) -> bool {
        self.confirm_block || self.confirm_ban
    }

    /// Whether a menu or list lies over it.
    pub(super) fn menu_open(&self) -> bool {
        self.avatar_menu || self.info.name_history_open || self.logs_periods_menu
    }

    pub(super) fn ask_ban(&mut self) {
        self.confirm_ban = true;
    }

    pub(super) fn toggle_pinned(&mut self) {
        self.pinned = !self.pinned;
    }

    pub(super) fn info(&self) -> &CardInfo {
        &self.info
    }

    /// "Automatically close usercard when it loses focus", unless pinned
    /// or asking something.
    pub(super) fn closes_on_focus_loss(&self) -> bool {
        !self.pinned && !self.asking() && self.notes.is_none()
    }
}

/// The picture shown in streamer mode instead of the avatar.
fn streamer_mode_avatar() -> Arc<gpui::Image> {
    static IMAGE: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                include_bytes!("../../../../resources/streamerMode.png").to_vec(),
            ))
        })
        .clone()
}

impl ChatWindow {
    /// `ChannelView::showUserInfoPopup`: a card for `user` (a login, or
    /// `id:<user id>`) as seen in `channel`, opened from `split`.
    pub fn open_user_card(
        &mut self,
        split: SplitId,
        user: &str,
        channel: &str,
        cx: &mut Context<Self>,
    ) {
        let id = self.dialogs.next_id();
        let shown = self
            .split_by_id(split)
            .and_then(|s| self.merged.shown(s, &self.session.state));
        let info = self.session.new_card(id, user, channel, split, shown);
        let loader = self.card_loader.get_or_insert_with(|| {
            CardLoader::new(
                self.session.runtime.clone(),
                chatterino_providers::http_client(),
                self.session.helix.clone(),
                self.session.repaint.clone(),
            )
        });
        loader.fetch(&info, &FetchOptions::from_session(&self.session));
        let list = ListState::new(0, ListAlignment::Bottom, px(200.0));
        list.set_follow_mode(gpui::FollowMode::Tail);
        let card = CardDialog {
            info,
            shown: Vec::new(),
            list,
            confirm_block: false,
            confirm_ban: false,
            pinned: false,
            avatar_menu: false,
            notes: None,
            logs_filter: None,
            logs_periods_menu: false,
            logs_scroll: UniformListScrollHandle::new(),
            logs_lines: 0,
            selection: LocalSelection::default(),
        };
        let size = self.dialogs.card_size.unwrap_or(CARD_SIZE);
        self.open_dialog(id, Dialog::UserCard(Box::new(card)), size, cx);
    }

    /// Applies what the cards' requests found.
    pub(super) fn poll_user_cards(&mut self, cx: &mut Context<Self>) {
        let Some(loader) = &self.card_loader else {
            return;
        };
        let mut actions = Vec::new();
        for (id, loaded) in loader.poll() {
            if let Some(Dialog::UserCard(card)) = self.dialogs.get_mut(id) {
                let blocked = &self.session.state.ignores().blocked_user_ids;
                card.info.apply(loaded, blocked, &mut actions);
            }
        }
        for action in actions {
            self.card_action(action, cx);
        }
    }

    /// Does what a card's button asked for.
    pub(super) fn card_action(&mut self, action: CardAction, cx: &mut Context<Self>) {
        let Some(action) = self.session.card_action(action) else {
            cx.notify();
            return;
        };
        match action {
            CardAction::Command { channel, text } => {
                // As if typed in the split the card was opened from, or
                // one showing its channel.
                let Some(split) = self.card_split(&channel) else {
                    return;
                };
                self.run_input(&channel, split, &text, None, cx);
            }
            CardAction::Whisper { split, user } => {
                // Its tab may not have been shown yet.
                self.show_split(split, cx);
                if let Some(entry) = self.inputs.get(&split) {
                    entry.input.update(cx, |input, cx| {
                        let text = set_whisper_target(input.text(), &user);
                        let end = text.chars().count();
                        input.set_text_and_cursor(&text, end, cx);
                    });
                    // The card's window has the keys.
                    self.focus_split_window(split, cx);
                }
            }
            CardAction::OpenChannelInPopup(name) => {
                CommandHost::open_in_popup(self, &name);
            }
            CardAction::OpenChannelInTab(name) => {
                self.add_channel_tab(&name);
                self.session.sync_channels(std::iter::empty());
                self.session.save_layout();
                self.focus_input = true;
                self.sync_views(cx);
            }
            // Handled by the session.
            _ => {}
        }
        cx.notify();
    }

    /// The channel `split` shows.
    pub(super) fn split_channel_name(&self, split: SplitId) -> Option<String> {
        self.session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .find(|s| s.id == split)
            .and_then(super::split_channel_name)
    }

    /// A split showing `channel`: the one that has the keys if it does.
    pub(super) fn split_for_channel(&self, channel: &str) -> Option<SplitId> {
        let splits: Vec<SplitId> = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .filter(|split| super::split_channel_name(split).as_deref() == Some(channel))
            .map(|split| split.id)
            .collect();
        self.focus_split
            .filter(|focused| splits.contains(focused))
            .or_else(|| splits.first().copied())
    }

    /// The split commands from a card run in: one showing its channel,
    /// else the selected one.
    fn card_split(&mut self, channel: &str) -> Option<SplitId> {
        self.split_for_channel(channel)
            .or_else(|| CommandHost::main_selected_split(self))
    }

    fn with_card(
        &mut self,
        id: u64,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut CardDialog) -> Option<CardAction>,
    ) {
        let action = match self.dialogs.get_mut(id) {
            Some(Dialog::UserCard(card)) => f(card),
            _ => None,
        };
        if let Some(action) = action {
            self.card_action(action, cx);
        }
        cx.notify();
    }

    pub(super) fn render_user_card(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.style.pixels_per_point = window.scale_factor();
        let my_login = self.session.account.as_ref().map(|a| a.login.clone());
        let my_login = my_login.as_deref();
        let settings = &self.session.settings;
        let hide_similar = settings.get(&keys::HIDE_SIMILAR);
        let usercard_limit = settings.get(&keys::SCROLLBACK_USERCARD_LIMIT).max(1) as usize;
        let hide_avatar =
            streamer_mode::hides(settings, &keys::STREAMER_MODE_HIDE_USERCARD_AVATARS);
        let hide_notes = streamer_mode::hides(settings, &keys::STREAMER_MODE_HIDE_USER_NOTES);
        let auto_close = settings.get(&keys::AUTO_CLOSE_USER_POPUP);
        let seventv_button = settings.get(&keys::STV_USERCARD_BUTTON);
        let template = settings.get(&keys::LOGS_URL);
        let blacklist = self.session.state.highlight_settings().blacklist.clone();
        let logged_in = my_login.is_some();
        let tip_bg = theme_color(self.theme.window.background);

        // The user's messages: the list starts over when they change other
        // than by new ones at the end.
        let show_banner = settings.get(&keys::SHOW_USERCARD_BANNERS)
            && !streamer_mode::hides(settings, &keys::STREAMER_MODE_HIDE_USERCARD_BANNERS);
        let name_history_button = settings.get(&keys::SHOW_USERCARD_NAME_HISTORY_BUTTON);
        let logs_view = settings.get(&keys::SHOW_USERCARD_LOGS_VIEW);
        let Some(Dialog::UserCard(card)) = self.dialogs.get_mut(id) else {
            return div().into_any_element();
        };
        if let Some(loader) = &self.card_loader {
            loader.update_logs(&mut card.info);
        }
        let source = self.session.state.channel(&card.info.channel);
        let mut messages = card.info.messages(source, hide_similar);
        // `scrollbackUsercardLimit`: the newest ones stay.
        messages.drain(..messages.len().saturating_sub(usercard_limit));
        // By number: a message read back from disk is another `Arc`.
        let appended = card.shown.len() <= messages.len()
            && card
                .shown
                .iter()
                .zip(&messages)
                .all(|(a, b)| a.seq == b.seq);
        if appended {
            if messages.len() > card.shown.len() {
                let old = card.shown.len();
                card.list.splice(old..old, messages.len() - old);
            }
        } else {
            card.list.reset(messages.len());
        }
        card.selection.follow(&card.shown, &messages, source, 0);
        card.shown = messages;
        let focus_notes = card.notes.as_mut().and_then(|notes| {
            std::mem::take(&mut notes.focus).then(|| notes.input.focus_handle(cx))
        });
        if let Some(handle) = focus_notes {
            window.focus(&handle, cx);
        }

        let Some(Dialog::UserCard(card)) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return div().into_any_element();
        };
        let info = &card.info;
        let is_myself = info.is_myself(my_login);
        let shown_avatar = info.shown_avatar().map(str::to_owned);
        let avatar_image = if hide_avatar {
            Some(streamer_mode_avatar())
        } else {
            shown_avatar
                .as_deref()
                .and_then(|url| match self.images.get(url) {
                    Lookup::Ready(loaded) => Some(loaded.image),
                    Lookup::Loading | Lookup::Failed => None,
                })
        };
        let text = theme_color(self.theme.window.text);
        let dim = theme_color(self.theme.messages.text_colors.system);
        let border = theme_color(self.theme.tabs.divider_line);
        let button_bg = theme_color(self.theme.splits.input.background);
        let hover_bg = theme_color(self.theme.splits.header.border);

        let button = |name: SharedString, label: SharedString, enabled: bool| -> Stateful<Div> {
            div()
                .id(name)
                .flex_none()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(border)
                .bg(button_bg)
                .when(enabled, |b| {
                    b.cursor_pointer().hover(move |s| s.bg(hover_bg))
                })
                .when(!enabled, |b| b.opacity(0.5))
                .child(label)
        };
        let checkbox = |name: &'static str, label: &'static str, ticked: bool, enabled: bool| {
            button(
                name.into(),
                format!("{} {label}", if ticked { "☑" } else { "☐" }).into(),
                enabled,
            )
        };
        let copy = |name: &'static str, copy: String, tip: &'static str| {
            div()
                .id(name)
                .flex_none()
                .px(px(3.0))
                .cursor_pointer()
                .text_color(dim)
                .tooltip(self.tip(tip))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                }))
                .child("📋")
        };

        // First line: avatar, names, ID, follower count and dates.
        let profile_url = info.profile_url();
        let mut avatar = div()
            .id("avatar")
            .flex_none()
            .size(px(AVATAR_SIZE))
            .when_some(profile_url, |avatar, url| {
                avatar
                    .cursor_pointer()
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
            })
            .children(avatar_image.map(|image| img(image).id("avatar-image").size_full()));
        // No menu without an avatar (an invalid user's card).
        if shown_avatar.is_some() {
            avatar = avatar.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.with_card(id, cx, |card| {
                        card.avatar_menu = !card.avatar_menu;
                        None
                    });
                }),
            );
        }
        let mut avatar_column = div().flex().flex_col().gap(px(4.0)).child(avatar);
        // `switchAvatars`: only when 7TV has its own picture.
        if info.seventv_avatar.is_some() && !hide_avatar {
            let label = info.avatar_switch();
            avatar_column =
                avatar_column.child(button("switch-avatar".into(), label.into(), true).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.with_card(id, cx, |card| {
                            card.info.show_twitch_avatar = !card.info.show_twitch_avatar;
                            None
                        });
                    }),
                ));
        }

        let mut names = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(SharedString::from(info.name.clone())),
            )
            .child(copy("copy-name", info.name.clone(), "Copy name"));
        if let Some(viewers) = info.live_viewers {
            names = names.child(
                div()
                    .id("live")
                    .text_color(gpui::rgb(0xff3030))
                    .tooltip(self.tip(format!("Live with {} viewers", localize_number(viewers))))
                    .child("●"),
            );
        }
        if let Some(localized) = &info.localized_name {
            names = names
                .child(
                    div()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(SharedString::from(localized.clone())),
                )
                .child(copy(
                    "copy-localized",
                    localized.clone(),
                    "Copy localized name",
                ));
        }
        let (id_label, id_copy) = info.id_label.clone();
        names = names
            .child(div().text_color(dim).child(SharedString::from(id_label)))
            .child(copy("copy-id", id_copy, "Copy ID"));
        // Moltorino's "aka" button: the user's past logins.
        if name_history_button && info.is_twitch_user() && !info.user_name.is_empty() {
            let have_id = !info.user_id.is_empty();
            let mut aka = button(
                "aka".into(),
                info.name_history.button_label().into(),
                have_id,
            )
            .px(px(4.0))
            .py(px(0.0))
            .tooltip(self.tip(info.name_history.tooltip(have_id)));
            if have_id {
                aka = aka.on_click(cx.listener(move |this, _, _, cx| {
                    this.with_card_loader(id, cx, |loader, info| loader.toggle_name_history(info));
                }));
            }
            names = names.child(aka);
        }
        // The pin only exists when the card closes by itself.
        if auto_close {
            names = names.child(div().flex_1()).child(
                div()
                    .id("pin")
                    .cursor_pointer()
                    .px(px(4.0))
                    .rounded(px(3.0))
                    .when(card.pinned, |d| d.bg(hover_bg))
                    .tooltip(self.tip("Pin window"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.with_card(id, cx, |card| {
                            card.toggle_pinned();
                            None
                        });
                    }))
                    .child("📌"),
            );
        }
        let line = |text: &str| div().child(SharedString::from(text.to_owned()));
        let mut labels = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_hidden()
            .child(names);
        if let Some(pronouns) = &info.pronouns {
            labels = labels.child(line(pronouns));
        }
        labels = labels.child(line(&info.followers));
        let created = div()
            .id("created")
            .child(SharedString::from(info.created.clone()));
        labels = labels.child(match &info.created_tooltip {
            Some(tip) => created.tooltip(self.tip(tip.clone())),
            None => created,
        });
        if let Some((followage, ago)) = &info.followage {
            labels = labels.child(
                div()
                    .id("followage")
                    .tooltip(self.tip(ago.clone()))
                    .child(SharedString::from(followage.clone())),
            );
        }
        if let Some(subage) = &info.subage {
            labels = labels.child(line(subage));
        }
        if let Some(roles) = &info.roles {
            labels = labels.child(line(roles));
        }
        let first = div().flex().gap(px(8.0)).child(avatar_column).child(labels);
        // Moltorino: the profile banner atop the card, 5:1, cropped to fill.
        let banner = show_banner
            .then_some(info.banner.as_deref())
            .flatten()
            .and_then(|url| match self.images.get(url) {
                Lookup::Ready(loaded) => Some(loaded.image),
                Lookup::Loading | Lookup::Failed => None,
            })
            .map(|image| {
                let width = window.viewport_size().width - px(16.0);
                img(image)
                    .id("banner")
                    .w_full()
                    .h(width * 0.2)
                    .rounded(px(8.0))
                    .object_fit(gpui::ObjectFit::Cover)
            });

        // Second line: block, ignore highlights, notes, whisper, usercard,
        // logs, 7TV user, (un)mod and (un)vip.
        let mut second = div().flex().flex_wrap().gap(px(4.0));
        if !is_myself {
            let enabled = info.can_block() && logged_in;
            let mut block = checkbox("block", "Block", info.blocked, enabled);
            if enabled {
                block = block.on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_block(id, cx);
                }));
            }
            second = second.child(block);
            // Exact entries can be unticked; a regex match can't.
            let (ignoring, by_regex) = info.ignore_highlights(&blacklist);
            let enabled = info.loaded && !by_regex;
            let mut ignore = checkbox("ignore", "Ignore highlights", ignoring, enabled);
            if by_regex {
                ignore = ignore.tooltip(self.tip("Name matched by regex"));
            } else if let Some(hint) = info.ignore_highlights_hint() {
                ignore = ignore.tooltip(self.tip(hint));
            }
            if enabled {
                let user = info.user_name.clone();
                ignore = ignore.on_click(cx.listener(move |this, _, _, cx| {
                    let user = user.clone();
                    this.with_card(id, cx, move |_| {
                        Some(CardAction::IgnoreHighlights {
                            user,
                            ignore: !ignoring,
                        })
                    });
                }));
            }
            second = second.child(ignore);
        }
        let mut notes = button("notes".into(), "Add notes".into(), info.loaded);
        if info.loaded {
            notes = notes.on_click(cx.listener(move |this, _, _, cx| this.open_notes(id, cx)));
        }
        second = second.child(notes);
        if info.is_twitch_user() && !info.user_name.is_empty() {
            let (split, user) = (info.split, info.user_name.clone());
            second = second.child(button("whisper".into(), "Whisper".into(), true).on_click(
                cx.listener(move |this, _, _, cx| {
                    let user = user.clone();
                    this.with_card(id, cx, move |_| Some(CardAction::Whisper { split, user }));
                }),
            ));
        }
        // Not for special channels, where the URLs would be invalid.
        if info.on_twitch() {
            let url = viewercard_url(&info.channel, &info.user_name);
            second = second.child(
                button("usercard".into(), "Usercard".into(), true)
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
            );
            // Technorino's Logs button.
            let enabled = !info.user_name.is_empty();
            let mut logs = button("logs".into(), "Logs".into(), enabled);
            if enabled {
                let url = logs_url(&template, &info.channel, &info.user_name);
                logs = logs.on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)));
            }
            second = second.child(logs);
        }
        if seventv_button && let Some(stv) = &info.seventv_user_id {
            let url = seventv::user_page(stv);
            second = second.child(
                button("7tv-user".into(), "7TV User".into(), true)
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
            );
        }
        // Moltorino's "Logs view" (and back to "Messages").
        if logs_view && info.on_twitch() && !info.user_name.is_empty() {
            let (label, tip) = if info.logs.shown {
                ("Messages", "Return to recent messages")
            } else {
                ("Logs view", "Open logs view")
            };
            second = second.child(
                button("logs-view".into(), label.into(), true)
                    .tooltip(self.tip(tip))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_card_logs(id, cx))),
            );
        }
        if info.is_broadcaster(my_login) && !is_myself {
            for (label, command) in [
                ("Mod", "/mod"),
                ("Unmod", "/unmod"),
                ("VIP", "/vip"),
                ("Unvip", "/unvip"),
            ] {
                second = second.child(button(label.into(), label.into(), true).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.with_card(id, cx, |card| Some(card.info.command(command)));
                    }),
                ));
            }
        }

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(8.0))
            .children(banner)
            .child(first)
            .child(div().h(px(1.0)).bg(border))
            .child(second);

        // The notes preview (`updateNotes`), as plain text.
        let saved_notes = self
            .session
            .user_data
            .get(&info.user_id)
            .map(|u| u.notes.as_str());
        if let Some(preview) = notes_preview(saved_notes, hide_notes) {
            body = body.child(
                div()
                    .text_color(dim)
                    .child(SharedString::from(preview.to_owned())),
            );
        }

        // Third line: the timeout buttons, for moderators.
        if let Some(tools) = self.session.card_tools(info) {
            let titled = |title: &'static str, buttons: Div| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(div().text_color(dim).child(title))
                    .child(buttons)
            };
            let square = |name: SharedString, label: SharedString, enabled: bool| {
                button(name, label, enabled)
                    .min_w(px(40.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
            };
            let unban = tools.unban.map(|enabled| {
                square("unban".into(), "✔".into(), enabled).when(enabled, |unban| {
                    unban
                        .tooltip(self.tip("Unban"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.with_card(id, cx, |card| Some(card.info.command("/unban")));
                        }))
                })
            });
            let mut timeouts = div().flex();
            let has_timeouts = !tools.timeouts.is_empty();
            for (i, b) in tools.timeouts.into_iter().enumerate() {
                timeouts = timeouts.child(
                    square(
                        SharedString::from(format!("timeout-{i}")),
                        format!("{}{}", b.amount, b.unit).into(),
                        true,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let b = b.clone();
                        this.with_card(id, cx, move |card| Some(card.info.timeout_command(&b)));
                    })),
                );
            }
            let confirm = tools.confirm_ban;
            let ban = square("ban".into(), "🚫".into(), true)
                .tooltip(self.tip("Ban"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.with_card(id, cx, |card| {
                        card.confirm_ban = confirm;
                        (!confirm).then(|| card.info.command("/ban"))
                    });
                }));
            body = body.child(div().h(px(1.0)).bg(border));
            if unban.is_some() || has_timeouts || tools.ban {
                body = body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(16.0))
                        .children(unban.map(|unban| titled("Unban", div().flex().child(unban))))
                        .when(has_timeouts, |row| row.child(titled("Timeouts", timeouts)))
                        .when(tools.ban, |row| {
                            row.child(titled("Ban", div().flex().child(ban)))
                        }),
                );
            }
            body = body.children(
                tools
                    .lines
                    .into_iter()
                    .enumerate()
                    .map(|(i, line)| self.card_line(i, line)),
            );
        }

        // Fourth line: the user's latest messages in the channel, or their
        // logs.
        let logs_shown = logs_view && info.logs.shown;
        let messages = if logs_shown {
            div().into_any_element()
        } else if card.shown.is_empty() {
            div()
                .flex_1()
                .flex()
                .justify_center()
                .pt(px(8.0))
                .text_color(dim)
                .child("No recent messages")
                .into_any_element()
        } else {
            let this = cx.weak_entity();
            self.selectable_messages(
                id,
                div()
                    .id(("card-messages", id))
                    .flex_1()
                    .min_h(px(120.0))
                    .overflow_hidden(),
                cx,
            )
            .bg(theme_color(self.theme.messages.backgrounds.regular))
            .font_family(self.style.font.clone())
            .text_size(self.style.font_size)
            .child(
                list(card.list.clone(), move |index, _, cx| {
                    this.upgrade().map_or_else(
                        || div().into_any_element(),
                        |this| this.update(cx, |this, cx| this.dialog_row(id, index, cx)),
                    )
                })
                .size_full(),
            )
            .into_any_element()
        };

        let overlay = self.card_overlay(id, card, &shown_avatar, tip_bg, border, cx);
        let logs = logs_shown.then(|| self.card_logs(id, &template, cx));
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .text_size(px(13.0))
            .bg(theme_color(self.theme.window.background))
            .text_color(text)
            .child(body)
            .child(div().h(px(1.0)).bg(border))
            .when(!logs_shown, |d| d.child(messages))
            .children(logs)
            .children(overlay)
            .into_any_element()
    }

    /// A line under the moderation buttons.
    fn card_line(&self, index: usize, line: CardLine) -> Div {
        let colors = &self.theme.messages.text_colors;
        let link = line.link.map(|(label, url)| {
            div()
                .id(("card-line-link", index))
                .cursor_pointer()
                .text_color(theme_color(colors.link))
                .hover(|style| style.underline())
                .child(label)
                .on_click(move |_, _, _| open_url(&url))
        });
        div()
            .flex()
            .flex_wrap()
            .gap_x(px(6.0))
            .text_color(if line.warning {
                gpui::rgb(WARNING)
            } else {
                theme_color(colors.system)
            })
            .child(SharedString::from(line.text))
            .children(link)
    }

    /// What sits on top of a card: the notes editor, the block or ban
    /// confirmation or the avatar's menu.
    fn card_overlay(
        &self,
        id: u64,
        card: &CardDialog,
        avatar: &Option<String>,
        background: gpui::Rgba,
        border: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let panel = |title: String| {
            div()
                .absolute()
                .top(px(40.0))
                .left(px(16.0))
                .right(px(16.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(10.0))
                .rounded(px(super::polish::POPUP_RADIUS))
                .border_1()
                .border_color(border)
                .bg(background)
                .shadow(super::polish::popup_shadow())
                // Clicks stay out of the card underneath.
                .occlude()
                .child(div().font_weight(gpui::FontWeight::BOLD).child(title))
        };
        let action = |name: &'static str| {
            div()
                .id(name)
                .px(px(10.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(border)
                .cursor_pointer()
                .child(name)
        };
        let user = card.info.user_name.clone();
        if let Some(notes) = &card.notes {
            return Some(
                panel(format!("Editing notes for {}", card.info.notes_name()))
                    .child(
                        div()
                            .p(px(4.0))
                            .border_1()
                            .border_color(border)
                            .bg(theme_color(self.theme.splits.input.background))
                            .font_family(self.style.font.clone())
                            .child(notes.input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(action("OK").on_click(cx.listener(move |this, _, _, cx| {
                                let text = this.notes_text(id, cx);
                                this.finish_notes(id, text, cx);
                            })))
                            .child(action("Cancel").on_click(
                                cx.listener(move |this, _, _, cx| this.finish_notes(id, None, cx)),
                            )),
                    ),
            );
        }
        if card.confirm_block {
            return Some(
                panel(format!("Blocking {user}"))
                    .child(SharedString::from(format!(
                        "Blocking {user} can cause unintended side-effects like unfollowing.\n\nAre you sure you want to block {user}?"
                    )))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(action("Yes").on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Dialog::UserCard(card)) = this.dialogs.get_mut(id) {
                                    card.confirm_block = false;
                                }
                                this.set_card_blocked(id, true, cx);
                            })))
                            .child(action("Cancel").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.with_card(id, cx, |card| {
                                        card.confirm_block = false;
                                        None
                                    });
                                },
                            ))),
                    ),
            );
        }
        if card.confirm_ban {
            return Some(
                panel(format!("Banning {}", card.info.name))
                    .child(SharedString::from(CardTools::ban_question(&card.info)))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(action("Ban").on_click(cx.listener(move |this, _, _, cx| {
                                this.with_card(id, cx, |card| {
                                    card.confirm_ban = false;
                                    Some(card.info.command("/ban"))
                                });
                            })))
                            .child(action("Cancel").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.with_card(id, cx, |card| {
                                        card.confirm_ban = false;
                                        None
                                    });
                                },
                            ))),
                    ),
            );
        }
        if card.info.name_history_open {
            let history = &card.info.name_history;
            let mut popup = div()
                .absolute()
                .top(px(30.0))
                .right(px(16.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .p(px(8.0))
                .rounded(px(super::polish::POPUP_RADIUS))
                .border_1()
                .border_color(border)
                .bg(background)
                .shadow(super::polish::popup_shadow())
                .occlude()
                .id("name-history")
                .max_h(px(340.0))
                .overflow_y_scroll();
            let dim = theme_color(self.theme.messages.text_colors.system);
            if let Some(status) = history.status() {
                popup = popup.child(div().text_color(dim).child(status));
            }
            if let NameHistory::Loaded(entries) = history {
                for entry in entries {
                    popup = popup.child(
                        div()
                            .flex()
                            .gap(px(16.0))
                            .child(
                                div()
                                    .w(px(150.0))
                                    .child(SharedString::from(entry.login.clone())),
                            )
                            .child(
                                div()
                                    .w(px(100.0))
                                    .flex()
                                    .justify_end()
                                    .text_color(dim)
                                    .child(SharedString::from(entry.from.clone())),
                            )
                            .child(div().text_color(dim).child("-"))
                            .child(
                                div()
                                    .text_color(dim)
                                    .child(SharedString::from(entry.to.clone())),
                            ),
                    );
                }
            }
            if let Some(note) = history.limit_note() {
                popup = popup.child(div().text_color(dim).child(SharedString::from(note)));
            }
            return Some(
                div()
                    .absolute()
                    .size_full()
                    .id("name-history-backdrop")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.with_card(id, cx, |card| {
                            card.info.name_history_open = false;
                            None
                        });
                    }))
                    .child(popup.on_click(|_, _, cx| cx.stop_propagation())),
            )
            .map(|d| div().absolute().size_full().child(d));
        }
        if card.logs_periods_menu
            && let Some(periods) = card.info.logs.periods.ready()
        {
            let mut menu = div()
                .id("log-periods")
                .absolute()
                .top(px(60.0))
                .left(px(40.0))
                .flex()
                .flex_col()
                .py(px(4.0))
                .rounded(px(super::polish::POPUP_RADIUS))
                .border_1()
                .border_color(border)
                .bg(background)
                .shadow(super::polish::popup_shadow())
                .occlude()
                .max_h(px(320.0))
                .overflow_y_scroll();
            for (i, period) in periods.iter().enumerate() {
                let selected = i == card.info.logs.selected;
                menu = menu.child(
                    div()
                        .id(("period", i))
                        .px(px(10.0))
                        .py(px(2.0))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(border))
                        .hover(|s| s.bg(border))
                        .child(SharedString::from(period.label()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(Dialog::UserCard(card)) = this.dialogs.get_mut(id) {
                                card.logs_periods_menu = false;
                            }
                            this.with_card_loader(id, cx, |loader, info| {
                                loader.select_log_period(info, i);
                            });
                        })),
                );
            }
            return Some(div().absolute().size_full().child(menu));
        }
        if card.avatar_menu {
            let url = avatar.clone().unwrap_or_default();
            let chat = card.info.own_chat();
            let item = |name: &'static str| {
                div()
                    .id(name)
                    .px(px(8.0))
                    .py(px(3.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(border))
                    .child(name)
            };
            let close_menu = move |this: &mut Self, cx: &mut Context<Self>| {
                if let Some(Dialog::UserCard(card)) = this.dialogs.get_mut(id) {
                    card.avatar_menu = false;
                }
                cx.notify();
            };
            let (open, copied) = (url.clone(), url);
            let open_chat = chat.map(|chat| {
                let (in_popup, in_tab) = (chat.clone(), chat);
                let popup = item("Open channel in a new popup window").on_click(cx.listener(
                    move |this, _, _, cx| {
                        close_menu(this, cx);
                        this.card_action(CardAction::OpenChannelInPopup(in_popup.clone()), cx);
                    },
                ));
                let tab = item("Open channel in a new tab").on_click(cx.listener(
                    move |this, _, _, cx| {
                        close_menu(this, cx);
                        this.card_action(CardAction::OpenChannelInTab(in_tab.clone()), cx);
                    },
                ));
                [popup, tab]
            });
            return Some(
                div()
                    .absolute()
                    .top(px(8.0 + AVATAR_SIZE))
                    .left(px(8.0))
                    .flex()
                    .flex_col()
                    .py(px(4.0))
                    .rounded(px(super::polish::POPUP_RADIUS))
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .shadow(super::polish::popup_shadow())
                    .occlude()
                    .child(item("Open avatar in browser").on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.open_url(&open);
                            close_menu(this, cx);
                        },
                    )))
                    .child(
                        item("Copy avatar link").on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                            close_menu(this, cx);
                        })),
                    )
                    .children(open_chat.into_iter().flatten()),
            );
        }
        None
    }

    /// Runs `f` with the card loader on card `id`'s state.
    fn with_card_loader(
        &mut self,
        id: u64,
        cx: &mut Context<Self>,
        f: impl FnOnce(&CardLoader, &mut CardInfo),
    ) {
        if let (Some(loader), Some(open)) = (&self.card_loader, self.dialogs.open.get_mut(&id))
            && let Dialog::UserCard(card) = &mut open.dialog
        {
            f(loader, &mut card.info);
        }
        cx.notify();
    }

    /// The "Logs view" button: makes the filter box the first time.
    fn toggle_card_logs(&mut self, id: u64, cx: &mut Context<Self>) {
        let colors = self.input_colors();
        let needs_filter = matches!(
            self.dialogs.open.get(&id).map(|o| &o.dialog),
            Some(Dialog::UserCard(card)) if card.logs_filter.is_none()
        );
        if needs_filter {
            let input = cx.new(|cx| {
                let mut input = ChatInput::new(colors, cx);
                input.enter_accepts = true;
                input.passes_escape = true;
                input
            });
            let events = cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
                match event {
                    InputEvent::Edited => {
                        let text = input.read(cx).text().to_owned();
                        this.with_card(id, cx, move |card| {
                            card.info.logs.filter = text;
                            None
                        });
                    }
                    // Enter: "Search all history".
                    InputEvent::Accept => {
                        this.with_card_loader(id, cx, |loader, info| loader.search_logs(info, 0));
                    }
                    _ => {}
                }
            });
            if let Some(Dialog::UserCard(card)) = self.dialogs.get_mut(id) {
                card.logs_filter = Some((input, events));
            }
        }
        if let Some(open) = self.dialogs.open.get_mut(&id) {
            open.refocus = true;
        }
        self.with_card_loader(id, cx, |loader, info| loader.toggle_logs(info));
    }

    /// Moltorino's `UserLogsView`: period picker, filter and search, and
    /// the logged messages as text.
    fn card_logs(&mut self, id: u64, logs_template: &str, cx: &mut Context<Self>) -> AnyElement {
        let dim = theme_color(self.theme.messages.text_colors.system);
        let border = theme_color(self.theme.tabs.divider_line);
        let button_bg = theme_color(self.theme.splits.input.background);
        let hover_bg = theme_color(self.theme.splits.header.border);
        let message_bg = theme_color(self.theme.messages.backgrounds.regular);
        let font = self.style.font.clone();
        let font_size = self.style.font_size;
        let Some(Dialog::UserCard(card)) = self.dialogs.get_mut(id) else {
            return div().into_any_element();
        };
        let logs = &mut card.info.logs;
        let lines = logs.lines();
        let status = logs.status();
        let failed = logs.failed();
        let searching = logs.search.is_some();
        let (older, newer) = (logs.can_go_older(), logs.can_go_newer());
        let selected = logs.selected;
        let period_label = logs
            .selected_period()
            .map_or_else(|| "No logs".to_owned(), |p| p.label());
        let has_periods = logs.periods.ready().is_some_and(|p| !p.is_empty());
        let can_search = !logs.filter.trim().is_empty();
        if card.logs_lines != lines.len() {
            card.logs_lines = lines.len();
            card.logs_scroll
                .scroll_to_item(lines.len().saturating_sub(1), gpui::ScrollStrategy::Bottom);
        }
        let scroll = card.logs_scroll.clone();
        let filter = card.logs_filter.as_ref().map(|(input, _)| input.clone());
        let channel = card.info.channel.clone();
        let web = logs_url(logs_template, &card.info.channel, &card.info.user_name);

        let button = |name: SharedString, label: SharedString, enabled: bool| -> Stateful<Div> {
            div()
                .id(name)
                .flex_none()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(border)
                .bg(button_bg)
                .when(enabled, |b| {
                    b.cursor_pointer().hover(move |s| s.bg(hover_bg))
                })
                .when(!enabled, |b| b.opacity(0.5))
                .child(label)
        };
        let mut older_button = button("logs-older".into(), "◀".into(), older);
        if older {
            older_button = older_button.on_click(cx.listener(move |this, _, _, cx| {
                this.with_card_loader(id, cx, |loader, info| {
                    loader.select_log_period(info, selected + 1);
                });
            }));
        }
        let mut newer_button = button("logs-newer".into(), "▶".into(), newer);
        if newer {
            newer_button = newer_button.on_click(cx.listener(move |this, _, _, cx| {
                this.with_card_loader(id, cx, |loader, info| {
                    loader.select_log_period(info, selected.saturating_sub(1));
                });
            }));
        }
        let picker_enabled = has_periods && !searching;
        let mut picker = button(
            "logs-period".into(),
            format!("{period_label} ▾").into(),
            picker_enabled,
        )
        .min_w(px(150.0));
        if picker_enabled {
            picker = picker.on_click(cx.listener(move |this, _, _, cx| {
                this.with_card(id, cx, |card| {
                    card.logs_periods_menu = !card.logs_periods_menu;
                    None
                });
            }));
        }
        let controls = div()
            .flex()
            .gap(px(4.0))
            .items_center()
            .child(older_button)
            .child(picker)
            .child(newer_button)
            .child(div().flex_1())
            .child(
                button("logs-web".into(), "Open on web".into(), true)
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&web))),
            );
        let search_button = if searching {
            button("logs-back".into(), "Back to period".into(), true).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.with_card_loader(id, cx, |_, info| CardLoader::end_log_search(info));
                },
            ))
        } else {
            let mut b = button(
                "logs-search".into(),
                "Search all history".into(),
                can_search,
            );
            if can_search {
                b = b.on_click(cx.listener(move |this, _, _, cx| {
                    this.with_card_loader(id, cx, |loader, info| loader.search_logs(info, 0));
                }));
            }
            b
        };
        let search_row = div()
            .flex()
            .gap(px(4.0))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .px(px(4.0))
                    .py(px(2.0))
                    .border_1()
                    .border_color(border)
                    .bg(button_bg)
                    .font_family(font.clone())
                    .children(filter),
            )
            .child(search_button);
        let mut status_row = div()
            .flex()
            .gap(px(6.0))
            .items_center()
            .text_color(dim)
            .child(SharedString::from(status));
        if failed {
            status_row =
                status_row.child(button("logs-retry".into(), "Retry".into(), true).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.with_card_loader(id, cx, |loader, info| loader.retry_logs(info));
                    }),
                ));
        }
        let rows = lines.clone();
        let list = uniform_list("logs-lines", lines.len(), move |range, _, _| {
            range
                .map(|i| {
                    let line = &rows[i];
                    let (copy_text, day) = (
                        line.text.clone(),
                        lurkology_day_url(&channel, &line.utc_date),
                    );
                    div()
                        .id(("log-line", i))
                        .flex()
                        .gap(px(6.0))
                        .px(px(4.0))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .hover(|s| s.bg(hover_bg))
                        .cursor_pointer()
                        // Click copies the message; middle-click opens the day
                        // on lurkology.
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        })
                        .on_mouse_down(MouseButton::Middle, move |_, _, cx| cx.open_url(&day))
                        .child(
                            div()
                                .flex_none()
                                .text_color(dim)
                                .child(SharedString::from(line.time.clone())),
                        )
                        .child(SharedString::from(line.text.clone()))
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&scroll)
        .size_full();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(8.0))
            .min_h(px(120.0))
            .child(controls)
            .child(search_row)
            .child(status_row)
            .child(
                div()
                    .flex_1()
                    .min_h(px(80.0))
                    .bg(message_bg)
                    .font_family(font)
                    .text_size(font_size)
                    .child(list),
            )
            .into_any_element()
    }

    /// The Block checkbox: blocking asks first, unblocking doesn't.
    fn toggle_block(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(Dialog::UserCard(card)) = self.dialogs.get_mut(id) else {
            return;
        };
        if card.info.blocked {
            self.set_card_blocked(id, false, cx);
        } else {
            card.confirm_block = true;
            cx.notify();
        }
    }

    fn set_card_blocked(&mut self, id: u64, block: bool, cx: &mut Context<Self>) {
        if let (Some(loader), Some(open)) = (&self.card_loader, self.dialogs.open.get_mut(&id))
            && let Dialog::UserCard(card) = &mut open.dialog
        {
            loader.set_blocked(&mut card.info, block);
        }
        cx.notify();
    }

    /// "Add notes": the editor, filled with the saved notes.
    fn open_notes(&mut self, id: u64, cx: &mut Context<Self>) {
        let colors = self.input_colors();
        let Some(Dialog::UserCard(card)) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return;
        };
        let saved = self
            .session
            .user_data
            .get(&card.info.user_id)
            .map(|u| u.notes.clone())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            let mut input = ChatInput::new(colors, cx);
            input.set_text(&saved);
            input
        });
        // Enter hands over the text and empties the input.
        let submitted = cx.subscribe(&input, move |this, _, Submit(text), cx| {
            this.finish_notes(id, Some(text.clone()), cx);
        });
        let cancelled = cx.subscribe(&input, move |this, _, _: &Cancelled, cx| {
            this.finish_notes(id, None, cx);
        });
        if let Some(Dialog::UserCard(card)) = self.dialogs.get_mut(id) {
            card.notes = Some(NotesEditor {
                input,
                focus: true,
                _events: [submitted, cancelled],
            });
        }
        cx.notify();
    }

    /// What the notes editor holds.
    fn notes_text(&self, id: u64, cx: &Context<Self>) -> Option<String> {
        let Some(Dialog::UserCard(card)) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return None;
        };
        let notes = card.notes.as_ref()?;
        Some(notes.input.read(cx).text().to_owned())
    }

    /// Enter or OK (`Some` with the text) or Cancel in the notes editor.
    fn finish_notes(&mut self, id: u64, text: Option<String>, cx: &mut Context<Self>) {
        let Some(Dialog::UserCard(card)) = self.dialogs.get_mut(id) else {
            return;
        };
        let Some(notes) = card.notes.take() else {
            return;
        };
        drop(notes);
        let action = text.map(|notes| CardAction::SetNotes {
            user_id: card.info.user_id.clone(),
            notes,
        });
        match action {
            Some(action) => self.card_action(action, cx),
            None => cx.notify(),
        }
    }
}
