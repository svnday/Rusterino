//! The main window: the tab bar, the selected tab's splits and their chat.

mod alerts;
mod arrival_flash;
mod browser_dock;
mod channel_picker;
mod chat;
mod chat_list;
mod chatter_list;
mod collapse;
mod confirm;
mod dialog_messages;
mod dialogs;
mod emote_picker;
mod followed;
mod go_bottom;
mod go_to_message;
mod header;
mod hotkeys;
mod input_extras;
mod input_live;
mod login;
mod looks;
mod manage;
mod menu;
mod message_look;
mod notebook;
mod overlay;
mod pause;
mod perf;
mod pinned;
mod polish;
mod polls;
mod popups;
mod quick_switcher;
mod reply_thread;
mod rounded_popup;
mod scrollbar;
mod search;
mod selection;
mod settings;
pub(crate) use settings::load_imported_fonts;
mod shown_channels;
mod smooth;
mod split_drag;
mod split_filters;
mod split_menu;
mod stream_thumbnail;
mod streamlink;
mod tab_highlights;
mod tab_history;
mod tab_motion;
mod title_bar;
mod typing;
mod updates;
mod uploads;
mod user_card;
mod wheel;
mod zoom;

use std::collections::HashMap;
use std::time::Duration;

use chatterino_core::Channel;
use chatterino_core::layout::{Rect, Split, SplitId};
use chatterino_core::message_view::MessageIndex;
use chatterino_core::multi_channel::Marks;
use chatterino_core::paths::Paths;
use chatterino_core::theme::{self, Theme, available_themes};
use chatterino_session::commands::{self, CommandHost, Commands};
use chatterino_session::merged::{self, MergedChats, shown_channel_name};
use chatterino_session::pinned::chat_height_under_banners;
use chatterino_session::split_filters::{FilterRules, HiddenEverywhere};
use chatterino_session::split_menu::split_channel_name;
use chatterino_session::{Legacy, Session, TokenNotice, streamer_mode};
use chatterino_settings::enums::Renderer;
use chatterino_settings::{SaveResult, keys};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, FocusHandle, Focusable, FollowMode, ListAlignment,
    ListOffset, ListState, Task, Window, WindowAppearance, div, list, prelude::*, px,
};
use tokio::runtime::Handle;

use self::manage::PromptKind;
use crate::images::Images;
use crate::input::{Cancelled, ChatInput, InputColors, InputEvent, Submit};
use crate::message::{Assets, OnAction, OnLayout, Style, message_row, theme_color};

const INPUT_HEIGHT: f32 = 36.0;
const INPUT_MAX_HEIGHT: f32 = 150.0;

/// What a split shows of its channel.
struct SplitView {
    /// The messages shown, in order; also reads the ones kept on disk.
    index: MessageIndex,
    list: ListState,
    /// What `list` was last told about.
    seen: Option<Seen>,
    /// The newest message when the split was last read, for the last
    /// read line.
    last_read: Option<u64>,
    /// While any holds, new messages wait.
    pauses: chatterino_core::pause::Pauses,
    /// The scrollbar's marks, and where the thumb is held while dragged.
    bar: std::cell::RefCell<scrollbar::BarMarks>,
    bar_grab: std::rc::Rc<std::cell::Cell<Option<gpui::Pixels>>>,
    collapse: collapse::Collapse,
    /// Messages that came at the bottom while following, since the
    /// slide last looked.
    appended: usize,
    slide: smooth::Slide,
    /// Wheel scrolling that eases toward where the wheel pointed.
    wheel: wheel::Wheel,
    /// Mentions and highlights that just came, pulsing.
    arrivals: arrival_flash::Arrivals,
    /// How the rows were marked when last measured.
    marks: Option<Marks>,
    /// The height that the banners share with the chat, once laid out.
    banner_room: std::rc::Rc<std::cell::Cell<Option<f32>>>,
    pin_scroll: pinned::PinScroll,
}

struct Seen {
    /// `MessageLog::channel` and `structure`.
    channel: u64,
    structure: u64,
    /// The filter's generation (`None` unfiltered).
    filter: Option<u64>,
    len: usize,
    /// The number of the last message shown.
    last: Option<u64>,
}

impl SplitView {
    fn new() -> Self {
        let list = ListState::new(0, ListAlignment::Bottom, px(400.0));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            index: MessageIndex::default(),
            list,
            seen: None,
            last_read: None,
            pauses: Default::default(),
            bar: Default::default(),
            bar_grab: Default::default(),
            collapse: Default::default(),
            appended: 0,
            slide: Default::default(),
            wheel: Default::default(),
            arrivals: Default::default(),
            marks: None,
            banner_room: Default::default(),
            pin_scroll: Default::default(),
        }
    }

    /// Measures the rows again when they are marked in another way.
    fn set_marks(&mut self, marks: Option<Marks>) {
        if self.marks != marks {
            self.marks = marks;
            self.list.remeasure();
        }
    }

    /// Hides what it shows so far; new messages still appear
    /// (`ChannelView::clearMessages`).
    fn clear(&mut self) {
        self.index.hide_before(chatterino_core::number_after_all());
        // The list starts over at the next sync.
        self.seen = None;
    }

    /// Catches up with the channel and tells the list what changed:
    /// messages only ever leave at the front and arrive at the back,
    /// unless the channel says its structure changed.
    fn sync(&mut self, channel: &Channel, hidden: HiddenEverywhere) {
        // Where a scrolled-up view is, to stay there if the list has to
        // start over.
        let top = (!self.list.is_following_tail())
            .then(|| self.list.logical_scroll_top())
            .filter(|top| top.item_ix < self.index.len())
            .map(|top| (self.index.seq(top.item_ix), top.offset_in_item));
        let generation = hidden.active().then(|| hidden.generation());
        let include = |m: &chatterino_core::Message| hidden.includes(m);
        self.index.sync(
            channel,
            generation.map(|g| (&include as &dyn Fn(&chatterino_core::Message) -> bool, g)),
            &mut |_| 0.0,
        );
        let log = channel.message_log();
        let len = self.index.len();
        let last = len.checked_sub(1).map(|i| self.index.seq(i));
        let kept = self
            .seen
            .as_ref()
            .filter(|seen| {
                seen.channel == log.channel
                    && seen.structure == log.structure
                    && seen.filter == generation
            })
            .and_then(|seen| {
                // How many of the messages shown before are still there.
                let kept = match seen.last {
                    Some(seq) => self.index.find(seq)? + 1,
                    None => 0,
                };
                (kept <= seen.len).then_some((seen.len - kept, kept))
            });
        match kept {
            Some((dropped, kept)) => {
                if dropped > 0 {
                    self.list.splice(0..dropped, 0);
                }
                if len > kept {
                    if self.list.is_following_tail() && kept > 0 {
                        self.appended += len - kept;
                    }
                    if kept > 0 {
                        self.arrivals.note(&self.index, channel, kept..len);
                    }
                    self.list.splice(kept..kept, len - kept);
                }
            }
            None => {
                // The marks are found again for what is shown now.
                *self.bar.borrow_mut() = Default::default();
                self.list.reset(len);
                if let Some((seq, offset_in_item)) = top
                    && let Some(item_ix) = self.index.find(seq)
                {
                    self.list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item,
                    });
                }
            }
        }
        self.seen = Some(Seen {
            channel: log.channel,
            structure: log.structure,
            filter: generation,
            len,
            last,
        });
    }
}

pub struct ChatWindow {
    session: Session,
    theme: Theme,
    /// The GPUI look (Settings > GPUI > Look).
    look: looks::Look,
    /// `theme` before the custom colors (Settings > GPUI Customization).
    base_theme: Theme,
    /// While the settings window is open: the GPUI look, colors and font
    /// the window keeps showing, so edits only show in the preview until
    /// Save.
    held_look: Option<chatterino_settings::Settings>,
    /// Each OS window's Prism backdrop as last set.
    backdrops: HashMap<u64, polish::Prism>,
    /// The "Always on top" state last applied to each window.
    top_most: HashMap<u64, bool>,
    style: Style,
    /// `style` with the moderation buttons, for splits in moderation
    /// mode; `None` without any moderation action.
    moderation_style: Option<Style>,
    splits: HashMap<SplitId, SplitView>,
    /// Each split's chat list as a view of its own, drawn again only
    /// when it changes.
    chats: HashMap<SplitId, gpui::Entity<chat_list::ChatList>>,
    /// The settings generation (and streamer mode) last applied.
    applied: Option<u64>,
    /// The login dialog was opened for a token that stopped working.
    login_warned: bool,
    /// The open "Add new account" dialog.
    login: Option<login::Login>,
    /// The account switcher under the account button is open.
    account_popup: bool,
    /// The open settings window.
    settings_window: Option<settings::Handle>,
    /// The settings window is being opened.
    settings_opening: bool,
    /// When a click outside last closed the account switcher.
    account_popup_closed: Option<std::time::Instant>,
    /// `/accounts/current` as last followed.
    current_username: String,
    images: Images,
    /// Each split's input, and what listens for its Enter.
    inputs: HashMap<SplitId, typing::SplitInput>,
    /// The open right-click menu.
    menu: Option<chat::Menu>,
    /// The chat text selected with the mouse, and where the rows on
    /// screen have their items.
    selection: Option<selection::Selection>,
    layouts: selection::Layouts,
    /// The open emote picker.
    picker: Option<emote_picker::Picker>,
    /// The shown tab changed: one of its splits' inputs takes the keys.
    focus_input: bool,
    /// Has the keys where there is no text field for them: a tab without
    /// splits has hotkeys too.
    root_focus: FocusHandle,
    /// The one-line question that is open, if any.
    prompt: Option<manage::Prompt>,
    /// The split whose input gets the keys when focus is handed out.
    focus_split: Option<SplitId>,
    /// The split that had the keys last in each tab, by tab uid
    /// (`Notebook::Item::selectedWidget`).
    last_used: HashMap<u64, SplitId>,
    /// The main window and the popup windows open next to it.
    windows: popups::Windows,
    /// A split or divider being dragged.
    moving: split_drag::Moving,
    /// A split drag just ended: its header's click isn't one.
    drag_ended: bool,
    /// The tab bars' state.
    notebook: notebook::Notebook,
    tab_motion: tab_motion::TabMotion,
    /// The open tab or tab bar menu.
    context_menu: Option<menu::ContextMenu>,
    /// The open yes/no question.
    confirm: Option<confirm::Confirm>,
    /// The splits' overlay windows.
    overlays: overlay::Overlays,
    split_filters: split_filters::SplitFilters,
    perf: perf::PerfLog,
    tab_highlights: chatterino_core::tab_highlight::TabHighlights,
    /// Backgrounds, separators and the last read line.
    paint: message_look::PaintOptions,
    last_read_watch: message_look::LastReadWatch,
    /// "Pause while holding a key": that key alone is held.
    pause_modifier_held: bool,
    input_live: input_live::InputLive,
    thumbnail: stream_thumbnail::Thumbnail,
    focus_prompt: bool,
    tab_visits: tab_history::TabVisits,
    /// The built-in and custom commands a typed line is looked up in.
    commands: Commands,
    /// What the multi-channel splits show.
    merged: MergedChats,
    /// What `/copy` wants on the clipboard, written once the command
    /// returns: only then is there a GPUI context to write it with.
    copied: Option<String>,
    /// The window and split hotkeys.
    hotkeys: hotkeys::LoadedHotkeys,
    /// The split header menu that is open.
    split_menu: Option<split_menu::OpenMenu>,
    /// Streamlink's popups, oldest first; the first is shown.
    streamlink_popups: Vec<chatterino_session::streamlink::Popup>,
    /// This window, once drawn: alerts flash it.
    window_handle: Option<gpui::AnyWindowHandle>,
    /// Whether each split shows its channel's pinned message.
    pinned_banners: HashMap<SplitId, chatterino_core::pinned::PinnedBanner>,
    /// The shown channels' poll and prediction banners, by channel name.
    poll_banners: HashMap<String, Vec<chatterino_session::polls::PollBanner>>,
    /// Each split's hidden poll and prediction banners, by their key.
    dismissed_polls: HashMap<SplitId, std::collections::HashSet<String>>,
    /// The update button's popup is open.
    update_popup: bool,
    /// Pasted and dropped files going to the image host.
    uploads: uploads::Uploads,
    /// Dialogs in their own windows (user cards), and the user cards'
    /// requests.
    dialogs: dialogs::Dialogs,
    card_loader: Option<chatterino_session::user_card::CardLoader>,
    _wakes: Task<()>,
}

impl ChatWindow {
    pub fn new(runtime: Handle, extra_channels: &[String], cx: &mut Context<Self>) -> Self {
        let (repaint, mut wakes) = crate::wake::channel();
        let http = chatterino_providers::http_client();
        let images = Images::new(
            runtime.clone(),
            http.clone(),
            chatterino_session::disk_cache(&runtime),
            repaint.clone(),
        );
        chatterino_session::updates::init(
            runtime.clone(),
            http.clone(),
            repaint.clone(),
            Paths::new(None).ok().map(|p| p.misc),
        );
        let uploads = uploads::Uploads::new(runtime.clone(), http.clone(), repaint.clone());
        chatterino_session::link_info::init(runtime.clone(), http.clone(), repaint.clone());
        // Link previews load their thumbnails only while they show.
        let this = cx.weak_entity();
        crate::message::set_thumbnails(std::rc::Rc::new(move |url, cx| {
            let this = this.upgrade()?;
            this.update(cx, |this, _| match this.images.get(url) {
                crate::images::Lookup::Ready(loaded) => Some(loaded),
                crate::images::Lookup::Loading | crate::images::Lookup::Failed => None,
            })
        }));
        // Animated images ask for the redraw of their next frame.
        crate::animation::init(std::rc::Rc::new(
            move |cx: &mut gpui::App, views: &[u64]| {
                // Only the views that drew the frame; the others keep what
                // they drew.
                for view in views {
                    cx.notify(gpui::EntityId::from(*view));
                }
            },
        ));
        let session = Session::new(runtime, repaint, http, extra_channels, &Legacy::default());
        let perf = perf::PerfLog::from_env(&session.settings);
        // Background work asks to draw through `repaint`; catch up here,
        // on the UI thread.
        let wakes = cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            while wakes.next(|after: Duration| executor.timer(after)).await {
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        });
        // When the window closes: save, and end the logs.
        cx.on_release(|this, cx| {
            this.close_dialogs(cx);
            this.session.save_layout();
            this.session.settings.save();
            this.session.shutdown();
            this.perf.close();
        })
        .detach();
        let theme = Theme::default();
        let style = Style::new(&theme, "", 13.0);
        let mut window = Self {
            session,
            theme,
            look: looks::Look::default(),
            base_theme: Theme::default(),
            held_look: None,
            backdrops: HashMap::new(),
            top_most: HashMap::new(),
            style,
            moderation_style: None,
            splits: HashMap::new(),
            chats: HashMap::new(),
            applied: None,
            login_warned: false,
            login: None,
            account_popup: false,
            account_popup_closed: None,
            settings_window: None,
            settings_opening: false,
            current_username: String::new(),
            images,
            inputs: HashMap::new(),
            menu: None,
            picker: None,
            selection: None,
            layouts: selection::Layouts::default(),
            focus_input: true,
            root_focus: cx.focus_handle(),
            prompt: None,
            focus_split: None,
            last_used: HashMap::new(),
            windows: popups::Windows::default(),
            moving: split_drag::Moving::default(),
            drag_ended: false,
            notebook: notebook::Notebook::default(),
            tab_motion: Default::default(),
            context_menu: None,
            confirm: None,
            overlays: overlay::Overlays::default(),
            split_filters: split_filters::SplitFilters::default(),
            perf,
            tab_highlights: Default::default(),
            paint: Default::default(),
            last_read_watch: Default::default(),
            pause_modifier_held: false,
            input_live: Default::default(),
            thumbnail: Default::default(),
            focus_prompt: false,
            tab_visits: Default::default(),
            commands: commands::load(),
            merged: MergedChats::default(),
            copied: None,
            hotkeys: hotkeys::LoadedHotkeys::default(),
            split_menu: None,
            streamlink_popups: Vec::new(),
            window_handle: None,
            pinned_banners: HashMap::new(),
            poll_banners: HashMap::new(),
            dismissed_polls: HashMap::new(),
            update_popup: false,
            uploads,
            dialogs: dialogs::Dialogs::default(),
            card_loader: None,
            _wakes: wakes,
        };
        window.current_username =
            chatterino_session::accounts::current_username(&window.session.settings);
        window.session.sync_channels(std::iter::empty());
        window.tick(cx);
        if let Some((title, text)) = chatterino_session::unreadable_files::take_notice() {
            window.confirm(title, text, vec![confirm::cancel("OK")], cx);
        }
        window
    }

    /// Which settings [`Self::tick`] would apply now.
    fn settings_generation(&self) -> u64 {
        self.session.settings.generation() << 1
            | u64::from(streamer_mode::is_active(&self.session.settings))
    }

    /// Whether the settings changed since [`Self::tick`] applied them.
    fn settings_changed(&self) -> bool {
        self.applied != Some(self.settings_generation())
    }

    /// Applies what arrived since the last call, like one egui frame's
    /// worth of bookkeeping.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.settings_changed() {
            self.applied = Some(self.settings_generation());
            self.session.apply_chat_settings();
            self.load_appearance(cx);
            self.load_split_filters();
            self.remeasure_messages();
        }
        self.session.apply_frame_settings();
        let pumped = self.session.pump();
        let auth_failed = pumped.auth_failed;
        let expired = self.session.check_token() == Some(TokenNotice::Expired);
        if auth_failed || expired {
            self.login_failed(expired, cx);
        }
        self.follow_current_account();
        self.session.emotes.poll(&mut self.session.state);
        self.emote_picker_tick(cx);
        // A loaded image can be another size than the space kept for it.
        self.poll_thumbnail();
        if self.images.poll(cx) {
            for view in self.splits.values() {
                view.list.remeasure();
            }
        }
        self.send_alerts(cx);
        self.load_hotkeys(cx);
        self.poll_streamlink();
        self.update_pinned_banners();
        self.update_poll_banners();
        self.updater_tick(cx);
        self.poll_uploads(cx);
        self.browser_extension_events(cx);
        self.tick_dialogs(cx);
        self.sync_views(cx);
        self.update_tab_highlights();
        self.perf_tick(pumped.events, cx);
        cx.notify();
    }

    /// Measures all messages again after a setting changed: the lists
    /// keep the height a row had, and many settings change it (the zoom,
    /// the font, the density, what is shown).
    fn remeasure_messages(&self) {
        for view in self.splits.values() {
            view.list.remeasure();
        }
        self.remeasure_overlays();
        self.remeasure_dialogs();
    }

    /// The look, theme before custom colors, theme and chat font family:
    /// the theme setting from `s`, the GPUI look, colors and font from
    /// `looks`.
    pub(in crate::window) fn appearance_of(
        s: &chatterino_settings::Settings,
        looks: &chatterino_settings::Settings,
        os_light: bool,
    ) -> (looks::Look, Theme, Theme, String) {
        let paths = Paths::new(None).ok();
        let themes = available_themes(paths.as_ref().map(|p| p.themes.as_path()));
        let key = theme::current_key(
            &s.get(&keys::THEME_NAME),
            &s.get(&keys::LIGHT_SYSTEM_THEME_NAME),
            &s.get(&keys::DARK_SYSTEM_THEME_NAME),
            Some(os_light),
        )
        .to_owned();
        let look = looks::Look::from_setting(&chatterino_session::theme_colors::base_look(looks));
        let base = look.palette().unwrap_or_else(|| Theme::load(&key, &themes));
        let mut theme = base.clone();
        chatterino_session::theme_colors::apply(
            &mut theme,
            &chatterino_session::theme_colors::load(looks),
        );
        let family = look.font().map_or_else(
            || chatterino_session::theme_colors::font(looks),
            str::to_owned,
        );
        (look, base, theme, family)
    }

    /// Keeps showing the current GPUI look, colors and font (`true`), or
    /// lets settings changes show again (`false`).
    pub(super) fn hold_look(&mut self, hold: bool) {
        self.held_look = hold.then(|| {
            let s = &self.session.settings;
            let mut held = chatterino_settings::Settings::in_memory();
            held.set(&keys::GPUI_LOOK, s.get(&keys::GPUI_LOOK));
            held.set(&keys::GPUI_CUSTOM_COLORS, s.get(&keys::GPUI_CUSTOM_COLORS));
            held.set(&keys::GPUI_SAVED_LOOKS, s.get(&keys::GPUI_SAVED_LOOKS));
            held.set(&keys::CHAT_FONT_FAMILY, s.get(&keys::CHAT_FONT_FAMILY));
            held
        });
        self.applied = None;
    }

    /// `Theme::update` and the chat font, from the settings.
    fn load_appearance(&mut self, cx: &mut Context<Self>) {
        let s = &self.session.settings;
        let os_light = matches!(
            cx.window_appearance(),
            WindowAppearance::Light | WindowAppearance::VibrantLight
        );
        let looks_from = self.held_look.as_ref().unwrap_or(s);
        let (look, base, theme, family) = Self::appearance_of(s, looks_from, os_light);
        self.look = look;
        self.base_theme = base;
        self.theme = theme;
        chatterino_core::color::set_light_theme(self.theme.is_light);
        // Points to pixels, as Qt does at 96 DPI.
        let size = f64::from(s.get(&keys::CHAT_FONT_SIZE)) * 96.0 / 72.0;
        let zoom = chatterino_settings::clamped_ui_scale(s);
        self.style = Style::new(&self.theme, &family, size as f32 * zoom);
        self.style.zoom = zoom;
        let colors = self.input_colors();
        for entry in self.inputs.values() {
            entry.input.update(cx, |input, _| input.colors = colors);
        }
        self.style.announcement_header = s.get(&keys::SHOW_ANNOUNCEMENT_HEADER);
        self.style.subscription_header = s.get(&keys::SHOW_SUBSCRIPTION_HEADER);
        self.style.watch_streak_header = s.get(&keys::SHOW_WATCH_STREAK_HEADER);
        self.style.header_timestamps = s.get(&keys::SHOW_HEADER_TIMESTAMPS);
        self.style.timestamps = s.get(&keys::SHOW_TIMESTAMPS);
        self.style.fade_history = s.get(&keys::FADE_MESSAGE_HISTORY);
        self.style.emote_scale = s.get(&keys::EMOTE_SCALE);
        self.style.emote_images = s.get(&keys::ENABLE_EMOTE_IMAGES);
        self.style.zero_width = s.get(&keys::ENABLE_ZERO_WIDTH_EMOTES);
        self.style.gigantified_scale = s.get(&keys::GIGANTIFIED_EMOTE_SCALE);
        self.style.color_usernames = s.get(&keys::COLOR_USERNAMES);
        self.style.lowercase_links = s.get(&keys::LOWERCASE_DOMAINS);
        self.style.reply_button = s.get(&keys::SHOW_REPLY_BUTTON);
        self.style.remove_emote_spaces = s.get(&keys::REMOVE_SPACES_BETWEEN_EMOTES);
        self.style.wrap_ascii_art = s.get(&keys::WRAP_ASCII_ART);
        let clients = s.get(&keys::CLIENT_DETECTION);
        let color = |key: &chatterino_settings::Setting<String>| {
            chatterino_core::theme::parse_color(&s.get(key)).map_or(gpui::rgba(0), theme_color)
        };
        self.style.client_colors =
            (clients && s.get(&keys::CLIENT_DETECTION_HIGHLIGHTS)).then(|| {
                [
                    color(&keys::WEBCHAT_COLOR),
                    color(&keys::ANDROID_COLOR),
                    color(&keys::IOS_COLOR),
                    color(&keys::MOBILE_NEW_COLOR),
                ]
            });
        self.style.client_icons = clients && s.get(&keys::CLIENT_DETECTION_ICON);
        self.style.twitch_gifs = s.get(&keys::SHOW_TWITCH_GIFS);
        self.style.twitch_gif_scale = s.get(&keys::TWITCH_GIF_SCALE);
        self.style.font_weight =
            gpui::FontWeight(s.get(&keys::CHAT_FONT_WEIGHT).clamp(100, 900) as f32);
        self.style.bold_weight = gpui::FontWeight(chatterino_settings::username_boldness(
            s.get(&keys::BOLD_SCALE),
        ) as f32);
        self.style.bold_usernames = s.get(&keys::BOLD_USERNAMES);
        self.style.density = crate::message::Density::from_setting(&s.get(&keys::GPUI_DENSITY));
        self.style.system_emoji = s.get(&keys::GPUI_SYSTEM_EMOJI);
        self.style.names = self.session.names.clone();
        self.paint = message_look::PaintOptions::from_settings(s, &self.theme);
        if self.glass_opacity().is_some() {
            self.paint.frost();
        }
        crate::animation::set_playing(
            s.get(&keys::ANIMATE_EMOTES),
            s.get(&keys::ANIMATIONS_WHEN_FOCUSED),
            s.get(&keys::EMOTES_FULL_FRAME_RATE),
        );
        self.style.hide_timestamps_when_live = s.get(&keys::HIDE_MESSAGE_TIMESTAMPS_WHEN_LIVE);
        self.style.timestamp_format = s.get(&keys::TIMESTAMP_FORMAT).into();
        self.style.badges = chatterino_session::BadgeOptions::from_settings(s);
        self.style.reply_context = !s.get(&keys::HIDE_REPLY_CONTEXT);
        chatterino_session::link_info::set_options(
            chatterino_session::link_info::TooltipOptions::from_settings(s),
        );
        self.style.name_right_click = crate::message::NameRightClick {
            plain: s.get(&keys::USERNAME_RIGHT_CLICK_BEHAVIOR),
            modified: s.get(&keys::USERNAME_RIGHT_CLICK_MODIFIER_BEHAVIOR),
            modifier: s.get(&keys::USERNAME_RIGHT_CLICK_MODIFIER),
        };
        self.style.hide_moderated = s.get(&keys::HIDE_MODERATED);
        // `hideModerationActions || shouldHideModActions()`.
        self.style.hide_moderation_actions = s.get(&keys::HIDE_MODERATION_ACTIONS)
            || streamer_mode::hides(s, &keys::STREAMER_MODE_HIDE_MOD_ACTIONS);
        self.style.hide_restricted =
            streamer_mode::hides(s, &keys::STREAMER_MODE_HIDE_RESTRICTED_USERS);
        self.style.hide_blocked_term_automod = s.get(&keys::SHOW_BLOCKED_TERM_AUTOMOD_MESSAGES)
            == chatterino_settings::enums::ShowModerationState::Never;
        // `moderationActions`: drawn in splits in moderation mode.
        let actions = chatterino_session::moderation_actions(s);
        self.moderation_style = (!actions.is_empty()).then(|| {
            let mut style = self.style.clone();
            style.moderation = Some(crate::message::Moderation {
                actions: actions.into(),
                me: self
                    .session
                    .account
                    .as_ref()
                    .map(|account| account.login.as_str().into()),
            });
            style
        });
    }

    /// The selected tab of the window being drawn or clicked.
    fn selected_tab(&self) -> usize {
        let tabs = &self.window().tabs;
        tabs.iter().position(|t| t.selected).unwrap_or(0)
    }

    fn select_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.menu = None;
        self.close_emote_picker(cx);
        for (i, tab) in self.window_mut().tabs.iter_mut().enumerate() {
            tab.selected = i == index;
        }
        self.session.save_layout_soon();
        self.focus_input = true;
        self.sync_views(cx);
    }

    /// Brings the splits of every window's selected tab up to date with
    /// their channels.
    fn sync_views(&mut self, cx: &mut Context<Self>) {
        self.report_shown_channels();
        self.record_tab_visit();
        self.watch_last_read_tabs();
        self.watch_input_pulses(cx);
        let all = self.session.layout.windows.iter().flat_map(|w| &w.tabs);
        let me = self.session.account.as_ref().map(|a| a.login.as_str());
        let all = all.flat_map(|t| t.splits.splits());
        self.merged.sync(
            all,
            &self.session.state,
            FilterRules::new(self.split_filters.records(), &self.session.settings, me),
        );
        let shown = self.session.layout.windows.iter().filter_map(|window| {
            let tabs = &window.tabs;
            tabs.iter().find(|t| t.selected).or(tabs.first())
        });
        let hidden =
            HiddenEverywhere::new(&self.session.settings, self.session.connection_hiding());
        for split in shown.flat_map(|tab| tab.splits.splits()) {
            let Some(channel) = self.merged.shown(split, &self.session.state) else {
                continue;
            };
            // A paused split keeps what it shows; new messages wait.
            if let Some(view) = self.splits.get_mut(&split.id)
                && pause::paused(&mut view.pauses, self.pause_modifier_held)
            {
                continue;
            }
            let view = self.splits.entry(split.id).or_insert_with(SplitView::new);
            view.sync(channel, hidden);
            view.set_marks(merged::marks(split));
            let id = split.id;
            self.chats.entry(id).or_insert_with(|| {
                let window = cx.entity();
                cx.new(|cx| chat_list::ChatList::new(&window, id, cx))
            });
            let colors = self.input_colors();
            let hotkeys = self.hotkeys.input.clone();
            let entry = self.inputs.entry(id).or_insert_with(|| {
                let input = cx.new(|cx| ChatInput::message_box(colors, hotkeys, cx));
                let sent = cx.subscribe(&input, move |this, _, Submit(text), cx| {
                    if let Some(sent) = this.send(id, text, cx) {
                        this.sent(id, &sent);
                    }
                });
                let keys = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
                    this.input_event(id, *event, cx);
                });
                // Escape, when no hotkey is on it.
                let cancelled = cx.subscribe(&input, move |this, _, _: &Cancelled, cx| {
                    this.menu = None;
                    if !this.close_popup(id, cx) {
                        this.close_picker_of(id, cx);
                    }
                });
                typing::SplitInput::new(input, [sent, keys, cancelled])
            });
            input_extras::apply_input_limit(&self.session.settings, split, &entry.input, cx);
        }
        self.start_slides(cx);
    }

    /// Typing goes to the shown tab's split that had the keys last.
    fn focus_shown_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.typing_split().and_then(|id| self.inputs.get(&id));
        let focus = match input {
            Some(entry) => entry.input.focus_handle(cx),
            None => self.root_focus.clone(),
        };
        window.focus(&focus, cx);
    }

    fn input_colors(&self) -> InputColors {
        InputColors {
            text: theme_color(self.theme.splits.input.text),
            selection: theme_color(self.theme.messages.selection),
            cursor: theme_color(self.theme.splits.input.text),
        }
    }

    /// `SplitInput`'s Enter (`SplitInput::handleSendMessage`): what was
    /// typed runs as a command if it is one, and what that leaves goes to
    /// the split's channel.
    fn send(&mut self, split: SplitId, text: &str, cx: &mut Context<Self>) -> Option<String> {
        let channel = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .find(|s| s.id == split)
            .and_then(split_channel_name);
        // The reply ends with the send, whatever comes of it.
        let reply = self
            .inputs
            .get_mut(&split)
            .and_then(typing::SplitInput::take_reply);
        let channel = channel?;
        // A reply goes to its target (`TwitchChannel::sendReply`),
        // without the `@name` the input showed.
        // Text that lost its `@name` is no reply any more.
        let (text, reply_to) = match reply.as_ref().filter(|reply| reply.kept_by(text)) {
            Some(reply) => (reply.message(text), Some(reply.id.as_str())),
            None => (text.to_owned(), None),
        };
        self.run_input(&channel, split, &text, reply_to, cx);
        Some(text)
    }

    /// [`commands::run_input`], for every way to run a command: typed, a
    /// moderation button, a menu, a card's button. Then does what the
    /// command could only ask for, as it runs without a GPUI context.
    fn run_input(
        &mut self,
        channel: &str,
        split: SplitId,
        text: &str,
        reply_to: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        commands::run_input(self, channel, split, text, reply_to);
        if let Some(text) = self.copied.take() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        self.open_requested_dialogs(cx);
        self.sync_views(cx);
        cx.notify();
    }

    /// The message a split's list shows at `index`.
    fn message_element(
        &mut self,
        split: SplitId,
        channel: &str,
        index: usize,
        on_action: &OnAction,
        on_layout: &OnLayout,
    ) -> AnyElement {
        let message = self.splits.get(&split).and_then(|view| {
            let channel = self.shown_channel(split)?;
            Some((
                view.index.seq(index),
                view.index.ordinal(index),
                view.index.message(channel, index)?,
            ))
        });
        let marks = self.splits.get(&split).and_then(|view| view.marks);
        let selection = self.selected_items(split, index);
        let moderation = self.split_moderation(split);
        let live = self.split_live(split);
        let style = match &self.moderation_style {
            Some(style) if moderation => style,
            _ => &self.style,
        }
        .for_channel(live);
        let style = &*style;
        let shown_items = message
            .as_ref()
            .and_then(|(seq, _, message)| self.shown_items(split, *seq, message, style));
        let mut assets = Assets {
            on_action,
            on_layout: Some(on_layout),
            selection,
            can_reply: !channel.starts_with('/') || channel.starts_with("/multi:"),
            images: &mut self.images,
            badges: &self.session.emotes.badges,
            channel,
            marks,
            shown_items,
        };
        match message {
            Some((seq, ordinal, message)) => {
                let row = message_row(seq, &message, style, &mut assets);
                let row = self.collapse_row(split, seq, &message, style, on_action, row);
                let row = self.flash_row(split, seq, row);
                let row = self.paint_row(split, seq, ordinal, row);
                // Outline the reply target (`ChannelView::paintEvent`).
                if self
                    .navigated_reply(split)
                    .is_some_and(|id| message.has_id(id))
                {
                    div()
                        .relative()
                        .child(row)
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .border_2()
                                .border_color(theme_color(self.theme.accent)),
                        )
                        .into_any_element()
                } else {
                    row
                }
            }
            None => div().into_any_element(),
        }
    }

    /// `Settings: Renderer` back to egui, then the app starts again.
    fn switch_to_egui(&mut self, cx: &mut Context<Self>) {
        self.session
            .settings
            .set_for_good(&keys::RENDERER, Renderer::Egui);
        self.session.save_layout();
        // Restarting with the setting unsaved would come right back here.
        if self.session.settings.save() == SaveResult::Failed {
            tracing::error!("could not save the settings; not restarting");
            self.stay_in_gpui();
            return;
        }
        match std::env::current_exe() {
            Ok(exe) => {
                let mut command = std::process::Command::new(exe);
                // Channels given as arguments are saved tabs by now, and
                // the override would bring the restarted app right back.
                command.env_remove(crate::RENDERER_ENV);
                if let Err(err) = command.spawn() {
                    tracing::error!("could not restart: {err}");
                    self.stay_in_gpui();
                    return;
                }
                self.app_quits();
                cx.quit();
            }
            Err(err) => {
                tracing::error!("could not find the app to restart: {err}");
                self.stay_in_gpui();
            }
        }
    }

    /// Takes back a switch to egui that didn't work.
    fn stay_in_gpui(&mut self) {
        self.session
            .settings
            .set_for_good(&keys::RENDERER, Renderer::Gpui);
        self.session.settings.save();
    }

    /// The list of a split's messages with the mouse handling around it.
    fn chat_body(&self, id: SplitId, cx: &mut Context<Self>) -> AnyElement {
        let channel = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .find(|s| s.id == id)
            .and_then(shown_channel_name);
        let (Some(channel), Some(view)) = (channel, self.splits.get(&id)) else {
            return div().id("no-chat").size_full().into_any_element();
        };
        self.forget_rows(id);
        let this = cx.weak_entity();
        let on_action = Self::on_action(id, cx);
        let on_layout = self.on_layout(id);
        // Two splits can show one channel: the id keeps their
        // rows' clicks and tooltips apart.
        div()
            .id(("chat", id))
            .size_full()
            .overflow_hidden()
            // Dragging selects text.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.chat_pressed(id, cx);
                    this.selection_start(id, event.position, event.click_count, cx);
                }),
            )
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    this.chat_hovered(id, cx);
                    let held = event.pressed_button == Some(gpui::MouseButton::Left);
                    this.selection_drag(id, event.position, held, cx);
                }),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.chat_left(id, cx);
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.selection_end(cx)),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.selection_end(cx)),
            )
            .child(
                list(view.list.clone(), move |index, _, cx| {
                    this.upgrade().map_or_else(
                        || div().into_any_element(),
                        |this| {
                            this.update(cx, |this, _| {
                                this.message_element(id, &channel, index, &on_action, &on_layout)
                            })
                        },
                    )
                })
                .size_full()
                .relative()
                .top(self.slide_offset(id)),
            )
            .into_any_element()
    }

    /// What is between a split's header and its message box: the pinned
    /// message and the polls, and the `chat` under them. The banners scroll
    /// where they would leave the chat no room.
    fn banners_and_chat(
        &self,
        split: &Split,
        rect: Rect,
        chat: Div,
        cx: &mut Context<Self>,
    ) -> Div {
        let shared = div().relative().flex_1().min_h_0().w_full();
        let shared = shared.flex().flex_col();
        let mut banners: Vec<Div> = self.pinned_banner(split, cx).into_iter().collect();
        banners.extend(self.poll_banners(split, cx));
        let (false, Some(view)) = (banners.is_empty(), self.splits.get(&split.id)) else {
            return shared.child(chat);
        };
        let zoom = self.style.zoom;
        // How tall the message box is, is only known once it is laid out: a
        // guess until then.
        let room = view.banner_room.get();
        let room = room.unwrap_or(rect.h - header::header_height(zoom) - INPUT_HEIGHT);
        let last = view.banner_room.clone();
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let height = f32::from(bounds.size.height);
                if last.replace(Some(height)) != Some(height) {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        );
        let banners = div()
            .id(("banners", split.id))
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .children(banners);
        shared
            .child(measure.absolute().inset_0())
            .child(banners)
            .child(chat.min_h(px(chat_height_under_banners(room, zoom))))
    }

    fn split(&self, split: &Split, rect: Rect, cx: &mut Context<Self>) -> Div {
        let splits = &self.theme.splits;
        let input_radius = self
            .look
            .input_radius(self.session.settings.get(&keys::GPUI_ROUNDED_INPUT));
        let mut header = self.split_header(split, cx);
        if input_radius.is_some() {
            // Modern looks: one line under the header, not a box.
            header = header.border_0().border_b_1();
        }
        let chat = match (shown_channel_name(split), self.splits.get(&split.id)) {
            (Some(_), Some(_)) => match self.chats.get(&split.id) {
                // Drawn again only when something changed in the chat.
                Some(entity) => div()
                    .size_full()
                    .overflow_hidden()
                    .child(chat_list::cached(entity))
                    .into_any_element(),
                None => self.chat_body(split.id, cx),
            },
            _ => div().id("no-chat").size_full().into_any_element(),
        };
        let input = div()
            // One line at least; taller as the text wraps, up to
            // `SplitInput::scaledMaxHeight`.
            .min_h(px(INPUT_HEIGHT))
            .max_h(px(INPUT_MAX_HEIGHT * self.style.zoom))
            .overflow_hidden()
            .w_full()
            .flex()
            .items_end()
            .px(px(8.0))
            .py(px(9.0))
            .font_family(self.style.font.clone())
            .text_size(self.style.font_size)
            .line_height(self.style.font_size * 1.3)
            .bg(self.chrome(self.input_background(split.id)))
            .border_t_1()
            .border_color(theme_color(splits.header.border))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .self_stretch()
                    .flex()
                    .flex_col()
                    .justify_end()
                    // Less tall than its text when the box is full: the
                    // text scrolls in it.
                    .children(
                        (self.inputs.get(&split.id))
                            .map(|entry| div().flex().min_h_0().child(entry.input.clone())),
                    )
                    // On top, for its link.
                    .children(self.input_placeholder(split, cx)),
            )
            .children(self.input_extras(split, cx))
            // `ui_.emoteButton`.
            .child({
                let id = split.id;
                div()
                    .id(("emote-button", id))
                    .flex_none()
                    .pl(px(6.0))
                    .cursor_pointer()
                    .text_color(theme_color(splits.input.text))
                    .opacity(0.7)
                    .child("\u{263a}")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_emote_picker(id, cx);
                    }))
            });
        // Kept in the tree, so it keeps the keyboard focus.
        let hidden = self.input_hidden(split, cx);
        let input = if hidden {
            input.min_h_0().h_0().py_0().border_t_0()
        } else {
            input
        };
        // Modern looks: a rounded field floating over the chat's color.
        let input = match input_radius {
            Some(r) if !hidden => div()
                .w_full()
                .flex()
                .flex_col()
                .min_h_0()
                .px(px(8.0))
                .pt(px(2.0))
                .pb(px(8.0))
                .child(
                    input
                        .border_t_0()
                        .rounded(px(r))
                        .border_1()
                        .border_color(self.glass_rim(theme_color(splits.header.border)))
                        .px(px(12.0)),
                ),
            _ => input,
        };
        let reply_bar = self.reply_bar(split.id, cx);
        // The emote picker lies over the bottom of the chat, above the
        // reply line and the input, while the chat has the room.
        let picker = self.emote_picker(split.id, cx);
        let chat = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(chat)
            .children(self.slide_watch(split.id))
            .children(self.scrollbar(split.id))
            .children(self.wheel_scroll(split.id))
            .children(self.go_bottom_bar(split.id, cx))
            .children(picker)
            .children(self.completion_popup(split.id, rect.w - 8.0, cx));
        let chat = self.banners_and_chat(split, rect, chat, cx);
        div()
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.w))
            .h(px(rect.h))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(self.card_fill(theme_color(self.theme.messages.backgrounds.regular)))
            // First, so what is clicked can still take the keys itself.
            .capture_any_mouse_down(cx.listener({
                let id = split.id;
                move |this, _, window, cx| this.split_pressed(id, window, cx)
            }))
            .on_drop(cx.listener({
                let id = split.id;
                move |this, paths: &gpui::ExternalPaths, _, cx| this.files_dropped(id, paths, cx)
            }))
            .child(header)
            .child(chat)
            .children(reply_bar)
            .child(input)
    }
}

impl Render for ChatWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main = self.windows.main(&self.session.layout);
        self.render_in(main, window, cx)
    }
}

impl ChatWindow {
    /// What a window shows: its tabs, the selected tab's splits and the
    /// open prompt. [`Self::render_in`] says which window.
    fn window_contents(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.style.pixels_per_point = window.scale_factor();
        // Prism blurs the desktop behind the window; other looks
        // go back to Mica or opaque. Applied when the look changes.
        let prism = polish::Prism::from_settings(self.look, &self.session.settings);
        let uid = self.window().uid.0;
        match self.backdrops.insert(uid, prism) {
            // A new window: it was opened with the right appearance, but
            // Prism needs the DWM calls too.
            None if prism != polish::Prism::Off => polish::set_prism(window, prism, self.mica()),
            Some(was) if was != prism => {
                window.set_background_appearance(polish::backdrop(self.mica(), prism));
                polish::set_prism(window, prism, self.mica());
            }
            _ => {}
        }
        // "Always on top" follows the setting for open windows too.
        let top_most = self.session.settings.get(&keys::WINDOW_TOP_MOST);
        if self.top_most.insert(uid, top_most).unwrap_or(false) != top_most {
            polish::set_top_most(window, top_most);
        }
        // Alerts flash the main window.
        if self.window().main {
            self.window_handle = Some(window.window_handle());
        }
        if self.drawing_selected() {
            self.track_focused_split(window, cx);
        }
        self.note_pointer(window);
        if let Some(style) = &mut self.moderation_style {
            style.pixels_per_point = window.scale_factor();
        }
        self.forget_layouts();
        self.settle_reply_scroll();
        self.resolve_selection();
        // Keys go to the window last clicked or typed in.
        if self.drawing_selected() {
            // Completion lists belong to the input focused there.
            self.prepare_popups(window, cx);
            self.focus_emote_picker(window, cx);
            if std::mem::take(&mut self.focus_prompt) {
                self.focus_prompt(window, cx);
                self.focus_input = false;
            } else if self.window().main && self.focus_login(window, cx) {
                // The login dialog keeps the keys of the window it is in.
            } else if self.dragged_split().is_none()
                // A drag has the keys until it ends.
                && std::mem::take(&mut self.focus_input)
                && self.prompt.is_none()
                && !self.overlay_open()
            {
                self.focus_shown_input(window, cx);
            }
        }
        if window.focused(cx).is_none() {
            window.focus(&self.root_focus, cx);
        }
        let size = window.viewport_size();
        let notebook = self.notebook_layout(size.width.as_f32(), size.height.as_f32(), window, cx);
        let page = notebook.page();
        // Card looks leave a margin around the splits as well as between
        // them.
        let gap = self.look.split_gap();
        let margin = if gap > 1.0 { gap } else { 0.0 };
        let area = Rect::new(
            margin,
            0.0,
            (page.w - 2.0 * margin).max(0.0),
            (page.h - margin).max(0.0),
        );
        let selected = self.selected_tab();
        // Nothing is dropped into a window docked over a browser.
        let held = self
            .dragged_split()
            .filter(|_| self.window().docked.is_none());
        let tab = self.window_mut().tabs.get_mut(selected);
        let (placement, targets) = match (tab, held) {
            (Some(tab), Some(held)) => tab.splits.layout_dragging(held, area, gap),
            (Some(tab), None) => (tab.splits.layout(area, gap), Vec::new()),
            (None, _) => Default::default(),
        };
        let mut body = div().relative().size_full();
        if let Some(tab) = self.window().tabs.get(selected) {
            for split in tab.splits.splits() {
                if let Some((_, rect)) = placement.splits.iter().find(|(id, _)| *id == split.id) {
                    body = body.child(self.split(split, *rect, cx));
                }
            }
            // `SplitContainer` with no splits: a button that adds one.
            if placement.splits.is_empty() {
                body = body.flex().items_center().justify_center().child(
                    div()
                        .id("add-first-split")
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(theme_color(self.theme.splits.header.border))
                        .text_color(theme_color(self.theme.splits.header.text))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_prompt(PromptKind::AddSplit(None), cx);
                        }))
                        .child("Click to add a split"),
                );
            }
        }
        let body = body
            .child(self.split_overlay(&placement, targets, area, window, cx))
            .children(self.raised_emote_picker());
        div()
            .size_full()
            // Tooltips that show their image only with Shift follow the key.
            .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()))
            .bg(self.backdrop_fill(theme_color(self.theme.splits.background)))
            .relative()
            .capture_key_down(cx.listener(Self::hotkey_down))
            // No room, so that a click doesn't give it the keys.
            .child(div().absolute().size_0().track_focus(&self.root_focus))
            .capture_action(cx.listener(Self::modal_send))
            .capture_action(cx.listener(Self::modal_cancel))
            .capture_action(cx.listener(Self::paste_upload))
            .child(self.notebook(notebook, body, cx))
            .children(
                self.drawing_prompt_window()
                    .then(|| self.prompt_overlay(cx))
                    .flatten(),
            )
            .children(
                self.drawing_selected()
                    .then(|| self.streamlink_overlay(cx))
                    .flatten(),
            )
            .children(
                self.drawing_selected()
                    .then(|| self.split_menu_overlay(cx))
                    .flatten(),
            )
            .children(
                self.drawing_selected()
                    .then(|| self.upload_prompt_overlay(cx))
                    .flatten(),
            )
            .children(
                self.window()
                    .main
                    .then(|| self.update_overlay(cx))
                    .flatten(),
            )
            .children(self.quick_switcher_overlay(window, cx))
            .children(self.channel_picker_overlay(window, cx))
            .children(
                self.drawing_selected()
                    .then(|| self.menu_overlay(None, window, cx))
                    .flatten(),
            )
            // The account popup and login open from the main window.
            .children(
                self.window()
                    .main
                    .then(|| self.account_popup_overlay(cx))
                    .flatten(),
            )
            .children(self.window().main.then(|| self.login_overlay(cx)).flatten())
            .children(self.context_menu_overlay(window, cx))
            .children(self.confirm_overlay(cx))
            .children(self.filter_picker_overlay(cx))
    }
}

/// What a split's header shows.
fn split_title(split: &Split) -> String {
    match split.kind.as_str() {
        "mentions" => "Mentions".to_owned(),
        "automod" => "AutoMod".to_owned(),
        "live" => "Live".to_owned(),
        "activity" => "Activity".to_owned(),
        "whispers" => "Whispers".to_owned(),
        _ => split_channel_name(split).unwrap_or_else(|| "empty".to_owned()),
    }
}

impl CommandHost for ChatWindow {
    fn session(&self) -> &Session {
        &self.session
    }

    fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    fn commands(&self) -> &Commands {
        &self.commands
    }

    fn split_showing(&self, channel: &str) -> Option<SplitId> {
        self.split_for_channel(channel)
    }

    /// The shown tab's split that has the keys, else its first, so `/popup`
    /// reaches [`Self::popup_split`] instead of printing its usage.
    fn main_selected_split(&mut self) -> Option<SplitId> {
        self.typing_split()
    }

    fn open_user_card(&mut self, split: SplitId, user: &str, channel: &str) {
        self.dialogs.requested.push(dialogs::Request::UserCard(
            split,
            user.to_owned(),
            channel.to_owned(),
        ));
    }

    fn open_in_popup(&mut self, channel: &str) {
        self.popup_channel(channel);
    }

    fn popup_split(&mut self, split: SplitId) {
        self.popup_split_window(split);
    }

    fn open_streamlink(&mut self, channel_or_url: &str) {
        chatterino_session::streamlink::request(channel_or_url);
    }

    fn copy_text(&mut self, text: String) {
        self.copied = Some(text);
    }

    fn clear_messages(&mut self, split: SplitId) {
        if let Some(view) = self.splits.get_mut(&split) {
            view.clear();
        }
    }
}
