//! The user card: who a chatter is, moderation buttons and their recent
//! messages in the channel.
//!
//! Ported from `src/widgets/dialogs/UserInfoPopup.cpp` (with its
//! `TimeoutWidget`) and the helpers it uses: `formatLongFriendlyDuration`,
//! `localizeNumbers`, `LiveIndicator` and `IvrApi::getSubage`.

use std::collections::HashSet;

use chatterino_core::highlights::BlacklistUser;
use chatterino_core::layout::SplitId;
use chatterino_core::user_data::{UserDataStore, notes_preview};
use chatterino_core::{Channel, ChatState};
use chatterino_helix::Helix;
use chatterino_providers::seventv;
use chatterino_session::card_tools::CardTools;
use chatterino_session::hotkeys::{Pressed, Sequence};
pub use chatterino_session::user_card::CardAction;
use chatterino_session::user_card::{
    CardInfo, CardLoader, FetchOptions, localize_number, viewercard_url,
};
use chatterino_session::{Repaint, Session};
use eframe::egui::{self, Color32, RichText, vec2};
use tokio::runtime::Handle;

use crate::chat_view::{ChatAction, ChatView};
use crate::emotes::Badges;
use crate::images::ImageStore;
use crate::user_notes::{NotesDialog, NotesResult};

/// `/misc/scrollback/usercardLimit`'s minimum size for the message list.
const MESSAGES_MIN_SIZE: egui::Vec2 = vec2(400.0, 275.0);
const DEFAULT_SIZE: egui::Vec2 = vec2(420.0, 600.0);
const AVATAR_SIZE: f32 = 100.0;
/// Card views draw their messages with split IDs counted down from here,
/// so they never share a layout cache with a real split.
const VIEW_ID_BASE: u64 = u64::MAX / 2;

/// What the app knows that the cards need each frame.
pub struct CardEnv<'a> {
    pub session: &'a Session,
    pub state: &'a ChatState,
    pub my_login: Option<&'a str>,
    /// `/behaviour/autoCloseUserPopup`
    pub auto_close: bool,
    pub blacklist: &'a [BlacklistUser],
    pub blocked_user_ids: &'a HashSet<String>,
    /// Notes (and colors) by user ID.
    pub user_data: &'a UserDataStore,
    /// Streamer mode is on and `/streamerMode/hideUserNotes` is set.
    pub hide_notes: bool,
    /// Streamer mode is on and `/streamerMode/hideUsercardAvatars` is set:
    /// the streamer mode picture is shown instead (`loadCurrentAvatar`).
    pub hide_avatar: bool,
    /// Technorino `/misc/stvUsercardButton`: the "7TV User" button.
    pub seventv_button: bool,
    /// `/misc/logsUrl`, for the Logs button (see [`logs_url`]).
    pub logs_url: &'a str,
    /// `/appearance/messages/hideSimilar` (`MessageLayout` hides them in
    /// every view).
    pub hide_similar: bool,
    /// `scrollbackUsercardLimit`: how many of the user's messages it keeps.
    pub scrollback_limit: usize,
    /// The popup window hotkeys (`execModeratorAction`, `pin`).
    pub hotkeys: &'a [chatterino_settings::hotkeys::Hotkey],
    /// `/usercard/showBanners`, unless streamer mode hides banners.
    pub show_banner: bool,
    /// `/usercard/showNameHistoryButton`: the "aka" button.
    pub name_history_button: bool,
    /// `/usercard/showLogsView`: the "Logs view" button.
    pub logs_view: bool,
}

/// What a card's Moltorino buttons ask the loader for.
enum Request {
    NameHistory,
    ToggleLogs,
    Period(usize),
    Search,
    EndSearch,
    Retry,
}

pub use chatterino_session::commands::logs_url;

/// A card: what it shows, and its window.
struct Card {
    info: CardInfo,
    notes_dialog: Option<NotesDialog>,
    notes_cache: egui_commonmark::CommonMarkCache,
    confirm_block: bool,
    confirm_ban: bool,
    pinned: bool,
    /// The hotkeys' keys pressed so far.
    sequence: Sequence,
    open: bool,
    /// The size it opened at; the window is only told this once.
    size: egui::Vec2,
    /// Its own window (`UserInfoPopup` is a top-level window in C++).
    window: crate::popup_viewport::DialogWindow,
}

impl Card {
    /// Whether it asks something before going on.
    fn is_asking(&self) -> bool {
        self.confirm_block || self.confirm_ban
    }

    /// Does what a moderation button or hotkey says, or asks first.
    fn moderate(&mut self, action: CardAction, actions: &mut Vec<CardAction>) {
        match action {
            CardAction::ConfirmBan => self.confirm_ban = true,
            action => actions.push(action),
        }
    }
}

impl std::ops::Deref for Card {
    type Target = CardInfo;

    fn deref(&self) -> &CardInfo {
        &self.info
    }
}

impl std::ops::DerefMut for Card {
    fn deref_mut(&mut self) -> &mut CardInfo {
        &mut self.info
    }
}

pub struct UserCards {
    ctx: egui::Context,
    loader: CardLoader,
    cards: Vec<Card>,
    next_id: u64,
    view: ChatView,
    /// The size the last card was resized to: new cards open at it.
    size: egui::Vec2,
}

impl UserCards {
    /// Whether none is open.
    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    pub fn new(
        runtime: Handle,
        http: reqwest::Client,
        helix: Helix,
        repaint: Repaint,
        ctx: egui::Context,
    ) -> Self {
        let mut view = ChatView::default();
        view.card_view = true;
        Self {
            ctx,
            loader: CardLoader::new(runtime, http, helix, repaint),
            cards: Vec::new(),
            next_id: 0,
            view,
            size: DEFAULT_SIZE,
        }
    }

    pub fn set_badge_options(&mut self, options: crate::chat_view::BadgeOptions) {
        self.view.set_badge_options(options);
    }

    pub fn set_element_options(&mut self, options: &crate::chat_view::ElementOptions) {
        self.view.set_element_options(options);
    }

    pub fn set_paint_options(&mut self, options: crate::chat_view::PaintOptions) {
        self.view.paint = options;
    }

    pub fn set_timestamp_options(&mut self, options: &crate::chat_view::TimestampOptions) {
        self.view.set_timestamp_options(options);
    }

    pub fn set_header_options(&mut self, options: crate::chat_view::HeaderOptions) {
        self.view.set_header_options(options);
    }

    pub fn set_hidden_messages(&mut self, hidden: crate::chat_view::HiddenMessages) {
        self.view.set_hidden_messages(hidden);
    }

    /// `ChannelView::showUserInfoPopup` and `UserInfoPopup::setData`:
    /// `name` may be `id:<user id>`.
    /// `shown` is what the split shows.
    pub fn open(
        &mut self,
        name: &str,
        channel: &str,
        split: SplitId,
        shown: Option<&Channel>,
        session: &Session,
    ) {
        let id = self.next_id;
        self.next_id += 1;
        let info = session.new_card(id, name, channel, split, shown);
        self.loader
            .fetch(&info, &FetchOptions::from_session(session));
        // QPoint offset(width / 3, height / 5) from the cursor, on the
        // screen: the card can open from any window.
        self.cards.push(Card {
            info,
            notes_dialog: None,
            notes_cache: Default::default(),
            confirm_block: false,
            confirm_ban: false,
            pinned: false,
            sequence: Sequence::default(),
            open: true,
            size: self.size,
            window: crate::popup_viewport::DialogWindow::at_cursor(&self.ctx, vec2(140.0, 100.0)),
        });
    }

    /// Applies finished requests. Call once per frame.
    fn poll(&mut self, env: &CardEnv, actions: &mut Vec<CardAction>) {
        for (id, loaded) in self.loader.poll() {
            if let Some(card) = self.cards.iter_mut().find(|c| c.id == id) {
                card.info.apply(loaded, env.blocked_user_ids, actions);
            }
        }
    }

    /// Draws every open card. Returns what the cards ask for, and the
    /// clicks in their message lists with the split they belong to.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        env: &CardEnv,
        images: &mut ImageStore,
        badges: &Badges,
        badge_generation: u64,
    ) -> (Vec<CardAction>, Vec<(SplitId, ChatAction)>) {
        let mut actions = Vec::new();
        let mut chat_actions = Vec::new();
        self.poll(env, &mut actions);
        let mut block_changes = Vec::new();
        let mut requests = Vec::new();
        for card in &mut self.cards {
            let mut open = card.open;
            let mut window = std::mem::take(&mut card.window);
            let title = card.title.clone();
            let shown = crate::popup_viewport::show(
                ctx,
                ("usercard", card.id),
                &title,
                card.size,
                egui::vec2(300.0, 250.0),
                &mut window,
                |ui| {
                    card_ui(
                        ui,
                        card,
                        env,
                        images,
                        badges,
                        badge_generation,
                        &mut self.view,
                        &mut actions,
                        &mut chat_actions,
                        &mut block_changes,
                        &mut requests,
                    );
                },
            );
            card.window = window;
            // Cards open at the size the last one was resized to.
            if let Some(size) = shown.size.filter(|s| s.x >= 100.0 && s.y >= 100.0) {
                self.size = size;
            }
            // The notes editor, in a window of its own.
            let editing_notes = card.notes_dialog.is_some();
            let card_id = card.id;
            if let Some(dialog) = &mut card.notes_dialog {
                match dialog.show(ctx, egui::Id::unique(("usernotes", card_id))) {
                    NotesResult::Open => {}
                    NotesResult::Save(notes) => {
                        actions.push(CardAction::SetNotes {
                            user_id: card.user_id.clone(),
                            notes,
                        });
                        card.notes_dialog = None;
                    }
                    NotesResult::Cancel => card.notes_dialog = None,
                }
            }
            // Escape goes to the notes editor or a confirmation first.
            if shown.close_requested || (shown.escape && !editing_notes && !card.is_asking()) {
                open = false;
            }
            // The "Automatically close usercard when it loses focus" setting.
            if env.auto_close
                && !card.pinned
                && !card.is_asking()
                && !editing_notes
                && shown.focus_lost
            {
                open = false;
            }
            card.open = open;
        }
        for (id, block) in block_changes {
            if let Some(card) = self.cards.iter_mut().find(|c| c.id == id) {
                self.loader.set_blocked(&mut card.info, block);
            }
        }
        for (id, request) in requests {
            let Some(card) = self.cards.iter_mut().find(|c| c.id == id) else {
                continue;
            };
            let info = &mut card.info;
            match request {
                Request::NameHistory => self.loader.toggle_name_history(info),
                Request::ToggleLogs => self.loader.toggle_logs(info),
                Request::Period(index) => self.loader.select_log_period(info, index),
                Request::Search => self.loader.search_logs(info, 0),
                Request::EndSearch => CardLoader::end_log_search(info),
                Request::Retry => self.loader.retry_logs(info),
            }
        }
        for card in &mut self.cards {
            self.loader.update_logs(&mut card.info);
        }
        self.cards.retain(|c| c.open);
        (actions, chat_actions)
    }
}

/// `UserInfoPopup`'s hotkeys: `execModeratorAction` (ban, unban or the
/// Nth timeout button) and `pin`. Escape (`delete`) closes the card in
/// [`UserCards::show`].
fn popup_hotkeys(ui: &egui::Ui, card: &mut Card, env: &CardEnv, actions: &mut Vec<CardAction>) {
    let presses: Vec<_> = ui.input(|i| {
        i.events
            .iter()
            .filter(|e| !matches!(e, egui::Event::Key { repeat: true, .. }))
            .filter_map(crate::settings_dialog::hotkeys::press_of)
            .collect()
    });
    // What is typed in a text field is only text.
    let typing = ui.ctx().egui_wants_keyboard_input();
    for press in presses {
        if typing && press.types_text() {
            continue;
        }
        let Pressed::Hotkeys(found) = card.sequence.press(env.hotkeys, press) else {
            continue;
        };
        for hotkey in found {
            match hotkey.action.as_str() {
                "execModeratorAction" => {
                    match env.session.card_hotkey(&card.info, &hotkey.arguments) {
                        Ok(action) => card.moderate(action, actions),
                        Err(err) => tracing::warn!("{err}"),
                    }
                }
                "pin" => card.pinned = !card.pinned,
                _ => {}
            }
        }
    }
}

/// `addCopyableLabel`: a label with a copy button after it.
fn copyable(ui: &mut egui::Ui, text: RichText, copy: &str, tooltip: &str) {
    ui.label(text);
    if ui
        .add(egui::Button::new(RichText::new("📋").small()).frame(false))
        .on_hover_text(tooltip)
        .clicked()
    {
        ui.ctx().copy_text(copy.to_owned());
    }
}

#[allow(clippy::too_many_arguments)]
fn card_ui(
    ui: &mut egui::Ui,
    card: &mut Card,
    env: &CardEnv,
    images: &mut ImageStore,
    badges: &Badges,
    badge_generation: u64,
    view: &mut ChatView,
    actions: &mut Vec<CardAction>,
    chat_actions: &mut Vec<(SplitId, ChatAction)>,
    block_changes: &mut Vec<(u64, bool)>,
    requests: &mut Vec<(u64, Request)>,
) {
    let channel = env.state.channel(&card.channel);
    let is_myself = card.is_myself(env.my_login);
    let is_broadcaster = card.is_broadcaster(env.my_login);
    // Not under a confirmation or a menu (Qt's modal boxes and menus take
    // the keys).
    if !card.is_asking() && !ui.ctx().any_popup_open() {
        popup_hotkeys(ui, card, env, actions);
    }

    // Moltorino: the profile banner, above everything, 5:1 and cropped to
    // fill.
    if env.show_banner
        && let Some(url) = card.banner.clone()
    {
        let mut movie = images.movie();
        if let Some(image) = images.get(&url) {
            let width = ui.available_width();
            let (rect, _) =
                ui.allocate_exact_size(vec2(width, (width * 0.2).round()), egui::Sense::hover());
            let frame = movie.frame(image);
            let uv = cover_uv(frame.uv, image.size, rect.size());
            egui::Image::from_texture((frame.texture, rect.size()))
                .uv(uv)
                .corner_radius(8.0)
                .paint_at(ui, rect);
            movie.schedule(ui.ctx());
        }
    }

    // First line: avatar, names, ID, follower count and dates.
    ui.horizontal(|ui| {
        let shown = card.shown_avatar().map(str::to_owned);
        let avatar = ui
            .vertical(|ui| {
                let (rect, avatar) =
                    ui.allocate_exact_size(vec2(AVATAR_SIZE, AVATAR_SIZE), egui::Sense::click());
                // An animated 7TV avatar plays like in a QMovie, waking
                // the card when its next frame is due.
                let mut movie = images.movie();
                if env.hide_avatar {
                    egui::Image::new(egui::include_image!("../../../resources/streamerMode.png"))
                        .paint_at(ui, rect);
                } else if let Some(img) = shown.as_deref().and_then(|u| images.get(u)) {
                    let frame = movie.frame(img);
                    ui.painter()
                        .image(frame.texture, rect, frame.uv, Color32::WHITE);
                    movie.schedule(ui.ctx());
                }
                // `switchAvatars`: only when 7TV has its own picture.
                if card.seventv_avatar.is_some()
                    && !env.hide_avatar
                    && ui.small_button(card.avatar_switch()).clicked()
                {
                    card.show_twitch_avatar = !card.show_twitch_avatar;
                }
                avatar
            })
            .inner;
        if avatar.clicked()
            && let Some(url) = card.profile_url()
        {
            open_url(&url);
        }
        // No menu without an avatar (an invalid user's card).
        if shown.is_some() {
            avatar.context_menu(|ui| {
                let url = shown.clone().unwrap_or_default();
                if ui.button("Open avatar in browser").clicked() {
                    open_url(&url);
                    ui.close();
                }
                if ui.button("Copy avatar link").clicked() {
                    ui.ctx().copy_text(url);
                    ui.close();
                }
                let Some(chat) = card.own_chat() else {
                    return;
                };
                if ui.button("Open channel in a new popup window").clicked() {
                    actions.push(CardAction::OpenChannelInPopup(chat.clone()));
                    ui.close();
                }
                if ui.button("Open channel in a new tab").clicked() {
                    actions.push(CardAction::OpenChannelInTab(chat));
                    ui.close();
                }
            });
        }

        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                copyable(
                    ui,
                    RichText::new(&card.name).strong(),
                    &card.name,
                    "Copy name",
                );
                if let Some(viewers) = card.live_viewers {
                    ui.label(RichText::new("●").color(Color32::from_rgb(0xff, 0x30, 0x30)))
                        .on_hover_text(format!("Live with {} viewers", localize_number(viewers)));
                }
                if let Some(localized) = &card.localized_name {
                    ui.add_space(5.0);
                    copyable(
                        ui,
                        RichText::new(localized).strong(),
                        localized,
                        "Copy localized name",
                    );
                }
                ui.add_space(5.0);
                let (label, copy) = &card.id_label;
                copyable(
                    ui,
                    RichText::new(label).color(Color32::from_gray(0xaa)),
                    copy,
                    "Copy ID",
                );
                if env.name_history_button && card.is_twitch_user() && !card.user_name.is_empty() {
                    name_history_button(ui, card, requests);
                }
                // The pin only exists when the card closes by itself.
                if env.auto_close {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.toggle_value(&mut card.pinned, "📌")
                            .on_hover_text("Pin window");
                    });
                }
            });
            if let Some(pronouns) = &card.pronouns {
                ui.label(pronouns);
            }
            ui.label(&card.followers);
            let created = ui.label(&card.created);
            if let Some(tip) = &card.created_tooltip {
                created.on_hover_text(tip);
            }
            if let Some((text, tip)) = &card.followage {
                ui.label(text).on_hover_text(tip);
            }
            if let Some(subage) = &card.subage {
                ui.label(subage);
            }
            if let Some(roles) = &card.roles {
                ui.label(roles);
            }
        });
    });
    ui.separator();

    // Second line: block, ignore highlights, whisper, usercard, logs, 7TV
    // user, (un)mod and (un)vip. It wraps, since Technorino's two buttons
    // make it wider than a narrow card.
    ui.horizontal_wrapped(|ui| {
        if !is_myself {
            let mut blocked = card.blocked;
            let enabled = card.can_block() && env.my_login.is_some();
            if ui
                .add_enabled(enabled, egui::Checkbox::new(&mut blocked, "Block"))
                .changed()
            {
                if blocked {
                    card.confirm_block = true;
                } else {
                    block_changes.push((card.id, false));
                }
            }

            // Exact entries can be unticked; a regex match can't.
            let exact = env
                .blacklist
                .iter()
                .any(|b| !b.regex && b.pattern == card.user_name);
            let by_regex = !exact && env.blacklist.iter().any(|b| b.is_match(&card.user_name));
            let mut ignoring = exact;
            let response = ui.add_enabled(
                card.loaded && !by_regex,
                egui::Checkbox::new(&mut ignoring, "Ignore highlights"),
            );
            let response = if by_regex {
                response.on_disabled_hover_text("Name matched by regex")
            } else if let Some(hint) = card.ignore_highlights_hint() {
                response.on_hover_text(hint)
            } else {
                response
            };
            if response.changed() {
                actions.push(CardAction::IgnoreHighlights {
                    user: card.user_name.clone(),
                    ignore: ignoring,
                });
            }
        }
        if ui
            .add_enabled(card.loaded, egui::Button::new("Add notes"))
            .clicked()
        {
            let notes = env.user_data.get(&card.user_id).map(|u| u.notes.as_str());
            let name = if card.user_name.is_empty() {
                &card.name
            } else {
                &card.user_name
            };
            card.notes_dialog = Some(NotesDialog::new(name, notes.unwrap_or_default()));
        }
        if card.is_twitch_user() && ui.button("Whisper").clicked() && !card.user_name.is_empty() {
            actions.push(CardAction::Whisper {
                split: card.split,
                user: card.user_name.clone(),
            });
        }
        // Not for special channels, where the URL would be invalid.
        if card.on_twitch() && ui.button("Usercard").clicked() {
            open_url(&viewercard_url(&card.channel, &card.user_name));
        }
        // Technorino's Logs and "7TV User" buttons.
        if card.on_twitch()
            && ui
                .add_enabled(!card.user_name.is_empty(), egui::Button::new("Logs"))
                .clicked()
        {
            open_url(&logs_url(env.logs_url, &card.channel, &card.user_name));
        }
        if env.seventv_button
            && let Some(id) = &card.seventv_user_id
            && ui.button("7TV User").clicked()
        {
            open_url(&seventv::user_page(id));
        }
        // Moltorino's "Logs view" (and back to "Messages").
        if env.logs_view && card.on_twitch() && !card.user_name.is_empty() {
            let label = if card.logs.shown {
                "Messages"
            } else {
                "Logs view"
            };
            let tip = if card.logs.shown {
                "Return to recent messages"
            } else {
                "Open logs view"
            };
            if ui.button(label).on_hover_text(tip).clicked() {
                requests.push((card.id, Request::ToggleLogs));
            }
        }
        if is_broadcaster && !is_myself {
            for (label, cmd) in [
                ("Mod", "/mod"),
                ("Unmod", "/unmod"),
                ("VIP", "/vip"),
                ("Unvip", "/unvip"),
            ] {
                if ui.button(label).clicked() {
                    actions.push(card.command(cmd));
                }
            }
        }
    });

    // The notes preview (`updateNotes`), rendered as Markdown.
    let notes = env.user_data.get(&card.user_id).map(|u| u.notes.as_str());
    if let Some(text) = notes_preview(notes, env.hide_notes) {
        egui_commonmark::CommonMarkViewer::new().show(ui, &mut card.notes_cache, text);
    }

    // Third line: TimeoutWidget, for moderators.
    if let Some(tools) = env.session.card_tools(&card.info) {
        ui.separator();
        moderation_tools(ui, card, &tools, actions);
    }
    ui.separator();

    // Fourth line: the user's latest messages in the channel, or their
    // logs.
    if card.logs.shown && env.logs_view {
        logs_ui(ui, card, env, requests);
        block_confirmation(ui, card, block_changes);
        ban_confirmation(ui, card, actions);
        return;
    }
    let mut messages = Channel::new(&card.channel);
    if let Some(channel) = channel {
        messages.share_replacements_of(channel);
    }
    let mut list = card.info.messages(channel, env.hide_similar);
    // `ChannelView`'s message limit: the newest ones stay.
    list.drain(..list.len().saturating_sub(env.scrollback_limit));
    messages.messages = list.into();
    if messages.messages.is_empty() {
        ui.vertical_centered(|ui| ui.label("No recent messages"));
    } else {
        let size = ui.available_size().max(MESSAGES_MIN_SIZE);
        ui.allocate_ui(size, |ui| {
            ui.set_min_size(MESSAGES_MIN_SIZE);
            let chat = view.show(
                ui,
                VIEW_ID_BASE - card.id,
                &messages,
                images,
                badges,
                badge_generation,
                None,
            );
            chat_actions.extend(chat.into_iter().map(|action| (card.split, action)));
        });
    }

    block_confirmation(ui, card, block_changes);
    ban_confirmation(ui, card, actions);
}

/// `TimeoutWidget`: the buttons someone with mod rights gets, and what
/// there is to say about them.
fn moderation_tools(
    ui: &mut egui::Ui,
    card: &mut Card,
    tools: &CardTools,
    actions: &mut Vec<CardAction>,
) {
    if tools.unban.is_some() || tools.ban || !tools.timeouts.is_empty() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let titled = |ui: &mut egui::Ui, title: &str, add: &mut dyn FnMut(&mut egui::Ui)| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).color(Color32::from_gray(0xbb)));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        add(ui);
                    });
                });
            };
            let button = |text: &str| egui::Button::new(text).min_size(vec2(40.0, 32.0));
            if let Some(enabled) = tools.unban {
                titled(ui, "Unban", &mut |ui| {
                    let unban = ui.add_enabled(enabled, button("✔"));
                    if unban.on_hover_text("Unban").clicked() {
                        actions.push(card.command("/unban"));
                    }
                });
            }
            if !tools.timeouts.is_empty() {
                titled(ui, "Timeouts", &mut |ui| {
                    for b in &tools.timeouts {
                        let text = format!("{}{}", b.amount, b.unit);
                        if ui.add(button(&text)).clicked() {
                            actions.push(card.timeout_command(b));
                        }
                    }
                });
            }
            if tools.ban {
                titled(ui, "Ban", &mut |ui| {
                    if ui.add(button("🚫")).on_hover_text("Ban").clicked() {
                        card.moderate(tools.ban_action(&card.info), actions);
                    }
                });
            }
        });
    }
    for line in &tools.lines {
        let color = if line.warning {
            ui.visuals().warn_fg_color
        } else {
            Color32::from_gray(0xbb)
        };
        ui.add(egui::Label::new(RichText::new(&line.text).color(color)).wrap());
        if let Some((label, url)) = &line.link
            && ui.link(*label).clicked()
        {
            open_url(url);
        }
    }
}

/// Asks before a ban (Rusterino's own).
fn ban_confirmation(ui: &egui::Ui, card: &mut Card, actions: &mut Vec<CardAction>) {
    if !card.confirm_ban {
        return;
    }
    egui::Window::new(format!("Banning {}", card.name))
        .id(egui::Id::unique(("usercard-ban", card.id)))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ui.ctx(), |ui| {
            ui.label(CardTools::ban_question(&card.info));
            ui.horizontal(|ui| {
                if ui.button("Ban").clicked() {
                    card.confirm_ban = false;
                    actions.push(card.command("/ban"));
                }
                if ui.button("Cancel").clicked() {
                    card.confirm_ban = false;
                }
            });
        });
}

/// The block confirmation (`QMessageBox::warning`).
fn block_confirmation(ui: &egui::Ui, card: &mut Card, block_changes: &mut Vec<(u64, bool)>) {
    if card.confirm_block {
        let user = card.user_name.clone();
        egui::Window::new(format!("Blocking {user}"))
            .id(egui::Id::unique(("usercard-block", card.id)))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ui.ctx(), |ui| {
                ui.label(format!(
                    "Blocking {user} can cause unintended side-effects like unfollowing.\n\nAre you sure you want to block {user}?"
                ));
                ui.horizontal(|ui| {
                    if ui.button("Yes").clicked() {
                        card.confirm_block = false;
                        block_changes.push((card.id, true));
                    }
                    if ui.button("Cancel").clicked() {
                        card.confirm_block = false;
                    }
                });
            });
    }
}

/// The part of `uv` that fills `target` without stretching an image of
/// `size` (`Qt::KeepAspectRatioByExpanding`, centered).
fn cover_uv(uv: egui::Rect, size: [u32; 2], target: egui::Vec2) -> egui::Rect {
    let [w, h] = size.map(|v| v.max(1) as f32);
    let (image, wanted) = (w / h, target.x / target.y.max(1.0));
    let (fx, fy) = if image > wanted {
        (wanted / image, 1.0)
    } else {
        (1.0, image / wanted)
    };
    let (x0, y0) = ((1.0 - fx) / 2.0, (1.0 - fy) / 2.0);
    let at = |x: f32, y: f32| egui::pos2(uv.min.x + uv.width() * x, uv.min.y + uv.height() * y);
    egui::Rect::from_min_max(at(x0, y0), at(x0 + fx, y0 + fy))
}

/// Moltorino's "aka" button and its popup of past logins.
fn name_history_button(ui: &mut egui::Ui, card: &Card, requests: &mut Vec<(u64, Request)>) {
    let have_id = !card.user_id.is_empty();
    let history = &card.name_history;
    let button = ui
        .add_enabled(
            have_id,
            egui::Button::new(RichText::new(history.button_label()).small()),
        )
        .on_hover_text(history.tooltip(have_id))
        .on_disabled_hover_text(history.tooltip(have_id));
    if button.clicked() {
        requests.push((card.id, Request::NameHistory));
    }
    if !card.name_history_open {
        return;
    }
    let area = egui::Area::new(egui::Id::unique(("name-history", card.id)))
        .order(egui::Order::Foreground)
        .fixed_pos(button.rect.left_bottom())
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                if let Some(status) = history.status() {
                    ui.label(RichText::new(status).color(Color32::from_gray(0x99)));
                    return;
                }
                if let chatterino_session::card_extras::NameHistory::Loaded(entries) = history {
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            egui::Grid::new(("name-history-rows", card.id))
                                .spacing(vec2(16.0, 4.0))
                                .show(ui, |ui| {
                                    for entry in entries {
                                        ui.label(&entry.login);
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| ui.label(&entry.from),
                                        );
                                        ui.label("-");
                                        ui.label(&entry.to);
                                        ui.end_row();
                                    }
                                });
                        });
                }
                if let Some(note) = history.limit_note() {
                    ui.separator();
                    ui.label(RichText::new(note).color(Color32::from_gray(0x99)));
                }
            });
        });
    // Like a menu: a click anywhere else closes it.
    if area.response.clicked_elsewhere() && !button.clicked() {
        requests.push((card.id, Request::NameHistory));
    }
}

/// Moltorino's `UserLogsView`: a period picker with Older and Newer, a
/// filter that can search every period, and the messages as text.
fn logs_ui(ui: &mut egui::Ui, card: &mut Card, env: &CardEnv, requests: &mut Vec<(u64, Request)>) {
    let id = card.id;
    let logs = &mut card.info.logs;
    ui.horizontal(|ui| {
        let searching = logs.search.is_some();
        if ui
            .add_enabled(logs.can_go_older(), egui::Button::new("◀"))
            .on_hover_text("Older")
            .clicked()
        {
            requests.push((id, Request::Period(logs.selected + 1)));
        }
        let periods = logs.periods.ready().cloned().unwrap_or_default();
        let selected = periods
            .get(logs.selected)
            .map_or_else(|| "No logs".to_owned(), |p| p.label());
        ui.add_enabled_ui(!periods.is_empty() && !searching, |ui| {
            egui::ComboBox::from_id_salt(("logs-period", id))
                .selected_text(selected)
                .height(300.0)
                .show_ui(ui, |ui| {
                    for (i, period) in periods.iter().enumerate() {
                        if ui
                            .selectable_label(i == logs.selected, period.label())
                            .clicked()
                        {
                            requests.push((id, Request::Period(i)));
                        }
                    }
                });
        });
        if ui
            .add_enabled(logs.can_go_newer(), egui::Button::new("▶"))
            .on_hover_text("Newer")
            .clicked()
        {
            requests.push((id, Request::Period(logs.selected.saturating_sub(1))));
        }
        if ui
            .button("Open on web")
            .on_hover_text("Open these logs in the browser")
            .clicked()
        {
            open_url(&logs_url(
                env.logs_url,
                &card.info.channel,
                &card.info.user_name,
            ));
        }
    });
    ui.horizontal(|ui| {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut logs.filter)
                .hint_text("Filter, or search all history")
                .desired_width(ui.available_width() - 150.0),
        );
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if logs.search.is_some() {
            if ui.button("Back to period").clicked() {
                requests.push((id, Request::EndSearch));
            }
        } else if ui
            .add_enabled(
                !logs.filter.trim().is_empty(),
                egui::Button::new("Search all history"),
            )
            .clicked()
            || (enter && !logs.filter.trim().is_empty())
        {
            requests.push((id, Request::Search));
        }
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new(logs.status()).color(Color32::from_gray(0x99)));
        if logs.failed() && ui.small_button("Retry").clicked() {
            requests.push((id, Request::Retry));
        }
    });
    let lines = logs.lines();
    let row_height = ui.text_style_height(&egui::TextStyle::Body) + 2.0;
    let channel = card.info.channel.clone();
    egui::ScrollArea::vertical()
        .id_salt(("logs-lines", id))
        .auto_shrink(false)
        .stick_to_bottom(true)
        .show_rows(ui, row_height, lines.len(), |ui, range| {
            for line in &lines[range] {
                let response = ui
                    .horizontal(|ui| {
                        ui.label(RichText::new(&line.time).color(Color32::from_gray(0x88)));
                        ui.add(egui::Label::new(&line.text).truncate())
                    })
                    .inner
                    .on_hover_text(&line.text);
                response.context_menu(|ui| {
                    if ui.button("Copy message").clicked() {
                        ui.ctx().copy_text(line.text.clone());
                        ui.close();
                    }
                    if ui.button("Copy with time").clicked() {
                        ui.ctx().copy_text(format!("[{}] {}", line.time, line.text));
                        ui.close();
                    }
                    if ui.button("Open day on lurkology").clicked() {
                        open_url(&chatterino_session::card_extras::lurkology_day_url(
                            &channel,
                            &line.utc_date,
                        ));
                        ui.close();
                    }
                });
            }
        });
}

fn open_url(url: &str) {
    if let Err(err) = webbrowser::open(url) {
        tracing::warn!("could not open {url}: {err}");
    }
}
