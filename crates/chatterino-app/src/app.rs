mod commands;
mod notebook;
mod overlay;
mod pinned_banner;
mod poll_banner;
mod room_modes;
mod split_menu;
mod title_bar;

pub use title_bar::custom_frame;
mod windows;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use chatterino_core::channel_pick::{self, ChannelPick};
use chatterino_core::layout::{
    Direction, MultiSpec, Rect, ResizeHandle, Split, SplitId, SplitTree, Tab,
};
use chatterino_core::multi_channel::{IndicatorMode, MultiChannel};
use chatterino_core::notebook_layout::TAB_LOGO;
use chatterino_core::paths::Paths;
use chatterino_core::theme::{self, AutoReload, Theme, ThemeDescriptor, available_themes};
use chatterino_core::{AUTOMOD_CHANNEL, Channel, LIVE_CHANNEL, MENTIONS_CHANNEL, WHISPERS_CHANNEL};
use chatterino_settings::{Settings, keys};
use eframe::egui::{self, Align2, FontId, Sense, vec2};
use tokio::runtime::Handle;

use crate::accounts::{self, Account};
use crate::chat_view::{
    BadgeOptions, ChatAction, ChatView, HeaderOptions, ReplyViewOptions, theme_color as rgba,
};
use crate::crash::LastRunCrashDialog;
use crate::fonts::{self, FontSettings};
use crate::images::ImageStore;
use crate::quick_switcher::{self, QuickSwitcher};
use crate::reply_thread_popup::{PopupContext, PopupEvent, ReplyThreadPopups};
use crate::search_popup::{SearchPopups, Source, SourceMessages};
use crate::settings_dialog::{Preference, SettingsDialog};
use crate::split_input::{CompletionInput, InputAction, ReplyTarget, SplitInput};
use crate::user_card::{CardAction, CardEnv, UserCards};
use crate::window_hotkeys::{self, WindowAction};
use chatterino_core::highlights::HighlightSettings;
use chatterino_core::split_header::{self, HeaderSettings};
use chatterino_core::split_menu::MenuAction;
use chatterino_session::youtube::Tone;
use chatterino_session::{Legacy, Session, TokenNotice, add_chat};
use commands::Commands;

const TABS_KEY: &str = "tabs";
/// Where highlights and ignored phrases were kept before `settings.json`;
/// read once to carry them over.
const OLD_HIGHLIGHTS_KEY: &str = "highlighting";
const OLD_IGNORE_PHRASES_KEY: &str = "ignore/phrases";
const HEADER_HEIGHT: f32 = 26.0;
/// The input box around one line of text.
const INPUT_HEIGHT: f32 = 36.0;
/// `SplitInput::scaledMaxHeight`.
const INPUT_MAX_HEIGHT: f32 = 150.0;
/// Space above and below the input's text box.
const INPUT_PADDING: f32 = 3.0;
/// Extra room for the "Replying to" bar (`scaledMaxHeight` grows from
/// 150 to 250 while replying).
const REPLY_BAR_HEIGHT: f32 = 48.0;
/// The input history search line above the input box.
const SEARCH_BAR_HEIGHT: f32 = 22.0;

/// What we keep in eframe's storage. The token itself is in the keychain.
/// `channels` and `selected` are from before splits, and only read once
/// to carry old tabs over into `window-layout.json`.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct SavedTabs {
    channels: Vec<String>,
    selected: usize,
    account: Option<String>,
}

/// Which tab of the login dialog is shown.
#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum LoginTab {
    #[default]
    Basic,
    Advanced,
}

/// State of the "Add new account" dialog, ported from
/// `src/widgets/dialogs/LoginDialog.cpp`.
#[derive(Default)]
struct LoginDialog {
    open: bool,
    tab: LoginTab,
    /// Set when the browser couldn't be opened, to show the link instead.
    browser_failed: bool,
    error: Option<String>,
    // Advanced tab fields.
    username: String,
    user_id: String,
    client_id: String,
    oauth_token: String,
}

/// The channel picker a split opens (`SelectChannelDialog`, Twitch
/// channel only for now).
struct ChannelDialog {
    split: SplitId,
    /// "Open channel" for a new split, "Change channel" otherwise.
    title: &'static str,
    /// A new split is removed again if the dialog is cancelled.
    new_split: bool,
    pick: ChannelPick,
    /// Frames the dialog has been shown. The field asks for focus for the
    /// first few: the window's first frame is an invisible sizing pass.
    frames: u8,
}

/// What a split asked for this frame.
enum SplitAction {
    ChangeChannel(SplitId),
    /// Picked in the split's main menu or its header buttons.
    Menu(SplitId, chatterino_core::split_menu::MenuAction),
    AddSibling(SplitId),
    /// The header was dragged far enough to pick the split up.
    StartDrag(SplitId),
    /// An overlay button: a new split on that side.
    Insert(SplitId, Direction),
    Chat(SplitId, ChatAction),
}

/// The dark theme's `splits.dropPreview` and `dropPreviewBorder`.
const DROP_PREVIEW: egui::Color32 =
    egui::Color32::from_rgba_unmultiplied_const(0x00, 0x94, 0xff, 0x30);
const DROP_PREVIEW_BORDER: egui::Color32 = egui::Color32::from_rgb(0x00, 0x94, 0xff);

const OVERLAY_ICONS: [(OverlayButton, &str, &[u8]); 5] = [
    (
        OverlayButton::Move,
        "bytes://split/move.png",
        include_bytes!("../../../resources/split/move.png"),
    ),
    (
        OverlayButton::Left,
        "bytes://split/left.png",
        include_bytes!("../../../resources/split/left.png"),
    ),
    (
        OverlayButton::Right,
        "bytes://split/right.png",
        include_bytes!("../../../resources/split/right.png"),
    ),
    (
        OverlayButton::Up,
        "bytes://split/up.png",
        include_bytes!("../../../resources/split/up.png"),
    ),
    (
        OverlayButton::Down,
        "bytes://split/down.png",
        include_bytes!("../../../resources/split/down.png"),
    ),
];

/// `SplitOverlay`, shown over the split under the pointer while Ctrl+Alt
/// is held: Move in the middle picks the split up, the arrows add a new
/// split on that side. Arrows only show when the split is big enough.
fn split_overlay(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    id: SplitId,
    rect: egui::Rect,
) -> Option<SplitAction> {
    painter.rect_filled(rect, 0.0, egui::Color32::from_black_alpha(150));
    let icon = 30.0;
    let button = icon + 8.0;
    let inner = rect.shrink(1.0);
    let c = inner.center();
    let wide = rect.width() > 150.0;
    let high = rect.height() > 150.0;
    let place = |b: OverlayButton| -> Option<egui::Pos2> {
        match b {
            OverlayButton::Move => Some(c),
            OverlayButton::Left => wide.then(|| egui::pos2(inner.left() + button / 2.0, c.y)),
            OverlayButton::Right => wide.then(|| egui::pos2(inner.right() - button / 2.0, c.y)),
            OverlayButton::Up => high.then(|| egui::pos2(c.x, inner.top() + button / 2.0)),
            OverlayButton::Down => high.then(|| egui::pos2(c.x, inner.bottom() - button / 2.0)),
        }
    };
    let mut hovered = None;
    let mut action = None;
    let layer = painter.layer_id();
    // The overlay covers the split, so clicks don't reach the chat below.
    let cover = ui.new_child(egui::UiBuilder::new().layer_id(layer).max_rect(rect));
    let _ = cover.interact(
        rect,
        ui.scope_id().with(("split-overlay", id)),
        Sense::click_and_drag(),
    );
    for (kind, uri, bytes) in OVERLAY_ICONS {
        let Some(center) = place(kind) else {
            continue;
        };
        let r = egui::Rect::from_center_size(center, vec2(button, button));
        let is_hovered = ui.ctx().pointer_latest_pos().is_some_and(|p| r.contains(p));
        if is_hovered {
            hovered = Some(kind);
        }
        // ButtonEventFilter: 0.99 opacity under the pointer, else 0.7.
        let alpha = if is_hovered { 252 } else { 178 };
        egui::Image::from_bytes(uri, bytes)
            .tint(egui::Color32::from_white_alpha(alpha))
            .paint_at(&cover, r.shrink(4.0));
        let pressed = is_hovered && ui.input(|i| i.pointer.primary_pressed());
        let clicked = is_hovered && ui.input(|i| i.pointer.primary_released());
        match kind {
            OverlayButton::Move if pressed => action = Some(SplitAction::StartDrag(id)),
            OverlayButton::Left if clicked => {
                action = Some(SplitAction::Insert(id, Direction::Left))
            }
            OverlayButton::Right if clicked => {
                action = Some(SplitAction::Insert(id, Direction::Right))
            }
            OverlayButton::Up if clicked => {
                action = Some(SplitAction::Insert(id, Direction::Above))
            }
            OverlayButton::Down if clicked => {
                action = Some(SplitAction::Insert(id, Direction::Below))
            }
            _ => {}
        }
    }
    // paintEvent: the half the new split would take.
    let half = match hovered {
        Some(OverlayButton::Left) => Some(egui::Rect::from_min_size(
            rect.min,
            vec2(rect.width() / 2.0, rect.height()),
        )),
        Some(OverlayButton::Right) => Some(egui::Rect::from_min_size(
            rect.center_top(),
            vec2(rect.width() / 2.0, rect.height()),
        )),
        Some(OverlayButton::Up) => Some(egui::Rect::from_min_size(
            rect.min,
            vec2(rect.width(), rect.height() / 2.0),
        )),
        Some(OverlayButton::Down) => Some(egui::Rect::from_min_size(
            rect.left_center(),
            vec2(rect.width(), rect.height() / 2.0),
        )),
        _ => None,
    };
    if let Some(h) = half {
        painter.rect_filled(h, 0.0, DROP_PREVIEW);
        painter.rect_stroke(
            h,
            0.0,
            egui::Stroke::new(1.0, DROP_PREVIEW_BORDER),
            egui::StrokeKind::Inside,
        );
    }
    if hovered == Some(OverlayButton::Move) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
    } else if hovered.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    action
}

/// A split picked up by its header (`Split::drag`): out of its tab until
/// it is dropped, or put back if the drop goes nowhere.
struct SplitDrag {
    split: Split,
    /// The uid of the window it came from; only that window ends the drag.
    window: u64,
    /// The mouse on the screen, in physical pixels, read each frame: the
    /// drop can land in another window.
    pointer: Option<egui::Pos2>,
    /// The uid of the frontmost window under the mouse.
    over: Option<u64>,
    /// Set when the drag ends this frame: `true` for Escape (back where it
    /// was), `false` for a release (drop where the preview is).
    ended: Option<bool>,
    /// The window (uid) and the place in its selected tab it would land.
    hover: Option<(u64, Option<Vec<usize>>, Direction)>,
    /// The tab it came from, and that tab as it was, to put it back.
    tab: usize,
    original: SplitTree,
}

/// The Ctrl+Alt overlay buttons (`SplitOverlayButton`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum OverlayButton {
    Move,
    Left,
    Right,
    Up,
    Down,
}

/// Pasted or dropped files waiting for the upload confirmation.
struct PendingUpload {
    split: SplitId,
    channel: String,
    files: Vec<crate::image_uploader::UploadFile>,
}

pub struct ChatterinoApp {
    /// What is shared with the other renderer: the connection, the chat
    /// state, the settings and the tabs and splits of every window.
    session: Session,
    ctx: egui::Context,
    /// `CHATTERINO_PERF_LOG`.
    perf: crate::perf::PerfLog,
    login: LoginDialog,
    images: ImageStore,
    chat_view: ChatView,
    /// Each split's input box.
    inputs: HashMap<SplitId, SplitInput>,
    /// Uploads pasted and dropped images (`ImageUploader`).
    uploader: crate::image_uploader::ImageUploader,
    /// Files waiting for "Image upload" to be confirmed.
    upload_prompt: Option<PendingUpload>,
    /// Multi-channel splits' merged messages (chatterino7's
    /// `MultiChannel`), by split.
    multi: HashMap<SplitId, MultiChannel>,
    commands: Commands,
    /// `/emotes/favouriteEmotes`, written back to the settings store on save.
    favourite_emotes: Vec<String>,
    /// Commands offered by tab completion (`CommandSource`).
    command_items: Vec<chatterino_core::completion::CommandItem>,
    /// The split that was clicked or typed in last (`selected split`).
    focused: Option<SplitId>,
    /// Per window, the selected tab and whether the window had focus last
    /// frame, to notice when splits are left (last read message line).
    last_read_watch: HashMap<u64, (Option<u64>, bool)>,
    channel_dialog: Option<ChannelDialog>,
    /// Asking for slow mode seconds or the followers only time.
    room_mode_prompt: Option<room_modes::RoomModePrompt>,
    /// Each split's `PinnedMessageWidget`.
    pinned_banners: HashMap<SplitId, chatterino_core::pinned::PinnedBanner>,
    /// Each split's hidden poll and prediction banners, by their key.
    dismissed_polls: HashMap<SplitId, HashSet<String>>,
    dragging: Option<ResizeHandle>,
    split_drag: Option<SplitDrag>,
    /// The settings generation highlights and ignores were last built
    /// from (`HighlightController::rebuildChecks` on change).
    applied_settings_generation: Option<u64>,
    /// `/filtering/filters`, rebuilt when the settings change.
    filter_records: Vec<chatterino_core::filters::FilterRecord>,
    /// The "Select filters" dialog: the split and the ticked filter IDs.
    select_filters: Option<(SplitId, Vec<String>)>,
    /// The settings generation the theme, fonts and zoom were applied for.
    applied_appearance_generation: Option<u64>,
    appearance: Option<Appearance>,
    /// `/accounts/current` as last applied; a change switches accounts
    /// (`currentUsername.connect` in `TwitchAccountManager::load`).
    current_username: String,
    /// The `AccountSwitchPopup` is open.
    account_popup: bool,
    settings_dialog: SettingsDialog,
    /// Open user cards (`UserInfoPopup`).
    user_cards: UserCards,
    /// `user-data.json`: notes and colors by user ID.
    /// Open `SearchPopup`s.
    search_popups: SearchPopups,
    /// Open chatter lists.
    chatter_lists: crate::chatter_list::ChatterListPopups,
    followed_channels: crate::followed_channels::FollowedChannelsWindow,
    streamlink: crate::streamlink::Streamlink,
    /// Open `ReplyThreadPopup`s.
    thread_popups: ReplyThreadPopups,
    theme: Theme,
    themes: Vec<ThemeDescriptor>,
    /// Set while `/c2-theme-autoreload` is on.
    theme_reload: Option<AutoReload>,
    /// Shown after the app restarted itself from a crash.
    pub crash_dialog: Option<LastRunCrashDialog>,
    /// The window title last sent to the OS.
    title: String,
    /// `Notebook::tabHistory_` of the main window.
    tab_history: chatterino_core::tab_history::TabHistory,
    /// `NotebookTab::highlightState`.
    tab_highlights: chatterino_core::tab_highlight::TabHighlights,
    quick_switcher: QuickSwitcher,
    /// The single-key window hotkeys that switch tabs, and the settings
    /// generation they were read at.
    window_hotkeys: Vec<chatterino_settings::hotkeys::Hotkey>,
    /// The popup window hotkeys user cards act on.
    popup_hotkeys: Vec<chatterino_settings::hotkeys::Hotkey>,
    /// `incremental-search-history` bindings for the input boxes.
    search_hotkeys: std::sync::Arc<[crate::split_input::SearchHotkey]>,
    applied_hotkeys_generation: Option<u64>,
    /// The last click was on the splits rather than in a popup window, so
    /// split hotkeys go to the focused split.
    splits_have_keyboard: bool,
    /// The popup windows (egui `Order::Middle` layers) open last frame.
    open_windows: HashSet<egui::LayerId>,
    /// Every hotkey, for the shortcut text in menus.
    hotkeys: chatterino_settings::hotkeys::Hotkeys,
    /// The split menu's open "How to..." window.
    tutorial: Option<split_menu::Tutorial>,
    /// The tab bar's dialogs and drag state.
    notebook: notebook::NotebookUi,
    /// The index in `layout.windows` of the window being drawn or acted
    /// on; the main window outside of a popup's pass.
    active_window: usize,
    /// The uid of the window last focused (`getLastSelectedWindow`).
    selected_window: u64,
    /// The uid of the window that shows the channel and filter dialogs and
    /// the quick switcher.
    dialogs_window: u64,
    /// Window uids, the last focused first (z-order, roughly).
    window_order: Vec<u64>,
    /// The popup windows' runtime state while another window is drawn.
    window_uis: HashMap<u64, windows::WindowUi>,
    /// The splits' overlay windows.
    overlays: overlay::Overlays,
    window_icon: std::sync::Arc<egui::IconData>,
}

impl ChatterinoApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        runtime: Handle,
        extra_channels: &[String],
    ) -> Self {
        cc.egui_ctx.add_plugin(crate::clipboard_keys::ClipboardKeys);
        let saved: SavedTabs = cc
            .storage
            .and_then(|s| eframe::get_value(s, TABS_KEY))
            .unwrap_or_default();
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let repaint = repaint_handle(&cc.egui_ctx);
        let http = chatterino_providers::http_client();
        let legacy = Legacy {
            channels: saved.channels,
            selected: saved.selected,
            account: saved.account,
            settings_dir: old_settings_dir(),
        };
        let mut session = Session::new(
            runtime.clone(),
            repaint,
            http.clone(),
            extra_channels,
            &legacy,
        );
        migrate_highlight_settings(&mut session.settings, cc.storage);
        let current_username = accounts::current_username(&session.settings);
        crate::link_info::init(runtime.clone(), http.clone(), repaint_handle(&cc.egui_ctx));
        crate::updates::init(
            runtime.clone(),
            http.clone(),
            session.repaint.clone(),
            Paths::new(None).ok().map(|p| p.misc),
        );
        let images = ImageStore::new(
            runtime.clone(),
            http.clone(),
            cc.egui_ctx.clone(),
            chatterino_session::disk_cache(&runtime),
        );
        let helix = session.helix.clone();
        let active_window = session.layout.main_index().unwrap_or(0);
        let selected_window = session.layout.windows[active_window].uid.0;

        let user_cards = UserCards::new(
            runtime.clone(),
            http.clone(),
            helix.clone(),
            session.repaint.clone(),
            cc.egui_ctx.clone(),
        );
        let uploader = crate::image_uploader::ImageUploader::new(
            runtime.clone(),
            http.clone(),
            session.repaint.clone(),
        );
        let perf = crate::perf::PerfLog::from_env(&session.settings);
        let mut app = Self {
            uploader,
            upload_prompt: None,
            ctx: cc.egui_ctx.clone(),
            perf,
            login: LoginDialog::default(),
            images,
            chat_view: ChatView::pausable(),
            inputs: HashMap::new(),
            multi: HashMap::new(),
            commands: commands::load(),
            command_items: Vec::new(),
            favourite_emotes: session.settings.get(&keys::FAVOURITE_EMOTES),
            focused: None,
            last_read_watch: HashMap::new(),
            channel_dialog: None,
            room_mode_prompt: None,
            pinned_banners: HashMap::new(),
            dismissed_polls: HashMap::new(),
            dragging: None,
            split_drag: None,
            applied_settings_generation: None,
            filter_records: Vec::new(),
            select_filters: None,
            applied_appearance_generation: None,
            appearance: None,
            current_username,
            account_popup: false,
            settings_dialog: SettingsDialog::default(),
            user_cards,
            search_popups: SearchPopups::default(),
            chatter_lists: Default::default(),
            followed_channels: Default::default(),
            streamlink: Default::default(),
            thread_popups: ReplyThreadPopups::default(),
            theme: Theme::default(),
            themes: Vec::new(),
            theme_reload: None,
            crash_dialog: None,
            title: String::new(),
            tab_history: Default::default(),
            tab_highlights: Default::default(),
            quick_switcher: QuickSwitcher::default(),
            window_hotkeys: Vec::new(),
            popup_hotkeys: Vec::new(),
            search_hotkeys: Default::default(),
            hotkeys: Default::default(),
            splits_have_keyboard: true,
            open_windows: HashSet::new(),
            tutorial: None,
            notebook: notebook::NotebookUi::default(),
            active_window,
            selected_window,
            dialogs_window: selected_window,
            window_uis: HashMap::new(),
            overlays: Default::default(),
            window_order: vec![selected_window],
            window_icon: crate::window_icon(),
            applied_hotkeys_generation: None,
            session,
        };
        app.command_items = commands::completion_items(&app.commands);
        app.load_theme();
        app.load_appearance();
        app.sync_channels();
        app
    }

    /// `Theme::update`: loads the theme named in the settings (or the
    /// light/dark system theme for "System") and applies it.
    pub fn load_theme(&mut self) {
        let paths = Paths::new(None).ok();
        self.themes = available_themes(paths.as_ref().map(|p| p.themes.as_path()));
        let s = &self.session.settings;
        let name = s.get(&keys::THEME_NAME);
        let light = s.get(&keys::LIGHT_SYSTEM_THEME_NAME);
        let dark = s.get(&keys::DARK_SYSTEM_THEME_NAME);
        let os_light = self.ctx.system_theme().map(|t| t == egui::Theme::Light);
        let key = theme::current_key(&name, &light, &dark, os_light).to_owned();
        self.set_theme(Theme::load(&key, &self.themes));
    }

    /// Installs the chat font and applies the `uiScale` zoom and the
    /// always-on-top setting, each only when it changed.
    pub fn load_appearance(&mut self) {
        let s = &self.session.settings;
        let font_settings = FontSettings {
            family: s.get(&keys::CHAT_FONT_FAMILY),
            size: s.get(&keys::CHAT_FONT_SIZE),
            weight: s.get(&keys::CHAT_FONT_WEIGHT),
            bold_scale: s.get(&keys::BOLD_SCALE),
        };
        let zoom = chatterino_settings::clamped_ui_scale(s);
        let top_most = s.get(&keys::WINDOW_TOP_MOST);
        crate::popup_viewport::set_top_most(&self.ctx, top_most);
        let applied = self.appearance.as_ref();
        if applied.is_none_or(|a| a.fonts != font_settings) {
            let fonts = fonts::install(&self.ctx, font_settings.clone());
            self.chat_view.set_fonts(fonts);
        }
        if applied.is_none_or(|a| a.zoom != zoom) {
            self.ctx.options_mut(|o| o.zoom_with_keyboard = false);
            self.ctx.set_zoom_factor(zoom);
        }
        // `BaseWindow::setTopMost` from `/appearance/windowAlwaysOnTop`.
        if applied.map_or(top_most, |a| a.top_most != top_most) {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::WindowLevel(if top_most {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                }));
        }
        self.appearance = Some(Appearance {
            fonts: font_settings,
            zoom,
            top_most,
        });
    }

    /// Re-applies theme and appearance after the settings changed.
    fn apply_appearance_settings(&mut self) {
        let generation = self.session.settings.generation();
        if self.applied_appearance_generation == Some(generation) {
            return;
        }
        self.applied_appearance_generation = Some(generation);
        let s = &self.session.settings;
        let os_light = self.ctx.system_theme().map(|t| t == egui::Theme::Light);
        let key = theme::current_key(
            &s.get(&keys::THEME_NAME),
            &s.get(&keys::LIGHT_SYSTEM_THEME_NAME),
            &s.get(&keys::DARK_SYSTEM_THEME_NAME),
            os_light,
        )
        .to_owned();
        if key != self.theme.key {
            self.load_theme();
        }
        self.load_appearance();
    }

    /// `/c2-theme-autoreload`: re-reads the theme file every 500 ms.
    #[allow(dead_code)]
    pub fn set_theme_auto_reload(&mut self, on: bool) {
        self.theme_reload = on.then(AutoReload::default);
    }

    fn set_theme(&mut self, theme: Theme) {
        tracing::info!(theme = %theme.key, "Theme updated");
        chatterino_core::color::set_light_theme(theme.is_light);
        self.ctx.set_visuals(visuals(&theme));
        self.chat_view.set_theme(&theme);
        self.theme = theme;
    }

    fn switch_account(&mut self, account: Option<Account>) {
        self.session.switch_account(account);
    }

    /// "Paste login info": reads the `oauth_token=...;client_id=...;...`
    /// text copied from the login page, then clears the clipboard so the
    /// credentials don't get pasted somewhere by accident.
    fn paste_login_info(&mut self) {
        let text = match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
            Ok(text) => text,
            Err(err) => {
                self.login.error = Some(format!("Could not read the clipboard: {err}"));
                return;
            }
        };
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            let _ = clipboard.set_text(String::new());
        }
        match accounts::log_in_with_pasted(&mut self.session.settings, &text) {
            Ok(()) => self.login = LoginDialog::default(),
            Err(err) => self.login.error = Some(err),
        }
    }

    /// Follows `/accounts/current`: switching in the account popup, adding
    /// an account or removing the current one changes it.
    fn follow_current_account(&mut self) {
        let current = accounts::current_username(&self.session.settings);
        if current == self.current_username {
            return;
        }
        self.current_username = current;
        self.switch_account(accounts::load_current(&self.session.settings));
    }

    fn login_window(&mut self) {
        if !self.login.open {
            return;
        }
        let mut open = true;
        let mut close = false;
        let mut paste = false;
        let mut add_user = false;
        egui::Window::new("Add new account")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .min_width(300.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(&self.ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.login.tab, LoginTab::Basic, "Basic");
                    ui.selectable_value(&mut self.login.tab, LoginTab::Advanced, "Advanced");
                });
                ui.separator();
                match self.login.tab {
                    LoginTab::Basic => {
                        ui.horizontal(|ui| {
                            if ui.button("Log in (Opens in browser)").clicked() {
                                self.login.browser_failed =
                                    webbrowser::open(accounts::LOGIN_PAGE).is_err();
                            }
                            if ui.button("Paste login info").clicked() {
                                paste = true;
                            }
                        });
                        if self.login.browser_failed {
                            ui.horizontal_wrapped(|ui| {
                                ui.label("An error occurred while attempting to open");
                                ui.hyperlink_to("the log in link", accounts::LOGIN_PAGE);
                                ui.label("- open it manually in your browser and proceed from there.");
                            });
                        }
                    }
                    LoginTab::Advanced => {
                        ui.label(
                            "1. Fill in your username\n2. Fill in your user ID\n3. Fill in your client ID\n4. Fill in your OAuth token\n5. Press Add user",
                        );
                        egui::Grid::new("advanced_login").num_columns(2).show(ui, |ui| {
                            ui.label("Username");
                            ui.text_edit_singleline(&mut self.login.username);
                            ui.end_row();
                            ui.label("User ID");
                            ui.text_edit_singleline(&mut self.login.user_id);
                            ui.end_row();
                            ui.label("Client ID");
                            ui.text_edit_singleline(&mut self.login.client_id);
                            ui.end_row();
                            ui.label("OAuth token");
                            ui.add(egui::TextEdit::singleline(&mut self.login.oauth_token).password(true));
                            ui.end_row();
                        });
                        let complete = [
                            &self.login.username,
                            &self.login.user_id,
                            &self.login.client_id,
                            &self.login.oauth_token,
                        ]
                        .iter()
                        .all(|f| !f.trim().is_empty());
                        ui.horizontal(|ui| {
                            if ui.add_enabled(complete, egui::Button::new("Add user")).clicked() {
                                add_user = true;
                            }
                            if ui.button("Clear fields").clicked() {
                                self.login.username.clear();
                                self.login.user_id.clear();
                                self.login.client_id.clear();
                                self.login.oauth_token.clear();
                            }
                        });
                    }
                }
                if let Some(err) = &self.login.error {
                    ui.colored_label(egui::Color32::from_rgb(0xFF, 0x6B, 0x6B), err);
                }
                ui.separator();
                let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
                ui.allocate_ui_with_layout(
                    row,
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    },
                );
            });
        if paste {
            self.paste_login_info();
        }
        if add_user {
            let (user_id, username, client_id, token) = (
                self.login.user_id.clone(),
                self.login.username.clone(),
                self.login.client_id.clone(),
                self.login.oauth_token.clone(),
            );
            match accounts::log_in_with_credentials(
                &mut self.session.settings,
                &user_id,
                &username,
                &client_id,
                &token,
            ) {
                Ok(()) => self.login = LoginDialog::default(),
                Err(err) => self.login.error = Some(err),
            }
        }
        if !open || close {
            self.login = LoginDialog::default();
        }
    }

    /// The user button and its `AccountSwitchPopup`: " - anonymous - " and
    /// every account; clicking one makes it current. "Manage Accounts"
    /// opens the settings on the Accounts page.
    fn account_button(&mut self, ui: &mut egui::Ui) {
        let label = self
            .session
            .account
            .as_ref()
            .map_or("Log in".to_owned(), |a| a.login.clone());
        let button = ui.button(label);
        if button.clicked() {
            if accounts::list(&self.session.settings).is_empty() && self.session.account.is_none() {
                self.login.open = true;
            } else {
                self.account_popup = !self.account_popup;
            }
        }
        if !self.account_popup {
            return;
        }
        // Open away from the window edge the button sits on: the title bar
        // with the custom frame, else the tab bar's.
        let direction = if custom_frame() {
            chatterino_settings::enums::NotebookTabLocation::Top
        } else {
            self.session.settings.get(&keys::TAB_DIRECTION)
        };
        let (popup_pos, popup_pivot) = match direction {
            chatterino_settings::enums::NotebookTabLocation::Bottom => {
                (button.rect.left_top(), egui::Align2::RIGHT_BOTTOM)
            }
            chatterino_settings::enums::NotebookTabLocation::Left => {
                (button.rect.left_bottom(), egui::Align2::LEFT_TOP)
            }
            _ => (button.rect.left_bottom(), egui::Align2::RIGHT_TOP),
        };
        let current = self.session.account.as_ref().map(|a| a.login.clone());
        let mut chosen = None;
        let mut manage = false;
        let area = egui::Area::new(egui::Id::unique("account-switch-popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(popup_pos)
            .pivot(popup_pivot)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(200.0);
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .show(ui, |ui| {
                            let anon = current.is_none();
                            if ui
                                .selectable_label(anon, accounts::ANONYMOUS_USERNAME_LABEL)
                                .clicked()
                            {
                                chosen = Some(String::new());
                            }
                            for account in accounts::list(&self.session.settings) {
                                let selected = current
                                    .as_deref()
                                    .is_some_and(|c| c.eq_ignore_ascii_case(&account.username));
                                if ui.selectable_label(selected, &account.username).clicked() {
                                    chosen = Some(account.username);
                                }
                            }
                        });
                    ui.separator();
                    if ui.button("Manage Accounts").clicked() {
                        manage = true;
                    }
                });
            });
        // `FocusOutAction::Hide`
        if area.response.clicked_elsewhere() && !button.clicked() {
            self.account_popup = false;
        }
        if let Some(name) = chosen {
            accounts::set_current(&mut self.session.settings, &name);
            self.session.settings.save();
            self.account_popup = false;
        }
        if manage {
            self.account_popup = false;
            self.open_settings(Preference::Accounts);
        }
    }

    fn selected_tab_index(&self) -> usize {
        self.window()
            .tabs
            .iter()
            .position(|t| t.selected)
            .unwrap_or(0)
    }

    /// `SplitNotebook::select` and `Window`'s `WindowDeactivate`: the
    /// splits of a tab that stops being selected, and of the selected tab
    /// when the window loses focus, remember their newest message for the
    /// last read message line. Call once per window per frame.
    fn watch_last_read(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let window = self.window();
        let selected = window.tabs.iter().find(|t| t.selected).map(|t| t.uid.0);
        let uid = window.uid.0;
        let Some((was_selected, was_focused)) =
            self.last_read_watch.insert(uid, (selected, focused))
        else {
            return;
        };
        let mut left = Vec::new();
        if was_selected != selected {
            left.extend(was_selected);
        }
        if was_focused && !focused {
            left.extend(selected);
        }
        let splits: Vec<SplitId> = self
            .window()
            .tabs
            .iter()
            .filter(|t| left.contains(&t.uid.0))
            .flat_map(|t| t.splits.splits().into_iter().map(|s| s.id))
            .collect();
        for id in splits {
            self.chat_view.mark_read(id);
        }
    }

    /// `Notebook::select`: selects a tab and records the visit in the tab
    /// history.
    fn select_tab(&mut self, index: usize) {
        self.select_tab_recording(index, true);
    }

    fn select_tab_recording(&mut self, index: usize, record: bool) {
        let tabs = &self.window().tabs;
        let (Some(new), Some(old)) = (tabs.get(index), tabs.get(self.selected_tab_index())) else {
            return;
        };
        let (new, old) = (new.uid.0, old.uid.0);
        if record && new != old {
            self.tab_history.record_navigation(Some(old), new);
        }
        for (i, tab) in self.window_mut().tabs.iter_mut().enumerate() {
            tab.selected = i == index;
        }
    }

    fn tab_index_of(&self, uid: u64) -> Option<usize> {
        self.window().tabs.iter().position(|t| t.uid.0 == uid)
    }

    /// `WindowManager::select`: a tab, and a split in it.
    fn select_tab_uid(&mut self, uid: u64, split: Option<SplitId>) {
        let Some(index) = self.tab_index_of(uid) else {
            return;
        };
        self.select_tab(index);
        if let Some(split) = split {
            self.focused = Some(split);
        }
    }

    /// `Notebook::selectHistoryBack` / `selectHistoryForward`.
    fn select_history(&mut self, forward: bool) {
        // Skip entries of tabs that are gone.
        for _ in 0..chatterino_core::tab_history::MAX_TAB_HISTORY_SIZE {
            let target = if forward {
                self.tab_history.go_forward()
            } else {
                self.tab_history.go_back()
            };
            let Some(uid) = target else {
                return;
            };
            if let Some(index) = self.tab_index_of(uid) {
                self.select_tab_recording(index, false);
                return;
            }
        }
    }

    /// The `openTab` hotkey action.
    fn open_tab_by(&mut self, target: &str) {
        // Notebook::selectLastTab / selectVisibleIndex: counting only the
        // tabs the visibility filter lets through.
        let passes = self.filter_passes();
        let index = match target {
            "last" if passes.len() > 1 => passes.iter().rposition(|p| *p),
            "last" => None,
            "next" | "previous" => {
                self.select_neighbor_tab(target == "next");
                return;
            }
            "nextInGroup" | "previousInGroup" => chatterino_core::tab_groups::neighbor_in_group(
                &self.window().tabs,
                self.selected_tab_index(),
                target == "nextInGroup",
            ),
            n => n.parse::<usize>().ok().and_then(|n| {
                passes
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| **p)
                    .nth(n)
                    .map(|(i, _)| i)
            }),
        };
        if let Some(index) = index {
            self.select_tab(index);
        }
    }

    /// `QuickSwitcherPopup`'s view of the main window.
    fn switcher_tabs(&self) -> Vec<chatterino_core::quick_switcher::TabEntry> {
        self.window()
            .tabs
            .iter()
            .map(chatterino_core::quick_switcher::TabEntry::from_tab)
            .collect()
    }

    /// What the selected window shows over its splits: the channel and
    /// filter dialogs and the quick switcher, and its hotkeys. Drawn in
    /// that window's pass, so they open in it.
    fn window_dialogs_ui(&mut self, ctx: &egui::Context) {
        if let Some(zoom) = fonts::zoom_hotkeys(ctx, ctx.zoom_factor()) {
            ctx.set_zoom_factor(zoom);
        }
        self.channel_dialog_window();
        self.room_mode_prompt_window(ctx);
        self.select_filters_window(ctx);
        // Ctrl+F / Ctrl+Shift+F: the default "showSearch" and
        // "showGlobalSearch" split hotkeys.
        if let Some(shift) = ctx.input(|i| {
            (i.modifiers.command && i.key_pressed(egui::Key::F)).then_some(i.modifiers.shift)
        }) {
            if shift {
                self.show_search(None);
            } else if let Some(id) = self.focused {
                self.show_search(Some(id));
            }
        }
        // Ctrl+P: the default "openSettings" window hotkey.
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::P)) {
            self.open_settings(Preference::None);
        }
        self.tab_switching_ui(ctx);
    }

    /// Window hotkeys, then the quick switcher popup.
    fn tab_switching_ui(&mut self, ctx: &egui::Context) {
        let generation = self.session.settings.generation();
        if self.applied_hotkeys_generation != Some(generation) {
            self.applied_hotkeys_generation = Some(generation);
            self.hotkeys = chatterino_settings::hotkeys::Hotkeys::load(&mut self.session.settings);
            self.window_hotkeys = window_hotkeys::load(&self.hotkeys);
            self.popup_hotkeys = self
                .hotkeys
                .all()
                .iter()
                .filter(|h| h.category == chatterino_settings::hotkeys::Category::PopupWindow)
                .cloned()
                .collect();
            self.search_hotkeys = crate::split_input::SearchHotkey::load(&self.hotkeys).into();
        }
        // Qt scopes split hotkeys to the focused split. Here a popup window
        // (user card, search, …) that opens or is clicked takes them away
        // from the splits until a split is clicked again or every popup is
        // closed; menus and tooltips don't count.
        if let Some(pos) = ctx.input(|i| {
            i.pointer
                .primary_pressed()
                .then(|| i.pointer.interact_pos())
                .flatten()
        }) {
            match ctx.layer_id_at(pos).map(|l| l.order) {
                None | Some(egui::Order::Background) => self.splits_have_keyboard = true,
                Some(egui::Order::Middle) => self.splits_have_keyboard = false,
                Some(_) => {}
            }
        }
        // After the click: a popup the click opened takes the keyboard.
        let windows: HashSet<egui::LayerId> = ctx
            .memory(|m| m.areas().visible_layer_ids())
            .into_iter()
            .filter(|l| l.order == egui::Order::Middle)
            .collect();
        if windows.is_empty() {
            self.splits_have_keyboard = true;
        } else if windows.iter().any(|l| !self.open_windows.contains(l)) {
            self.splits_have_keyboard = false;
        }
        self.open_windows = windows;
        let hotkey_split = self.hotkey_split(ctx);
        let typing_in_dialog = self.quick_switcher.is_open()
            || self.channel_dialog.is_some()
            || self.room_mode_prompt_open()
            || self.notebook_modal_open();
        if !typing_in_dialog {
            for action in window_hotkeys::pressed(ctx, &self.window_hotkeys) {
                match action {
                    WindowAction::OpenQuickSwitcher => self.quick_switcher.open(),
                    WindowAction::OpenFollowedChannels => self.followed_channels.open(),
                    WindowAction::OpenTab(target) => self.open_tab_by(&target),
                    WindowAction::HistoryBack => self.select_history(false),
                    WindowAction::HistoryForward => self.select_history(true),
                    WindowAction::Split(name, args) => {
                        if let Some(id) = hotkey_split {
                            self.split_hotkey(id, &name, &args);
                        }
                    }
                    WindowAction::NewTab => self.new_tab(),
                    WindowAction::RemoveTab => self.remove_selected_tab(),
                    WindowAction::NewSplit => self.append_new_split(None),
                    WindowAction::MoveTab(arg) => self.move_selected_tab(arg.as_deref()),
                    WindowAction::SetTabVisibility(arg) => {
                        self.tab_visibility_hotkey(arg.as_deref());
                    }
                    WindowAction::Popup(arg) => self.popup_hotkey(arg.as_deref(), hotkey_split),
                    WindowAction::ToggleLocalR9K => {
                        let hide = self.session.settings.get(&keys::HIDE_SIMILAR);
                        self.session.settings.set(&keys::HIDE_SIMILAR, !hide);
                    }
                    WindowAction::SetStreamerMode(arg) => {
                        crate::streamer_mode::apply_hotkey(
                            &mut self.session.settings,
                            arg.as_deref(),
                        );
                    }
                    WindowAction::ChangeMultichannelContext(arg) => {
                        if let Some(id) = hotkey_split {
                            self.change_multichannel_context(id, arg.as_deref());
                        }
                    }
                    WindowAction::ReloadEmotes(arg) => {
                        if let Some(id) = hotkey_split {
                            self.reload_emotes(id, arg.as_deref());
                        }
                    }
                    // Not loaded here: egui has these built in.
                    WindowAction::OpenSettings
                    | WindowAction::Zoom(_)
                    | WindowAction::ReopenSplit => {}
                }
            }
        }
        if !self.quick_switcher.is_open() {
            return;
        }
        let tabs = self.switcher_tabs();
        let history: Vec<u64> = self.tab_history.back_stack_most_recent_first();
        let current = self
            .window()
            .tabs
            .iter()
            .find(|t| t.selected)
            .map(|t| t.uid.0);
        match self.quick_switcher.show(ctx, &tabs, &history, current) {
            Some(quick_switcher::Choice::MoveToGroup { tab, group }) => {
                self.set_tab_group(tab, Some(group));
            }
            Some(quick_switcher::Choice::Switch { tab, split }) => {
                self.select_tab_uid(tab, split);
            }
            Some(quick_switcher::Choice::NewTab(name)) => {
                if let Some(name) = chatterino_session::add_chat::typed_chat(&name) {
                    self.new_tab_with_channel(&name);
                }
            }
            Some(quick_switcher::Choice::NewPopup(name)) => {
                if let Some(name) = chatterino_session::add_chat::typed_chat(&name) {
                    self.open_in_popup(&name);
                }
            }
            None => {}
        }
    }

    /// `ChannelView::handleLinkClick` for `Link::JumpToOrCreateChannel`:
    /// selects the first split in the main window showing the Twitch
    /// channel, or opens it in a new tab.
    fn jump_to_channel(&mut self, name: &str) {
        let found = self.window().tabs.iter().find_map(|tab| {
            tab.splits
                .splits()
                .into_iter()
                .find(|s| s.shows_chat(name))
                .map(|s| (tab.uid.0, s.id))
        });
        match found {
            Some((tab, split)) => self.select_tab_uid(tab, Some(split)),
            None => self.new_tab_with_channel(name),
        }
        // From a popup window, the main window comes to the front.
        self.selected_window = self.window().uid.0;
        self.ctx
            .send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
    }

    /// "Go to message" (`ChannelView::scrollToMessage`): scrolls the split
    /// the view belongs to when it shows the message's channel, else the
    /// first split in any window that does (`WindowManager::scrollToMessage`
    /// skips mentions and AutoMod splits), selecting its tab and window.
    fn go_to_message(&mut self, from: SplitId, channel: &str, message_id: &str) {
        // A multi-channel split scrolls itself (its merged channel has
        // the message).
        if self
            .multi
            .get(&from)
            .is_some_and(|m| m.channel.find_message(message_id).is_some())
        {
            self.chat_view.scroll_to_message(from, message_id);
            return;
        }
        if self
            .session
            .state
            .channel(channel)
            .and_then(|c| c.find_message(message_id))
            .is_none()
        {
            return;
        }
        let shows = |s: &Split| s.shows_chat(channel);
        let own = self.find_split(from).is_some_and(shows).then_some(from);
        let found = self
            .session
            .layout
            .windows
            .iter()
            .enumerate()
            .flat_map(|(w, window)| window.tabs.iter().map(move |t| (w, window.uid.0, t)))
            .find_map(|(w, window, tab)| {
                tab.splits
                    .splits()
                    .into_iter()
                    .find(|s| own.map_or(shows(s), |own| s.id == own))
                    .map(|s| (w, window, tab.uid.0, s.id))
            });
        let Some((w, window, tab, split)) = found else {
            return;
        };
        let before = self.active_window;
        self.active_window = w;
        self.select_tab_uid(tab, Some(split));
        self.active_window = before;
        self.chat_view.scroll_to_message(split, message_id);
        self.selected_window = window;
        let viewport = self.viewport_of(window);
        self.ctx
            .send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
    }

    /// `NewTabItem::action`: a new tab with one split showing a channel.
    fn new_tab_with_channel(&mut self, channel: &str) {
        let mut tree = SplitTree::default();
        tree.insert(
            Split::chat(self.session.ids.next_id(), channel),
            None,
            Direction::Right,
        );
        let window = self.window_mut();
        window.tabs.push(Tab::new(tree));
        let index = window.tabs.len() - 1;
        self.select_tab(index);
        self.sync_channels();
    }

    fn selected_tree(&mut self) -> &mut SplitTree {
        let i = self.selected_tab_index();
        &mut self.window_mut().tabs[i].splits
    }

    fn find_split(&self, id: SplitId) -> Option<&Split> {
        self.session
            .layout
            .windows
            .iter()
            .flat_map(|w| &w.tabs)
            .flat_map(|t| t.splits.splits())
            .find(|s| s.id == id)
    }

    fn split_mut(&mut self, id: SplitId) -> Option<&mut Split> {
        self.session
            .layout
            .windows
            .iter_mut()
            .flat_map(|w| &mut w.tabs)
            .find_map(|t| t.splits.split_mut(id))
    }

    /// Joins channels a split shows and leaves ones none shows any more,
    /// like `TwitchIrcServer` does as channels are created and released.
    fn sync_channels(&mut self) {
        // A dragged split is in no tab until it is dropped, and an
        // overlay keeps its channel after its split closes.
        let extra = self
            .split_drag
            .as_ref()
            .map(|d| &d.split)
            .into_iter()
            .chain(self.overlays.splits());
        self.session.sync_channels(extra);
        let live: HashSet<SplitId> = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|w| &w.tabs)
            .flat_map(|t| t.splits.splits())
            .chain(self.split_drag.as_ref().map(|d| &d.split))
            .map(|s| s.id)
            .collect();
        self.inputs.retain(|id, _| live.contains(id));
        self.pinned_banners.retain(|id, _| live.contains(id));
        self.dismissed_polls.retain(|id, _| live.contains(id));
        self.chat_view.retain(&live);
    }

    /// `SplitContainer::appendNewSplit(true)`: a new empty split, with the
    /// channel picker open.
    fn append_new_split(&mut self, relative: Option<SplitId>) {
        self.insert_new_split(relative.map(|id| (id, Direction::Right)));
    }

    /// `insertSplitRequested`: a new split next to another one (or added
    /// to the tab), with the channel picker open.
    fn insert_new_split(&mut self, relative: Option<(SplitId, Direction)>) {
        let id = self.session.ids.next_id();
        let (relative, direction) =
            relative.map_or((None, Direction::Right), |(r, d)| (Some(r), d));
        self.selected_tree()
            .insert(Split::chat(id, ""), relative, direction);
        self.focused = Some(id);
        self.open_channel_dialog(id, "Open channel", true);
    }

    fn open_channel_dialog(&mut self, split: SplitId, title: &'static str, new_split: bool) {
        // It opens in the window it was asked from.
        self.dialogs_window = self.window().uid.0;
        let current = self.find_split(split).filter(|_| !new_split);
        self.channel_dialog = Some(ChannelDialog {
            split,
            title,
            new_split,
            pick: ChannelPick::new(current),
            frames: 0,
        });
    }

    fn close_split(&mut self, id: SplitId) {
        for window in &mut self.session.layout.windows {
            for tab in &mut window.tabs {
                tab.splits.remove(id);
            }
        }
        if self.focused == Some(id) {
            // SplitContainer::releaseSplit focuses the first split left.
            let i = self.selected_tab_index();
            self.focused = self.window().tabs[i].splits.splits().first().map(|s| s.id);
        }
        self.sync_channels();
    }

    fn new_tab(&mut self) {
        let window = self.window_mut();
        window.tabs.push(Tab::new(SplitTree::default()));
        let index = window.tabs.len() - 1;
        self.select_tab(index);
        self.append_new_split(None);
    }

    /// `SelectChannelFiltersDialog`: a checkbox per saved filter.
    fn select_filters_window(&mut self, ctx: &egui::Context) {
        let Some((id, selection)) = &mut self.select_filters else {
            return;
        };
        let mut done = None;
        let mut open = true;
        egui::Window::new("Select filters")
            .id(egui::Id::unique("select-filters"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .show(ui, |ui| {
                        if self.filter_records.is_empty() {
                            ui.label("No filters defined");
                        }
                        for record in &self.filter_records {
                            let mut on =
                                selection.iter().any(|s| s.eq_ignore_ascii_case(&record.id));
                            if ui.checkbox(&mut on, &record.name).changed() {
                                if on {
                                    selection.push(record.id.clone());
                                } else {
                                    selection.retain(|s| !s.eq_ignore_ascii_case(&record.id));
                                }
                            }
                        }
                    });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                    if ui.button("Ok").clicked() {
                        done = Some(true);
                    }
                });
            });
        if !open {
            done = Some(false);
        }
        let Some(ok) = done else {
            return;
        };
        let (id, selection) = (*id, selection.clone());
        self.select_filters = None;
        if ok && let Some(split) = self.split_mut(id) {
            split.filters = selection;
        }
    }

    /// `SelectChannelDialog`, reduced to its Twitch "Channel" field.
    fn channel_dialog_window(&mut self) {
        let Some(dialog) = &mut self.channel_dialog else {
            return;
        };
        let mut open = true;
        let mut done: Option<bool> = None;
        egui::Window::new(dialog.title)
            .id(egui::Id::unique("select-channel"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(&self.ctx, |ui| {
                // SelectChannelDialog: a site's chat, or one of the special
                // channels, then chatterino7's "Multi" page.
                let pick = &mut dialog.pick;
                let before = pick.kind;
                let mut field = None;
                for (kind, label, tip) in channel_pick::KINDS {
                    let radio = ui.radio_value(&mut pick.kind, kind, label);
                    if !tip.is_empty() {
                        radio.on_hover_text(tip);
                    }
                    // The picked site's page is a field, with what the
                    // typed name turns out to be under it.
                    let Some(site) = pick.site().filter(|site| kind == site.id()) else {
                        continue;
                    };
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut pick.text)
                            .id_salt("select-channel-name")
                            .hint_text(add_chat::placeholder(site))
                            .desired_width(240.0),
                    );
                    if edit.changed()
                        && let Some(site) = add_chat::linked_site(&pick.text)
                    {
                        pick.set_site(site);
                    }
                    if let Some((line, tone)) = self.session.add_chat_line(site, &pick.text) {
                        let color = tone
                            .color()
                            .map(|[r, g, b]| egui::Color32::from_rgb(r, g, b));
                        ui.horizontal(|ui| {
                            ui.set_max_width(240.0);
                            let weak = ui.visuals().weak_text_color();
                            let (dot, _) =
                                ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
                            ui.painter()
                                .circle_filled(dot.center(), 4.0, color.unwrap_or(weak));
                            let line = match (tone, color) {
                                (Tone::Error, Some(color)) => {
                                    egui::RichText::new(line).color(color)
                                }
                                (Tone::Quiet, _) => egui::RichText::new(line).weak(),
                                _ => egui::RichText::new(line),
                            };
                            ui.add(egui::Label::new(line).truncate());
                        });
                    }
                    field = Some(edit);
                }
                if pick.kind == "multi" {
                    multi_channel_page(ui, pick);
                }
                if pick.kind != before {
                    dialog.frames = 0;
                }
                if let Some(field) = field {
                    if dialog.frames < 3 {
                        field.request_focus();
                        dialog.frames += 1;
                    } else if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        done = Some(true);
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
        if !open || self.ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            done = Some(false);
        }
        let Some(ok) = done else {
            return;
        };
        let mut dialog = self.channel_dialog.take().expect("open");
        let target = match dialog.pick.site() {
            Some(site) if ok => {
                let target = self.session.add_chat_target(site, &dialog.pick.text);
                if target.is_none() && !dialog.pick.text.trim().is_empty() {
                    // The line under the field says what is wrong.
                    dialog.frames = 0;
                    self.channel_dialog = Some(dialog);
                    return;
                }
                target
            }
            _ => None,
        };
        let chat = target.as_ref().map(|t| t.key.as_str());
        let applied = ok
            && self
                .split_mut(dialog.split)
                .is_some_and(|split| dialog.pick.apply(split, chat));
        if applied && dialog.new_split {
            self.title_new_tab(dialog.split, target.and_then(|t| t.title));
        }
        if applied {
            self.sync_channels();
        } else if dialog.new_split {
            self.close_split(dialog.split);
        }
    }

    /// Names the tab that `split` is alone in, unless it has a name.
    fn title_new_tab(&mut self, split: SplitId, title: Option<String>) {
        let tabs = self
            .session
            .layout
            .windows
            .iter_mut()
            .flat_map(|w| &mut w.tabs);
        for tab in tabs {
            let splits = tab.splits.splits();
            if splits.len() == 1 && splits[0].id == split && tab.custom_title.is_none() {
                tab.custom_title.clone_from(&title);
            }
        }
    }

    /// Ported from `SplitInput::handleSendMessage`: runs commands, sends
    /// the result and records the typed text in the split's input history.
    fn handle_send_message(&mut self, split: SplitId, channel_name: &str, keep_input: bool) {
        let input = self.inputs.entry(split).or_default();
        let message = input.message();
        let reply_to = input.reply_target().map(|r| r.id.clone());
        // A reply goes to its target (`TwitchChannel::sendReply`).
        commands::run_input(self, channel_name, split, &message, reply_to.as_deref());
        self.inputs
            .entry(split)
            .or_default()
            .post_message_send(&message, keep_input);
    }

    /// Sends what a reply thread popup's box holds as a reply to the
    /// thread (`ReplyThreadPopup`'s `SplitInput::handleSendMessage`).
    fn handle_thread_popup_send(&mut self, popup: u64, keep_input: bool) {
        let Some((input, split, channel)) = self.thread_popups.input_mut(popup) else {
            return;
        };
        let channel_name = channel.to_owned();
        let message = input.message();
        let Some(reply_to) = input.reply_target().map(|r| r.id.clone()) else {
            return;
        };
        commands::run_input(self, &channel_name, split, &message, Some(&reply_to));
        if let Some((input, ..)) = self.thread_popups.input_mut(popup) {
            input.post_message_send(&message, keep_input);
        }
    }

    /// Ported from `TwitchChannel::sendMessage` and
    /// `TwitchIrcServer::onMessageSendRequested`. Our message shows up when
    /// Twitch delivers it on the read connection, with our real badges.
    /// `execCommand` then `sendMessage`, for text that wasn't typed
    /// (the user card's buttons).
    fn run_command(&mut self, split: SplitId, channel_name: &str, text: &str) {
        commands::run_input(self, channel_name, split, text, None);
    }

    /// `actuallyTriggerHighlights`: sounds and the taskbar flash.
    fn trigger_highlights(&mut self) {
        // Any of the app's windows (`QApplication::focusWidget`).
        let focused = self
            .ctx
            .input(|i| i.raw.viewports.values().any(|v| v.focused == Some(true)));
        if self.session.trigger_highlights(focused) {
            self.send_alert();
        }
    }

    /// `WindowManager::sendAlert`.
    fn send_alert(&self) {
        // "Long alerts": flash until the window has the focus.
        let kind = if self.session.settings.get(&keys::LONG_ALERTS) {
            egui::UserAttentionType::Critical
        } else {
            egui::UserAttentionType::Informational
        };
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(kind));
    }

    /// `Split::showSearch`: `Some(split)` searches that split, `None` every
    /// split except AutoMod ones.
    fn show_search(&mut self, split: Option<SplitId>) {
        let ids: Vec<SplitId> = match split {
            Some(id) => vec![id],
            // The main window's splits (`Split::showSearch`).
            None => self
                .session
                .layout
                .windows
                .iter()
                .filter(|w| w.main)
                .flat_map(|w| &w.tabs)
                .flat_map(|t| t.splits.splits())
                .filter(|s| s.kind != "automod" && s.kind != "activity")
                .map(|s| s.id)
                .collect(),
        };
        let mut popups = std::mem::take(&mut self.search_popups);
        let records = &self.filter_records;
        let exclude_self = self
            .session
            .settings
            .get(&keys::EXCLUDE_USER_MESSAGES_FROM_FILTER);
        let me = self.session.account.as_ref().map(|a| a.login.as_str());
        let sources: Vec<Source<'_>> = ids
            .iter()
            .filter_map(|id| {
                let split = self.find_split(*id)?;
                let channel = self.session.state.channel(&split_channel_name(split)?)?;
                let live = channel.live.status.live;
                Some(Source {
                    split: *id,
                    channel: &channel.name,
                    messages: if split.filters.is_empty() {
                        SourceMessages::Whole(channel)
                    } else {
                        let mut passing = Vec::new();
                        channel.for_each_message(&mut |m| {
                            if chatterino_session::split_filters::passes(
                                records,
                                &split.filters,
                                exclude_self,
                                me,
                                live,
                                m,
                            ) {
                                passing.push(m.clone());
                            }
                        });
                        SourceMessages::Some(passing)
                    },
                })
            })
            .collect();
        popups.open(&sources, "");
        self.search_popups = popups;
    }

    /// `Split::openChatterList`.
    fn open_chatter_list(&mut self, split: SplitId) {
        // Split::getSelectedChannel: a multi split's context channel too.
        let Some(name) = self
            .find_split(split)
            .filter(|s| matches!(s.kind.as_str(), "twitch" | "multi"))
            .and_then(split_channel_name)
        else {
            return;
        };
        let Some(request) = crate::chatter_list::Request::new(&self.session, &name, split) else {
            return;
        };
        self.chatter_lists.open(
            &self.session.runtime,
            &self.session.helix,
            &self.ctx,
            request,
        );
    }

    /// Draws the chatter lists; a double click opens the user's card.
    fn chatter_lists_ui(&mut self, ctx: &egui::Context) {
        for open in self.chatter_lists.show(ctx) {
            self.chat_action(
                open.split,
                ChatAction::OpenUserCard {
                    user: open.user,
                    channel: open.channel,
                },
            );
        }
    }

    /// The followed channels window (`openFollowedChannels`).
    fn followed_channels_ui(&mut self, ctx: &egui::Context) {
        let custom_scheme = self.session.settings.get(&keys::CUSTOM_URI_SCHEME);
        let env = crate::followed_channels::Env {
            runtime: &self.session.runtime,
            helix: &self.session.helix,
            repaint: &self.session.repaint,
            user_id: self.session.account.as_ref().map(|a| a.user_id.as_str()),
            custom_scheme: &custom_scheme,
            hide_viewer_count_and_duration: crate::streamer_mode::hides(
                &self.session.settings,
                &keys::STREAMER_MODE_HIDE_VIEWER_COUNT_AND_DURATION,
            ),
        };
        for action in self.followed_channels.show(ctx, &env) {
            use crate::followed_channels::FollowedAction;
            let (name, new_tab) = match action {
                FollowedAction::OpenSplit(name) => (name, false),
                FollowedAction::OpenTab(name) => (name, true),
            };
            self.chat_action(
                self.focused.unwrap_or_default(),
                ChatAction::OpenChannel { name, new_tab },
            );
        }
    }

    /// Streamlink's requests and popups; "Opening … in Streamlink ..."
    /// goes to the selected split (`openStreamlinkForChannelOrUrl`).
    fn streamlink_ui(&mut self, ctx: &egui::Context) {
        let messages = self.streamlink.show(ctx, &self.session.settings);
        if messages.is_empty() {
            return;
        }
        if let Some(channel) = self.focused.and_then(|id| self.split_channel(id)) {
            for text in messages {
                self.add_system_message(&channel, &text);
            }
        }
    }

    fn search_popups_ui(&mut self, ctx: &egui::Context) {
        let actions = self.search_popups.show(
            ctx,
            &mut self.images,
            &self.session.emotes.badges,
            self.session.emotes.badge_generation,
        );
        for (split, action) in actions {
            self.chat_action(split, action);
        }
    }

    /// Whether user cards hide notes: streamer mode with
    /// `/streamerMode/hideUserNotes`.
    fn hide_user_notes(&self) -> bool {
        crate::streamer_mode::hides(&self.session.settings, &keys::STREAMER_MODE_HIDE_USER_NOTES)
    }

    /// Draws the open user cards and does what they ask.
    fn user_cards_ui(&mut self, ctx: &egui::Context) {
        let timeout_buttons = self.session.settings.get(&keys::TIMEOUT_BUTTONS);
        let blacklist = self.session.state.highlight_settings().blacklist.clone();
        let logs_url = self.session.settings.get(&keys::LOGS_URL);
        let env = CardEnv {
            state: &self.session.state,
            my_login: self.session.account.as_ref().map(|a| a.login.as_str()),
            timeout_buttons: &timeout_buttons,
            auto_close: self.session.settings.get(&keys::AUTO_CLOSE_USER_POPUP),
            blacklist: &blacklist,
            blocked_user_ids: &self.session.state.ignores().blocked_user_ids,
            user_data: &self.session.user_data,
            hide_notes: self.hide_user_notes(),
            hide_avatar: crate::streamer_mode::hides(
                &self.session.settings,
                &keys::STREAMER_MODE_HIDE_USERCARD_AVATARS,
            ),
            show_pronouns: self.session.settings.get(&keys::SHOW_PRONOUNS),
            show_seventv_avatar: self
                .session
                .settings
                .get(&keys::DISPLAY_SEVEN_TV_ANIMATED_PROFILE),
            seventv_button: self.session.settings.get(&keys::STV_USERCARD_BUTTON),
            logs_url: &logs_url,
            hide_similar: self.session.settings.get(&keys::HIDE_SIMILAR),
            scrollback_limit: self
                .session
                .settings
                .get(&keys::SCROLLBACK_USERCARD_LIMIT)
                .max(1) as usize,
            hotkeys: &self.popup_hotkeys,
            show_banner: self.session.settings.get(&keys::SHOW_USERCARD_BANNERS)
                && !crate::streamer_mode::hides(
                    &self.session.settings,
                    &keys::STREAMER_MODE_HIDE_USERCARD_BANNERS,
                ),
            name_history_button: self
                .session
                .settings
                .get(&keys::SHOW_USERCARD_NAME_HISTORY_BUTTON),
            logs_view: self.session.settings.get(&keys::SHOW_USERCARD_LOGS_VIEW),
        };
        let (actions, chat_actions) = self.user_cards.show(
            ctx,
            &env,
            &mut self.images,
            &self.session.emotes.badges,
            self.session.emotes.badge_generation,
        );
        for action in actions {
            if let Some(action) = self.session.card_action(action) {
                self.card_action(action);
            }
        }
        for (split, action) in chat_actions {
            self.chat_action(split, action);
        }
    }

    fn card_action(&mut self, action: CardAction) {
        match action {
            CardAction::Command { channel, text } => {
                // Sent from the split the card was opened in, as if typed.
                let Some(split) = self.split_showing(&channel) else {
                    return;
                };
                self.run_command(split, &channel, &text);
            }
            CardAction::Whisper { split, user } => {
                let input = &mut self.inputs.entry(split).or_default().text;
                *input = chatterino_session::user_card::set_whisper_target(input, &user);
                self.focused = Some(split);
            }
            CardAction::OpenChannelInPopup(name) => self.open_in_popup(&name),
            CardAction::OpenChannelInTab(name) => {
                if let Some(split) = self.focused {
                    self.chat_action(
                        split,
                        ChatAction::OpenChannel {
                            name,
                            new_tab: true,
                        },
                    );
                }
            }
            // The rest needs no UI.
            other => {
                self.session.card_action(other);
            }
        }
    }

    /// A split showing this channel: the focused one if it does.
    pub(crate) fn split_showing(&self, channel: &str) -> Option<SplitId> {
        let shows = |id: SplitId| {
            self.find_split(id)
                .and_then(|s| s.chat_channel())
                .is_some_and(|c| Channel::normalize_name(c) == channel)
        };
        if let Some(id) = self.focused.filter(|id| shows(*id)) {
            return Some(id);
        }
        self.session
            .layout
            .windows
            .iter()
            .flat_map(|w| &w.tabs)
            .flat_map(|t| t.splits.splits())
            .map(|s| s.id)
            .find(|id| shows(*id))
    }

    /// What a click in a split's messages asked for.
    /// The channel name a split shows.
    fn split_channel(&self, split: SplitId) -> Option<String> {
        self.find_split(split).and_then(split_channel_name)
    }

    /// Keeps each multi-channel split's merged messages up to date with
    /// its channels, and forgets those of closed splits.
    fn sync_multi_channels(&mut self) {
        let specs: Vec<(SplitId, MultiSpec)> = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|w| &w.tabs)
            .flat_map(|t| t.splits.splits())
            .chain(self.overlays.splits())
            .filter(|s| s.kind == "multi")
            .filter_map(|s| Some((s.id, s.multi.clone()?)))
            .collect();
        self.multi
            .retain(|id, _| specs.iter().any(|(split, _)| split == id));
        for (id, spec) in specs {
            let multi = self
                .multi
                .entry(id)
                .or_insert_with(|| MultiChannel::new(Vec::new(), spec.indicator, 0));
            if multi.children != spec.children || multi.indicator != spec.indicator {
                *multi = MultiChannel::new(spec.children.clone(), spec.indicator, spec.active);
            }
            multi.set_active(spec.active);
            multi
                .channel
                .set_limit(self.session.state.scrollback_limit());
            let state = &self.session.state;
            multi.sync(|name| state.channel(name));
        }
    }

    /// The `reloadEmotes` split action (`Split::actions`).
    fn reload_emotes(&mut self, split: SplitId, arg: Option<&str>) {
        if let Some(channel) = self.split_channel(split) {
            self.session.reload_emotes(&channel, arg);
        }
    }

    /// `changeMultichannelContext` and "Set Context": picks the channel a
    /// multi-channel split sends to.
    fn change_multichannel_context(&mut self, split: SplitId, arg: Option<&str>) {
        if let Some(split) = self.split_mut(split) {
            chatterino_session::split_menu::change_multichannel_context(split, arg);
        }
    }

    /// The channel a message action in a split is about: in a
    /// multi-channel split, the channel holding message `id`
    /// (`ChannelView::inferChannel`).
    fn split_channel_with(&self, split: SplitId, id: &str) -> Option<String> {
        let multi = self.find_split(split).and_then(|s| s.multi.as_ref());
        if let Some(multi) =
            multi.filter(|_| self.find_split(split).is_some_and(|s| s.kind == "multi"))
        {
            let has = |name: &&String| {
                self.session
                    .state
                    .channel(name)
                    .is_some_and(|c| c.threads.contains_key(id) || c.find_message(id).is_some())
            };
            if let Some(found) = multi.children.iter().find(has) {
                return Some(found.clone());
            }
        }
        self.split_channel(split)
    }

    /// `ChannelView::setInputReply`: the split's box replies to the
    /// message `id`, from the channel or a thread that keeps it. In a
    /// multi-channel split the message's channel becomes the context, so
    /// the reply goes where its parent is.
    fn set_input_reply(&mut self, split: SplitId, id: &str) {
        let Some(name) = self.split_channel_with(split, id) else {
            return;
        };
        if let Some(spec) = self.split_mut(split).and_then(|s| s.multi.as_mut())
            && let Some(index) = spec.children.iter().position(|c| *c == name)
        {
            spec.active = index;
        }
        let Some(channel) = self.session.state.channel(&name) else {
            return;
        };
        let message = channel
            .find_message(id)
            .or_else(|| channel.threads.get(id).map(|t| t.root.clone()));
        let Some(target) = message.as_deref().and_then(ReplyTarget::new) else {
            return;
        };
        let input = self.inputs.entry(split).or_default();
        input.set_reply(&self.ctx, Some(target));
        input.focus(&self.ctx);
    }

    /// `selectReplyTarget`: Ctrl+Up / Ctrl+Down walk the replyable
    /// messages (`ChannelView::navigateReplyTarget`).
    fn navigate_reply_target(&mut self, split: SplitId, older: bool) {
        let Some(name) = self.split_channel(split) else {
            return;
        };
        let Some(channel) = self.session.state.channel(&name) else {
            return;
        };
        if channel.is_special() {
            return;
        }
        let input = self.inputs.entry(split).or_default();
        let current = input.reply_target().map(|r| r.id.clone());
        let target = chatterino_core::threads::find_reply_target(
            channel.messages.iter().map(|m| &**m),
            current.as_deref(),
            older,
            |m| channel.thread_of(m).map(|t| &*t.root),
        )
        .and_then(ReplyTarget::new);
        match target {
            Some(target) => input.set_navigated_reply(&self.ctx, Some(target)),
            None if !older && current.is_some() => input.set_reply(&self.ctx, None),
            None => {}
        }
    }

    /// `ChannelView::showReplyThreadPopup`.
    fn show_reply_thread_popup(&mut self, split: SplitId, root_id: &str) {
        let Some(name) = self.split_channel_with(split, root_id) else {
            return;
        };
        let Some(channel) = self.session.state.channel(&name) else {
            return;
        };
        if let Some(thread) = channel.threads.get(root_id) {
            self.thread_popups
                .open(&self.ctx, split, &name, &thread.root);
        }
    }

    /// Draws the reply thread popups and does what they ask.
    fn thread_popups_ui(&mut self, ctx: &egui::Context) {
        self.thread_popups
            .set_input_style(input_style(&self.session.settings, &self.theme));
        let state = &self.session.state;
        let channel_of = |name: &str| state.channel(name);
        let events = self.thread_popups.show(
            ctx,
            PopupContext {
                channel_of: &channel_of,
                commands: &self.command_items,
                completion: chatterino_session::completion_settings(&self.session.settings),
                images: &mut self.images,
                favourites: &mut self.favourite_emotes,
                badges: &self.session.emotes.badges,
                badge_generation: self.session.emotes.badge_generation,
                login: self.session.account.as_ref().map(|a| a.login.as_str()),
                subscribe_checkbox: state
                    .highlight_settings()
                    .subscribed_thread_highlight_enabled(),
                auto_close: self.session.settings.get(&keys::AUTO_CLOSE_THREAD_POPUP),
                replies: reply_view_options(&self.session.settings),
                hide_similar: self.session.settings.get(&keys::HIDE_SIMILAR),
            },
        );
        for event in events {
            match event {
                PopupEvent::Chat { split, action } => self.chat_action(split, action),
                PopupEvent::Send { popup, keep_input } => {
                    self.handle_thread_popup_send(popup, keep_input);
                }
                PopupEvent::Subscribe {
                    channel,
                    root,
                    subscribed,
                } => {
                    if let Some(thread) = self
                        .session
                        .state
                        .channel_mut(&channel)
                        .and_then(|c| c.get_or_create_thread(&root))
                    {
                        if subscribed {
                            thread.mark_subscribed();
                        } else {
                            thread.mark_unsubscribed();
                        }
                    }
                }
            }
        }
    }

    /// Opens a user card (`UserInfoPopup::setData`).
    pub(crate) fn open_user_card(&mut self, split: SplitId, user: &str, channel: &str) {
        let blacklist = self.session.state.highlight_settings().blacklist.clone();
        let logs_url = self.session.settings.get(&keys::LOGS_URL);
        let env = CardEnv {
            state: &self.session.state,
            my_login: self.session.account.as_ref().map(|a| a.login.as_str()),
            timeout_buttons: &[],
            auto_close: false,
            blacklist: &blacklist,
            blocked_user_ids: &self.session.state.ignores().blocked_user_ids,
            user_data: &self.session.user_data,
            hide_notes: false,
            hide_avatar: false,
            show_pronouns: self.session.settings.get(&keys::SHOW_PRONOUNS),
            show_seventv_avatar: self
                .session
                .settings
                .get(&keys::DISPLAY_SEVEN_TV_ANIMATED_PROFILE),
            seventv_button: self.session.settings.get(&keys::STV_USERCARD_BUTTON),
            logs_url: &logs_url,
            hide_similar: self.session.settings.get(&keys::HIDE_SIMILAR),
            scrollback_limit: self
                .session
                .settings
                .get(&keys::SCROLLBACK_USERCARD_LIMIT)
                .max(1) as usize,
            hotkeys: &[],
            show_banner: false,
            name_history_button: false,
            logs_view: false,
        };
        self.user_cards.open(user, channel, split, &env);
    }

    /// A click in a split's messages, or in a popup (user card, search…)
    /// opened from it: acts in the split's window.
    fn chat_action(&mut self, split: SplitId, action: ChatAction) {
        match self.session.layout.windows.iter().position(|w| {
            w.tabs
                .iter()
                .any(|t| t.splits.splits().iter().any(|s| s.id == split))
        }) {
            Some(index) if index != self.active_window => {
                let before = self.active_window;
                self.active_window = index;
                self.split_chat_action(split, action);
                self.active_window = before;
            }
            _ => self.split_chat_action(split, action),
        }
    }

    fn split_chat_action(&mut self, split: SplitId, action: ChatAction) {
        match action {
            ChatAction::OpenUserCard { user, channel } => {
                self.open_user_card(split, &user, &channel);
            }
            ChatAction::Reply { message_id } => self.set_input_reply(split, &message_id),
            ChatAction::ViewThread { root_id } => self.show_reply_thread_popup(split, &root_id),
            ChatAction::JumpToChannel(name) => {
                self.in_main_window(|app| app.jump_to_channel(&name))
            }
            ChatAction::GoToMessage {
                channel,
                message_id,
            } => self.go_to_message(split, &channel, &message_id),
            ChatAction::ExecuteCommand {
                name,
                channel,
                words,
                login,
                message_id,
                text,
                element_text,
                in_split,
            } => {
                use chatterino_core::commands::{MessageVars, exec_custom_command};
                let Some(command) = self
                    .commands
                    .custom_commands()
                    .iter()
                    .find(|c| c.name == name)
                    .cloned()
                else {
                    return;
                };
                let mut env = self.command_env(&channel);
                env.message = Some(MessageVars {
                    login_name: login,
                    id: message_id,
                    text,
                });
                // Popups have no input box of their own.
                let input = in_split
                    .then(|| self.inputs.get(&split).map(|i| i.text.clone()))
                    .flatten()
                    .unwrap_or_default();
                let context = std::collections::HashMap::from([
                    ("input.text".to_owned(), input),
                    ("element.copytext".to_owned(), element_text),
                ]);
                let value = exec_custom_command(&words, &command, &env, &context);
                self.run_command(split, &channel, &value);
            }
            ChatAction::Mention(user) => {
                // formatUserMention with mentionUsersWithComma (on by
                // default): a comma when the mention is the first word.
                let input = &mut self.inputs.entry(split).or_default().text;
                let first_word = input.trim().is_empty();
                if !input.is_empty() && !input.ends_with(' ') {
                    input.push(' ');
                }
                input.push('@');
                input.push_str(&user);
                if first_word {
                    input.push(',');
                }
                input.push(' ');
            }
            ChatAction::Whisper(user) => {
                let input = &mut self.inputs.entry(split).or_default().text;
                input.push_str(&format!("/w {user} "));
            }
            // Split::openSplitRequested: SplitContainer::appendNewSplit.
            ChatAction::OpenChannel {
                name,
                new_tab: false,
            } => {
                let id = self.session.ids.next_id();
                self.selected_tree()
                    .insert(Split::chat(id, &name), None, Direction::Right);
                self.focused = Some(id);
                self.sync_channels();
            }
            // Split::joinChannelInNewTab
            ChatAction::OpenChannel {
                name,
                new_tab: true,
            } => {
                let window = self.window_mut();
                window.tabs.push(Tab::new(SplitTree::default()));
                let index = window.tabs.len() - 1;
                self.select_tab(index);
                let id = self.session.ids.next_id();
                self.selected_tree()
                    .insert(Split::chat(id, &name), None, Direction::Right);
                self.focused = Some(id);
                self.sync_channels();
            }
            ChatAction::HideActivity(hide) => hide.apply(&mut self.session.settings),
            // TwitchAccount::autoModAllow / autoModDeny
            ChatAction::AutoMod { allow, id, channel } => {
                let Some(user_id) = self.session.account.as_ref().map(|a| a.user_id.clone()) else {
                    return;
                };
                let helix = self.session.helix.clone();
                self.session.services.spawn_command(channel, async move {
                    let action = if allow { "ALLOW" } else { "DENY" };
                    let error = helix
                        .manage_automod_messages(&user_id, &id, action)
                        .await
                        .err()?;
                    Some(chatterino_session::automod_error_message(allow, &error))
                });
            }
            // ChannelView::handleLinkClick, Link::UserAction: fill in the
            // message's variables, then run it like typed text.
            ChatAction::ModerationAction {
                action,
                channel,
                login,
                message_id,
                text,
            } => {
                use chatterino_core::commands::{Command, MessageVars, exec_custom_command};
                let mut env = self.command_env(&channel);
                env.message = Some(MessageVars {
                    login_name: login,
                    id: message_id,
                    text,
                });
                let command = Command::new("(modaction)", &action);
                let value =
                    exec_custom_command(&[], &command, &env, &std::collections::HashMap::new());
                self.run_command(split, &channel, &value);
            }
        }
    }

    /// The notebook's tab row, with the account button on the right.
    /// Asks Twitch every hour whether the saved token still works, as
    /// Twitch requires of apps, and tells the user once it stops (Helix
    /// calls would otherwise just fail) or is about to.
    fn check_token(&mut self) {
        if self.session.check_token() == Some(TokenNotice::Expired) && !self.login.open {
            self.login.open = true;
            self.login.error = Some(
                "Your saved login has expired or was revoked. Please log in again.".to_owned(),
            );
        }
    }

    /// `ChannelView::tabHighlightRequested` → `NotebookTab::updateHighlightState`:
    /// tabs that aren't selected show new messages and mentions.
    fn update_tab_highlights(&mut self) {
        use chatterino_core::tab_highlight::HighlightState;
        let highlight_mentions = self.session.settings.get(&keys::HIGHLIGHT_MENTIONS);
        // Every window's tabs; a channel shown in any window's selected
        // tab counts as seen.
        let tabs: Vec<(u64, bool, bool, Vec<String>)> = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|w| &w.tabs)
            .map(|t| {
                let names = t
                    .splits
                    .splits()
                    .into_iter()
                    .flat_map(split_channel_names)
                    .collect::<Vec<_>>();
                (t.uid.0, t.selected, t.highlights_enabled, names)
            })
            .collect();
        // A channel shown in the selected tab never highlights a tab
        // (`shouldMessageHighlight`).
        let visible: HashSet<&String> = tabs
            .iter()
            .filter(|t| t.1)
            .flat_map(|t| t.3.iter())
            .collect();
        // Chat in other channels needn't draw anything right away. A user
        // card, search, thread or overlay can show any channel, so while
        // one is open every channel counts as on screen.
        let anything = !self.user_cards.is_empty()
            || !self.search_popups.is_empty()
            || !self.thread_popups.is_empty()
            || self.overlays.splits().next().is_some();
        self.session.repaint.set_shown_channels(
            (!anything).then(|| visible.iter().map(|name| (*name).clone()).collect()),
        );
        let mut scanned: HashMap<&str, HighlightState> = HashMap::new();
        for name in tabs.iter().flat_map(|t| t.3.iter()) {
            if scanned.contains_key(name.as_str()) {
                continue;
            }
            let state = match self.session.state.channel(name) {
                Some(channel) => self.tab_highlights.scan(channel, highlight_mentions),
                None => HighlightState::None,
            };
            scanned.insert(name.as_str(), state);
        }
        for (uid, selected, enabled, names) in &tabs {
            if *selected {
                self.tab_highlights.select(*uid, names);
                continue;
            }
            for name in names.iter().filter(|n| !visible.contains(n)) {
                if let Some(state) = scanned.get(name.as_str()) {
                    self.tab_highlights.raise(*uid, *enabled, name, *state);
                }
            }
        }
        let alive: HashSet<u64> = tabs.iter().map(|t| t.0).collect();
        self.tab_highlights.retain_tabs(|t| alive.contains(&t));
        let names: HashSet<&String> = tabs.iter().flat_map(|t| t.3.iter()).collect();
        self.tab_highlights
            .retain_channels(|n| names.iter().any(|x| x.as_str() == n));
    }

    /// `SplitContainer`: lays out the selected tab's splits, draws them
    /// and the dividers between them.
    fn split_container(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, Sense::hover());
        let to_egui = |r: Rect| egui::Rect::from_min_size(egui::pos2(r.x, r.y), vec2(r.w, r.h));
        let core_area = Rect::new(area.min.x, area.min.y, area.width(), area.height());
        let (local_pointer, released, escape) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_released()
                    || (self.dragging_split_here() && !i.pointer.primary_down()),
                i.key_pressed(egui::Key::Escape),
            )
        });
        // SHOW_ADD_SPLIT_REGIONS / SHOW_SPLIT_OVERLAY_MODIFIERS: Ctrl+Alt.
        let ctrl_alt = ui.input(|i| i.modifiers.command && i.modifiers.alt && !i.modifiers.shift);
        // A split dragged out of this window: this window ends the drag.
        let own_drag = self.dragging_split_here();
        // A split dragged out of any window: every window shows where it
        // would land, like Qt's drag and drop between windows.
        let dragging_split = self.split_drag.is_some();
        let pointer = if dragging_split {
            self.drag_pointer_in(ui)
        } else {
            local_pointer
        };
        // SplitContainer::paintEvent: the container in `splits.background`,
        // its hint text in `splits.header.text`.
        ui.painter()
            .rect_filled(area, 0.0, rgba(self.theme.splits.background));
        let hint_color = rgba(self.theme.splits.header.text);
        let tab = self.selected_tab_index();
        let tree = &mut self.window_mut().tabs[tab].splits;
        if tree.root.is_none() && !dragging_split {
            let response = ui.interact(area, ui.scope_id().with("empty-tab"), Sense::click());
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                if self.window().tabs.len() > 1 {
                    "Click to add a split\n\nAfter adding hold <Ctrl+Alt> to move or split it."
                } else {
                    "Click to add a split"
                },
                FontId::proportional(14.0),
                hint_color,
            );
            if response.clicked() {
                self.append_new_split(None);
            }
            return;
        }
        // addSpacing: while a split is dragged or Ctrl+Alt is held.
        let spacing = dragging_split || ctrl_alt;
        let placement = tree.layout_with_spacing(core_area, 1.0, spacing);
        let targets = if dragging_split {
            tree.drop_targets(&placement, core_area)
        } else {
            Vec::new()
        };

        self.sync_multi_channels();
        let mut actions = Vec::new();
        for (id, r) in &placement.splits {
            if let Some(action) = self.split_ui(ui, *id, to_egui(*r)) {
                actions.push(action);
            }
        }

        // Dividers (`ResizeHandle`).
        for (i, handle) in placement.handles.iter().enumerate() {
            let rect = to_egui(handle.rect);
            let response = ui.interact(rect, ui.scope_id().with(("handle", i)), Sense::drag());
            if response.hovered() || response.dragged() {
                ui.ctx().set_cursor_icon(if handle.vertical {
                    egui::CursorIcon::ResizeVertical
                } else {
                    egui::CursorIcon::ResizeHorizontal
                });
            }
            if response.drag_started() {
                self.dragging = Some(handle.clone());
            }
            if response.drag_stopped() {
                self.dragging = None;
            }
        }
        if let Some(handle) = &self.dragging
            && let Some(pointer) = ui.ctx().pointer_latest_pos()
        {
            let at = if handle.vertical {
                pointer.y
            } else {
                pointer.x
            };
            let handle = handle.clone();
            self.selected_tree().drag_handle(&handle, at);
            if !ui.ctx().input(|i| i.pointer.primary_down()) {
                self.dragging = None;
            }
        }

        let overlay = egui::Painter::new(
            ui.ctx().clone(),
            egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("split-overlay")),
            area,
        );

        // SplitContainer::paintEvent: the "add split" strips, with a plus.
        let mut add_at = None;
        for (i, drop) in placement.drops.iter().enumerate() {
            let rect = to_egui(drop.rect);
            let hovered = pointer.is_some_and(|p| rect.contains(p));
            let inner = rect.shrink(2.0);
            if hovered {
                overlay.rect_stroke(
                    inner,
                    0.0,
                    egui::Stroke::new(1.0, DROP_PREVIEW_BORDER),
                    egui::StrokeKind::Inside,
                );
            }
            let half = ((rect.width().min(rect.height()) - 12.0) / 2.0).max(0.0);
            let c = inner.center();
            let plus = egui::Stroke::new(1.0, egui::Color32::WHITE);
            overlay.line_segment([c - vec2(half, 0.0), c + vec2(half, 0.0)], plus);
            overlay.line_segment([c - vec2(0.0, half), c + vec2(0.0, half)], plus);
            if !dragging_split
                && ui
                    .interact(rect, ui.scope_id().with(("add-split", i)), Sense::click())
                    .clicked()
            {
                add_at = Some((drop.node.clone(), drop.direction));
            }
        }

        // SplitOverlay: Ctrl+Alt over a split shows move and split buttons.
        if ctrl_alt
            && !dragging_split
            && let Some(p) = pointer
            && let Some((id, r)) = placement
                .splits
                .iter()
                .find(|(_, r)| to_egui(*r).contains(p))
            && let Some(action) = split_overlay(ui, &overlay, *id, to_egui(*r))
        {
            actions.push(action);
        }

        // DropOverlay: where the dragged split would land.
        if dragging_split {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let target = pointer
                .filter(|p| area.contains(*p))
                .and_then(|p| targets.iter().find(|t| t.rect.contains(p.x, p.y)));
            self.set_drop_hover(target.map(|t| (t.node.clone(), t.direction)));
            if let Some(t) = target {
                let rect = to_egui(t.rect);
                overlay.rect_filled(rect, 0.0, DROP_PREVIEW);
                overlay.rect_stroke(
                    rect,
                    0.0,
                    egui::Stroke::new(1.0, DROP_PREVIEW_BORDER),
                    egui::StrokeKind::Inside,
                );
            }
            // Ended after every window has drawn (`end_split_drag`), so the
            // drop uses this frame's preview whichever window it is in.
            if own_drag && let Some(drag) = &mut self.split_drag {
                if escape {
                    drag.ended = Some(true);
                } else if released {
                    drag.ended.get_or_insert(false);
                }
            }
        }

        if let Some((node, direction)) = add_at {
            let id = self.session.ids.next_id();
            self.selected_tree()
                .insert_at(Split::chat(id, ""), node.as_deref(), direction);
            self.focused = Some(id);
            self.open_channel_dialog(id, "Open channel", true);
        }
        for action in actions {
            match action {
                SplitAction::ChangeChannel(id) => {
                    self.open_channel_dialog(id, "Change channel", false)
                }
                SplitAction::Menu(id, menu) => self.split_menu_action(id, menu),
                SplitAction::AddSibling(id) => self.append_new_split(Some(id)),
                SplitAction::Insert(id, direction) => self.insert_new_split(Some((id, direction))),
                SplitAction::StartDrag(id) => self.start_split_drag(id),
                SplitAction::Chat(id, chat) => self.chat_action(id, chat),
            }
        }
    }

    /// A split taken out of this window is being dragged.
    fn dragging_split_here(&self) -> bool {
        self.split_drag
            .as_ref()
            .is_some_and(|d| d.window == self.window().uid.0)
    }

    /// `Split::drag`: takes the split out of its tab until it is dropped.
    fn start_split_drag(&mut self, id: SplitId) {
        if self.split_drag.is_some() {
            return;
        }
        let tab = self.selected_tab_index();
        let window = self.window().uid.0;
        let tree = &mut self.window_mut().tabs[tab].splits;
        let original = tree.clone();
        if let Some(split) = tree.remove(id) {
            self.split_drag = Some(SplitDrag {
                split,
                window,
                pointer: None,
                over: None,
                ended: None,
                hover: None,
                tab,
                original,
            });
        }
    }

    /// `DropOverlay::dropEvent`: into the selected tab.
    fn drop_split(&mut self, node: Option<&[usize]>, direction: Direction) {
        let Some(drag) = self.split_drag.take() else {
            return;
        };
        let id = drag.split.id;
        self.selected_tree().insert_at(drag.split, node, direction);
        self.focused = Some(id);
    }

    /// Dropped nowhere: back where it was.
    fn cancel_split_drag(&mut self) {
        let Some(drag) = self.split_drag.take() else {
            return;
        };
        let window = self
            .session
            .layout
            .windows
            .iter_mut()
            .find(|w| w.uid.0 == drag.window);
        if let Some(tab) = window.and_then(|w| w.tabs.get_mut(drag.tab)) {
            tab.splits = drag.original;
        }
    }

    /// One `Split`: header, messages and input.
    fn split_ui(
        &mut self,
        ui: &mut egui::Ui,
        id: SplitId,
        rect: egui::Rect,
    ) -> Option<SplitAction> {
        let split = self.find_split(id)?.clone();
        let channel_name = split_channel_name(&split);
        let mut action = None;
        let focused = self.focused == Some(id);

        // Clicking anywhere in a split focuses it.
        if ui.ctx().input(|i| i.pointer.primary_pressed())
            && ui
                .ctx()
                .pointer_interact_pos()
                .is_some_and(|p| rect.contains(p))
        {
            self.focused = Some(id);
        }

        let colors = self.theme.splits;
        ui.painter().rect_filled(rect, 0.0, rgba(colors.background));

        // Header (`SplitHeader`): title centered; room modes, the menu and
        // the add-split button on the right.
        let header = egui::Rect::from_min_size(rect.min, vec2(rect.width(), HEADER_HEIGHT));
        // `pinButton_` and `PinnedMessageWidget`: whether the banner shows.
        let pin_banner = (split.kind == "twitch")
            .then(|| {
                channel_name
                    .as_deref()
                    .map(|name| self.update_pinned_banner(id, name))
            })
            .flatten();
        let channel = channel_name
            .as_deref()
            .and_then(|c| self.session.state.channel(c));
        // SplitHeader::updateChannelText
        let (title, tooltip) = channel.map_or_else(
            || ("<empty>".to_owned(), String::new()),
            |c| {
                split_header::header_text(
                    c,
                    HeaderSettings {
                        uptime: self.session.settings.get(&keys::HEADER_UPTIME),
                        viewer_count: self.session.settings.get(&keys::HEADER_VIEWER_COUNT),
                        game: self.session.settings.get(&keys::HEADER_GAME),
                        stream_title: self.session.settings.get(&keys::HEADER_STREAM_TITLE),
                        hide_viewer_count_and_duration: crate::streamer_mode::hides(
                            &self.session.settings,
                            &keys::STREAMER_MODE_HIDE_VIEWER_COUNT_AND_DURATION,
                        ),
                        name_mode: chatterino_session::pinned::name_mode(&self.session.settings),
                    },
                )
            },
        );
        // updateChannelText: " - filtered" when the split has filters.
        let title = if !title.is_empty() && !split.filters.is_empty() {
            format!("{title} - filtered")
        } else {
            title
        };
        let modes = channel
            .map(|c| {
                chatterino_session::room_modes::room_modes_text(
                    &c.room_state,
                    self.has_mod_rights(c),
                )
            })
            .unwrap_or_default();
        // `SplitHeader::paintEvent`: background and border by focus.
        let (header_bg, header_border, header_text) = if focused {
            (
                colors.header.focused_background,
                colors.header.focused_border,
                colors.header.focused_text,
            )
        } else {
            (
                colors.header.background,
                colors.header.border,
                colors.header.text,
            )
        };
        ui.painter().rect_filled(header, 0.0, rgba(header_bg));
        ui.painter().rect_stroke(
            header.shrink(0.5),
            0.0,
            egui::Stroke::new(1.0, rgba(header_border)),
            egui::StrokeKind::Inside,
        );
        let title_response = ui.interact(
            header,
            ui.scope_id().with(("split-title", id)),
            egui::Sense::click_and_drag(),
        );
        // SplitHeader::mouseMoveEvent: dragging the header more than 15px
        // picks the split up. A double click changes the channel.
        if title_response.dragged_by(egui::PointerButton::Primary)
            && let (Some(from), Some(to)) =
                ui.input(|i| (i.pointer.press_origin(), i.pointer.latest_pos()))
            && from.distance(to) > 15.0
        {
            action = Some(SplitAction::StartDrag(id));
        }
        if title_response.double_clicked() {
            action = Some(SplitAction::ChangeChannel(id));
        }
        // `thumbnailSizeStream`: a live channel's tooltip shows the stream.
        let thumbnail = channel
            .filter(|c| c.live.status.live && c.is_twitch())
            .and_then(|c| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                chatterino_core::split_header::stream_thumbnail_url(
                    &c.name,
                    self.session.settings.get(&keys::THUMBNAIL_SIZE_STREAM),
                    now,
                )
                .map(|url| (url, !c.live.status.title.is_empty()))
            });
        let title_response = if tooltip.is_empty() {
            title_response
        } else if let Some((url, has_title)) = thumbnail {
            let images = &mut self.images;
            title_response.on_hover_ui(|ui| {
                // `formatTooltip`: title, thumbnail, then the rest.
                let (head, rest) = match tooltip.split_once("\n\n") {
                    Some((head, rest)) if has_title => (Some(head), rest),
                    _ => (None, tooltip.as_str()),
                };
                ui.vertical_centered(|ui| {
                    if let Some(head) = head {
                        ui.label(head);
                    }
                    let mut movie = images.movie();
                    if let Some(img) = images.get(&url) {
                        let size = vec2(img.size[0] as f32, img.size[1] as f32);
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        let frame = movie.frame(img);
                        ui.painter()
                            .image(frame.texture, rect, frame.uv, egui::Color32::WHITE);
                    } else if images.failed(&url) {
                        ui.label("Couldn't fetch thumbnail");
                    } else {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(200));
                    }
                    ui.label(rest);
                });
            })
        } else {
            title_response.on_hover_text(&tooltip)
        };
        let mut header_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(header.shrink2(vec2(4.0, 2.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Center))
                .id_salt(("split-header", id)),
        );
        if header_ui
            .small_button("+")
            .on_hover_text("Add split")
            .clicked()
        {
            action = Some(SplitAction::AddSibling(id));
        }
        // SplitHeader's dropdown button; a right click on the header
        // opens the same menu.
        let mut menu = None;
        header_ui.menu_button("⋮", |ui| {
            menu = split_menu::menu_ui(ui, &self.split_menu_entries(&split));
        });
        // SplitHeader::updateIcons: the chatter list button for mods.
        let chatters_icon = if self.theme.is_light {
            egui::include_image!("../../../resources/buttons/chatters-lightMode.svg")
        } else {
            egui::include_image!("../../../resources/buttons/chatters-darkMode.svg")
        };
        if matches!(split.kind.as_str(), "twitch" | "multi")
            && channel.is_some_and(|c| self.has_mod_rights(c))
            && header_ui
                .add(egui::Button::image(chatters_icon).frame(false))
                .on_hover_text("Chatter list")
                .clicked()
        {
            menu = Some(MenuAction::ChatterList);
        }
        // SplitHeader::updateIcons: the moderation button, for mods or
        // while moderation mode is on.
        let moderation_mode = split.moderation_mode && self.chat_view.has_moderation_actions();
        let mut moderation_click = None;
        if matches!(split.kind.as_str(), "twitch" | "multi")
            && (moderation_mode || channel.is_some_and(|c| self.has_mod_rights(c)))
        {
            let icon = match (moderation_mode, self.theme.is_light) {
                (true, false) => {
                    egui::include_image!(
                        "../../../resources/buttons/moderationEnabled-darkMode.svg"
                    )
                }
                (true, true) => {
                    egui::include_image!(
                        "../../../resources/buttons/moderationEnabled-lightMode.svg"
                    )
                }
                (false, false) => egui::include_image!(
                    "../../../resources/buttons/moderationDisabled-darkMode.svg"
                ),
                (false, true) => egui::include_image!(
                    "../../../resources/buttons/moderationDisabled-lightMode.svg"
                ),
            };
            let response = header_ui.add(
                egui::Button::image(egui::Image::new(icon).fit_to_exact_size(vec2(16.0, 16.0)))
                    .frame(false)
                    .sense(Sense::click()),
            );
            if response.clicked() {
                moderation_click = Some(true);
            } else if response.secondary_clicked() || response.middle_clicked() {
                moderation_click = Some(false);
            }
        }
        // `pinButton_`: the channel has a pinned message.
        let pin_toggled = match (pin_banner, channel_name.as_deref()) {
            (Some(shown), Some(name)) => self.pin_button_ui(&mut header_ui, name, shown),
            _ => false,
        };
        title_response.context_menu(|ui| {
            if let Some(a) = split_menu::menu_ui(ui, &self.split_menu_entries(&split)) {
                menu = Some(a);
            }
        });
        // SplitHeader::mousePressEvent: a middle click opens the stream.
        if title_response.middle_clicked() {
            menu = Some(MenuAction::OpenInBrowser);
        }
        if let Some(menu) = menu {
            action = Some(SplitAction::Menu(id, menu));
        }
        // `modeButton_`: for mods, the room modes open a menu that
        // changes them (`createChatModeMenu`).
        let mut room_mode = None;
        let mode_menu = split.kind == "twitch" && channel.is_some_and(|c| self.has_mod_rights(c));
        if mode_menu && let Some(c) = channel {
            header_ui
                .menu_button(egui::RichText::new(&modes).small(), |ui| {
                    room_mode = room_modes::menu_ui(ui, &c.room_state);
                })
                .response
                .on_hover_text("Room modes");
        } else if !modes.is_empty() {
            header_ui.small(modes);
        }
        if let (Some(mode), Some(name)) = (room_mode, channel_name.as_deref()) {
            self.room_mode_picked(id, name, mode);
        }
        // The title goes in what the buttons leave of the header, so it
        // never runs under them at a large zoom: centered when it fits,
        // otherwise cut with an ellipsis.
        {
            let right = header_ui.min_rect().min.x.min(header.max.x) - 4.0;
            // Whose chat it is, for sites other than Twitch.
            let logo = split.header_logo();
            let left = header.min.x + 6.0 + logo.map_or(0.0, |_| TAB_LOGO + 5.0);
            let area = egui::Rect::from_min_max(
                egui::pos2(left, header.min.y),
                egui::pos2(right.max(left), header.max.y),
            );
            let mut job = egui::text::LayoutJob::simple_singleline(
                title.clone(),
                FontId::proportional(13.0),
                rgba(header_text),
            );
            job.wrap.max_width = area.width();
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            job.wrap.overflow_character = Some('\u{2026}');
            let galley = ui.painter().layout_job(job);
            // Centered on the header when that leaves room, else on the gap.
            let mut x = header.center().x - galley.size().x / 2.0;
            x = x.clamp(area.min.x, (area.max.x - galley.size().x).max(area.min.x));
            let pos = egui::pos2(x, header.center().y - galley.size().y / 2.0);
            if let Some(platform) = logo {
                let left = egui::pos2(x - TAB_LOGO - 5.0, header.center().y);
                notebook::paint_logos(ui, &[platform], left);
            }
            ui.painter()
                .with_clip_rect(area)
                .galley(pos, galley, rgba(header_text));
        }
        if pin_toggled && let Some(banner) = self.pinned_banners.get_mut(&id) {
            banner.toggle();
        }
        // The moderation button: a left click toggles moderation mode, or
        // opens the settings first when there are no buttons yet; other
        // clicks open the settings.
        match moderation_click {
            Some(true) if self.chat_view.has_moderation_actions() => {
                self.set_moderation_mode(id, !split.moderation_mode);
            }
            Some(true) => {
                self.open_settings(Preference::ModerationActions);
                self.set_moderation_mode(id, true);
            }
            Some(false) => self.open_settings(Preference::ModerationActions),
            None => {}
        }

        let body_top = header.max.y;
        let Some(name) = channel_name else {
            // A split with no channel yet.
            let body = egui::Rect::from_min_max(egui::pos2(rect.min.x, body_top), rect.max);
            let response = ui.interact(
                body,
                ui.scope_id().with(("empty-split", id)),
                Sense::click(),
            );
            ui.painter().text(
                body.center(),
                Align2::CENTER_CENTER,
                "Click to select a channel",
                FontId::proportional(13.0),
                ui.visuals().weak_text_color(),
            );
            if response.clicked() {
                action = Some(SplitAction::ChangeChannel(id));
            }
            return action;
        };

        // Input (`SplitInput`).
        // `Split::refreshInputState`: with `showEmptyInputBox` off, the box
        // hides while it's empty, but keeps the focus so typing shows it.
        let input_hidden = !self.session.settings.get(&keys::SHOW_EMPTY_INPUT)
            && self
                .inputs
                .get(&id)
                .is_none_or(|input| input.text.is_empty() && !input.has_search_bar());
        // The box grows as the text wraps (`ResizingTextEdit`).
        let text_height = self.inputs.get(&id).map_or(0.0, |input| input.text_height);
        let input_height = if input_hidden {
            0.0
        } else {
            (text_height + 2.0 * INPUT_PADDING).clamp(INPUT_HEIGHT, INPUT_MAX_HEIGHT)
                + if self.inputs.get(&id).is_some_and(SplitInput::has_reply_bar) {
                    REPLY_BAR_HEIGHT
                } else {
                    0.0
                }
                + if self.inputs.get(&id).is_some_and(SplitInput::has_search_bar) {
                    SEARCH_BAR_HEIGHT
                } else {
                    0.0
                }
        };
        let input_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + 4.0, rect.max.y - input_height + INPUT_PADDING),
            egui::pos2(rect.max.x - 4.0, rect.max.y - INPUT_PADDING),
        );
        // Split::updateInputPlaceholder, with Technorino's channel name.
        let mut hint = if name.starts_with('/')
            || !self
                .session
                .settings
                .get(&keys::SHOW_TEXT_INPUT_PLACEHOLDER)
        {
            String::new()
        } else {
            self.session.input_placeholder(&name, split.kind == "multi")
        };
        let mut input_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(input_rect)
                .id_salt(("split-input", id)),
        );
        if input_hidden {
            input_ui.set_clip_rect(egui::Rect::NOTHING);
        }
        let input_id = input_ui.make_persistent_id(("split-input-text", id));
        let focused_split = self.focused == Some(id) && self.window().uid.0 == self.selected_window;
        let pulse_on_self = self
            .session
            .settings
            .get(&keys::PULSE_TEXT_INPUT_ON_SELF_MESSAGE);
        let input = self.inputs.entry(id).or_default();
        input.style = input_style(&self.session.settings, &self.theme);
        // The hidden box is the split's focus proxy, so typing in a
        // focused split still goes there.
        if input_hidden && focused_split && input_ui.ctx().memory(|m| m.focused().is_none()) {
            input_ui.ctx().memory_mut(|m| m.request_focus(input_id));
        }
        let now = std::time::Instant::now();
        let input_channel = self.session.state.channel(&name);
        input.send_wait = input_channel.and_then(|c| c.send_wait_text(now));
        if input.send_wait.is_some() && input.style.show_send_wait {
            input_ui
                .ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        // Rusterino: while we're timed out or banned, the empty box says
        // so, with the time left.
        if split.kind != "multi"
            && self.session.settings.get(&keys::SHOW_TIMEOUT_IN_INPUT)
            && let Some(channel) = input_channel
            && let Some(blocked) = channel.chat_block_text(now)
        {
            hint = blocked;
            if matches!(
                channel.chat_block,
                Some(chatterino_core::ChatBlock::TimedOut { .. })
            ) {
                input_ui
                    .ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
        // `Split`'s `messageAddedToChannel`: our own message arrived.
        let own = input_channel.map(|c| (name.clone(), c.own_messages));
        if let (Some((seen_name, seen)), Some((now_name, count))) = (&input.own_seen, &own)
            && seen_name == now_name
            && count > seen
            && pulse_on_self
        {
            input.pulse();
        }
        input.own_seen = own;
        input.search_hotkeys = self.search_hotkeys.clone();
        let completion = self
            .session
            .state
            .channel(&name)
            .map(|channel| CompletionInput {
                channel,
                commands: &self.command_items,
                settings: chatterino_session::completion_settings(&self.session.settings),
                images: &mut self.images,
                favourites: &mut self.favourite_emotes,
            });
        // `ResizingTextEdit::insertFromMimeData` and `Split::dropEvent`:
        // with the uploader on, a pasted or dropped image is uploaded.
        let uploads = self.session.settings.get(&keys::IMAGE_UPLOADER_ENABLED)
            && self.upload_prompt.is_none();
        let pasted = uploads
            && input_ui.ctx().memory(|m| m.has_focus(input_id))
            && crate::image_uploader::paste_pressed(input_ui.ctx());
        let pasted = pasted
            .then(crate::image_uploader::read_clipboard)
            .and_then(|c| match c {
                crate::image_uploader::Clipboard::Files(files) => Some(files),
                crate::image_uploader::Clipboard::Text => None,
            });
        if pasted.is_some() {
            crate::image_uploader::take_paste(input_ui.ctx());
        }
        let drop_fallback = self.focused == Some(id);
        let dropped = uploads
            .then(|| crate::image_uploader::take_dropped(input_ui.ctx(), rect, drop_fallback))
            .flatten();
        let send = input.show(&mut input_ui, input_id, &hint, completion);
        if let Some(files) = pasted.or(dropped) {
            self.start_upload(id, &name, files);
        }
        // egui keeps a focused widget per window: only the selected
        // window's input box picks the focused split.
        if self.window().uid.0 == self.selected_window
            && input_ui.ctx().memory(|m| m.has_focus(input_id))
        {
            self.focused = Some(id);
        }
        match send {
            Some(InputAction::Send { keep_input }) => {
                self.handle_send_message(id, &name, keep_input);
            }
            Some(InputAction::SelectReplyTarget { older }) => {
                self.navigate_reply_target(id, older);
            }
            None => {}
        }

        // `PinnedMessageWidget`, between the header and the messages.
        let body_top = if split.kind == "twitch" {
            let area = egui::Rect::from_min_max(
                egui::pos2(rect.min.x, body_top),
                egui::pos2(rect.max.x, rect.max.y - input_height),
            );
            let pinned = self.pinned_banner_ui(ui, id, &name, area);
            let area =
                egui::Rect::from_min_max(egui::pos2(area.min.x, area.min.y + pinned), area.max);
            body_top + pinned + self.poll_banners_ui(ui, id, &name, area)
        } else {
            body_top
        };

        // Messages.
        let chat_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x, body_top),
            egui::pos2(rect.max.x, rect.max.y - input_height),
        );
        let merged = (split.kind == "multi")
            .then(|| self.multi.get(&id))
            .flatten();
        let shown = match merged {
            Some(multi) => Some(&multi.channel),
            None => self.session.state.channel(&name),
        };
        if let Some(channel) = shown {
            let mut chat_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(chat_rect)
                    .id_salt(("split-chat", id)),
            );
            chat_ui.set_clip_rect(chat_rect);
            // ChannelView::shouldIncludeMessage
            let records = &self.filter_records;
            let exclude_self = self
                .session
                .settings
                .get(&keys::EXCLUDE_USER_MESSAGES_FROM_FILTER);
            let me = self.session.account.as_ref().map(|a| a.login.clone());
            // A multi-channel split filters with its context channel's
            // live status.
            let live = self
                .session
                .state
                .channel(&name)
                .unwrap_or(channel)
                .live
                .status
                .live;
            // MessageLayout: `hideSimilar` skips similar messages.
            let hide_similar = self.session.settings.get(&keys::HIDE_SIMILAR);
            let connection = self.session.connection_hiding();
            let include = |m: &chatterino_core::Message| {
                !(hide_similar && m.similar)
                    && !connection.hides(m)
                    && chatterino_session::split_filters::passes(
                        records,
                        &split.filters,
                        exclude_self,
                        me.as_deref(),
                        live,
                        m,
                    )
            };
            let generation = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                split.filters.hash(&mut h);
                self.applied_settings_generation.hash(&mut h);
                me.hash(&mut h);
                hide_similar.hash(&mut h);
                connection.generation_key().hash(&mut h);
                h.finish()
            };
            let filter: Option<crate::chat_view::MessageFilter<'_>> =
                (!split.filters.is_empty() || hide_similar || connection.active())
                    .then_some((&include, generation));
            self.chat_view.multi = merged.map(|m| m.indicator);
            // ChannelView::getFlags: ModeratorTools in moderation mode.
            self.chat_view.moderation_mode = split.moderation_mode;
            self.chat_view
                .set_my_login(self.session.account.as_ref().map(|a| a.login.as_str()));
            self.chat_view.reply_target = self
                .inputs
                .get(&id)
                .and_then(SplitInput::navigation_target)
                .map(|r| r.id.to_string());
            let chat_actions = self.chat_view.show(
                &mut chat_ui,
                id,
                channel,
                &mut self.images,
                &self.session.emotes.badges,
                self.session.emotes.badge_generation,
                filter,
            );
            self.chat_view.multi = None;
            self.chat_view.moderation_mode = false;
            if let Some(chat) = chat_actions.into_iter().next() {
                action = Some(SplitAction::Chat(id, chat));
            }
        }
        action
    }

    /// `TwitchChannel::hasModRights`: moderator or broadcaster.
    fn has_mod_rights(&self, channel: &Channel) -> bool {
        channel.is_mod
            || self
                .session
                .account
                .as_ref()
                .is_some_and(|a| a.login.eq_ignore_ascii_case(&channel.name))
    }

    /// `SettingsDialog::showDialog`.
    fn open_settings(&mut self, preference: Preference) {
        self.settings_dialog
            .set_commands(self.commands.custom_commands().to_vec());
        self.settings_dialog
            .show_dialog(&mut self.session.settings, preference);
    }

    /// `NotificationController::notifyTwitchChannelLive`'s effects: a
    /// toast, the notification sound and a flashing taskbar button.
    fn send_live_notifications(&mut self) {
        if self.session.send_live_notifications() {
            self.send_alert();
        }
    }

    /// `WindowManager::save`, whenever the layout changed.
    fn save_layout(&mut self) {
        // A dragged split isn't in any tab until it is dropped.
        if self.split_drag.is_some() {
            return;
        }
        self.session.save_layout();
    }
}

impl ChatterinoApp {
    /// Rebuilds highlights and ignores when their settings change
    /// (`HighlightController` listens to `sharedHighlights`; ignores are
    /// read from the settings for every message).
    fn apply_highlight_settings(&mut self) {
        // Streamer mode turning on or off (also when detected) changes
        // what is applied here, like a settings change.
        let generation = self.session.settings.generation() << 1
            | u64::from(crate::streamer_mode::is_active(&self.session.settings));
        if self.applied_settings_generation == Some(generation) {
            return;
        }
        self.applied_settings_generation = Some(generation);
        self.session.apply_chat_settings();
        let s = &self.session.settings;
        self.filter_records = chatterino_core::filters::records_from_json(
            s.get_raw(chatterino_core::filters::FILTERS_PATH),
        );
        // `moderationActions`
        let actions: Vec<crate::settings_dialog::moderation::ModerationAction> =
            s.get_serde(keys::MODERATION_ACTIONS);
        self.chat_view.set_moderation_actions(
            actions
                .iter()
                .map(|a| {
                    chatterino_core::moderation_actions::ModerationAction::new(&a.pattern, &a.icon)
                })
                .collect(),
        );
    }
}

/// `Settings::migrateHighlights`, registered as settings version 0 to 1:
/// converts the pre-2.6 highlight settings into `/highlighting/highlights2`.
/// Earlier Rust builds kept highlights and ignored phrases in eframe storage;
/// those win over the legacy keys when present.
fn migrate_highlight_settings(settings: &mut Settings, storage: Option<&dyn eframe::Storage>) {
    settings.migrate_with(1, |s| {
        if s.get_raw(HighlightSettings::HIGHLIGHTS_PATH).is_none() {
            let old: Option<HighlightSettings> =
                storage.and_then(|st| eframe::get_value(st, OLD_HIGHLIGHTS_KEY));
            let list = match &old {
                Some(old) => old.highlights_value(),
                None => {
                    let get = |path: &str| s.get_raw(path).cloned();
                    let list = chatterino_core::highlights::migrate_legacy(&get);
                    serde_json::to_value(HighlightSettings {
                        highlights: list,
                        ..HighlightSettings::default()
                    })
                    .ok()
                    .and_then(|v| v.get("highlights2").cloned())
                    .unwrap_or_default()
                }
            };
            s.set_raw(HighlightSettings::HIGHLIGHTS_PATH, list);
            if let Some(old) = old
                && !old.blacklist.is_empty()
                && s.get_raw(HighlightSettings::BLACKLIST_PATH).is_none()
            {
                s.set_raw(HighlightSettings::BLACKLIST_PATH, old.blacklist_value());
            }
        }
        if s.get_raw(keys::IGNORED_MESSAGES).is_none()
            && let Some(phrases) = storage
                .and_then(|st| {
                    eframe::get_value::<Vec<chatterino_core::ignores::IgnorePhrase>>(
                        st,
                        OLD_IGNORE_PHRASES_KEY,
                    )
                })
                .filter(|p| !p.is_empty())
        {
            s.set_serde(keys::IGNORED_MESSAGES, &phrases);
        }
    });
}

impl ChatterinoApp {
    /// `SplitInput::handleImagePaste`: reports a bad file, asks first
    /// with `askOnImageUpload`, then uploads.
    fn start_upload(
        &mut self,
        split: SplitId,
        channel: &str,
        files: Result<Vec<crate::image_uploader::UploadFile>, String>,
    ) {
        let files = match files {
            Ok(files) => files,
            Err(err) => {
                self.add_system_message(
                    channel,
                    &format!("An error occurred trying to process your image: {err}"),
                );
                return;
            }
        };
        let pending = PendingUpload {
            split,
            channel: channel.to_owned(),
            files,
        };
        if self.session.settings.get(&keys::ASK_ON_IMAGE_UPLOAD) {
            self.upload_prompt = Some(pending);
        } else {
            self.run_upload(pending);
        }
    }

    fn run_upload(&mut self, pending: PendingUpload) {
        self.uploader.upload(
            pending.files,
            pending.split,
            pending.channel,
            crate::image_uploader::uploader_settings(&self.session.settings),
        );
    }

    /// The "Image upload" question: Cancel, Yes, or Yes and don't ask again.
    fn upload_prompt_window(&mut self) {
        if self.upload_prompt.is_none() {
            return;
        }
        // Like the C++ message box, the prompt takes the keyboard: the split
        // input must not see the Enter that confirms it.
        self.ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("image-upload-prompt")).show(&self.ctx, |ui| {
            ui.set_max_width(360.0);
            ui.heading("Image upload");
            ui.label(crate::image_uploader::CONFIRM_TEXT);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked()
                    || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    choice = Some(None);
                }
                if ui.button("Yes").clicked()
                    || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                {
                    choice = Some(Some(false));
                }
                if ui.button("Yes, don't ask again").clicked() {
                    choice = Some(Some(true));
                }
            });
        });
        let Some(choice) = choice else {
            return;
        };
        let pending = self.upload_prompt.take();
        if let Some(input) = pending.as_ref().and_then(|p| self.inputs.get(&p.split)) {
            input.focus(&self.ctx);
        }
        if let (Some(dont_ask), Some(pending)) = (choice, pending) {
            if dont_ask {
                self.session.settings.set(&keys::ASK_ON_IMAGE_UPLOAD, false);
            }
            self.run_upload(pending);
        }
    }

    /// Upload results: system messages, and each link typed into the
    /// input of the split it was pasted in.
    fn poll_uploads(&mut self) {
        use crate::image_uploader::UploadEvent;
        for event in self.uploader.poll() {
            match event {
                UploadEvent::System { channel, text } => self.add_system_message(&channel, &text),
                UploadEvent::Uploaded {
                    split,
                    channel,
                    link,
                    text,
                } => {
                    // `textEdit->insertPlainText(link + " ")`.
                    if let Some(input) = self.inputs.get_mut(&split) {
                        input.insert_text(&self.ctx, &format!("{link} "));
                    }
                    if let Some(channel) = self.session.state.channel_mut(&channel) {
                        let mut message = chatterino_core::Message::system(&text);
                        message.no_notification = true;
                        channel.push(message);
                    }
                }
            }
        }
    }
}

/// Technorino's client detection settings, as the chat views draw them.
fn client_view(settings: &Settings) -> crate::chat_view::ClientView {
    let on = settings.get(&keys::CLIENT_DETECTION);
    let color = |key: &chatterino_settings::Setting<String>| {
        chatterino_core::theme::parse_color(&settings.get(key))
            .map_or(egui::Color32::TRANSPARENT, crate::chat_view::theme_color)
    };
    crate::chat_view::ClientView {
        colors: (on && settings.get(&keys::CLIENT_DETECTION_HIGHLIGHTS)).then(|| {
            [
                color(&keys::WEBCHAT_COLOR),
                color(&keys::ANDROID_COLOR),
                color(&keys::IOS_COLOR),
                color(&keys::MOBILE_NEW_COLOR),
            ]
        }),
        icons: on && settings.get(&keys::CLIENT_DETECTION_ICON),
    }
}

struct Appearance {
    fonts: FontSettings,
    zoom: f32,
    top_most: bool,
}

impl ChatterinoApp {
    /// One frame of the main window (`App::ui`).
    fn draw(&mut self, ui: &mut egui::Ui) {
        crate::link_info::set_options(crate::link_info::TooltipOptions::from_settings(
            &self.session.settings,
        ));
        self.chat_view.fade_history = self.session.settings.get(&keys::FADE_MESSAGE_HISTORY);
        let paint = crate::chat_view::PaintOptions::from_settings(&self.session.settings);
        self.chat_view.paint = paint;
        self.search_popups.set_paint_options(paint);
        self.thread_popups.set_paint_options(paint);
        self.user_cards.set_paint_options(paint);
        crate::chat_view::set_client_view(client_view(&self.session.settings));
        self.chat_view.pause_on_hover = self.session.settings.get(&keys::PAUSE_ON_HOVER_DURATION);
        self.chat_view.pause_modifier = self.session.settings.get(&keys::PAUSE_CHAT_MODIFIER);
        self.chat_view.color_usernames = self.session.settings.get(&keys::COLOR_USERNAMES);
        self.chat_view.bold_usernames = self.session.settings.get(&keys::BOLD_USERNAMES);
        self.search_popups
            .set_fade_history(self.chat_view.fade_history);
        self.search_popups
            .set_hide_similar(self.session.settings.get(&keys::HIDE_SIMILAR));
        self.thread_popups
            .set_fade_history(self.chat_view.fade_history);
        self.chat_view
            .set_reply_options(reply_view_options(&self.session.settings));
        let header_options = HeaderOptions {
            announcement: self.session.settings.get(&keys::SHOW_ANNOUNCEMENT_HEADER),
            subscription: self.session.settings.get(&keys::SHOW_SUBSCRIPTION_HEADER),
            watch_streak: self.session.settings.get(&keys::SHOW_WATCH_STREAK_HEADER),
            timestamps: self.session.settings.get(&keys::SHOW_HEADER_TIMESTAMPS),
        };
        self.chat_view.set_header_options(header_options);
        self.search_popups.set_header_options(header_options);
        self.thread_popups.set_header_options(header_options);
        self.user_cards.set_header_options(header_options);
        let elements = crate::chat_view::ElementOptions::from_settings(&self.session.settings);
        self.chat_view.set_element_options(elements);
        self.search_popups.set_element_options(elements);
        self.thread_popups.set_element_options(elements);
        self.user_cards.set_element_options(elements);
        let timestamps = crate::chat_view::TimestampOptions::from_settings(&self.session.settings);
        self.chat_view.set_timestamp_options(&timestamps);
        self.search_popups.set_timestamp_options(&timestamps);
        self.thread_popups.set_timestamp_options(&timestamps);
        self.user_cards.set_timestamp_options(&timestamps);
        let hidden = crate::chat_view::HiddenMessages {
            moderated: self.session.settings.get(&keys::HIDE_MODERATED),
            // `hideModerationActions || shouldHideModActions()`.
            moderation_actions: self.session.settings.get(&keys::HIDE_MODERATION_ACTIONS)
                || crate::streamer_mode::hides(
                    &self.session.settings,
                    &keys::STREAMER_MODE_HIDE_MOD_ACTIONS,
                ),
            // `shouldHideRestrictedUsers()`.
            restricted: crate::streamer_mode::hides(
                &self.session.settings,
                &keys::STREAMER_MODE_HIDE_RESTRICTED_USERS,
            ),
            blocked_term_automod: self
                .session
                .settings
                .get(&keys::SHOW_BLOCKED_TERM_AUTOMOD_MESSAGES)
                == chatterino_settings::enums::ShowModerationState::Never,
        };
        self.chat_view.set_hidden_messages(hidden);
        self.search_popups.set_hidden_messages(hidden);
        self.thread_popups.set_hidden_messages(hidden);
        self.user_cards.set_hidden_messages(hidden);
        let badge_options = BadgeOptions::from_settings(&self.session.settings);
        self.chat_view.set_badge_options(badge_options);
        self.search_popups.set_badge_options(badge_options);
        self.thread_popups.set_badge_options(badge_options);
        self.user_cards.set_badge_options(badge_options);
        if let Some(dialog) = &self.crash_dialog
            && !dialog.show(&self.ctx)
        {
            self.crash_dialog = None;
        }
        // Views offer "Execute command" with these, and "Search with …".
        crate::chat_view::set_menu_commands(
            self.commands
                .custom_commands()
                .iter()
                .filter(|c| c.show_in_msg_context_menu)
                .map(|c| c.name.clone())
                .collect(),
        );
        let s = &self.session.settings;
        let engine_url = s.get(&keys::SEARCH_ENGINE_URL);
        crate::chat_view::set_search_engine(
            (s.get(&keys::SEARCH_ENABLED) && !engine_url.is_empty())
                .then(|| (engine_url, s.get(&keys::SEARCH_ENGINE_NAME))),
        );
        // Views offer "Moderate" where we have mod rights.
        crate::chat_view::set_mod_channels(
            self.session
                .state
                .channels
                .iter()
                .filter(|c| c.is_twitch() && self.has_mod_rights(c))
                .map(|c| c.name.to_ascii_lowercase())
                .collect(),
        );
        // GIFTimer: animations stop with `animateEmotes` off, and with
        // `animationsWhenFocused` while no window of ours is active.
        let focused = self
            .ctx
            .input(|i| i.focused || i.raw.viewports.values().any(|v| v.focused == Some(true)));
        self.images.set_playing(
            self.session.settings.get(&keys::ANIMATE_EMOTES)
                && (focused || !self.session.settings.get(&keys::ANIMATIONS_WHEN_FOCUSED)),
        );
        let title = window_title(self.session.account.as_ref().map(|a| a.login.as_str()));
        if title != self.title {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        if let Some(reload) = &mut self.theme_reload {
            let key = self.theme.key.clone();
            if let Some(theme) = reload.poll(&key, &self.themes, Instant::now()) {
                self.set_theme(theme);
            }
            self.ctx.request_repaint_after(theme::AUTO_RELOAD_INTERVAL);
        }
        self.upload_prompt_window();
        if self.settings_dialog.take_login_request() {
            self.login.open = true;
        }
        if self.settings_dialog.take_restart_request() {
            self.restart_into_gpui();
        }
        self.follow_current_account();
        self.login_window();
        let ctx = ui.ctx().clone();
        // Only an open dialog shows anything of the context.
        let closed = if self.settings_dialog.is_open() {
            let page_ctx = chatterino_session::settings_pages::page_context(&self.session);
            self.settings_dialog
                .show(&ctx, &mut self.session.settings, &page_ctx)
        } else {
            None
        };
        // The Commands page edits the controller's list live
        // (`CommandController::items`); Ok writes `commands.json`.
        if let Some(edited) = self.settings_dialog.take_changed_commands() {
            self.commands.set_custom_commands(edited);
            self.command_items = commands::completion_items(&self.commands);
        }
        if closed == Some(crate::settings_dialog::Closed::Ok) {
            commands::save(&self.commands);
        }

        self.track_selected_window(&ctx);
        self.update_drag_pointer(&ctx);
        self.perf.part("setup");
        self.update_tab_highlights();
        self.perf.part("highlights");
        self.active_window = self.session.layout.main_index().unwrap_or(0);
        self.title_bar_panel(ui, true);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.notebook_ui(ui));
        self.user_cards_ui(&ctx);
        self.search_popups_ui(&ctx);
        self.chatter_lists_ui(&ctx);
        self.followed_channels_ui(&ctx);
        self.streamlink_ui(&ctx);
        self.thread_popups_ui(&ctx);
        self.tutorial_ui(&ctx);
        if self.shows_window_dialogs() {
            self.window_dialogs_ui(&ctx);
        }
        // The rename and close dialogs of this window's tabs.
        self.notebook_dialogs_ui(&ctx);
        self.browser_extension_events();
        self.popup_windows_ui(&ctx);
        self.overlays_ui(&ctx);
        self.end_split_drag();
    }
}

impl eframe::App for ChatterinoApp {
    /// Runs before every [`Self::ui`], and on its own while the window is
    /// minimized, so chat keeps being read (and highlights and live
    /// notifications keep firing) when nothing is drawn.
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.background();
        self.perf.logic();
        if self.perf.due() {
            let snapshot = self.perf_snapshot();
            self.perf.write(&snapshot);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.perf.frame_start(ui.ctx());
        self.draw(ui);
        self.perf.part("rest");
        self.perf.frame_end();
    }

    /// The overlay window is see-through, so windows clear to transparent
    /// (see `main.rs`); the main window clears to its panel color.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let saved = SavedTabs {
            channels: Vec::new(),
            selected: 0,
            // The account list lives in settings now.
            account: None,
        };
        eframe::set_value(storage, TABS_KEY, &saved);
        self.session
            .settings
            .set(&keys::FAVOURITE_EMOTES, self.favourite_emotes.clone());
        self.save_layout();
        self.session.settings.save();
    }

    fn on_exit(&mut self) {
        // The logs get their closing lines.
        self.session.shutdown();
        self.perf.close();
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        // `WindowManager::queueSave` waits a few seconds after a change.
        std::time::Duration::from_secs(10)
    }
}

impl ChatterinoApp {
    /// The work that doesn't draw anything: reads what arrived from Twitch
    /// and the background services, and acts on it.
    fn background(&mut self) {
        // First: it also says which images new emotes and emojis use.
        self.apply_appearance_settings();
        self.apply_highlight_settings();
        self.session.apply_frame_settings();
        self.perf.set_enabled(
            self.session.settings.get(&keys::PERFORMANCE_LOG),
            &self.session.settings,
        );
        self.check_token();
        // `Updates::checkForUpdates`: on start, when the beta setting
        // changes, and every hour (6 hours after 2026-12-26).
        crate::updates::tick(self.session.settings.get(&keys::BETA_UPDATES));
        if crate::updates::take_quit() {
            // The updater waits for the app to exit before installing.
            self.ctx
                .send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
        }
        let pumped = self.session.pump();
        self.perf.events(pumped.events);
        if pumped.auth_failed {
            // The saved token stopped working (revoked or expired).
            self.login.open = true;
            self.login.error =
                Some("Your saved login no longer works. Please log in again.".to_owned());
        }
        self.trigger_highlights();
        self.send_live_notifications();
        self.images.poll();
        self.session.emotes.poll(&mut self.session.state);
        self.poll_uploads();
    }

    /// What the performance log says about the app's state.
    fn perf_snapshot(&self) -> crate::perf::Snapshot {
        let channels = &self.session.state.channels;
        let (egui_textures, egui_texture_bytes, font_atlas) = crate::perf::egui_textures(&self.ctx);
        crate::perf::Snapshot {
            windows: self.ctx.input(|i| i.raw.viewports.len()),
            egui_textures,
            egui_texture_bytes,
            font_atlas,
            images: self.images.stats(),
            channels: channels.len(),
            messages: channels.iter().map(|c| c.messages.len()).sum(),
            focused: self.ctx.input(|i| i.focused),
        }
    }

    /// The renderer setting now says GPUI (and is saved): starts the app
    /// again and closes this one.
    pub(super) fn restart_into_gpui(&mut self) {
        self.save_layout();
        let started = std::env::current_exe().and_then(|exe| {
            // An override that picked egui for this run mustn't pick it
            // for the next one too.
            std::process::Command::new(exe)
                .env_remove(chatterino_gpui::RENDERER_ENV)
                .spawn()
        });
        match started {
            Ok(_) => self
                .ctx
                .send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close),
            Err(err) => {
                tracing::error!(%err, "could not restart into the GPUI renderer");
                self.session
                    .settings
                    .set(&keys::RENDERER, chatterino_settings::enums::Renderer::Egui);
                self.session.settings.save();
            }
        }
    }
}

/// Lets the session's background work wake egui.
fn repaint_handle(ctx: &egui::Context) -> chatterino_session::Repaint {
    let ctx = ctx.clone();
    // The main window by name: from another thread, "the current
    // viewport" is whichever window happens to be drawing.
    let root = egui::ViewportId::ROOT;
    chatterino_session::Repaint::new(move |after| match after {
        None => ctx.request_repaint_of(root),
        Some(after) => ctx.request_repaint_after_for(after, root),
    })
}

/// The folder the first Rust builds kept the layout in, before
/// `chatterino_core::paths`; read once so tabs carry over.
fn old_settings_dir() -> Option<PathBuf> {
    eframe::storage_dir("Chatterino Rust").map(|d| d.join("Settings"))
}

/// How views show replies and what right-clicking a username does.
fn reply_view_options(settings: &Settings) -> ReplyViewOptions {
    ReplyViewOptions {
        hide_reply_context: settings.get(&keys::HIDE_REPLY_CONTEXT),
        show_reply_button: settings.get(&keys::SHOW_REPLY_BUTTON),
        right_click: settings.get(&keys::USERNAME_RIGHT_CLICK_BEHAVIOR),
        right_click_with_modifier: settings.get(&keys::USERNAME_RIGHT_CLICK_MODIFIER_BEHAVIOR),
        right_click_modifier: settings.get(&keys::USERNAME_RIGHT_CLICK_MODIFIER),
    }
}

/// The autocompletion settings (`/behaviour/autocompletion/...`).
/// `Window::onAccountSelected`: `Version::fullVersion`, plus the account
/// on Linux and macOS (Windows shows it in the custom title bar instead).
fn window_title(login: Option<&str>) -> String {
    let mut title = format!("Rusterino {}", env!("CARGO_PKG_VERSION"));
    if cfg!(debug_assertions) {
        title.push_str(" DEBUG");
    }
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        match login {
            None => title.push_str(" - not logged in"),
            Some(login) => {
                title.push_str(" - ");
                title.push_str(login);
            }
        }
    }
    title
}

/// egui's own widgets in the theme's colors: the window and tab colors for
/// panels and buttons, the input colors for text boxes.
fn visuals(theme: &Theme) -> egui::Visuals {
    let mut v = if theme.is_light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    let window = rgba(theme.window.background);
    v.panel_fill = window;
    v.window_fill = window;
    v.faint_bg_color = rgba(theme.splits.header.background);
    v.extreme_bg_color = rgba(theme.splits.input.background);
    v.override_text_color = Some(rgba(theme.window.text));
    v.hyperlink_color = rgba(theme.messages.text_colors.link);
    v.text_cursor.stroke.color = rgba(theme.messages.text_colors.caret);
    v.selection.bg_fill = rgba(theme.tabs.selected.backgrounds.regular);
    v.selection.stroke.color = rgba(theme.tabs.selected.text);
    let regular = &theme.tabs.regular;
    v.widgets.inactive.weak_bg_fill = rgba(regular.backgrounds.regular);
    v.widgets.inactive.fg_stroke.color = rgba(regular.text);
    v.widgets.hovered.weak_bg_fill = rgba(regular.backgrounds.hover);
    v
}

/// `SelectChannelDialog`'s "Multi" page: the channels in one split, in
/// order, and how messages show where they're from.
fn multi_channel_page(ui: &mut egui::Ui, pick: &mut ChannelPick) {
    ui.indent("multi-page", |ui| {
        ui.set_max_width(260.0);
        ui.label(channel_pick::MULTI_NOTE);
        let mut add = false;
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut pick.multi_text)
                    .hint_text("channel name")
                    .desired_width(150.0),
            );
            if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                add = true;
                field.request_focus();
            }
            add |= ui.button("Add").clicked();
            if ui
                .add_enabled(pick.multi_selected.is_some(), egui::Button::new("Remove"))
                .clicked()
            {
                pick.remove_multi();
            }
        });
        if add {
            pick.add_multi();
        }
        // The list can be reordered (InternalMove in the C++ list).
        let mut swap = None;
        let count = pick.multi.len();
        for (i, child) in pick.multi.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(pick.multi_selected == Some(i), format!("{child} (Twitch)"))
                    .clicked()
                {
                    pick.multi_selected = Some(i);
                }
                if ui
                    .add_enabled(i > 0, egui::Button::new("↑").small())
                    .clicked()
                {
                    swap = Some((i - 1, i));
                }
                if ui
                    .add_enabled(i + 1 < count, egui::Button::new("↓").small())
                    .clicked()
                {
                    swap = Some((i, i + 1));
                }
            });
        }
        if let Some((a, b)) = swap {
            pick.swap_multi(a, b);
        }
        ui.label("Channel indicator:");
        egui::ComboBox::from_id_salt("multi-indicator")
            .selected_text(pick.indicator.label())
            .show_ui(ui, |ui| {
                for mode in IndicatorMode::ALL {
                    ui.selectable_value(&mut pick.indicator, mode, mode.label());
                }
            });
    });
}

/// The input box settings (`showMessageLength`, `showSendButton`,
/// `messageOverflow`) and the reply prefix color.
fn input_style(settings: &Settings, theme: &Theme) -> crate::split_input::InputStyle {
    crate::split_input::InputStyle {
        show_length: settings.get(&keys::SHOW_MESSAGE_LENGTH),
        show_send_button: settings.get(&keys::SHOW_SEND_BUTTON),
        overflow: settings.get(&keys::MESSAGE_OVERFLOW),
        reply_prefix: rgba(theme.messages.text_colors.chat_placeholder),
        search_highlight: rgba(theme.splits.input.search_highlight_background),
        search_fail: rgba(theme.splits.input.search_fail_text),
        show_send_wait: settings.get(&keys::SHOW_SEND_WAIT_TIMER),
        pulse: rgba(theme.splits.input.background_pulse),
    }
}

/// Every channel a split shows (`split_channel_name`, but all children
/// of a multi-channel split).
fn split_channel_names(split: &Split) -> Vec<String> {
    match (&split.multi, split.kind.as_str()) {
        (Some(m), "multi") => m.children.clone(),
        _ => split_channel_name(split).into_iter().collect(),
    }
}

/// The channel a split shows messages from; for a multi-channel split,
/// its context channel (`Split::getSelectedChannel`).
fn split_channel_name(split: &Split) -> Option<String> {
    match split.kind.as_str() {
        "multi" => split
            .multi
            .as_ref()
            .and_then(|m| {
                m.children
                    .get(m.active.min(m.children.len().saturating_sub(1)))
            })
            .cloned(),
        "mentions" => Some(MENTIONS_CHANNEL.to_owned()),
        "automod" => Some(AUTOMOD_CHANNEL.to_owned()),
        "live" => Some(LIVE_CHANNEL.to_owned()),
        "activity" => Some(chatterino_core::ACTIVITY_CHANNEL.to_owned()),
        "whispers" => Some(WHISPERS_CHANNEL.to_owned()),
        _ => split.chat_channel().map(Channel::normalize_name),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn automod_errors_match_twitch_account() {
        use chatterino_helix::{Error, ErrorKind};
        let error = |kind| Error {
            kind,
            status: None,
            message: String::new(),
        };
        assert_eq!(
            chatterino_session::automod_error_message(
                true,
                &error(ErrorKind::MessageAlreadyProcessed)
            ),
            "Failed to allow AutoMod message - message has already been processed."
        );
        assert_eq!(
            chatterino_session::automod_error_message(false, &error(ErrorKind::UserNotAuthorized)),
            "Failed to deny AutoMod message - you don't have permission to perform that action"
        );
        assert_eq!(
            chatterino_session::automod_error_message(false, &error(ErrorKind::Unknown)),
            "Failed to deny AutoMod message - an unknown error occurred."
        );
    }
}
