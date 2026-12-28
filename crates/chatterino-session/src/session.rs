//! [`Session`]: the state every renderer shares. One Twitch connection,
//! the chat state it fills, the settings, and the tabs and splits.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chatterino_core::highlights::HighlightSettings;
use chatterino_core::ignores::{IgnoreSettings, ShowBlockedUsersMessages};
use chatterino_core::layout::{
    Direction, Ids, Split, SplitTree, Tab, Window, WindowLayout, WindowUid,
};
use chatterino_core::paths::Paths;
use chatterino_core::platform::{Platform, split_key};
use chatterino_core::send::{SendLimiter, SendRefused, prepare_message};
use chatterino_core::tab_groups;
use chatterino_core::user_data::UserDataStore;
use chatterino_core::{Channel, ChatState, Message, WHISPERS_CHANNEL};
use chatterino_providers::twitch::HelixAuth;
use chatterino_settings::files::{self, Loaded, Old};
use chatterino_settings::{Settings, keys};
use chatterino_twitch::{
    ClientConfig, ClientEvent, Credentials, ReadMode, TokenStatus, TwitchClient, TwitchEvent,
};
use tokio::runtime::Handle;

use crate::Repaint;
use crate::accounts::{self, Account};
use crate::emotes::EmoteLoader;
use crate::kick_account::KickAccount;
use crate::kick_actions::KickActions;
use crate::settings_pages::tabs::Preference;
use crate::twitch_services::TwitchServices;
use crate::youtube_account::YouTubeAccount;
use crate::youtube_actions::YouTubeActions;

/// `WindowManager::WINDOW_LAYOUT_FILENAME`.
pub const WINDOW_LAYOUT_FILENAME: &str = "window-layout.json";

type TokenCheck = (String, TokenStatus);

/// What the first Rust builds saved outside `settings.json` and
/// `window-layout.json`; read once to carry it over.
#[derive(Default)]
pub struct Legacy {
    /// One channel per tab, from before splits existed.
    pub channels: Vec<String>,
    /// The tab of `channels` that was selected.
    pub selected: usize,
    /// The login of the single saved account.
    pub account: Option<String>,
    /// The folder those builds kept their settings in.
    pub settings_dir: Option<PathBuf>,
}

/// How long a chat event may wait before the UI draws it. Events that
/// arrive meanwhile share that frame, so chat alone never draws more than
/// 20 frames a second, however many channels are busy.
const CHAT_WAKE: Duration = Duration::from_millis(50);

/// How long an event in a channel that isn't on screen may wait. With
/// dozens of busy tabs open, their chat would otherwise redraw the window
/// 20 times a second for nothing; this way tab colors, mentions and
/// highlight sounds from those channels are at most this late.
const HIDDEN_CHAT_WAKE: Duration = Duration::from_secs(1);

/// How long an event in the chat `key` may wait before it is drawn.
pub(crate) fn chat_wake(repaint: &Repaint, key: &str) -> Duration {
    if repaint.shows_channel(key) {
        CHAT_WAKE
    } else {
        HIDDEN_CHAT_WAKE
    }
}

/// The channel of an event that only matters to that channel's own chat,
/// and so can wait while the channel is hidden. Anything else (whispers,
/// notices, connection changes) is handled without that wait.
fn hidden_tab_channel(event: &ClientEvent) -> Option<&str> {
    let ClientEvent::Event(event) = event else {
        return None;
    };
    match event {
        TwitchEvent::Message(m) => Some(&m.channel),
        TwitchEvent::UserNotice(n) => Some(&n.channel),
        TwitchEvent::ClearChat { channel, .. }
        | TwitchEvent::ClearMsg { channel, .. }
        | TwitchEvent::Join { channel, .. }
        | TwitchEvent::Part { channel, .. }
        | TwitchEvent::UserState { channel, .. } => Some(channel),
        _ => None,
    }
}

/// What [`Session::pump`] wants the UI to know.
#[derive(Default)]
pub struct Pumped {
    /// The saved token stopped working (revoked or expired).
    pub auth_failed: bool,
    /// How many chat events were applied.
    pub events: usize,
}

/// What the hourly token check found (`Session::check_token`).
#[derive(Debug, PartialEq, Eq)]
pub enum TokenNotice {
    /// The token has expired or was revoked: ask to log in again.
    Expired,
}

pub struct Session {
    pub runtime: Handle,
    pub repaint: Repaint,
    pub client: TwitchClient,
    pub events: Receiver<ClientEvent>,
    /// Results of the hourly token check (`next_token_check`).
    token_checks: (Sender<TokenCheck>, Receiver<TokenCheck>),
    next_token_check: Instant,
    token_warned: bool,
    /// `None` when reading anonymously.
    pub account: Option<Account>,
    pub state: ChatState,
    pub limiter: SendLimiter,
    pub emotes: EmoteLoader,
    /// Every setting, saved in `settings.json` next to the layout.
    pub settings: Settings,
    /// How chat names its people, from the settings.
    pub names: crate::names::Names,
    /// The Helix API as the current account (`getHelix()`).
    pub helix: chatterino_helix::Helix,
    /// Live status, message history and live emote updates.
    pub services: TwitchServices,
    /// Writes the chat logs (`Logging`).
    pub logger: chatterino_core::logging::SharedLogger,
    /// The settings generation the logger was last given.
    applied_logging_generation: Option<u64>,
    /// `autorun` as last written to Windows, `None` before the first
    /// frame reads it.
    applied_autorun: Option<bool>,
    /// Tabs and splits of every window.
    pub layout: WindowLayout,
    pub ids: Ids,
    /// Notes (and colors) by user ID, saved in `user-data.json`.
    pub user_data: UserDataStore,
    layout_file: LayoutFile,
    /// Reads the open YouTube chats.
    pub youtube: crate::youtube::YouTubeChats,
    /// Reads the open Kick chats.
    pub kick: crate::kick::KickChats,
    /// The browser extension: docked splits arrive as events.
    pub browser: crate::browser::BrowserExtension,
    /// The YouTube sign-in, through the user's own Google project.
    pub youtube_account: YouTubeAccount,
    /// Sending and moderating in YouTube chats.
    pub(crate) youtube_actions: YouTubeActions,
    /// The Kick sign-in.
    pub kick_account: KickAccount,
    /// Sending and moderating in Kick chats.
    pub(crate) kick_actions: KickActions,
}

/// What an empty input box says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placeholder {
    pub text: String,
    /// The words of it that open the settings, and at which page.
    pub link: Option<(&'static str, Preference)>,
}

impl Placeholder {
    /// What comes before the link, the link, and what comes after it.
    pub fn parts(&self) -> (&str, &str, &str) {
        let at = self
            .link
            .and_then(|(link, _)| Some((self.text.find(link)?, link)));
        at.map_or((&self.text, "", ""), |(at, link)| {
            (&self.text[..at], link, &self.text[at + link.len()..])
        })
    }
}

/// The most characters a message in the chat `key` can have.
pub fn message_limit(key: &str) -> usize {
    match Platform::of(key) {
        Platform::YouTube => chatterino_youtube_api::MAX_MESSAGE,
        // `TWITCH_MESSAGE_LIMIT`.
        Platform::Twitch | Platform::Kick => 500,
    }
}

impl Session {
    /// Loads the settings, the account and the layout, and connects.
    /// `extra_channels` each open in a new tab of the main window.
    pub fn new(
        runtime: Handle,
        repaint: Repaint,
        http: reqwest::Client,
        extra_channels: &[String],
        legacy: &Legacy,
    ) -> Self {
        crate::streamer_mode::start(&repaint);
        crate::streamlink::start(&repaint);
        let mut settings = match settings_dir() {
            Some(dir) => {
                carry_over_settings_file(&dir, legacy.settings_dir.as_deref());
                let (mut settings, err) = Settings::load(&dir);
                if let Some(err) = err {
                    tracing::warn!("settings.json: {err}");
                } else {
                    if let Ok(paths) = Paths::new(None) {
                        crate::import::on_first_start(&paths, &mut settings);
                    }
                    crate::import::update_imported(&mut settings);
                }
                settings
            }
            None => Settings::in_memory(),
        };
        crate::sound::init(
            settings.get(&keys::SOUND_BACKEND),
            settings.get(&keys::SOUND_MINIAUDIO_KEEP_ENGINE_ALIVE),
        );
        // TwitchAccountManager::load: the current account from settings.
        if let Some(login) = legacy.account.as_deref() {
            accounts::migrate_single_account(&mut settings, login);
        }
        let account = accounts::from_env().or_else(|| accounts::load_current(&settings));
        crate::account_check::init(&runtime, http.clone());
        crate::account_check::set_account(account.as_ref().map_or("", |a| a.user_id.as_str()));

        let (client, events) =
            start_client(&runtime, &repaint, account.as_ref(), read_mode(&settings));
        let helix = chatterino_helix::Helix::new(http.clone());
        update_helix(&helix, account.as_ref());
        let mut emotes = EmoteLoader::new(runtime.clone(), http.clone(), repaint.clone());
        emotes.set_auth(account.as_ref().and_then(helix_auth));
        emotes.init_providers(crate::emotes::EmoteProviders::from_settings(&settings));
        emotes.load_globals();

        let youtube =
            crate::youtube::YouTubeChats::new(runtime.clone(), http.clone(), repaint.clone());
        let kick = crate::kick::KickChats::new(runtime.clone(), http.clone(), repaint.clone());
        let mut services = TwitchServices::new(
            runtime.clone(),
            http,
            helix.clone(),
            repaint.clone(),
            &settings,
        );
        services.set_account(
            account.as_ref().map_or("", |a| a.user_id.as_str()),
            account.as_ref().map_or("", |a| a.login.as_str()),
        );

        let mut ids = Ids::default();
        let layout_path = settings_dir().map(|d| d.join(WINDOW_LAYOUT_FILENAME));
        let mut layout = load_layout(layout_path.as_ref(), legacy, &mut ids);
        {
            let window = layout.main_window_mut();
            for channel in extra_channels {
                let mut tree = SplitTree::default();
                tree.insert(Split::chat(ids.next_id(), channel), None, Direction::Right);
                window.tabs.push(Tab::new(tree));
            }
            if window.tabs.is_empty() {
                window.tabs.push(Tab::new(SplitTree::default()));
            }
            if !window.tabs.iter().any(|t| t.selected) {
                window.tabs[0].selected = true;
            }
        }
        // Popup windows from the saved layout get a tab too.
        layout.ensure_tabs();

        let browser = crate::browser::BrowserExtension::start(&runtime, &repaint, &settings);
        let logger = chatterino_core::logging::Logger::new(log_settings(&settings));
        let mut state = ChatState::default();
        state.status = "Connecting...".to_owned();
        state.paints = emotes.badges.paints.clone();
        state.set_logger(Some(logger.clone()));
        let youtube_account =
            YouTubeAccount::load(runtime.clone(), repaint.clone(), settings_dir().as_deref());
        let youtube_actions =
            YouTubeActions::load(runtime.clone(), repaint.clone(), settings_dir().as_deref());
        let kick_account =
            KickAccount::load(runtime.clone(), repaint.clone(), settings_dir().as_deref());
        let kick_actions = KickActions::new(runtime.clone(), repaint.clone());
        Self {
            runtime,
            repaint,
            client,
            events,
            token_checks: channel(),
            next_token_check: Instant::now() + Duration::from_secs(3),
            token_warned: false,
            account,
            state,
            limiter: SendLimiter::default(),
            emotes,
            settings,
            helix,
            services,
            logger,
            applied_logging_generation: None,
            applied_autorun: None,
            layout,
            ids,
            user_data: settings_dir()
                .map(|d| UserDataStore::load(d.join(crate::import::USER_DATA)))
                .unwrap_or_default(),
            layout_file: LayoutFile {
                path: layout_path,
                ..LayoutFile::default()
            },
            youtube,
            kick,
            browser,
            youtube_account,
            youtube_actions,
            kick_account,
            kick_actions,
            names: Default::default(),
        }
    }

    /// Reconnects as `account`, or anonymously, and joins the open
    /// channels again.
    pub fn switch_account(&mut self, account: Option<Account>) {
        self.emotes.set_auth(account.as_ref().and_then(helix_auth));
        update_helix(&self.helix, account.as_ref());
        self.services.set_account(
            account.as_ref().map_or("", |a| a.user_id.as_str()),
            account.as_ref().map_or("", |a| a.login.as_str()),
        );
        crate::account_check::set_account(account.as_ref().map_or("", |a| a.user_id.as_str()));
        self.account = account;
        self.next_token_check = Instant::now();
        self.reconnect();
    }

    /// `TwitchChannel::reconnect` → `TwitchIrcServer::connect`: a fresh
    /// connection that joins every channel again.
    pub fn reconnect(&mut self) {
        self.client.shutdown();
        let read_mode = read_mode(&self.settings);
        let (client, events) = start_client(
            &self.runtime,
            &self.repaint,
            self.account.as_ref(),
            read_mode,
        );
        self.client = client;
        self.events = events;
        self.state.connected = false;
        self.state.status = "Connecting...".to_owned();
        for channel in self.state.channels.iter().filter(|c| c.is_twitch()) {
            let _ = self.client.join(&channel.name);
        }
    }

    /// Joins the channels of the layout's splits and of `extra` (splits
    /// that are shown but in no tab: an overlay stays open after its split
    /// closes), and leaves the others, like `TwitchIrcServer` does as channels are
    /// created and released.
    pub fn sync_channels<'a>(&mut self, extra: impl Iterator<Item = &'a Split>) {
        let wanted: HashSet<String> = self
            .layout
            .windows
            .iter()
            .flat_map(|w| &w.tabs)
            .flat_map(|t| t.splits.splits())
            .flat_map(split_channels)
            .chain(extra.flat_map(split_channels))
            .collect();
        let mut i = 0;
        while i < self.state.channels.len() {
            if wanted.contains(&self.state.channels[i].name) {
                i += 1;
            } else if let Some(channel) = self.state.close(i)
                && channel.is_twitch()
            {
                let _ = self.client.part(&channel.name);
            }
        }
        for name in &wanted {
            if self.state.channel(name).is_none() {
                let opened = self.state.open(name);
                self.emotes.channel_opened(name);
                if self.state.channels[opened].is_twitch() {
                    let _ = self.client.join(name);
                }
            }
        }
        self.youtube.sync(&mut self.state);
        self.kick.sync(&mut self.state);
    }

    /// `Split::updateInputPlaceholder`: what the empty input box of the
    /// chat `key` says, with Technorino's channel name. In a merged `split`
    /// that is its context, and the site is named if there are several.
    pub fn input_placeholder(&self, key: &str, split: &Split) -> Placeholder {
        let (platform, name) = split_key(key);
        let merged = split.kind == "multi";
        let site = if crate::merged::mixes_sites(split) {
            format!(" on {}", platform.name())
        } else {
            String::new()
        };
        let text = match (platform, &self.account) {
            (Platform::YouTube, _) => return self.youtube_placeholder(key, merged, &site),
            (Platform::Kick, _) => return self.kick_placeholder(key, merged, &site),
            _ if merged => format!("Send message in {name}{site}..."),
            (_, Some(account)) => format!("Send message as {} in {name}...", account.login),
            (_, None) => "Log in to send messages...".to_owned(),
        };
        Placeholder { text, link: None }
    }

    /// The hint in the input box of a reply thread in the chat `key`
    /// (`ReplyThreadPopup::updateInputUI`).
    pub fn reply_placeholder(&self, key: &str) -> String {
        let (name, hint) = if Platform::of(key) == Platform::Kick {
            let account = &self.kick_account;
            (account.me().map(|me| &me.name), account.read_only_hint())
        } else {
            (self.account.as_ref().map(|a| &a.login), None)
        };
        match (hint, name) {
            (Some(hint), _) => hint.to_owned(),
            (None, Some(name)) => format!("Reply as {name}..."),
            (None, None) => "Log in to send messages...".to_owned(),
        }
    }

    /// `sendMessage`, or `sendReply` when `reply_to` is a message id: the
    /// same checks, then the message goes out with `reply-parent-msg-id`.
    pub fn send_reply(&mut self, channel_name: &str, message: &str, reply_to: Option<&str>) {
        let Some(channel) = self.state.channel_mut(channel_name) else {
            return;
        };
        if channel.is_special() {
            // CommandController::execCommand: nothing but commands can be
            // typed in the whispers channel.
            if channel.name == WHISPERS_CHANNEL && !message.trim().is_empty() {
                channel.push(Message::system("Use /w <username> <message> to whisper"));
            }
            return;
        }
        if channel.platform() == Platform::YouTube {
            self.send_to_youtube(channel_name, message, reply_to);
            return;
        }
        if channel.platform() == Platform::Kick {
            self.send_to_kick(channel_name, message, reply_to);
            return;
        }
        let Some(login) = self.account.as_ref().map(|a| &a.login) else {
            if !message.is_empty() {
                channel.push(Message::system(
                    "You need to log in to send messages. Use \"Log in\" at the top right.",
                ));
            }
            return;
        };
        let high_rate_limit = channel.has_high_rate_limit(login);
        let text = prepare_message(
            message,
            &channel.last_sent_message,
            high_rate_limit,
            self.settings.get(&keys::ALLOW_DUPLICATE_MESSAGES),
        );
        if text.is_empty() {
            return;
        }
        match self.limiter.check(high_rate_limit, Instant::now()) {
            Ok(()) => {}
            Err(SendRefused::Show(warning)) => {
                channel.push(Message::system(warning));
                return;
            }
            Err(SendRefused::Quiet) => return,
        }
        // `Settings::shouldSendHelixChat`: "Chat send protocol: Helix".
        let helix_room = chatterino_settings::should_send_helix_chat(&self.settings)
            .then(|| channel.room_state.room_id.clone())
            .flatten();
        let sent = match reply_to {
            _ if helix_room.is_some() => {
                let (helix, me) = (
                    self.helix.clone(),
                    self.account.as_ref().map(|a| a.user_id.clone()),
                );
                let (room, parent, body) = (
                    helix_room.unwrap_or_default(),
                    reply_to.map(str::to_owned),
                    text.clone(),
                );
                if let Some(me) = me {
                    self.services
                        .spawn_command_message(channel.name.clone(), async move {
                            match helix
                                .send_chat_message(&room, &me, &body, false, parent.as_deref())
                                .await
                            {
                                Ok(sent) if sent.is_sent => None,
                                Ok(sent) => Some(chatterino_core::Message::system(
                                    &sent
                                        .drop_reason
                                        .map(|r| r.message)
                                        .unwrap_or_else(|| "Your message was not sent.".to_owned()),
                                )),
                                Err(error) => Some(chatterino_core::Message::system(&format!(
                                    "Failed to send message: {}",
                                    error.message
                                ))),
                            }
                        });
                }
                Ok(())
            }
            Some(parent) => self.client.reply(&channel.name, parent, &text),
            // Technorino's `fakeWebChat`.
            None if self.settings.get(&keys::FAKE_WEB_CHAT) => {
                self.client.send_message_as_webchat(&channel.name, &text)
            }
            None => self.client.send_message(&channel.name, &text),
        };
        // sendMessage (not sendReply) reports our activity.
        if reply_to.is_none() {
            self.services
                .on_message_sent(channel.room_state.room_id.as_deref(), &self.settings);
        }
        match sent {
            Ok(()) => channel.last_sent_message = text,
            Err(err) => channel.push(Message::system(&format!("Could not send: {err}"))),
        }
    }

    /// Hands the chat state the settings it parses messages with:
    /// highlights, ignores, whispers, scrollback and the like. Call when
    /// the settings or streamer mode change
    /// (`HighlightController::rebuildChecks`; ignores are read from the
    /// settings for every message).
    pub fn apply_chat_settings(&mut self) {
        let s = &self.settings;
        chatterino_providers::seventv::set_allow_avif(s.get(&keys::ALLOW_AVIF_IMAGES));
        // `Emojis::loadEmojiSet`: the image set for emojis in new messages.
        if let Some(style) =
            chatterino_core::emoji::Style::from_name(s.get(&keys::EMOJI_SET).name())
        {
            chatterino_core::emoji::set_style(style);
        }
        let mut highlights = HighlightSettings::from_values(
            s.get_raw(HighlightSettings::HIGHLIGHTS_PATH),
            s.get_raw(HighlightSettings::BLACKLIST_PATH),
        );
        // "Block domain highlights" (Moltorino).
        let domain = s.get(&keys::YOUR_DOMAIN);
        if s.get(&keys::BLOCK_DOMAIN_HIGHLIGHTS) && !domain.trim().is_empty() {
            highlights.block_domain = Some(domain);
        }
        self.state.set_highlight_settings(highlights);
        let old = self.state.ignores();
        self.state.set_ignores(IgnoreSettings {
            phrases: s.get_serde(keys::IGNORED_MESSAGES),
            enable_twitch_blocked_users: s.get(&keys::ENABLE_TWITCH_BLOCKED_USERS),
            show_blocked_users_messages: ShowBlockedUsersMessages::from_setting(i64::from(
                s.get(&keys::SHOW_BLOCKED_USERS_MESSAGES),
            )),
            blocked_user_ids: old.blocked_user_ids.clone(),
            blocked_user_logins: old.blocked_user_logins.clone(),
            hidden_users: s
                .get_serde::<Vec<String>>(keys::HIDDEN_USERS)
                .into_iter()
                .map(|u| u.to_lowercase())
                .collect(),
        });
        // IrcMessageHandler: `streamerModeSuppressInlineWhispers`.
        self.state.inline_whispers = s.get(&keys::INLINE_WHISPERS)
            && !crate::streamer_mode::hides(s, &keys::STREAMER_MODE_SUPPRESS_INLINE_WHISPERS);
        self.services.set_notify_options(notify_options(s));
        self.state
            .set_find_all_usernames(s.get(&keys::FIND_ALL_USERNAMES));
        self.state.set_channel_links(s.get(&keys::CHANNEL_LINKS));
        self.state.set_abnormal_nonces(
            s.get(&keys::CLIENT_DETECTION) && s.get(&keys::ABNORMAL_NONCE_DETECTION),
        );
        self.state.set_markdown(s.get(&keys::MARKDOWN_PARSING));
        self.state.set_stack_bits(s.get(&keys::STACK_BITS));
        self.names.update(s);
        self.state.activity_options = crate::activity::options(s);
        self.state
            .set_scrollback_limit(s.get(&keys::SCROLLBACK_SPLIT_LIMIT).max(1) as usize);
        if let Ok(mut personal) = self.state.personal_emotes.write() {
            personal.set_enabled(s.get(&keys::ENABLE_SEVEN_TV_PERSONAL_EMOTES));
        }
    }

    /// Whether chat views hide connection lines right now.
    pub fn connection_hiding(&self) -> chatterino_core::connection_messages::ConnectionHiding {
        self.state.connections.hiding(
            self.settings.get(&keys::HIDE_CONNECTION_MESSAGES_AFTER),
            chrono::Local::now(),
        )
    }

    /// The options the chat state reads from the settings every frame.
    pub fn apply_frame_settings(&mut self) {
        let s = &self.settings;
        self.state.replies = chatterino_core::threads::ReplyOptions {
            strip_reply_mention: s.get(&keys::STRIP_REPLY_MENTION),
            hide_reply_context: s.get(&keys::HIDE_REPLY_CONTEXT),
            auto_sub_to_participated_threads: s.get(&keys::AUTO_SUB_TO_PARTICIPATED_THREADS),
        };
        self.state.moderation = moderation_options(s);
        self.state.similarity = similarity_options(s);
        self.state.membership = chatterino_core::membership::MembershipOptions {
            joins: s.get(&keys::SHOW_JOINS),
            parts: s.get(&keys::SHOW_PARTS),
        };
        // "Hide connection messages": wake up when the next line is due.
        if let Some(next) = self.state.connections.update(
            s.get(&keys::HIDE_CONNECTION_MESSAGES_AFTER),
            chrono::Local::now(),
        ) {
            self.repaint.request_repaint_after(next);
        }
        chatterino_core::color::set_colorize_nicknames(s.get(&keys::COLORIZE_NICKNAMES));
        chatterino_core::live::set_show_title_in_live_message(
            s.get(&keys::SHOW_TITLE_IN_LIVE_MESSAGE),
        );
        self.emotes.set_providers(
            crate::emotes::EmoteProviders::from_settings(s),
            &mut self.state,
        );
        // `Logging` and `LoggingChannel` listen to the `/logging` settings.
        let generation = s.generation();
        if self.applied_logging_generation != Some(generation) {
            self.applied_logging_generation = Some(generation);
            self.logger.set_settings(log_settings(s));
        }
        chatterino_core::shared_chat::set_always_show_badge(
            s.get(&keys::SHARED_CHAT_ALWAYS_SHOW_BADGE),
        );
        self.services
            .set_shared_chat_interval(s.get(&keys::SHARED_CHAT_SESSION_REFRESH_INTERVAL));
        crate::incognito::set_options(
            s.get(&keys::OPEN_LINKS_INCOGNITO),
            s.get(&keys::OPEN_STREAMS_INCOGNITO),
            s.get(&keys::SEARCH_INCOGNITO),
        );
        // `autorun`: the checkbox shows what Windows has, and changing it
        // changes Windows (`isRegisteredForStartup`).
        let autorun = s.get(&keys::AUTORUN);
        match self.applied_autorun {
            None => {
                let registered = crate::autorun::is_registered();
                self.applied_autorun = Some(registered);
                if registered != autorun {
                    self.settings.set(&keys::AUTORUN, registered);
                }
            }
            Some(applied) if applied != autorun => {
                // When Windows refuses, the checkbox goes back to what it has.
                let now = if crate::autorun::set_registered(autorun) {
                    autorun
                } else {
                    crate::autorun::is_registered()
                };
                self.applied_autorun = Some(now);
                if now != autorun {
                    self.settings.set(&keys::AUTORUN, now);
                }
            }
            Some(_) => {}
        }
    }

    /// Call when the app closes: the logs get their closing lines, and what
    /// is under way with a login is finished.
    pub fn shutdown(&mut self) {
        shut_down_youtube(&mut self.youtube_actions, &mut self.youtube_account);
        self.logger.shutdown();
        // Needs the login, which may be left after that.
        self.kick_actions.shutdown();
        self.kick_account.shutdown();
    }

    /// Applies what arrived from Twitch and the background services since
    /// the last call. Call once per frame, before drawing.
    pub fn pump(&mut self) -> Pumped {
        let mut pumped = Pumped::default();
        while let Ok(event) = self.events.try_recv() {
            pumped.events += 1;
            if let ClientEvent::AuthFailed { .. } = &event {
                pumped.auth_failed = true;
            }
            // TwitchChannel::roomIdChanged: load the channel's emotes.
            if let ClientEvent::Event(TwitchEvent::RoomState(room)) = &event
                && let Some(room_id) = &room.room_id
            {
                self.emotes.load_channel(&room.channel, room_id);
            }
            self.services
                .on_event(&event, &mut self.state, &self.settings);
            self.state.apply(&event);
        }
        self.youtube_account.poll();
        self.sync_youtube_login();
        self.kick_account.poll();
        self.sync_kick_login();
        pumped.events += self.youtube.poll(&mut self.state, &self.settings);
        pumped.events += self.apply_youtube_outcomes();
        pumped.events += self
            .kick
            .poll(&mut self.state, &self.settings, &mut self.emotes);
        pumped.events += self.apply_kick_outcomes();
        self.services
            .poll(&mut self.state, &moderation_options(&self.settings));
        if let Some(wait) = self.state.flush_membership(Instant::now()) {
            self.repaint.request_repaint_after(wait);
        }
        if let Some(wait) = self.layout_file.poll(&self.layout, Instant::now()) {
            self.repaint.request_repaint_after(wait);
        }
        pumped
    }

    /// Validates the token every hour, as Twitch asks apps to, and warns
    /// in every channel, once per run, when it is about to expire.
    pub fn check_token(&mut self) -> Option<TokenNotice> {
        const HOUR: Duration = Duration::from_secs(3600);
        const WARN_DAYS: u64 = 7;
        if Instant::now() >= self.next_token_check {
            self.next_token_check = Instant::now() + HOUR;
            if let Some(account) = &self.account {
                let (login, token) = (account.login.clone(), account.token.clone());
                let (tx, repaint) = (self.token_checks.0.clone(), self.repaint.clone());
                self.runtime.spawn(async move {
                    let result = chatterino_twitch::validate_token(&token).await;
                    if let Ok(info) = &result {
                        crate::account_check::set_account(&info.user_id);
                    }
                    let _ = tx.send((login, TokenStatus::from_result(&result)));
                    repaint.request_repaint();
                });
            }
        }
        self.repaint.request_repaint_after(
            self.next_token_check
                .saturating_duration_since(Instant::now()),
        );
        let mut notice = None;
        while let Ok((login, status)) = self.token_checks.1.try_recv() {
            if self.account.as_ref().is_none_or(|a| a.login != login) {
                continue;
            }
            match status {
                TokenStatus::Expired => notice = Some(TokenNotice::Expired),
                other => {
                    if let Some(days) = other.days_left_within(WARN_DAYS) {
                        // Once per run; the hourly check would repeat it.
                        if !std::mem::replace(&mut self.token_warned, true) {
                            let text = format!(
                                "Your login token expires in {days} day(s). Log in again from the account menu to keep using Twitch features."
                            );
                            for channel in self.state.channels.iter_mut().filter(|c| c.is_twitch())
                            {
                                channel.push(Message::system(&text));
                            }
                        }
                    }
                }
            }
        }
        notice
    }

    /// Forgets the colors of tab groups that ended. Called before a group
    /// can start, as it may get the name of an ended one.
    pub fn forget_ended_group_colors(&mut self) {
        crate::tab_group_colors::forget_ended(&mut self.settings, &self.layout.windows);
    }

    /// Renames a window's tab group and gives its color the new name.
    /// Returns whether that changed anything.
    pub fn rename_tab_group(&mut self, window: WindowUid, from: &str, to: &str) -> bool {
        self.forget_ended_group_colors();
        let Some(index) = self.layout.index_of(window) else {
            return false;
        };
        let windows = &mut self.layout.windows;
        if !tab_groups::rename_group(&mut windows[index].tabs, from, to) {
            return false;
        }
        crate::tab_group_colors::rename(&mut self.settings, from, to, windows);
        true
    }

    /// `WindowManager::save`, whenever the layout changed, and when the app
    /// closes.
    pub fn save_layout(&mut self) {
        self.layout_file.save(&self.layout);
    }

    /// `WindowManager::queueSave`, when only another tab was selected: saves
    /// a little later, once for many switches. [`Self::pump`] does it.
    pub fn save_layout_soon(&mut self) {
        self.layout_file.save_at = Some(Instant::now() + SAVE_SOON);
        self.repaint.request_repaint_after(SAVE_SOON);
    }
}

/// How long after the last tab switch the layout is saved.
const SAVE_SOON: Duration = Duration::from_secs(5);

/// The file the layout is saved in.
#[derive(Default)]
struct LayoutFile {
    path: Option<PathBuf>,
    /// What was last written there.
    saved: String,
    /// When to save next, if nothing else saves it before.
    save_at: Option<Instant>,
}

impl LayoutFile {
    fn save(&mut self, layout: &WindowLayout) {
        self.save_at = None;
        let Some(path) = &self.path else {
            return;
        };
        let json = layout.to_json();
        if json == self.saved {
            return;
        }
        if let Err(err) = write_layout(path, &json) {
            tracing::warn!(path = %path.display(), %err, "could not save the window layout");
            return;
        }
        self.saved = json;
    }

    /// Saves if it is time to. Returns how long that still takes.
    fn poll(&mut self, layout: &WindowLayout, now: Instant) -> Option<Duration> {
        let wait = self.save_at?.saturating_duration_since(now);
        if wait.is_zero() {
            self.save(layout);
            return None;
        }
        Some(wait)
    }
}

/// The channels a split is joined to.
fn split_channels(split: &Split) -> impl Iterator<Item = String> {
    // A multi-channel split joins each of its channels.
    let multi = split.multi.iter().filter(|_| split.kind == "multi");
    split
        .chat_channel()
        .map(Channel::normalize_name)
        .into_iter()
        .chain(multi.flat_map(|m| m.children.iter().cloned()))
}

/// Where our settings live: `Paths::settingsDirectory` under our own
/// data folder (`Rusterino`), named apart from a real Chatterino
/// install so the two never overwrite each other.
pub fn settings_dir() -> Option<PathBuf> {
    Paths::new(None).ok().map(|p| p.settings)
}

/// Copies `settings.json` from the folder the first Rust builds used, once,
/// so settings made there aren't lost.
fn carry_over_settings_file(dir: &Path, old_dir: Option<&Path>) {
    let new = dir.join(chatterino_settings::FILE_NAME);
    if new.exists() {
        return;
    }
    if let Some(old) = old_dir.map(|d| d.join(chatterino_settings::FILE_NAME))
        && old.exists()
    {
        let copied =
            std::fs::read_to_string(&old).and_then(|text| files::save(&new, &text, |_| false));
        if let Err(err) = copied {
            tracing::warn!(%err, "could not copy the old settings.json");
        }
    }
}

/// A real Chatterino install's `window-layout.json`, to bring its tabs
/// over on first run. Only read, never written.
fn chatterino_layout_path() -> Option<PathBuf> {
    Paths::cpp_root().map(|r| r.join("Settings").join(WINDOW_LAYOUT_FILENAME))
}

/// Our layout file; else, on first run, a Chatterino install's; else the
/// tabs saved before splits existed (one split per tab).
fn load_layout(path: Option<&PathBuf>, legacy: &Legacy, ids: &mut Ids) -> WindowLayout {
    match path.map(|p| files::load(p, |text| WindowLayout::parse(text, ids))) {
        Some(Loaded::Found(layout)) => return layout,
        // Not a first run, so not another app's tabs either.
        Some(Loaded::Damaged(_)) => return tabs_from_before_splits(&Legacy::default(), ids),
        Some(Loaded::Missing) | None => {}
    }
    let mut read = |p: &PathBuf| -> Option<WindowLayout> {
        let text = std::fs::read_to_string(p).ok()?;
        match WindowLayout::parse(&text, ids) {
            Ok(layout) => Some(layout),
            Err(err) => {
                tracing::warn!(path = %p.display(), %err, "could not read window layout");
                None
            }
        }
    };
    let old = legacy
        .settings_dir
        .as_ref()
        .map(|d| d.join(WINDOW_LAYOUT_FILENAME));
    if let Some(layout) = old.as_ref().and_then(&mut read) {
        return layout;
    }
    if let Some(layout) = chatterino_layout_path().as_ref().and_then(read) {
        tracing::info!("imported tabs from Chatterino's window-layout.json");
        return layout;
    }
    tabs_from_before_splits(legacy, ids)
}

/// One tab per channel.
fn tabs_from_before_splits(legacy: &Legacy, ids: &mut Ids) -> WindowLayout {
    let tabs = legacy
        .channels
        .iter()
        .enumerate()
        .map(|(i, channel)| {
            let mut tree = SplitTree::default();
            tree.insert(Split::chat(ids.next_id(), channel), None, Direction::Right);
            let mut tab = Tab::new(tree);
            tab.selected = i == legacy.selected;
            tab
        })
        .collect();
    WindowLayout {
        windows: vec![Window::main(tabs)],
    }
}

/// Writes the layout; the old one becomes a backup, of which there are nine
/// (`WindowManager::save`), unless only the selected tabs differ.
fn write_layout(path: &Path, json: &str) -> std::io::Result<()> {
    files::save_over(path, json, |old| {
        if WindowLayout::parse(old, &mut Ids::default()).is_err() {
            Old::KeepAside
        } else if without_selection(old) == without_selection(json) {
            Old::Drop
        } else {
            Old::BackUp
        }
    })
}

/// What a layout file says apart from which tabs are selected.
fn without_selection(json: &str) -> Option<serde_json::Value> {
    let mut layout: serde_json::Value = serde_json::from_str(json).ok()?;
    for window in layout.get_mut("windows")?.as_array_mut()? {
        let tabs = window.get_mut("tabs").and_then(|tabs| tabs.as_array_mut());
        for tab in tabs.into_iter().flatten() {
            if let Some(tab) = tab.as_object_mut() {
                tab.remove("selected");
            }
        }
    }
    Some(layout)
}

/// Helix calls need the client ID the token was made for.
/// `Helix::update` with the account's client ID and token; anonymous
/// clears them.
fn update_helix(helix: &chatterino_helix::Helix, account: Option<&Account>) {
    match account {
        Some(a) => helix.update(&a.client_id, &a.token),
        None => helix.update("", ""),
    }
}

pub fn helix_auth(account: &Account) -> Option<HelixAuth> {
    (!account.client_id.is_empty()).then(|| HelixAuth {
        client_id: account.client_id.clone(),
        token: account.token.clone(),
    })
}

/// chatterino7's `twitchReadConnectionMode`, read when a client starts.
fn read_mode(settings: &Settings) -> ReadMode {
    use chatterino_settings::enums::TwitchReadConnectionMode as Mode;
    match settings.get(&keys::TWITCH_READ_CONNECTION_MODE) {
        Mode::Authenticated => ReadMode::Authenticated,
        Mode::Anonymous => ReadMode::Anonymous,
        Mode::AnonymousParallel => ReadMode::AnonymousParallel,
    }
}

/// Connects a new client and forwards its events to the UI thread.
fn start_client(
    runtime: &Handle,
    repaint: &Repaint,
    account: Option<&Account>,
    read_mode: ReadMode,
) -> (TwitchClient, Receiver<ClientEvent>) {
    let credentials = match account {
        Some(a) => Credentials::OAuth {
            login: a.login.clone(),
            token: a.token.clone(),
        },
        None => Credentials::Anonymous,
    };
    let mut config = ClientConfig {
        credentials,
        read_mode,
        ..ClientConfig::default()
    };
    if let Ok(url) = std::env::var("CHATTERINO_IRC_URL") {
        config.url = url;
    }
    let _guard = runtime.enter();
    let (client, mut events) = TwitchClient::connect(config);
    let (tx, rx) = channel();
    let repaint = repaint.clone();
    runtime.spawn(async move {
        while let Some(event) = events.recv().await {
            // Not at once: a frame per message would draw busy channels
            // as fast as the display allows. And what happens in a tab
            // that isn't shown changes little on screen (a tab's color).
            let wait = hidden_tab_channel(&event).map_or(CHAT_WAKE, |c| chat_wake(&repaint, c));
            if tx.send(event).is_err() {
                break;
            }
            repaint.request_repaint_after(wait);
        }
    });
    (client, rx)
}

/// `timeoutStackStyle`, `hideDeletionActions` and
/// `deletedMessageLengthLimit`, for the chat state.
pub fn moderation_options(settings: &Settings) -> chatterino_core::moderation::ModerationOptions {
    use chatterino_core::moderation::TimeoutStackStyle as Core;
    use chatterino_settings::enums::TimeoutStackStyle as Setting;
    chatterino_core::moderation::ModerationOptions {
        stack_style: match settings.get(&keys::TIMEOUT_STACK_STYLE) {
            Setting::StackHard => Core::StackHard,
            Setting::DontStackBeyondUserMessage => Core::DontStackBeyondUserMessage,
            Setting::DontStack => Core::DontStack,
        },
        show_deletions: !settings.get(&keys::HIDE_DELETION_ACTIONS),
        deleted_message_length_limit: usize::try_from(
            settings.get(&keys::DELETED_MESSAGE_LENGTH_LIMIT),
        )
        .unwrap_or(0),
        hide_blocked_term_text: crate::streamer_mode::hides(
            settings,
            &keys::STREAMER_MODE_HIDE_BLOCKED_TERM_TEXT,
        ),
    }
}

/// `ChannelLog`: an entry of `/logging/channels`.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoggedChannel {
    #[serde(default)]
    channel_name: String,
}

/// Where the chat logs go: `/logging/customPath`, else
/// `getPaths().messageLogDirectory`.
pub fn logs_dir(settings: &Settings) -> Option<PathBuf> {
    let custom = settings.get(&keys::LOG_PATH);
    if custom.is_empty() {
        Paths::new(None).ok().map(|p| p.logs)
    } else {
        Some(PathBuf::from(custom))
    }
}

/// The `/logging` settings, and the reply options the log lines depend on.
fn log_settings(settings: &Settings) -> chatterino_core::logging::LogSettings {
    let listed: Vec<LoggedChannel> = settings.get_serde(keys::LOGGED_CHANNELS);
    chatterino_core::logging::LogSettings {
        enabled: settings.get(&keys::ENABLE_LOGGING),
        only_listed: settings.get(&keys::ONLY_LOG_LISTED_CHANNELS),
        listed: listed
            .into_iter()
            .map(|c| c.channel_name.to_lowercase())
            .collect(),
        separate_stream_logs: settings.get(&keys::SEPARATELY_STORE_STREAM_LOGS),
        timestamp_format: settings.get(&keys::LOG_TIMESTAMP_FORMAT),
        use_twitch_timestamps: settings.get(&keys::TRY_USE_TWITCH_TIMESTAMPS),
        base_dir: logs_dir(settings).unwrap_or_default(),
        strip_reply_mention: settings.get(&keys::STRIP_REPLY_MENTION),
        hide_reply_context: settings.get(&keys::HIDE_REPLY_CONTEXT),
    }
}

/// `/notifications/twitch`: the channels to notify about going live.
pub const NOTIFIED_CHANNELS: &str = "/notifications/twitch";

/// What `notifyTwitchChannelLive` looks at.
fn notify_options(settings: &Settings) -> chatterino_core::notifications::NotifyOptions {
    chatterino_core::notifications::NotifyOptions {
        channels: settings.get_serde::<Vec<String>>(NOTIFIED_CHANNELS),
        suppress_initial: settings.get(&keys::SUPPRESS_INITIAL_LIVE_NOTIFICATION),
        suppress_all: crate::streamer_mode::hides(
            settings,
            &keys::STREAMER_MODE_SUPPRESS_LIVE_NOTIFICATIONS,
        ),
        // Toasts are for Windows (`Toasts::isEnabled`).
        toast: cfg!(windows) && settings.get(&keys::NOTIFICATION_TOAST),
        play_sound: settings.get(&keys::NOTIFICATION_PLAY_SOUND),
        flash_taskbar: settings.get(&keys::NOTIFICATION_FLASH_TASKBAR),
        on_any_channel: settings.get(&keys::NOTIFICATION_ON_ANY_CHANNEL),
    }
}

/// The `similarity/*` settings, for the chat state.
fn similarity_options(settings: &Settings) -> chatterino_core::similarity::SimilarityOptions {
    chatterino_core::similarity::SimilarityOptions {
        enabled: settings.get(&keys::SIMILARITY_ENABLED),
        color_disabled: settings.get(&keys::COLOR_SIMILAR_DISABLED),
        by_same_user: settings.get(&keys::HIDE_SIMILAR_BY_SAME_USER),
        hide_myself: settings.get(&keys::HIDE_SIMILAR_MYSELF),
        shown_trigger_highlights: settings.get(&keys::SHOWN_SIMILAR_TRIGGER_HIGHLIGHTS),
        hide: settings.get(&keys::HIDE_SIMILAR),
        percentage: settings.get(&keys::SIMILARITY_PERCENTAGE),
        max_delay: settings.get(&keys::HIDE_SIMILAR_MAX_DELAY),
        max_messages: settings.get(&keys::HIDE_SIMILAR_MAX_MESSAGES_TO_CHECK),
    }
}

/// Finishes what is under way on YouTube, and saves what it cost.
pub(crate) fn shut_down_youtube(actions: &mut YouTubeActions, account: &mut YouTubeAccount) {
    actions.shutdown();
    // The answers that came in the meantime are in the count now.
    account.poll();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_tabs_become_one_split_each() {
        let legacy = Legacy {
            channels: vec!["a".into(), "b".into()],
            selected: 1,
            ..Legacy::default()
        };
        let path = PathBuf::from("/nonexistent/window-layout.json");
        let layout = load_layout(Some(&path), &legacy, &mut Ids::default());
        let tabs = &layout.windows[0].tabs;
        // Unless a real Chatterino layout exists on this machine.
        if tabs.len() == 2 && tabs[0].title() == "a" {
            assert!(tabs[1].selected);
            assert_eq!(tabs[1].title(), "b");
        }
    }

    #[test]
    fn tab_switches_are_saved_later_and_fill_no_backups() {
        let dir = std::env::temp_dir().join(format!("layout-soon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(WINDOW_LAYOUT_FILENAME);
        let mut file = LayoutFile {
            path: Some(path.clone()),
            ..LayoutFile::default()
        };
        let layout = |channels: &[&str], selected| {
            let legacy = Legacy {
                channels: channels.iter().map(|&c| c.to_owned()).collect(),
                selected,
                ..Legacy::default()
            };
            tabs_from_before_splits(&legacy, &mut Ids::default())
        };
        let selected = || {
            let text = std::fs::read_to_string(&path).unwrap();
            let layout = WindowLayout::parse(&text, &mut Ids::default()).unwrap();
            layout.windows[0].tabs.iter().position(|t| t.selected)
        };
        let backups = || std::fs::read_dir(&dir).unwrap().count() - 1;
        file.save(&layout(&["one"], 0));
        file.save(&layout(&["one", "two"], 0));
        assert_eq!((selected(), backups()), (Some(0), 1));

        let now = Instant::now();
        let switched = layout(&["one", "two"], 1);
        assert_eq!(file.poll(&switched, now), None, "nothing to do");
        file.save_at = Some(now + SAVE_SOON);
        let early = now + SAVE_SOON / 2;
        assert_eq!(file.poll(&switched, early), Some(SAVE_SOON / 2));
        assert_eq!(selected(), Some(0));
        assert_eq!(file.poll(&switched, now + SAVE_SOON), None);
        assert_eq!((selected(), backups()), (Some(1), 1));

        // Any other save takes it along, and it isn't due any more.
        file.save_at = Some(now + SAVE_SOON);
        file.save(&layout(&["one", "two"], 0));
        assert_eq!((selected(), backups(), file.save_at), (Some(0), 1, None));

        // One that changes more has its backup, whatever was selected.
        file.save(&layout(&["one", "three"], 1));
        assert_eq!((selected(), backups()), (Some(1), 2));
        // So has a file with something in it that this app doesn't know.
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replacen('{', "{\"more\": 1,", 1)).unwrap();
        file.save(&layout(&["one", "three"], 0));
        assert_eq!((selected(), backups()), (Some(0), 3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_layout_is_kept_and_its_backup_opened() {
        let dir = std::env::temp_dir().join(format!("layout-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(WINDOW_LAYOUT_FILENAME);
        // The tabs of another app, which only stand in on a first start.
        let old = dir.join("old");
        std::fs::create_dir_all(&old).unwrap();
        let layout = |channel: &str| {
            let legacy = Legacy {
                channels: vec![channel.to_owned()],
                ..Legacy::default()
            };
            tabs_from_before_splits(&legacy, &mut Ids::default())
        };
        std::fs::write(old.join(WINDOW_LAYOUT_FILENAME), layout("old").to_json()).unwrap();
        let legacy = Legacy {
            settings_dir: Some(old),
            ..Legacy::default()
        };
        let titles = |path: &PathBuf| -> Vec<String> {
            let layout = load_layout(Some(path), &legacy, &mut Ids::default());
            let tabs = layout.windows.iter().flat_map(|w| &w.tabs);
            tabs.map(Tab::title).collect()
        };
        assert_eq!(titles(&path), ["old"], "a first start");

        // Without a backup it starts empty, and nothing is lost by saving.
        std::fs::write(&path, "{\"windows\":[").unwrap();
        assert!(titles(&path).is_empty());
        write_layout(&path, &layout("one").to_json()).unwrap();
        let aside = dir.join("window-layout.unreadable.json");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{\"windows\":[");
        write_layout(&path, &layout("two").to_json()).unwrap();
        assert_eq!(titles(&path), ["two"]);

        // With one, that opens.
        std::fs::write(&path, "\0\0\0").unwrap();
        assert_eq!(titles(&path), ["one"]);
        assert_eq!(titles(&path), ["one"], "and stays");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
