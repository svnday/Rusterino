//! Background Twitch services: live status polling, recent-messages
//! history, and BetterTTV/7TV live emote updates.
//!
//! Ported from `controllers/twitch/LiveController.cpp` (poll every 30 s,
//! new channels within 1 s, 100 per request), `TwitchChannel::roomIdChanged`
//! / `setRoomId` (history, live status, `joinBttvChannel`,
//! `listenSevenTVCosmetics`), `TwitchIrcServer::initEventAPIs` (routing
//! live updates to channels) and `recentmessages::load`.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chatterino_core::ChatState;
use chatterino_core::moderation::ModerationOptions;
use chatterino_core::recent_messages::{self, HistoryRequest};
use chatterino_helix::{ChannelInfo, Helix, PinnedChatMessage, Stream};
use chatterino_liveupdates::{
    BttvLiveUpdates, SeventvEventApi, TwitchPubSub, bttv, seventv, twitch_pubsub,
};
use chatterino_providers::badges as third_party;
use chatterino_providers::seventv as seventv_emotes;
use chatterino_providers::{EmoteMap, bttv as bttv_emotes};
use chatterino_settings::{Settings, keys};
use chatterino_twitch::{ClientEvent, TwitchEvent};
use chrono::{Local, Utc};
use tokio::runtime::Handle;

/// `TwitchLiveController::REFRESH_INTERVAL`.
const REFRESH_INTERVAL: Duration = Duration::from_secs(30);
/// `IMMEDIATE_REQUEST_INTERVAL`.
const IMMEDIATE_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
/// `BATCH_SIZE`.
const BATCH_SIZE: usize = 100;
/// `updateBttvActivity`: at most one `broadcast_me` a minute per channel.
const BTTV_ACTIVITY_INTERVAL: Duration = Duration::from_secs(60);
/// `updateSevenTVActivity`: a minute after 7TV took our presence...
const SEVENTV_ACTIVITY_INTERVAL: Duration = Duration::from_secs(60);
/// ...and five while a request is out (or after one failed).
const SEVENTV_ACTIVITY_PENDING: Duration = Duration::from_secs(300);

/// `messageHistoryUrl` (empty: the default API), `twitchMessageHistoryLimit`
/// and `loadTwitchMessageHistoryOnConnect`.
struct HistorySettings {
    url: Option<String>,
    limit: usize,
    load: bool,
}

impl HistorySettings {
    fn from(settings: &Settings) -> Self {
        let url = settings.get(&keys::MESSAGE_HISTORY_URL);
        Self {
            url: (!url.trim().is_empty()).then_some(url),
            limit: usize::try_from(settings.get(&keys::TWITCH_MESSAGE_HISTORY_LIMIT))
                .unwrap_or(recent_messages::DEFAULT_LIMIT),
            load: settings.get(&keys::LOAD_TWITCH_MESSAGE_HISTORY_ON_CONNECT),
        }
    }
}

/// What a finished command asks the app to do, besides `addSystemMessage`.
pub enum CommandOutput {
    /// A system message in the channel the command ran in.
    System(String),
    /// A whisper that Helix accepted (`appendWhisperMessageWordsLocally`).
    SentWhisper {
        sender: String,
        target: String,
        target_login: String,
        text: String,
    },
    /// `TwitchAccount::blockUser` / `unblockUser`'s local bookkeeping.
    Blocked {
        id: String,
        login: String,
        blocked: bool,
    },
}

enum Update {
    /// A channel's shared chat session: its channels, or `None` when it
    /// has none (`refreshSharedChatSessionState`).
    SharedChat {
        channel: String,
        room_id: String,
        users: Option<Vec<chatterino_core::shared_chat::Participant>>,
    },
    /// A finished command's message, e.g. "Clip created!" with links.
    Message {
        channel: String,
        message: Box<chatterino_core::Message>,
    },
    /// A `/mods` or `/vips` result: `(display name, login)` pairs.
    UserList {
        channel: String,
        prefix: String,
        users: Vec<(String, String)>,
    },
    Streams {
        batch: Vec<String>,
        streams: Vec<Stream>,
    },
    Channels(Vec<ChannelInfo>),
    /// The live status of notified channels that aren't open
    /// (`fetchFakeChannels`).
    FakeStreams {
        batch: Vec<String>,
        streams: Vec<Stream>,
    },
    History {
        channel: String,
        reconnect: bool,
        result: Result<String, String>,
    },
    SeventvInfo {
        channel: String,
        info: seventv_emotes::ChannelInfo,
    },
    /// A channel's cheermotes (`refreshCheerEmotes`).
    Cheers {
        room_id: String,
        sets: chatterino_core::cheers::CheerSets,
    },
    EmoteSet {
        user_id: String,
        actor: String,
        result: Result<(EmoteMap, String), String>,
    },
    Bttv(bttv::Event),
    EventSub(chatterino_eventsub::Notification),
    Seventv(seventv::Event),
    /// Twitch PubSub's `pinned-chat-updates-v1`.
    PubSub(twitch_pubsub::Event),
    /// Forget what belonged to the previous account: its Twitch emotes and
    /// the users it whispered with (`TwitchAccount::whisperUsers_`).
    AccountChanged,
    /// A channel's follower emotes (`refreshTwitchChannelEmotes`); `None`
    /// when loading them failed.
    FollowerEmotes {
        for_user: String,
        room_id: String,
        emotes: Option<EmoteMap>,
    },
    /// The account's Twitch emotes and sets (`reloadEmotes`).
    OwnTwitchEmotes {
        for_user: String,
        emotes: chatterino_core::own_emotes::OwnTwitchEmotes,
    },
    /// The account's blocked users (`TwitchAccount::loadBlocks`),
    /// replacing the ones known.
    Blocks {
        for_user: String,
        blocks: Vec<chatterino_helix::Block>,
    },
    /// Our 7TV user (`loadSeventvUserID`), for the account `for_user`.
    OwnSeventvUser {
        for_user: String,
        user: Option<seventv_emotes::OwnUser>,
    },
    /// Our own personal emote set (`loadSeventvUserID`'s
    /// `loadPersonalEmotes`).
    OwnPersonalEmotes {
        for_user: String,
        emote_set_id: String,
        emotes: EmoteMap,
    },
    /// 7TV took our presence in this room (`updateTwitchPresence`'s
    /// success callback).
    SeventvPresenceSent {
        room_id: String,
    },
    /// A system message from a finished command (`addSystemMessage` in a
    /// Helix callback).
    SystemMessage {
        channel: String,
        text: String,
    },
    SentWhisper {
        sender: String,
        target: String,
        target_login: String,
        text: String,
    },
    Blocked {
        id: String,
        login: String,
        blocked: bool,
    },
    /// The answer to the `request`th `refreshPinnedMessage` of a channel.
    Pinned {
        channel: String,
        request: u64,
        pin: Option<PinnedChatMessage>,
    },
    /// `refreshPinnedMessage`, after we pinned or unpinned a message, so
    /// the banner doesn't wait for PubSub.
    RefreshPinned {
        channel: String,
    },
    /// `clearPinnedMessage`.
    ClearPinned {
        channel: String,
    },
}

/// Asks [`TwitchServices`] to fetch a channel's pinned message again, or
/// to forget it, from a finished command.
#[derive(Clone)]
pub struct PinnedNotifier {
    tx: Sender<Update>,
    ctx: crate::Repaint,
}

impl PinnedNotifier {
    pub fn refresh(&self, channel: &str) {
        let _ = self.tx.send(Update::RefreshPinned {
            channel: channel.to_owned(),
        });
        self.ctx.request_repaint();
    }

    pub fn clear(&self, channel: &str) {
        let _ = self.tx.send(Update::ClearPinned {
            channel: channel.to_owned(),
        });
        self.ctx.request_repaint();
    }
}

/// A live notification to act on: toast, sound, taskbar flash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveAlert {
    pub outcome: chatterino_core::notifications::Outcome,
    pub channel: String,
    pub title: String,
}

/// `NotificationController::liveStatusTimer_`.
const FAKE_CHANNEL_INTERVAL: Duration = Duration::from_secs(60);

struct LiveChannel {
    channel: String,
    was_checked: bool,
}

/// How often `load_blocks` tries before giving up.
const BLOCKS_ATTEMPTS: usize = 6;

pub struct TwitchServices {
    runtime: Handle,
    http: reqwest::Client,
    helix: Helix,
    ctx: crate::Repaint,
    tx: Sender<Update>,
    rx: Receiver<Update>,
    /// Channels by room ID (`TwitchLiveController::channels`).
    live: HashMap<String, LiveChannel>,
    immediate: HashSet<String>,
    next_refresh: Instant,
    next_immediate: Instant,
    /// Room IDs whose cheermotes were asked for.
    cheers_requested: HashSet<String>,
    /// Rooms whose follower emotes were asked for, for the current account.
    followers_requested: HashSet<String>,
    notifications: chatterino_core::notifications::Notifications,
    notify: chatterino_core::notifications::NotifyOptions,
    next_fake: Instant,
    alerts: Vec<LiveAlert>,
    bttv: Option<BttvLiveUpdates>,
    seventv: Option<SeventvEventApi>,
    /// `Application::twitchPubSub`.
    pubsub: TwitchPubSub,
    /// 7TV user and emote set of each channel (`seventvUserID_` etc.).
    seventv_channels: HashMap<String, seventv_emotes::ChannelInfo>,
    /// Our user ID, for BTTV's `broadcast_me`; empty when anonymous.
    user_id: String,
    /// Our login, for broadcaster rights in our own channel.
    login: String,
    /// Our 7TV user (`TwitchAccount::seventvUserID_`); `None` until loaded,
    /// when anonymous, or without a 7TV account.
    seventv_me: Option<seventv_emotes::OwnUser>,
    /// `lastPersonalEmoteAssignment_`: a personal set assigned while still
    /// empty, and the login it was assigned to, waiting for its emotes.
    pending_personal_set: Option<(String, String)>,
    /// `nextBttvActivity_` per room ID.
    next_bttv_activity: HashMap<String, Instant>,
    /// `nextSeventvActivity_` per room ID.
    next_seventv_activity: HashMap<String, Instant>,
    eventsub: chatterino_eventsub::EventSub,
    /// The EventSub subscriptions we hold (`eventSub*Handle`s).
    eventsub_subscriptions: std::collections::BTreeSet<chatterino_helix::SubscriptionRequest>,
    moderation: ModerationOptions,
    /// `TwitchChannel::pinnedMessage_` by channel name.
    pinned: HashMap<String, PinnedChatMessage>,
    /// The current poll and prediction by channel name.
    polls: HashMap<String, crate::polls::Poll>,
    predictions: HashMap<String, crate::polls::Prediction>,
    /// `pinnedMessageRequestId_` by channel name.
    pinned_requests: HashMap<String, u64>,
    next_pinned_request: u64,
    /// Channels whose pinned message was asked for since their room ID
    /// became known (`roomIdChanged`), for the current account.
    pinned_checked: HashSet<String>,
    /// Channels we moderate: `setMod(true)` fetches the pin again.
    pinned_mods: HashSet<String>,
    /// `nextSharedChatSessionUpdateTimer_` per channel, while it's in a
    /// session.
    shared_chat_next: HashMap<String, Instant>,
    /// `sharedChatSessionRefreshInterval`.
    shared_chat_interval: Duration,
}

impl TwitchServices {
    pub fn new(
        runtime: Handle,
        http: reqwest::Client,
        helix: Helix,
        ctx: crate::Repaint,
        settings: &Settings,
    ) -> Self {
        let (tx, rx) = channel();
        let _guard = runtime.enter();
        let bttv = settings.get(&keys::ENABLE_BTTV_LIVE_UPDATES).then(|| {
            let (bttv, events) = BttvLiveUpdates::start(&liveupdates_url(bttv::URL));
            forward(&runtime, events, tx.clone(), ctx.clone(), Update::Bttv);
            bttv
        });
        let seventv = settings.get(&keys::ENABLE_SEVEN_TV_EVENT_API).then(|| {
            let (api, events) = SeventvEventApi::start(&liveupdates_url(seventv::URL));
            forward(&runtime, events, tx.clone(), ctx.clone(), Update::Seventv);
            api
        });
        let (pubsub, pins) = TwitchPubSub::start(&liveupdates_url(twitch_pubsub::URL));
        forward(&runtime, pins, tx.clone(), ctx.clone(), Update::PubSub);
        let (eventsub, notifications) = chatterino_eventsub::EventSub::start(
            &liveupdates_url(chatterino_eventsub::URL),
            helix.clone(),
        );
        forward(
            &runtime,
            notifications,
            tx.clone(),
            ctx.clone(),
            Update::EventSub,
        );
        let now = Instant::now();
        Self {
            runtime,
            http,
            helix,
            ctx,
            tx,
            rx,
            live: HashMap::new(),
            immediate: HashSet::new(),
            next_refresh: now + REFRESH_INTERVAL,
            next_immediate: now + IMMEDIATE_REQUEST_INTERVAL,
            cheers_requested: HashSet::new(),
            followers_requested: HashSet::new(),
            notifications: Default::default(),
            notify: Default::default(),
            next_fake: now,
            alerts: Vec::new(),
            bttv,
            seventv,
            pubsub,
            seventv_channels: HashMap::new(),
            user_id: String::new(),
            login: String::new(),
            seventv_me: None,
            pending_personal_set: None,
            next_bttv_activity: HashMap::new(),
            next_seventv_activity: HashMap::new(),
            eventsub,
            eventsub_subscriptions: std::collections::BTreeSet::new(),
            moderation: ModerationOptions::default(),
            pinned: HashMap::new(),
            pinned_requests: HashMap::new(),
            polls: HashMap::new(),
            predictions: HashMap::new(),
            next_pinned_request: 0,
            pinned_checked: HashSet::new(),
            pinned_mods: HashSet::new(),
            shared_chat_next: HashMap::new(),
            shared_chat_interval: Duration::from_secs(60),
        }
    }

    /// The live notification settings, as they are now.
    pub fn set_notify_options(&mut self, options: chatterino_core::notifications::NotifyOptions) {
        self.notify = options;
    }

    /// The notifications since the last call.
    pub fn take_alerts(&mut self) -> Vec<LiveAlert> {
        std::mem::take(&mut self.alerts)
    }

    /// `NotificationController::fetchFakeChannels`: the live status of
    /// notified channels that aren't open.
    fn fetch_fake_channels(&mut self, state: &ChatState, now: Instant) {
        if !self.helix.has_credentials() {
            self.next_fake = now + Duration::from_secs(5);
            return;
        }
        self.next_fake = now + FAKE_CHANNEL_INTERVAL;
        let names = self.notifications.channels_to_poll(&self.notify, |name| {
            state.channel(&name.to_lowercase()).is_some()
        });
        for batch in names.chunks(BATCH_SIZE) {
            let batch = batch.to_vec();
            let (helix, tx, ctx) = (self.helix.clone(), self.tx.clone(), self.ctx.clone());
            self.runtime.spawn(async move {
                let refs: Vec<&str> = batch.iter().map(String::as_str).collect();
                match helix.fetch_streams(&[], &refs).await {
                    Ok(streams) => {
                        let _ = tx.send(Update::FakeStreams { batch, streams });
                        ctx.request_repaint();
                    }
                    Err(err) => {
                        tracing::warn!(%err, "Failed to fetch live status for {batch:?}");
                    }
                }
            });
        }
    }

    pub fn set_account(&mut self, user_id: &str, login: &str) {
        let changed = self.user_id != user_id;
        self.user_id = user_id.to_owned();
        self.login = login.to_lowercase();
        if changed {
            // `tryLoadBlocks` forgets the previous account's blocks.
            let _ = self.tx.send(Update::Blocks {
                for_user: self.user_id.clone(),
                blocks: Vec::new(),
            });
            self.load_blocks();
            // The emotes and whisper users belong to the account.
            let _ = self.tx.send(Update::AccountChanged);
            // Applied by `poll`, which may have run already this frame.
            self.ctx.request_repaint();
            self.followers_requested.clear();
            self.load_own_emotes();
            self.seventv_me = None;
            self.next_seventv_activity.clear();
            self.load_seventv_user();
            // The pins are fetched again as the new account.
            self.pinned.clear();
            self.pinned_requests.clear();
            self.pinned_checked.clear();
            self.pinned_mods.clear();
        }
    }

    /// `TwitchChannel::getPinnedMessage`.
    pub fn pinned(&self, channel: &str) -> Option<&PinnedChatMessage> {
        self.pinned.get(channel)
    }

    /// The channel's current poll.
    pub fn current_poll(&self, channel: &str) -> Option<&crate::polls::Poll> {
        self.polls.get(channel)
    }

    /// The channel's current prediction.
    pub fn prediction(&self, channel: &str) -> Option<&crate::polls::Prediction> {
        self.predictions.get(channel)
    }

    /// Forgets a poll or prediction that ended [`crate::polls::LINGER`] ago.
    pub fn expire_polls(&mut self, channel: &str, now: Instant) {
        let gone =
            |ended: Option<Instant>| ended.is_some_and(|at| now >= at + crate::polls::LINGER);
        if self.polls.get(channel).is_some_and(|p| gone(p.ended)) {
            self.polls.remove(channel);
        }
        if self.predictions.get(channel).is_some_and(|p| gone(p.ended)) {
            self.predictions.remove(channel);
        }
    }

    /// `clearPinnedMessage`: the pin ran out.
    pub fn clear_pinned(&mut self, channel: &str) {
        self.pinned.remove(channel);
    }

    pub fn pinned_notifier(&self) -> PinnedNotifier {
        PinnedNotifier {
            tx: self.tx.clone(),
            ctx: self.ctx.clone(),
        }
    }

    /// `refreshPinnedMessage`.
    fn refresh_pinned(&mut self, channel: &str, room_id: &str) {
        if self.user_id.is_empty() || !self.helix.has_credentials() {
            return;
        }
        self.next_pinned_request += 1;
        let request = self.next_pinned_request;
        self.pinned_requests.insert(channel.to_owned(), request);
        let (helix, tx, ctx) = (self.helix.clone(), self.tx.clone(), self.ctx.clone());
        let (channel, room_id, me) = (channel.to_owned(), room_id.to_owned(), self.user_id.clone());
        self.runtime.spawn(async move {
            match helix.get_pinned_chat_message(&room_id, &me).await {
                Ok(pin) => {
                    let _ = tx.send(Update::Pinned {
                        channel,
                        request,
                        pin,
                    });
                    ctx.request_repaint();
                }
                Err(err) => {
                    tracing::warn!("Failed to fetch pinned message: {}", err.message);
                }
            }
        });
    }

    /// `sharedChatSessionRefreshInterval`, in seconds (5 to 999).
    pub fn set_shared_chat_interval(&mut self, secs: i32) {
        self.shared_chat_interval = Duration::from_secs(secs.clamp(5, 999) as u64);
    }

    /// `probeSharedChatSession` after a shared message (at most every 30
    /// seconds), then `nextSharedChatSessionUpdateTimer_` while the
    /// channel is in a session.
    fn poll_shared_chat(&mut self, state: &mut ChatState) {
        self.shared_chat_next
            .retain(|c, _| state.channel(c).is_some());
        let can_ask = self.helix.has_credentials();
        let now = Instant::now();
        let mut wanted = Vec::new();
        for channel in &mut state.channels {
            let probe = std::mem::take(&mut channel.shared_chat.probe_wanted);
            let Some(room_id) = channel.room_state.room_id.clone() else {
                continue;
            };
            let due = match self.shared_chat_next.get(&channel.name) {
                Some(next) => *next <= now,
                None => {
                    probe
                        && channel.shared_chat.last_probe.is_none_or(|at| {
                            at.elapsed() >= chatterino_core::shared_chat::PROBE_INTERVAL
                        })
                }
            };
            if due && can_ask {
                channel.shared_chat.last_probe = Some(now);
                // Asked again when the answer comes.
                self.shared_chat_next
                    .insert(channel.name.clone(), now + Duration::from_secs(3600));
                wanted.push((channel.name.clone(), room_id));
            }
        }
        for (channel, room_id) in wanted {
            let (helix, tx, ctx) = (self.helix.clone(), self.tx.clone(), self.ctx.clone());
            self.runtime.spawn(async move {
                let ids = match helix.get_shared_chat_session(&room_id).await {
                    Ok(ids) => ids,
                    Err(err) => {
                        tracing::warn!("Failed to get shared chat session state: {}", err.message);
                        Vec::new()
                    }
                };
                let users = if ids.is_empty() {
                    None
                } else {
                    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                    match helix.fetch_users(&ids, &[]).await {
                        Ok(users) => Some(
                            users
                                .into_iter()
                                .map(|u| chatterino_core::shared_chat::Participant {
                                    id: u.id,
                                    login: u.login,
                                    display_name: u.display_name,
                                    avatar: u.profile_image_url,
                                })
                                .collect(),
                        ),
                        Err(err) => {
                            tracing::warn!(%err, "Failed to get user info");
                            None
                        }
                    }
                };
                let _ = tx.send(Update::SharedChat {
                    channel,
                    room_id,
                    users,
                });
                ctx.request_repaint();
            });
        }
    }

    /// `roomIdChanged` and `setMod(true)` fetch the pinned message.
    fn poll_pinned(&mut self, state: &ChatState) {
        self.pinned_checked.retain(|c| {
            state
                .channel(c)
                .is_some_and(|c| c.room_state.room_id.is_some())
        });
        self.pinned_mods
            .retain(|c| state.channel(c).is_some_and(|c| c.is_mod));
        self.pinned.retain(|c, _| state.channel(c).is_some());
        self.polls.retain(|c, _| state.channel(c).is_some());
        self.predictions.retain(|c, _| state.channel(c).is_some());
        self.pinned_requests
            .retain(|c, _| state.channel(c).is_some());
        if self.user_id.is_empty() || !self.helix.has_credentials() {
            return;
        }
        let mut wanted = Vec::new();
        for channel in &state.channels {
            let Some(room_id) = channel.room_state.room_id.as_deref() else {
                continue;
            };
            let new_room = self.pinned_checked.insert(channel.name.clone());
            let new_mod = channel.is_mod && self.pinned_mods.insert(channel.name.clone());
            if new_room || new_mod {
                wanted.push((channel.name.clone(), room_id.to_owned()));
            }
        }
        for (channel, room_id) in wanted {
            self.refresh_pinned(&channel, &room_id);
        }
    }

    /// `TwitchAccount::reloadEmotes`, on every account change, with the
    /// sub and bits set owners' names (`TwitchUsers::resolveID`).
    fn load_own_emotes(&self) {
        if self.user_id.is_empty() {
            return;
        }
        let (helix, tx, ctx) = (self.helix.clone(), self.tx.clone(), self.ctx.clone());
        let for_user = self.user_id.clone();
        self.runtime.spawn(async move {
            match helix.get_user_emotes(&for_user).await {
                Ok(list) => {
                    use chatterino_core::own_emotes::OwnTwitchEmotes;
                    let mut names = std::collections::HashMap::new();
                    // The emotes first, with "Twitch" titles until the owners'
                    // names arrive (`resolveID` is lazy in C++ too).
                    let _ = tx.send(Update::OwnTwitchEmotes {
                        for_user: for_user.clone(),
                        emotes: OwnTwitchEmotes::build(&list, &names),
                    });
                    ctx.request_repaint();
                    let ids = OwnTwitchEmotes::owner_ids(&list);
                    // Helix takes at most 100 IDs per request.
                    for chunk in ids.chunks(100) {
                        let chunk: Vec<&str> = chunk.iter().map(String::as_str).collect();
                        for attempt in 0..3 {
                            match helix.fetch_users(&chunk, &[]).await {
                                Ok(users) => {
                                    names.extend(users.into_iter().map(|u| (u.id, u.login)));
                                    break;
                                }
                                Err(err) => {
                                    tracing::warn!(%err, attempt, "Failed to resolve emote owners");
                                    tokio::time::sleep(Duration::from_secs(2 << attempt)).await;
                                }
                            }
                        }
                    }
                    if names.is_empty() {
                        return;
                    }
                    let emotes = OwnTwitchEmotes::build(&list, &names);
                    let _ = tx.send(Update::OwnTwitchEmotes { for_user, emotes });
                    ctx.request_repaint();
                }
                Err(err) => tracing::warn!(%err, "Failed to load Twitch emotes"),
            }
        });
    }

    /// `TwitchAccount::loadBlocks`, on every account change: retries with
    /// a growing delay, except when the token can't read blocks at all.
    fn load_blocks(&self) {
        if self.user_id.is_empty() {
            return;
        }
        let (helix, tx, ctx) = (self.helix.clone(), self.tx.clone(), self.ctx.clone());
        let for_user = self.user_id.clone();
        self.runtime.spawn(async move {
            let mut delay = Duration::from_secs(1);
            for attempt in 0..BLOCKS_ATTEMPTS {
                match helix.get_user_blocks(&for_user).await {
                    Ok(blocks) => {
                        let _ = tx.send(Update::Blocks { for_user, blocks });
                        ctx.request_repaint();
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(%err, attempt, "Fetching blocks failed");
                        if matches!(
                            err.kind,
                            chatterino_helix::ErrorKind::UserMissingScope
                                | chatterino_helix::ErrorKind::UserNotAuthorized
                        ) {
                            return;
                        }
                        tokio::time::sleep(delay).await;
                        delay = (delay * 2).min(Duration::from_secs(60));
                    }
                }
            }
        });
    }

    /// `TwitchAccount::loadSeventvUserID`, on every account change.
    fn load_seventv_user(&self) {
        if self.user_id.is_empty() {
            return;
        }
        let (http, tx, ctx) = (self.http.clone(), self.tx.clone(), self.ctx.clone());
        let for_user = self.user_id.clone();
        self.runtime.spawn(async move {
            let user = match seventv_emotes::fetch_own_user(&http, &for_user).await {
                Ok(user) => user,
                Err(err) => {
                    tracing::debug!(%err, "Failed to load your 7TV user-id");
                    None
                }
            };
            let personal_set = user.as_ref().and_then(|u| u.personal_emote_set_id.clone());
            let _ = tx.send(Update::OwnSeventvUser {
                for_user: for_user.clone(),
                user,
            });
            ctx.request_repaint();
            let Some(emote_set_id) = personal_set else {
                return;
            };
            match seventv_emotes::fetch_emote_set(&http, &emote_set_id).await {
                Ok((emotes, _)) => {
                    let _ = tx.send(Update::OwnPersonalEmotes {
                        for_user,
                        emote_set_id,
                        emotes,
                    });
                    ctx.request_repaint();
                }
                Err(err) => {
                    tracing::debug!(%err, emote_set_id, "Failed to fetch personal emote-set");
                }
            }
        });
    }

    /// `TwitchChannel::sendMessage`'s `updateBttvActivity` and
    /// `updateSevenTVActivity`: after we chat in a channel, tell BetterTTV
    /// and 7TV so others there see our badges, paints and personal emotes.
    pub fn on_message_sent(&mut self, room_id: Option<&str>, settings: &Settings) {
        let Some(room_id) = room_id.filter(|id| !id.is_empty()) else {
            return;
        };
        let now = Instant::now();
        if let Some(bttv) = &self.bttv
            && !self.user_id.is_empty()
            && settings.get(&keys::SEND_BTTV_ACTIVITY)
            && self
                .next_bttv_activity
                .get(room_id)
                .is_none_or(|next| now >= *next)
        {
            self.next_bttv_activity
                .insert(room_id.to_owned(), now + BTTV_ACTIVITY_INTERVAL);
            bttv.broadcast_me(room_id, &self.user_id);
        }
        self.update_seventv_activity(room_id, settings, now);
    }

    /// `TwitchChannel::updateSevenTVActivity`.
    fn update_seventv_activity(&mut self, room_id: &str, settings: &Settings, now: Instant) {
        let Some(me) = &self.seventv_me else {
            return;
        };
        if !settings.get(&keys::ENABLE_SEVEN_TV_EVENT_API)
            || !settings.get(&keys::SEND_SEVEN_TV_ACTIVITY)
        {
            return;
        }
        if self
            .next_seventv_activity
            .get(room_id)
            .is_some_and(|next| now < *next)
        {
            return;
        }
        // Don't send again before the response.
        self.next_seventv_activity
            .insert(room_id.to_owned(), now + SEVENTV_ACTIVITY_PENDING);
        tracing::debug!(room_id, "Sending 7TV activity");
        let (http, tx, ctx) = (self.http.clone(), self.tx.clone(), self.ctx.clone());
        let (seventv_user, room_id) = (me.user_id.clone(), room_id.to_owned());
        self.runtime.spawn(async move {
            match seventv_emotes::update_presence(&http, &seventv_user, &room_id).await {
                Ok(()) => {
                    let _ = tx.send(Update::SeventvPresenceSent { room_id });
                    ctx.request_repaint();
                }
                Err(err) => tracing::debug!(%err, "Failed to update 7TV activity"),
            }
        });
    }

    /// `TwitchChannel::refreshPubSub`, for every channel: keeps the EventSub
    /// subscriptions in step with our account and mod status.
    fn refresh_eventsub(&mut self, state: &ChatState) {
        let mut wanted = std::collections::BTreeSet::new();
        for channel in &state.channels {
            let Some(room_id) = channel.room_state.room_id.as_deref() else {
                continue;
            };
            let is_mod = channel.is_mod || (!self.login.is_empty() && self.login == channel.name);
            wanted.extend(chatterino_core::eventsub::channel_subscriptions(
                room_id,
                &self.user_id,
                is_mod,
            ));
        }
        for gone in self.eventsub_subscriptions.difference(&wanted) {
            self.eventsub.unsubscribe(gone.clone());
        }
        for new in wanted.difference(&self.eventsub_subscriptions) {
            self.eventsub.subscribe(new.clone());
        }
        self.eventsub_subscriptions = wanted;
    }

    /// Call with every client event before it is applied to `state`.
    pub fn on_event(&mut self, event: &ClientEvent, state: &mut ChatState, settings: &Settings) {
        let history = HistorySettings::from(settings);
        match event {
            // TwitchChannel::setRoomId -> roomIdChanged
            ClientEvent::Event(TwitchEvent::RoomState(room)) => {
                let Some(room_id) = room.room_id.as_deref() else {
                    return;
                };
                let Some(channel) = state.channel_mut(&room.channel) else {
                    return;
                };
                if channel.room_state.room_id.as_deref() == Some(room_id) {
                    return;
                }
                if history.load
                    && let Some(req) = channel.recent_messages_request(
                        history.url.as_deref(),
                        history.limit,
                        Utc::now(),
                    )
                {
                    self.load_history(&room.channel, req);
                }
                self.room_id_changed(&room.channel, room_id);
            }
            // TwitchIrcServer::onDisconnected -> markDisconnected
            ClientEvent::Disconnected { .. } => {
                for channel in &mut state.channels {
                    if !channel.is_twitch() || !event.affects_channel(&channel.name) {
                        continue;
                    }
                    channel.mark_disconnected();
                }
            }
            // The channels are joined again: fill the gap.
            ClientEvent::Connected { .. } => {
                for channel in &mut state.channels {
                    if !history.load {
                        break;
                    }
                    if !channel.is_twitch() || !event.affects_channel(&channel.name) {
                        continue;
                    }
                    if let Some(req) = channel.reconnect_messages_request(
                        history.url.as_deref(),
                        history.limit,
                        Utc::now(),
                    ) {
                        let name = channel.name.clone();
                        self.load_history(&name, req);
                    }
                }
            }
            _ => {}
        }
    }

    /// `roomIdChanged`: live status, BTTV and 7TV subscriptions.
    fn room_id_changed(&mut self, channel: &str, room_id: &str) {
        // TwitchLiveController::add
        self.live.insert(
            room_id.to_owned(),
            LiveChannel {
                channel: channel.to_owned(),
                was_checked: false,
            },
        );
        self.immediate.insert(room_id.to_owned());
        // A reopened channel loads these again.
        self.cheers_requested.remove(room_id);
        self.followers_requested.remove(room_id);
        // `poll` only keeps its one-second timer going while something
        // waits for it.
        self.ctx.request_repaint_after(
            self.next_immediate
                .saturating_duration_since(Instant::now()),
        );
        // TwitchChannel::refreshPubSub
        self.pubsub.listen_to_channel_point_rewards(room_id);
        self.pubsub.listen_to_pinned_chat_updates(room_id);
        self.pubsub.listen_to_polls(room_id);
        self.pubsub.listen_to_predictions(room_id);
        if let Some(bttv) = &self.bttv {
            bttv.join_channel(room_id, &self.user_id);
        }
        if let Some(api) = &self.seventv {
            api.subscribe_twitch_channel(room_id);
            // updateSeventvData, once the channel's 7TV user is known.
            let (http, tx, ctx) = (self.http.clone(), self.tx.clone(), self.ctx.clone());
            let (channel, room_id) = (channel.to_owned(), room_id.to_owned());
            self.runtime.spawn(async move {
                match seventv_emotes::fetch_channel_info(&http, &room_id).await {
                    Ok(Some(info)) => {
                        let _ = tx.send(Update::SeventvInfo { channel, info });
                        ctx.request_repaint();
                    }
                    Ok(None) => {}
                    Err(err) => tracing::debug!(%err, "no 7TV user for {channel}"),
                }
            });
        }
    }

    /// `recentmessages::load`.
    fn load_history(&self, channel: &str, req: HistoryRequest) {
        let (http, tx, ctx) = (self.http.clone(), self.tx.clone(), self.ctx.clone());
        let channel = channel.to_owned();
        self.runtime.spawn(async move {
            if req.jitter {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.subsec_nanos());
                tokio::time::sleep(Duration::from_millis(u64::from(nanos % 100))).await;
            }
            let url = chatterino_providers::resolve_url(&req.url);
            let result = async {
                let response = http.get(url).send().await.map_err(|e| e.to_string())?;
                let status = response.status();
                if !status.is_success() {
                    return Err(status.as_u16().to_string());
                }
                response.text().await.map_err(|e| e.to_string())
            }
            .await;
            let _ = tx.send(Update::History {
                channel,
                reconnect: req.reconnect,
                result,
            });
            ctx.request_repaint();
        });
    }

    fn push_alert(
        &mut self,
        outcome: chatterino_core::notifications::Outcome,
        channel: &str,
        title: &str,
    ) {
        if outcome != Default::default() {
            self.alerts.push(LiveAlert {
                outcome,
                channel: channel.to_owned(),
                title: title.to_owned(),
            });
        }
    }

    /// `TwitchChannel::refreshCheerEmotes`.
    fn refresh_cheers(&mut self, room_id: String) {
        self.cheers_requested.insert(room_id.clone());
        let (helix, tx, ctx) = (self.helix.clone(), self.tx.clone(), self.ctx.clone());
        self.runtime.spawn(async move {
            match helix.get_cheermotes(&room_id).await {
                Ok(sets) => {
                    let sets = chatterino_core::cheers::from_helix(&sets);
                    let _ = tx.send(Update::Cheers { room_id, sets });
                    ctx.request_repaint();
                }
                Err(err) => tracing::debug!(%err, "failed to get cheermotes"),
            }
        });
    }

    /// `TwitchChannel::refreshTwitchChannelEmotes`: the channel's follower
    /// emotes, if the account follows it. Whether the account is
    /// subscribed instead is checked when they arrive.
    fn refresh_follower_emotes(&mut self, room_id: String) {
        self.followers_requested.insert(room_id.clone());
        let (helix, tx, ctx) = (self.helix.clone(), self.tx.clone(), self.ctx.clone());
        let for_user = self.user_id.clone();
        self.runtime.spawn(async move {
            match helix.get_followed_channel(&for_user, &room_id).await {
                Ok(true) => {}
                Ok(false) => return,
                Err(err) => {
                    tracing::warn!(%err, "Failed to get following status");
                    return;
                }
            }
            let emotes = match helix.get_channel_emotes(&room_id).await {
                Ok(list) => Some(
                    list.iter()
                        .filter(|e| e.emote_type == "follower")
                        .map(|e| {
                            let emote = chatterino_providers::twitch::emote(&e.id, &e.name);
                            (emote.name.clone(), std::sync::Arc::new(emote))
                        })
                        .collect(),
                ),
                Err(_) => None,
            };
            let _ = tx.send(Update::FollowerEmotes {
                for_user,
                room_id,
                emotes,
            });
            ctx.request_repaint();
        });
    }

    /// `TwitchLiveController::request`: streams and channel info for
    /// these room IDs, in batches.
    fn request_live(&self, ids: Vec<String>) {
        if ids.is_empty() || !self.helix.has_credentials() {
            return;
        }
        for batch in ids.chunks(BATCH_SIZE) {
            let batch = batch.to_vec();
            let (helix, tx, ctx) = (self.helix.clone(), self.tx.clone(), self.ctx.clone());
            self.runtime.spawn(async move {
                let refs: Vec<&str> = batch.iter().map(String::as_str).collect();
                match helix.fetch_streams(&refs, &[]).await {
                    Ok(streams) => {
                        let _ = tx.send(Update::Streams {
                            batch: batch.clone(),
                            streams,
                        });
                        ctx.request_repaint();
                    }
                    Err(err) => tracing::warn!(%err, "Failed stream check request"),
                }
                match helix.fetch_channels(&refs).await {
                    Ok(channels) => {
                        let _ = tx.send(Update::Channels(channels));
                    }
                    Err(err) => tracing::warn!(%err, "Failed stream check request"),
                }
                ctx.request_repaint();
            });
        }
    }

    /// The HTTP client for third-party APIs (IVR and friends).
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Runs `work` (a command's Helix calls) in the background; the system
    /// message it returns, if any, is added to `channel`.
    pub fn spawn_command<F>(&self, channel: String, work: F)
    where
        F: std::future::Future<Output = Option<String>> + Send + 'static,
    {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.runtime.spawn(async move {
            if let Some(text) = work.await {
                let _ = tx.send(Update::SystemMessage { channel, text });
                ctx.request_repaint();
            }
        });
    }

    /// Like [`Self::spawn_command`] for a command with more to do than
    /// show a message.
    pub fn spawn_command_outputs<F>(&self, channel: String, work: F)
    where
        F: std::future::Future<Output = Vec<CommandOutput>> + Send + 'static,
    {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.runtime.spawn(async move {
            for output in work.await {
                let update = match output {
                    CommandOutput::System(text) => Update::SystemMessage {
                        channel: channel.clone(),
                        text,
                    },
                    CommandOutput::SentWhisper {
                        sender,
                        target,
                        target_login,
                        text,
                    } => Update::SentWhisper {
                        sender,
                        target,
                        target_login,
                        text,
                    },
                    CommandOutput::Blocked { id, login, blocked } => {
                        Update::Blocked { id, login, blocked }
                    }
                };
                let _ = tx.send(update);
            }
            ctx.request_repaint();
        });
    }

    /// Like [`Self::spawn_command`], for a result that is a whole message.
    pub fn spawn_command_message<F>(&self, channel: String, work: F)
    where
        F: std::future::Future<Output = Option<chatterino_core::Message>> + Send + 'static,
    {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.runtime.spawn(async move {
            if let Some(message) = work.await {
                let _ = tx.send(Update::Message {
                    channel,
                    message: Box::new(message),
                });
                ctx.request_repaint();
            }
        });
    }

    /// Like [`Self::spawn_command`], for commands that list users
    /// (`makeListOfUsersMessage`): `Ok((prefix, users))` becomes a line of
    /// clickable names, `Err(text)` a system message.
    pub fn spawn_user_list<F>(&self, channel: String, work: F)
    where
        F: std::future::Future<Output = Result<(String, Vec<(String, String)>), String>>
            + Send
            + 'static,
    {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.runtime.spawn(async move {
            let update = match work.await {
                Ok((prefix, users)) => Update::UserList {
                    channel,
                    prefix,
                    users,
                },
                Err(text) => Update::SystemMessage { channel, text },
            };
            let _ = tx.send(update);
            ctx.request_repaint();
        });
    }

    /// Runs timers and applies finished work. Call once per frame.
    pub fn poll(&mut self, state: &mut ChatState, moderation: &ModerationOptions) {
        self.refresh_eventsub(state);
        self.poll_pinned(state);
        self.poll_shared_chat(state);
        if let Ok(mut personal) = state.personal_emotes.write() {
            personal.set_own_user(&self.user_id);
        }
        self.moderation = *moderation;
        let now = Instant::now();
        // Forget channels that were closed.
        self.live.retain(|_, c| state.channel(&c.channel).is_some());
        self.cheers_requested
            .retain(|id| self.live.contains_key(id));
        if self.helix.has_credentials() {
            let missing: Vec<String> = self
                .live
                .keys()
                .filter(|id| !self.cheers_requested.contains(*id))
                .cloned()
                .collect();
            for room_id in missing {
                self.refresh_cheers(room_id);
            }
        }
        self.followers_requested
            .retain(|id| self.live.contains_key(id));
        if self.helix.has_credentials() && !self.user_id.is_empty() {
            let missing: Vec<String> = self
                .live
                .keys()
                .filter(|id| !self.followers_requested.contains(*id))
                .cloned()
                .collect();
            for room_id in missing {
                // Subscribed: the follower emotes are in the account's
                // sub set already, so nothing is requested.
                if state
                    .own_twitch_emotes
                    .read()
                    .is_ok_and(|own| own.has_sub_set(&room_id))
                {
                    self.followers_requested.insert(room_id);
                    continue;
                }
                self.refresh_follower_emotes(room_id);
            }
        }
        if now >= self.next_fake {
            self.fetch_fake_channels(state, now);
        }
        if now >= self.next_immediate {
            self.next_immediate = now + IMMEDIATE_REQUEST_INTERVAL;
            let ids: Vec<String> = self.immediate.drain().collect();
            self.request_live(ids);
        }
        if now >= self.next_refresh {
            self.next_refresh = now + REFRESH_INTERVAL;
            let ids: Vec<String> = self.live.keys().cloned().collect();
            self.request_live(ids);
        }
        // The immediate timer only matters while channels wait for it;
        // otherwise it would wake an idle app every second.
        let mut wake = self.next_refresh.min(self.next_fake);
        if !self.immediate.is_empty() {
            wake = wake.min(self.next_immediate);
        }
        self.ctx
            .request_repaint_after(wake.saturating_duration_since(now));

        while let Ok(update) = self.rx.try_recv() {
            self.apply(update, state);
        }
    }

    fn apply(&mut self, update: Update, state: &mut ChatState) {
        match update {
            Update::Streams { batch, streams } => {
                for id in batch {
                    let Some(live) = self.live.get_mut(&id) else {
                        continue;
                    };
                    let stream = streams.iter().find(|s| s.user_id == id);
                    let initial = !live.was_checked;
                    let Some(channel) = state.channel_mut(&live.channel) else {
                        continue;
                    };
                    // `onLiveStatusChanged`.
                    let update = channel.update_stream_status_with(stream, Utc::now());
                    live.was_checked = true;
                    let payload = chatterino_core::notifications::LivePayload {
                        channel_id: id.clone(),
                        stream_id: channel.live.status.stream_id.clone(),
                        channel_name: channel.name.clone(),
                        display_name: channel.live.display_name.clone(),
                        title: channel.live.status.title.clone(),
                        is_initial_update: initial,
                    };
                    match update.went_live {
                        Some(true) => {
                            let outcome = self.notifications.channel_live(
                                &mut state.live,
                                &payload,
                                &self.notify,
                            );
                            self.push_alert(outcome, &payload.channel_name, &payload.title);
                        }
                        Some(false) => self.notifications.channel_offline(&mut state.live, &id),
                        None => {}
                    }
                }
            }
            Update::FakeStreams { batch, streams } => {
                for name in batch {
                    // The same name in any case (`QCompareCaseInsensitive`).
                    let stream = streams
                        .iter()
                        .find(|s| s.user_login.eq_ignore_ascii_case(&name));
                    let outcome = self.notifications.update_fake_channel(
                        &mut state.live,
                        &name,
                        stream,
                        &self.notify,
                    );
                    let title = stream.map(|s| s.title.clone()).unwrap_or_default();
                    self.push_alert(outcome, &name, &title);
                }
            }
            Update::Cheers { room_id, sets } => {
                if let Some(live) = self.live.get(&room_id)
                    && let Some(channel) = state.channel_mut(&live.channel)
                {
                    channel.cheers = sets;
                }
            }
            Update::Channels(channels) => {
                for info in channels {
                    let Some(live) = self.live.get(&info.user_id) else {
                        continue;
                    };
                    if let Some(channel) = state.channel_mut(&live.channel) {
                        channel.update_stream_title(&info.title);
                        channel.update_display_name(&info.name);
                    }
                }
            }
            Update::History {
                channel,
                reconnect,
                result,
            } => self.apply_history(state, &channel, reconnect, result),
            Update::Message { channel, message } => {
                if let Some(channel) = state.channel_mut(&channel) {
                    channel.push(*message);
                }
            }
            Update::UserList {
                channel,
                prefix,
                users,
            } => {
                if let Some(channel) = state.channel_mut(&channel) {
                    let msg = chatterino_core::moderation::list_of_users_message(
                        &prefix,
                        &users,
                        &channel.user_colors,
                    );
                    channel.push(msg);
                }
            }
            Update::SystemMessage { channel, text } => {
                if let Some(channel) = state.channel_mut(&channel) {
                    channel.push(chatterino_core::Message::system(&text));
                }
            }
            Update::SentWhisper {
                sender,
                target,
                target_login,
                text,
            } => state.add_sent_whisper(&sender, &target, &target_login, &text),
            Update::FollowerEmotes {
                for_user,
                room_id,
                emotes,
            } => {
                let subscribed = state
                    .own_twitch_emotes
                    .read()
                    .is_ok_and(|own| own.has_sub_set(&room_id));
                if for_user == self.user_id
                    && let Some(live) = self.live.get(&room_id)
                    && let Some(channel) = state.channel_mut(&live.channel)
                {
                    match emotes {
                        Some(_) if subscribed => channel.follower_emotes.clear(),
                        Some(emotes) => channel.follower_emotes = emotes,
                        None if !subscribed => channel.push(chatterino_core::Message::system(
                            "Failed to load follower emotes.",
                        )),
                        None => {}
                    }
                }
            }
            Update::AccountChanged => {
                for channel in &mut state.channels {
                    channel.follower_emotes.clear();
                }
                if let Ok(mut own) = state.own_twitch_emotes.write() {
                    *own = Default::default();
                }
                state.whispers.chatters = Default::default();
            }
            Update::OwnTwitchEmotes { for_user, emotes } => {
                if for_user == self.user_id
                    && let Ok(mut own) = state.own_twitch_emotes.write()
                {
                    // emotesReloaded: drop the follower emotes of channels
                    // the account is now subscribed to.
                    for channel in &mut state.channels {
                        let room = channel.room_state.room_id.as_deref().unwrap_or_default();
                        if emotes.has_sub_set(room) {
                            channel.follower_emotes.clear();
                        }
                    }
                    *own = emotes;
                }
            }
            Update::SharedChat {
                channel,
                room_id,
                users,
            } => {
                let Some(chan) = state.channel_mut(&channel) else {
                    return;
                };
                match users {
                    Some(users) => {
                        chan.shared_chat.set_session(&room_id, users);
                        self.shared_chat_next
                            .insert(channel, Instant::now() + self.shared_chat_interval);
                    }
                    None => {
                        // No session: the next shared message looks again
                        // right away.
                        chan.shared_chat.clear_session();
                        chan.shared_chat.last_probe = None;
                        self.shared_chat_next.remove(&channel);
                    }
                }
            }
            Update::Pinned {
                channel,
                request,
                pin,
            } => {
                if self.pinned_requests.get(&channel) == Some(&request) {
                    match pin {
                        Some(pin) => {
                            self.pinned.insert(channel, pin);
                        }
                        None => {
                            self.pinned.remove(&channel);
                        }
                    }
                }
            }
            Update::RefreshPinned { channel } => {
                if let Some(room_id) = state
                    .channel(&channel)
                    .and_then(|c| c.room_state.room_id.clone())
                {
                    self.refresh_pinned(&channel, &room_id);
                }
            }
            Update::ClearPinned { channel } => {
                self.pinned.remove(&channel);
            }
            Update::Blocked { id, login, blocked } => {
                let mut ignores = state.ignores().clone();
                if blocked {
                    ignores.blocked_user_ids.insert(id);
                    ignores.blocked_user_logins.insert(login);
                } else {
                    ignores.blocked_user_ids.remove(&id);
                    ignores.blocked_user_logins.remove(&login);
                }
                state.set_ignores(ignores);
            }
            Update::Blocks { for_user, blocks } => {
                if for_user == self.user_id {
                    let mut ignores = state.ignores().clone();
                    ignores.blocked_user_ids = blocks.iter().map(|b| b.user_id.clone()).collect();
                    ignores.blocked_user_logins =
                        blocks.iter().map(|b| b.user_login.to_lowercase()).collect();
                    state.set_ignores(ignores);
                }
            }
            Update::OwnSeventvUser { for_user, user } => {
                if for_user == self.user_id {
                    self.seventv_me = user;
                }
            }
            Update::OwnPersonalEmotes {
                for_user,
                emote_set_id,
                emotes,
            } => {
                if let Ok(mut personal) = state.personal_emotes.write() {
                    personal.add_set_for_user(&emote_set_id, emotes, &for_user);
                }
            }
            Update::SeventvPresenceSent { room_id } => {
                self.next_seventv_activity
                    .insert(room_id, Instant::now() + SEVENTV_ACTIVITY_INTERVAL);
            }
            Update::SeventvInfo { channel, info } => {
                if let Some(api) = &self.seventv {
                    api.subscribe_user(&info.user_id, &info.emote_set_id);
                }
                self.seventv_channels.insert(channel, info);
            }
            Update::EmoteSet {
                user_id,
                actor,
                result,
            } => {
                for (name, info) in &self.seventv_channels {
                    if info.user_id != user_id {
                        continue;
                    }
                    let Some(channel) = state.channel_mut(name) else {
                        continue;
                    };
                    match &result {
                        Ok((emotes, set_name)) => {
                            channel.seventv_emote_set_switched(&actor, set_name, emotes.clone());
                        }
                        Err(reason) => {
                            channel.emotes.seventv = std::sync::Arc::default();
                            channel.push(chatterino_core::Message::system(&format!(
                                "Failed updating 7TV emote set ({reason})."
                            )));
                        }
                    }
                }
            }
            Update::Bttv(event) => self.apply_bttv(state, event),
            // Connection::on*: routed by broadcaster.
            Update::EventSub(n) => {
                state.apply_eventsub(&n.subscription_type, &n.event, n.timestamp);
            }
            Update::Seventv(event) => self.apply_seventv(state, event),
            // TwitchIrcServer: another moderator pinned or unpinned.
            // TwitchIrcServer: a channel point reward was redeemed.
            Update::PubSub(twitch_pubsub::Event::Redeemed { redemption }) => {
                let channel_id = redemption
                    .get("channel_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                if channel_id.is_empty() {
                    tracing::debug!("Couldn't find channel id of point reward");
                    return;
                }
                let reward = chatterino_core::channel_points::ChannelPointReward::from_redemption(
                    &redemption,
                );
                state.add_channel_point_reward(channel_id, reward);
            }
            Update::PubSub(twitch_pubsub::Event::Poll {
                channel_id,
                kind,
                data,
            }) => {
                let Some(channel) = channel_by_room(state, &channel_id) else {
                    return;
                };
                let change = crate::polls::parse_poll(
                    &kind,
                    &data,
                    self.polls.get(&channel),
                    Instant::now(),
                );
                match change {
                    crate::polls::Change::Set(poll) => {
                        self.polls.insert(channel, poll);
                    }
                    crate::polls::Change::Remove => {
                        self.polls.remove(&channel);
                    }
                    crate::polls::Change::Ignore => {}
                }
            }
            Update::PubSub(twitch_pubsub::Event::Prediction {
                channel_id,
                kind,
                data,
            }) => {
                let Some(channel) = channel_by_room(state, &channel_id) else {
                    return;
                };
                let change = crate::polls::parse_prediction(
                    &kind,
                    &data,
                    self.predictions.get(&channel),
                    Instant::now(),
                );
                match change {
                    crate::polls::Change::Set(p) => {
                        self.predictions.insert(channel, p);
                    }
                    crate::polls::Change::Remove => {
                        self.predictions.remove(&channel);
                    }
                    crate::polls::Change::Ignore => {}
                }
            }
            Update::PubSub(
                event @ (twitch_pubsub::Event::Pinned { .. }
                | twitch_pubsub::Event::Unpinned { .. }),
            ) => {
                let (twitch_pubsub::Event::Pinned { channel_id }
                | twitch_pubsub::Event::Unpinned { channel_id }) = &event
                else {
                    return;
                };
                let Some(channel) = state
                    .channels
                    .iter()
                    .find(|c| c.room_state.room_id.as_deref() == Some(channel_id.as_str()))
                    .map(|c| c.name.clone())
                else {
                    return;
                };
                if matches!(event, twitch_pubsub::Event::Pinned { .. }) {
                    let room_id = channel_id.clone();
                    self.refresh_pinned(&channel, &room_id);
                } else {
                    self.pinned.remove(&channel);
                }
            }
        }
    }

    /// The `onLoaded`/`onError` callbacks of `loadRecentMessages` and
    /// `loadRecentMessagesReconnect`.
    fn apply_history(
        &self,
        state: &mut ChatState,
        name: &str,
        reconnect: bool,
        result: Result<String, String>,
    ) {
        let Some(channel) = state.channel_mut(name) else {
            return;
        };
        channel.history.loading = false;
        let body = match result {
            Ok(body) => body,
            Err(err) => {
                channel.push(chatterino_core::Message::system(&format!(
                    "Message history service unavailable (Error: {err})"
                )));
                return;
            }
        };
        let parsed = recent_messages::parse(&body).unwrap_or_default();
        let Some(messages) = state.build_recent_messages(name, &parsed.messages) else {
            return;
        };
        if !reconnect {
            state.add_history_mentions(&messages);
        }
        let Some(channel) = state.channel_mut(name) else {
            return;
        };
        if parsed.error_code.as_deref() == Some("channel_not_joined") && !messages.is_empty() {
            channel.push(chatterino_core::Message::system(
                "Message history service recovering, there may be gaps in the message history.",
            ));
        }
        if reconnect {
            channel.fill_in_missing_messages(messages);
        } else {
            channel.add_messages_at_start(messages);
        }
    }

    /// `TwitchIrcServer::initEventAPIs`, BTTV part.
    fn apply_bttv(&self, state: &mut ChatState, event: bttv::Event) {
        let now = Local::now();
        let channels_for = |state: &mut ChatState, room_id: &str| -> Vec<String> {
            state
                .channels
                .iter()
                .filter(|c| c.room_state.room_id.as_deref() == Some(room_id))
                .map(|c| c.name.clone())
                .collect()
        };
        match event {
            bttv::Event::EmoteAdded { channel_id, emote } => {
                for name in channels_for(state, &channel_id) {
                    let Some(channel) = state.channel_mut(&name) else {
                        continue;
                    };
                    let display = channel.localized_name();
                    if let Ok(emote) = bttv_emotes::parse_live_emote(&emote, &display) {
                        channel.add_bttv_emote(emote, now);
                    }
                }
            }
            bttv::Event::EmoteUpdated { channel_id, emote } => {
                let id = emote
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned();
                for name in channels_for(state, &channel_id) {
                    let Some(channel) = state.channel_mut(&name) else {
                        continue;
                    };
                    let display = channel.localized_name();
                    channel.update_bttv_emote(&id, |old| {
                        bttv_emotes::update_live_emote(old, &emote, &display)
                    });
                }
            }
            bttv::Event::EmoteRemoved {
                channel_id,
                emote_id,
            } => {
                for name in channels_for(state, &channel_id) {
                    if let Some(channel) = state.channel_mut(&name) {
                        channel.remove_bttv_emote(&emote_id, now);
                    }
                }
            }
            // BttvLiveUpdateClient: lookup_user with a badge.
            bttv::Event::UserBadge { user_id, badge } => {
                if let Some((id, made)) = third_party::bttv_badge(&badge)
                    && let Ok(mut badges) = state.badges.write()
                {
                    let id = badges.bttv.register(id, |_| Some(made));
                    badges.bttv.assign(&id, &user_id);
                }
            }
        }
    }

    /// `TwitchIrcServer::initEventAPIs`, 7TV part: emote set events go to
    /// every channel using that set.
    fn apply_seventv(&mut self, state: &mut ChatState, event: seventv::Event) {
        if self.apply_personal_seventv(state, &event) {
            return;
        }
        let now = Local::now();
        let channels_with_set = |set: &str| -> Vec<String> {
            self.seventv_channels
                .iter()
                .filter(|(_, i)| i.emote_set_id == set)
                .map(|(n, _)| n.clone())
                .collect()
        };
        match event {
            seventv::Event::EmoteAdded {
                emote_set_id,
                actor_name,
                emote,
            } => {
                for name in channels_with_set(&emote_set_id) {
                    if let Some(channel) = state.channel_mut(&name) {
                        channel.add_seventv_emote(
                            seventv_emotes::parse_active_emote(&emote),
                            &actor_name,
                            now,
                        );
                    }
                }
            }
            seventv::Event::EmoteUpdated {
                emote_set_id,
                actor_name,
                emote_id,
                old_emote_name,
                emote_name,
            } => {
                for name in channels_with_set(&emote_set_id) {
                    if let Some(channel) = state.channel_mut(&name) {
                        channel.update_seventv_emote(
                            &emote_id,
                            &old_emote_name,
                            &emote_name,
                            &actor_name,
                            seventv_emotes::renamed,
                        );
                    }
                }
            }
            seventv::Event::EmoteRemoved {
                emote_set_id,
                actor_name,
                emote_id,
                emote_name,
            } => {
                for name in channels_with_set(&emote_set_id) {
                    if let Some(channel) = state.channel_mut(&name) {
                        channel.remove_seventv_emote(&emote_id, &emote_name, &actor_name, now);
                    }
                }
            }
            // TwitchChannel::updateSeventvUser
            seventv::Event::UserConnectionUpdated {
                user_id,
                actor_name,
                emote_set_id,
                connection_index,
                ..
            } => {
                let mut affected = false;
                for info in self.seventv_channels.values_mut() {
                    if info.user_id == user_id && info.twitch_connection_index == connection_index {
                        info.emote_set_id.clone_from(&emote_set_id);
                        affected = true;
                    }
                }
                if !affected {
                    return;
                }
                if let Some(api) = &self.seventv {
                    api.subscribe_user(&user_id, &emote_set_id);
                }
                let (http, tx, ctx) = (self.http.clone(), self.tx.clone(), self.ctx.clone());
                self.runtime.spawn(async move {
                    let result = seventv_emotes::fetch_emote_set(&http, &emote_set_id)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Update::EmoteSet {
                        user_id,
                        actor: actor_name,
                        result,
                    });
                    ctx.request_repaint();
                });
            }
            // Client::onCosmeticCreate. Paints aren't drawn yet.
            seventv::Event::CosmeticCreated {
                kind: seventv::CosmeticKind::Badge,
                data,
            } => {
                if let Ok(mut badges) = state.badges.write() {
                    badges
                        .seventv
                        .register(third_party::seventv_badge_id(&data), |id| {
                            third_party::seventv_badge(id, &data)
                        });
                }
            }
            // Client::onEntitlementCreate / onEntitlementDelete.
            seventv::Event::EntitlementCreated {
                kind: seventv::CosmeticKind::Badge,
                ref_id,
                user_id,
                ..
            } => {
                if let Ok(mut badges) = state.badges.write() {
                    badges.seventv.assign(&ref_id, &user_id);
                }
            }
            seventv::Event::EntitlementDeleted {
                kind: seventv::CosmeticKind::Badge,
                ref_id,
                user_id,
                ..
            } => {
                if let Ok(mut badges) = state.badges.write() {
                    badges.seventv.clear(&ref_id, &user_id);
                }
            }
            // SeventvPaints::addPaint, assignPaintToUsers and
            // clearPaintFromUsers; paints are keyed by Twitch login.
            seventv::Event::CosmeticCreated {
                kind: seventv::CosmeticKind::Paint,
                data,
            } => {
                if let Ok(mut paints) = state.paints.write() {
                    paints.add(&data);
                }
            }
            seventv::Event::EntitlementCreated {
                kind: seventv::CosmeticKind::Paint,
                ref_id,
                user_name,
                ..
            } => {
                if let Ok(mut paints) = state.paints.write() {
                    paints.assign(&ref_id, &user_name);
                }
            }
            seventv::Event::EntitlementDeleted {
                kind: seventv::CosmeticKind::Paint,
                ref_id,
                user_name,
                ..
            } => {
                if let Ok(mut paints) = state.paints.write() {
                    paints.clear(&ref_id, &user_name);
                }
            }
            // Personal emote sets are handled by apply_personal_seventv.
            seventv::Event::CosmeticCreated { .. }
            | seventv::Event::EntitlementCreated { .. }
            | seventv::Event::EntitlementDeleted { .. }
            | seventv::Event::EmoteSetCreated { .. }
            | seventv::Event::EmoteSetUpdated { .. } => {}
        }
    }

    /// The personal emote parts of `TwitchIrcServer::initEventAPIs` and
    /// `eventapi::Client` (`onEmoteSetCreate`, the `EmoteSet` entitlement,
    /// the flush at the end of `onEmoteSetUpdate`). Returns `true` if the
    /// event was about a personal set.
    fn apply_personal_seventv(&mut self, state: &mut ChatState, event: &seventv::Event) -> bool {
        let shared = state.personal_emotes.clone();
        let Ok(mut personal) = shared.write() else {
            return false;
        };
        match event {
            seventv::Event::EmoteSetCreated {
                emote_set_id,
                personal_or_commercial: true,
            } => {
                personal.create_set(emote_set_id);
                true
            }
            seventv::Event::EntitlementCreated {
                kind: seventv::CosmeticKind::EmoteSet,
                ref_id,
                user_id,
                user_name,
            } => {
                let Some(set) = personal.assign(ref_id, user_id) else {
                    return true;
                };
                drop(personal);
                if set.is_empty() {
                    // Wait for the set's emotes.
                    self.pending_personal_set = Some((ref_id.clone(), user_name.clone()));
                } else {
                    self.pending_personal_set = None;
                    state.upsert_personal_emotes(std::slice::from_ref(user_name), &set);
                }
                true
            }
            seventv::Event::EmoteSetUpdated { emote_set_id } => {
                let set = personal.set(emote_set_id);
                drop(personal);
                if let Some((pending, login)) = self.pending_personal_set.take()
                    && pending == *emote_set_id
                    && let Some(set) = set
                {
                    state.upsert_personal_emotes(&[login], &set);
                }
                false
            }
            seventv::Event::EmoteAdded {
                emote_set_id,
                emote,
                ..
            } if personal.has_set(emote_set_id) => {
                let parsed =
                    seventv_emotes::parse_set_emote(emote, seventv_emotes::SetKind::Personal);
                personal.update_set(emote_set_id, |set| {
                    if let Some(emote) = parsed
                        && !set.contains_key(&emote.name)
                    {
                        set.insert(emote.name.clone(), std::sync::Arc::new(emote));
                    }
                });
                true
            }
            seventv::Event::EmoteUpdated {
                emote_set_id,
                emote_id,
                old_emote_name,
                emote_name,
                ..
            } if personal.has_set(emote_set_id) => {
                personal.update_set(emote_set_id, |set| {
                    if let Some(key) = find_emote_key(set, old_emote_name, emote_id) {
                        let old = set.remove(&key).expect("key was found");
                        let new = seventv_emotes::renamed(&old, emote_name);
                        set.insert(new.name.clone(), std::sync::Arc::new(new));
                    }
                });
                true
            }
            seventv::Event::EmoteRemoved {
                emote_set_id,
                emote_id,
                emote_name,
                ..
            } if personal.has_set(emote_set_id) => {
                personal.update_set(emote_set_id, |set| {
                    if let Some(key) = find_emote_key(set, emote_name, emote_id) {
                        set.remove(&key);
                    }
                });
                true
            }
            _ => false,
        }
    }
}

/// `EmoteMap::findEmote`: by name if it has the ID, else by ID.
fn find_emote_key(map: &EmoteMap, name: &str, id: &str) -> Option<String> {
    if map.get(name).is_some_and(|e| e.id == id) {
        return Some(name.to_owned());
    }
    map.iter().find(|(_, e)| e.id == id).map(|(k, _)| k.clone())
}

/// `wss://host/path` through `CHATTERINO_MIRROR` (as `ws://mirror/host/path`)
/// for offline testing.
fn liveupdates_url(url: &str) -> String {
    let https = url.replacen("wss://", "https://", 1);
    let resolved = chatterino_providers::resolve_url(&https);
    if resolved == https {
        url.to_owned()
    } else {
        resolved
            .replacen("http://", "ws://", 1)
            .replacen("https://", "wss://", 1)
    }
}

/// The name of the open channel with this room ID.
fn channel_by_room(state: &ChatState, room_id: &str) -> Option<String> {
    state
        .channels
        .iter()
        .find(|c| c.room_state.room_id.as_deref() == Some(room_id))
        .map(|c| c.name.clone())
}

/// Forwards a live updates channel to the UI thread.
fn forward<E: Send + 'static>(
    runtime: &Handle,
    mut events: tokio::sync::mpsc::UnboundedReceiver<E>,
    tx: Sender<Update>,
    ctx: crate::Repaint,
    wrap: fn(E) -> Update,
) {
    runtime.spawn(async move {
        while let Some(event) = events.recv().await {
            if tx.send(wrap(event)).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
}
