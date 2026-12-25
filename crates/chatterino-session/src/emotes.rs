//! Loads emote lists and badges in the background.
//!
//! Global emotes and badges load at startup (`Application::initialize`,
//! `TwitchBadges::loadTwitchBadges`). A channel's emotes and badges load
//! once its room ID is known from `ROOMSTATE`
//! (`TwitchChannel::roomIdChanged`). Messages that arrive earlier show
//! those emotes as text, as in Chatterino.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chatterino_core::platform::Platform;
use chatterino_core::{ChatState, EmoteSets};
use chatterino_providers::badges::{self, BadgeSource, ExternalBadge, FfzBadgeList};
use chatterino_providers::extra_badges::{self, FfzApEntry, UserBadges};
use chatterino_providers::twitch::{BadgeImage, BadgeSets, HelixAuth};
use chatterino_providers::{EmoteMap, FetchError, Provider, bttv, ffz, seventv, twitch};
use tokio::runtime::Handle;

/// Badge images: the channel's own first, then global ones
/// (`TwitchChannel::twitchBadge`, then `TwitchBadges::badge`).
#[derive(Default)]
pub struct Badges {
    pub global: BadgeSets,
    pub channels: HashMap<String, BadgeSets>,
    /// 7TV name paints (the same registry as `ChatState::paints`).
    pub paints: chatterino_core::SharedPaints,
}

impl Badges {
    pub fn get(&self, channel: &str, set: &str, version: &str) -> Option<&Arc<BadgeImage>> {
        self.channels
            .get(channel)
            .and_then(|b| b.get(set, version))
            .or_else(|| self.global.get(set, version))
    }
}

/// Which of the extra badge lists are on (`showBadgesFfzAp` and friends);
/// a list only loads while its badge is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtraBadgeToggles {
    pub ffzap: bool,
    pub bluzyrino: bool,
    pub jilchat: bool,
    pub wydios: bool,
    pub badgehq: bool,
    pub homies_supporter: bool,
    pub homies_custom: bool,
}

impl ExtraBadgeToggles {
    /// The sources of the bulk lists (Wydios is looked up per user).
    const LISTS: [BadgeSource; 6] = [
        BadgeSource::FfzAp,
        BadgeSource::Bluzyrino,
        BadgeSource::JilChat,
        BadgeSource::BadgeHq,
        BadgeSource::HomiesCustom,
        BadgeSource::HomiesSupporter,
    ];

    fn on(&self, source: BadgeSource) -> bool {
        match source {
            BadgeSource::FfzAp => self.ffzap,
            BadgeSource::Bluzyrino => self.bluzyrino,
            BadgeSource::JilChat => self.jilchat,
            BadgeSource::Wydios => self.wydios,
            BadgeSource::BadgeHq => self.badgehq,
            BadgeSource::HomiesCustom => self.homies_custom,
            BadgeSource::HomiesSupporter => self.homies_supporter,
            _ => false,
        }
    }
}

/// Which emote providers are on (`enableBTTVGlobalEmotes` and friends,
/// `showUnlistedSevenTVEmotes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmoteProviders {
    pub bttv_global: bool,
    pub ffz_global: bool,
    pub seventv_global: bool,
    pub bttv_channel: bool,
    pub ffz_channel: bool,
    pub seventv_channel: bool,
    pub seventv_unlisted: bool,
    pub extra_badges: ExtraBadgeToggles,
}

impl Default for EmoteProviders {
    fn default() -> Self {
        Self {
            bttv_global: true,
            ffz_global: true,
            seventv_global: true,
            bttv_channel: true,
            ffz_channel: true,
            seventv_channel: true,
            seventv_unlisted: false,
            extra_badges: ExtraBadgeToggles::default(),
        }
    }
}

impl EmoteProviders {
    pub fn from_settings(s: &chatterino_settings::Settings) -> Self {
        use chatterino_settings::keys;
        Self {
            bttv_global: s.get(&keys::ENABLE_BTTV_GLOBAL_EMOTES),
            ffz_global: s.get(&keys::ENABLE_FFZ_GLOBAL_EMOTES),
            seventv_global: s.get(&keys::ENABLE_SEVEN_TV_GLOBAL_EMOTES),
            bttv_channel: s.get(&keys::ENABLE_BTTV_CHANNEL_EMOTES),
            ffz_channel: s.get(&keys::ENABLE_FFZ_CHANNEL_EMOTES),
            seventv_channel: s.get(&keys::ENABLE_SEVEN_TV_CHANNEL_EMOTES),
            seventv_unlisted: s.get(&keys::SHOW_UNLISTED_SEVEN_TV_EMOTES),
            extra_badges: ExtraBadgeToggles {
                ffzap: s.get(&keys::SHOW_BADGES_FFZ_AP),
                bluzyrino: s.get(&keys::SHOW_BADGES_BLUZYRINO),
                jilchat: s.get(&keys::SHOW_BADGES_JIL_CHAT),
                wydios: s.get(&keys::SHOW_BADGES_WYDIOS),
                badgehq: s.get(&keys::SHOW_BADGES_BADGE_HQ),
                homies_supporter: s.get(&keys::SHOW_BADGES_HOMIES_SUPPORTER),
                homies_custom: s.get(&keys::SHOW_BADGES_HOMIES_CUSTOM),
            },
        }
    }

    pub fn global(&self, provider: Provider) -> bool {
        match provider {
            Provider::Bttv => self.bttv_global,
            Provider::Ffz => self.ffz_global,
            Provider::SevenTv => self.seventv_global,
            Provider::Twitch | Provider::Emoji | Provider::Kick | Provider::YouTube => true,
        }
    }

    pub fn channel(&self, provider: Provider) -> bool {
        match provider {
            Provider::Bttv => self.bttv_channel,
            Provider::Ffz => self.ffz_channel,
            Provider::SevenTv => self.seventv_channel,
            Provider::Twitch | Provider::Emoji | Provider::Kick | Provider::YouTube => true,
        }
    }
}

const PROVIDERS: [Provider; 3] = [Provider::Bttv, Provider::Ffz, Provider::SevenTv];

enum Loaded {
    GlobalEmotes(Provider, EmoteMap),
    ChannelEmotes {
        channel: String,
        provider: Provider,
        emotes: EmoteMap,
    },
    GlobalBadges(BadgeSets),
    /// `ChatterinoBadges::loadChatterinoBadges`.
    ChatterinoBadges(HashMap<String, Arc<ExternalBadge>>),
    /// `FfzBadges::load`.
    FfzBadges(FfzBadgeList),
    /// FFZ:AP's supporters.
    FfzApBadges(HashMap<String, FfzApEntry>),
    /// A list of the other extra badge sources.
    ExtraBadges(BadgeSource, UserBadges),
    /// A channel's FFZ room: emotes and badges.
    FfzRoom {
        channel: String,
        room: ffz::FfzRoom,
    },
    ChannelBadges {
        channel: String,
        badges: BadgeSets,
    },
    /// A system message for a channel, after a manual reload.
    Notice {
        channel: String,
        text: String,
    },
    /// Several results of one task, in order.
    Many(Vec<Loaded>),
}

/// How often "Reload channel emotes" may run for a channel. chatterino7
/// waits 30 seconds (`SplitHeader::reloadChannelEmotes`); Technorino
/// lowered it to one second.
pub const RELOAD_COOLDOWN: Duration = Duration::from_secs(1);

pub struct EmoteLoader {
    runtime: Handle,
    client: reqwest::Client,
    ctx: crate::Repaint,
    auth: Option<HelixAuth>,
    tx: Sender<Loaded>,
    rx: Receiver<Loaded>,
    /// The room ID each channel's emotes were loaded for; for a Kick chat,
    /// its streamer's user ID.
    rooms: HashMap<String, String>,
    pub badges: Badges,
    /// Goes up when badges change, so layouts get redone.
    pub badge_generation: u64,
    /// When each channel's emotes were last reloaded by hand.
    last_reload: HashMap<String, Instant>,
    providers: EmoteProviders,
    /// When the extra badge lists load again.
    next_extra_refresh: Instant,
    /// Whether a task is answering Wydios lookups.
    wydios_running: bool,
}

impl EmoteLoader {
    pub fn new(runtime: Handle, client: reqwest::Client, ctx: crate::Repaint) -> Self {
        let (tx, rx) = channel();
        Self {
            runtime,
            client,
            ctx,
            auth: None,
            tx,
            rx,
            rooms: HashMap::new(),
            badges: Badges {
                // Until Helix answers, and for anonymous users.
                global: BadgeSets::bundled(),
                channels: HashMap::new(),
                paints: Default::default(),
            },
            badge_generation: 0,
            last_reload: HashMap::new(),
            providers: EmoteProviders::default(),
            next_extra_refresh: Instant::now() + extra_badges::REFRESH_INTERVAL,
            wydios_running: false,
        }
    }

    /// The emote provider settings at startup, before anything loads.
    pub fn init_providers(&mut self, providers: EmoteProviders) {
        seventv::set_show_unlisted(providers.seventv_unlisted);
        self.providers = providers;
    }

    /// Applies the emote provider settings: a provider turned off loses
    /// its emotes, one turned on loads them (the settings' `connect`
    /// callbacks in `BttvEmotes`, `TwitchIrcServer::reloadAll*`).
    /// Unlisted 7TV emotes need the 7TV sets loaded again.
    pub fn set_providers(&mut self, providers: EmoteProviders, state: &mut ChatState) {
        let old = std::mem::replace(&mut self.providers, providers);
        self.set_extra_badges(old.extra_badges, providers.extra_badges, state);
        if old == providers {
            return;
        }
        seventv::set_show_unlisted(providers.seventv_unlisted);
        let unlisted_changed = old.seventv_unlisted != providers.seventv_unlisted;
        for provider in PROVIDERS {
            let refetch = unlisted_changed && provider == Provider::SevenTv;
            let on = providers.global(provider);
            if on != old.global(provider) || (on && refetch) {
                if on {
                    self.spawn_global(provider);
                } else {
                    let mut sets = state.global_emotes.clone();
                    set(&mut sets, provider, EmoteMap::new());
                    state.set_global_emotes(sets);
                }
            }
            let on = providers.channel(provider);
            if on != old.channel(provider) || (on && refetch) {
                if on {
                    for (channel, room_id) in &self.rooms {
                        self.spawn_channel(provider, channel, room_id);
                    }
                } else {
                    for c in &mut state.channels {
                        set(&mut c.emotes, provider, EmoteMap::new());
                    }
                }
            }
        }
    }

    /// Turns the extra badge lists on and off: one turned off loses its
    /// badges, one turned on loads its list.
    fn set_extra_badges(
        &mut self,
        old: ExtraBadgeToggles,
        new: ExtraBadgeToggles,
        state: &mut ChatState,
    ) {
        for source in ExtraBadgeToggles::LISTS {
            if new.on(source) == old.on(source) {
                continue;
            }
            if new.on(source) {
                self.spawn_extra(source);
            } else if let Ok(mut b) = state.badges.write() {
                b.extra.clear(source);
            }
        }
        if new.wydios != self.wydios_running {
            self.wydios_running = new.wydios;
            let Ok(b) = state.badges.read() else { return };
            if new.wydios {
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                b.extra.wydios.set_requests(Some(tx));
                self.spawn_wydios(rx, state.badges.clone());
            } else {
                // Dropping the sender ends the task.
                b.extra.wydios.set_requests(None);
            }
        }
    }

    /// Fetches one extra badge list.
    fn spawn_extra(&self, source: BadgeSource) {
        let client = self.client.clone();
        self.spawn(async move {
            Ok(match source {
                BadgeSource::FfzAp => {
                    Loaded::FfzApBadges(extra_badges::fetch_ffzap(&client).await?)
                }
                BadgeSource::Bluzyrino => {
                    Loaded::ExtraBadges(source, extra_badges::fetch_bluzyrino(&client).await?)
                }
                BadgeSource::JilChat => {
                    Loaded::ExtraBadges(source, extra_badges::fetch_jilchat(&client).await?)
                }
                BadgeSource::BadgeHq => {
                    Loaded::ExtraBadges(source, extra_badges::fetch_badgehq(&client).await?)
                }
                BadgeSource::HomiesCustom => {
                    Loaded::ExtraBadges(source, extra_badges::fetch_homies_custom(&client).await?)
                }
                BadgeSource::HomiesSupporter => Loaded::ExtraBadges(
                    source,
                    extra_badges::fetch_homies_supporter(&client).await?,
                ),
                _ => return Err(FetchError::NotFound),
            })
        });
    }

    /// Answers Wydios lookups, a few at a time.
    fn spawn_wydios(
        &self,
        mut requests: tokio::sync::mpsc::UnboundedReceiver<String>,
        badges: chatterino_providers::badges::SharedBadges,
    ) {
        let client = self.client.clone();
        let ctx = self.ctx.clone();
        self.runtime.spawn(async move {
            let limit = Arc::new(tokio::sync::Semaphore::new(4));
            while let Some(user) = requests.recv().await {
                let Ok(permit) = limit.clone().acquire_owned().await else {
                    return;
                };
                let (client, badges, ctx) = (client.clone(), badges.clone(), ctx.clone());
                tokio::spawn(async move {
                    match extra_badges::fetch_wydios(&client, &user).await {
                        Ok(badge) => {
                            if let Ok(b) = badges.read() {
                                b.extra.wydios.set(&user, badge.map(Arc::new));
                            }
                            ctx.request_repaint();
                        }
                        Err(err) => tracing::debug!(%err, user, "Wydios badge lookup failed"),
                    }
                    drop(permit);
                });
            }
        });
    }

    /// Helix needs an account; without one, badges come from the bundled
    /// list and channels have no sub badges.
    pub fn set_auth(&mut self, auth: Option<HelixAuth>) {
        self.auth = auth;
        // Kick chats have nothing that needs the account.
        self.rooms
            .retain(|channel, _| Platform::of(channel) != Platform::Twitch);
        self.load_global_badges();
    }

    pub fn load_globals(&self) {
        for provider in PROVIDERS {
            if self.providers.global(provider) {
                self.spawn_global(provider);
            }
        }
        for source in ExtraBadgeToggles::LISTS {
            if self.providers.extra_badges.on(source) {
                self.spawn_extra(source);
            }
        }
        // Application::initialize: Chatterino and FFZ badges load once.
        let client = self.client.clone();
        self.spawn(async move {
            badges::fetch_chatterino_badges(&client)
                .await
                .map(Loaded::ChatterinoBadges)
        });
        let client = self.client.clone();
        self.spawn(async move {
            badges::fetch_ffz_badges(&client)
                .await
                .map(Loaded::FfzBadges)
        });
    }

    fn spawn_global(&self, provider: Provider) {
        let client = self.client.clone();
        self.spawn(async move {
            let emotes = match provider {
                Provider::Bttv => bttv::fetch_global(&client).await,
                Provider::Ffz => ffz::fetch_global(&client).await,
                Provider::SevenTv => seventv::fetch_global(&client).await,
                Provider::Twitch | Provider::Emoji | Provider::Kick | Provider::YouTube => {
                    return Err(FetchError::NotFound);
                }
            };
            emotes.map(|e| Loaded::GlobalEmotes(provider, e))
        });
    }

    /// Fetches one provider's emotes for a channel. FFZ's room also has
    /// the channel's mod and VIP badges.
    fn spawn_channel(&self, provider: Provider, channel: &str, room_id: &str) {
        let (c, id, client) = (channel.to_owned(), room_id.to_owned(), self.client.clone());
        if Platform::of(channel) == Platform::Kick {
            // The others have no emotes for Kick channels.
            if provider == Provider::SevenTv {
                self.spawn(async move {
                    let emotes = seventv::fetch_kick_channel(&client, &id).await;
                    channel_emotes(c, Provider::SevenTv, emotes)
                });
            }
            return;
        }
        match provider {
            Provider::Bttv => self.spawn(async move {
                let emotes = bttv::fetch_channel(&client, &id, &c).await;
                channel_emotes(c, Provider::Bttv, emotes)
            }),
            Provider::Ffz => self.spawn(async move {
                ffz::fetch_room(&client, &id)
                    .await
                    .map(|room| Loaded::FfzRoom { channel: c, room })
            }),
            Provider::SevenTv => self.spawn(async move {
                let emotes = seventv::fetch_channel(&client, &id).await;
                channel_emotes(c, Provider::SevenTv, emotes)
            }),
            Provider::Twitch | Provider::Emoji | Provider::Kick | Provider::YouTube => {}
        }
    }

    fn load_global_badges(&self) {
        let Some(auth) = self.auth.clone() else {
            return;
        };
        let client = self.client.clone();
        self.spawn(async move {
            twitch::fetch_global_badges(&client, &auth)
                .await
                .map(Loaded::GlobalBadges)
        });
    }

    /// The `reloadEmotes` split action and "Reload channel emotes"
    /// (`SplitHeader::reloadChannelEmotes`): fetches the channel's FFZ,
    /// BTTV and 7TV emotes again, on Kick only 7TV's, and says how it went
    /// in the channel.
    /// Does nothing within [`RELOAD_COOLDOWN`] of the last reload, or
    /// before the channel's room ID is known. Returns whether it reloaded.
    pub fn reload_channel_emotes(&mut self, channel: &str, now: Instant) -> bool {
        let Some(room_id) = self.rooms.get(channel).cloned() else {
            return false;
        };
        if self
            .last_reload
            .get(channel)
            .is_some_and(|last| now.duration_since(*last) < RELOAD_COOLDOWN)
        {
            return false;
        }
        self.last_reload.insert(channel.to_owned(), now);

        // The others have no emotes for Kick channels: there the number is
        // someone else's.
        let is_kick = Platform::of(channel) == Platform::Kick;
        if self.providers.ffz_channel && !is_kick {
            let (c, id, client) = (channel.to_owned(), room_id.clone(), self.client.clone());
            self.spawn_reload(async move {
                let room = ffz::fetch_room(&client, &id).await.map(|room| {
                    let has = !room.emotes.is_empty();
                    let channel = c.clone();
                    (Loaded::FfzRoom { channel, room }, has)
                });
                reloaded(c, "FrankerFaceZ", room)
            });
        }
        if self.providers.bttv_channel && !is_kick {
            let (c, id, client) = (channel.to_owned(), room_id.clone(), self.client.clone());
            self.spawn_reload(async move {
                let emotes = bttv::fetch_channel(&client, &id, &c).await.map(|emotes| {
                    let has = !emotes.is_empty();
                    let channel = c.clone();
                    let provider = Provider::Bttv;
                    (
                        Loaded::ChannelEmotes {
                            channel,
                            provider,
                            emotes,
                        },
                        has,
                    )
                });
                reloaded(c, "BetterTTV", emotes)
            });
        }
        if self.providers.seventv_channel {
            let (c, id, client) = (channel.to_owned(), room_id.clone(), self.client.clone());
            self.spawn_reload(async move {
                let emotes = if is_kick {
                    seventv::fetch_kick_channel(&client, &id).await
                } else {
                    seventv::fetch_channel(&client, &id).await
                };
                let emotes = emotes.map(|emotes| {
                    let has = !emotes.is_empty();
                    let channel = c.clone();
                    let provider = Provider::SevenTv;
                    (
                        Loaded::ChannelEmotes {
                            channel,
                            provider,
                            emotes,
                        },
                        has,
                    )
                });
                reloaded(c, "7TV", emotes)
            });
        }
        true
    }

    /// Fetches the global Twitch badges again
    /// (`TwitchBadges::loadTwitchBadges(channel)`, which the `reloadEmotes`
    /// action calls) and says "Global Twitch badges loaded." in `channel`.
    /// Without an account the bundled badges stay.
    pub fn reload_global_badges(&self, channel: &str) {
        let Some(auth) = self.auth.clone() else {
            return;
        };
        let (c, client) = (channel.to_owned(), self.client.clone());
        self.spawn_reload(async move {
            match twitch::fetch_global_badges(&client, &auth).await {
                Ok(badges) => Loaded::Many(vec![
                    Loaded::GlobalBadges(badges),
                    Loaded::Notice {
                        channel: c,
                        text: "Global Twitch badges loaded.".to_owned(),
                    },
                ]),
                Err(err) => {
                    tracing::warn!(%err, "Failed to load global badges");
                    Loaded::Many(Vec::new())
                }
            }
        });
    }

    /// Loads a channel's emotes and badges if its room ID is new.
    pub fn load_channel(&mut self, channel: &str, room_id: &str) {
        if self.rooms.get(channel).map(String::as_str) == Some(room_id) {
            return;
        }
        self.rooms.insert(channel.to_owned(), room_id.to_owned());
        // `TwitchChannel::refresh*ChannelEmotes` skip providers turned off.
        for provider in PROVIDERS {
            if self.providers.channel(provider) {
                self.spawn_channel(provider, channel, room_id);
            }
        }
        if let Some(auth) = self.auth.clone() {
            let (c, id, client) = (channel.to_owned(), room_id.to_owned(), self.client.clone());
            self.spawn(async move {
                twitch::fetch_channel_badges(&client, &auth, &id)
                    .await
                    .map(|badges| Loaded::ChannelBadges { channel: c, badges })
            });
        }
    }

    /// Call when `channel` is opened: one that was open before starts
    /// without the emotes it had, so they load again.
    pub fn channel_opened(&mut self, channel: &str) {
        self.rooms.remove(channel);
    }

    /// Loads the emotes of the Kick chat `key`, whose streamer has this
    /// user ID, each time the chat is opened
    /// (`KickChannel::reloadSeventvEmotes`).
    pub fn load_kick_channel(&mut self, key: &str, user_id: chatterino_kick::UserId) {
        let user_id = user_id.to_string();
        if self.providers.seventv_channel {
            self.spawn_channel(Provider::SevenTv, key, &user_id);
        }
        self.rooms.insert(key.to_owned(), user_id);
    }

    /// Applies whatever finished loading. Call once per frame.
    pub fn poll(&mut self, state: &mut ChatState) {
        // The extra badge lists refresh every half hour.
        if Instant::now() >= self.next_extra_refresh {
            self.next_extra_refresh = Instant::now() + extra_badges::REFRESH_INTERVAL;
            for source in ExtraBadgeToggles::LISTS {
                if self.providers.extra_badges.on(source) {
                    self.spawn_extra(source);
                }
            }
        }
        while let Ok(loaded) = self.rx.try_recv() {
            self.apply(state, loaded);
        }
    }

    fn apply(&mut self, state: &mut ChatState, loaded: Loaded) {
        match loaded {
            // Arrived after its provider was turned off.
            Loaded::GlobalEmotes(provider, _) if !self.providers.global(provider) => {}
            Loaded::GlobalEmotes(provider, emotes) => {
                let mut sets = state.global_emotes.clone();
                set(&mut sets, provider, emotes);
                state.set_global_emotes(sets);
            }
            Loaded::ChannelEmotes { provider, .. } if !self.providers.channel(provider) => {}
            Loaded::ChannelEmotes {
                channel,
                provider,
                emotes,
            } => {
                if let Some(c) = state.channel_mut(&channel) {
                    set(&mut c.emotes, provider, emotes);
                }
            }
            Loaded::ChatterinoBadges(users) => {
                if let Ok(mut b) = state.badges.write() {
                    b.set_chatterino(users);
                }
            }
            Loaded::FfzApBadges(list) => {
                if self.providers.extra_badges.ffzap
                    && let Ok(mut b) = state.badges.write()
                {
                    b.extra.set_ffzap(list);
                }
            }
            Loaded::ExtraBadges(source, users) => {
                if self.providers.extra_badges.on(source)
                    && let Ok(mut b) = state.badges.write()
                {
                    b.extra.set_users(source, users);
                }
            }
            Loaded::FfzBadges(list) => {
                if let Ok(mut b) = state.badges.write() {
                    b.set_ffz(list);
                }
            }
            Loaded::FfzRoom { channel, room } => {
                if let Some(c) = state.channel_mut(&channel) {
                    if self.providers.ffz_channel {
                        set(&mut c.emotes, Provider::Ffz, room.emotes);
                    }
                    c.ffz_badges = room.badges;
                }
            }
            Loaded::GlobalBadges(badges) => {
                self.badges.global = badges;
                self.badge_generation += 1;
            }
            Loaded::ChannelBadges { channel, badges } => {
                self.badges.channels.insert(channel, badges);
                self.badge_generation += 1;
            }
            Loaded::Notice { channel, text } => {
                if let Some(c) = state.channel_mut(&channel) {
                    c.push(chatterino_core::Message::system(&text));
                }
            }
            Loaded::Many(all) => {
                for loaded in all {
                    self.apply(state, loaded);
                }
            }
        }
    }

    /// Like `spawn`, for tasks that always produce a result.
    fn spawn_reload<F>(&self, task: F)
    where
        F: Future<Output = Loaded> + Send + 'static,
    {
        self.spawn(async move { Ok(task.await) });
    }

    fn spawn<F>(&self, task: F)
    where
        F: Future<Output = Result<Loaded, FetchError>> + Send + 'static,
    {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.runtime.spawn(async move {
            match task.await {
                Ok(loaded) => {
                    let _ = tx.send(loaded);
                    ctx.request_repaint();
                }
                // A channel without emotes on a provider is normal.
                Err(FetchError::NotFound) => {}
                Err(err) => tracing::warn!(%err, "loading emotes or badges failed"),
            }
        });
    }
}

fn channel_emotes(
    channel: String,
    provider: Provider,
    emotes: Result<EmoteMap, FetchError>,
) -> Result<Loaded, FetchError> {
    emotes.map(|emotes| Loaded::ChannelEmotes {
        channel,
        provider,
        emotes,
    })
}

/// A manual reload's result and the message C++ shows for it
/// (`BttvEmotes::loadChannel` and friends with `manualRefresh`).
fn reloaded(
    channel: String,
    provider_name: &str,
    result: Result<(Loaded, bool), FetchError>,
) -> Loaded {
    let no_emotes = || format!("This channel has no {provider_name} channel emotes.");
    let (loaded, text) = match result {
        Ok((loaded, true)) => (
            Some(loaded),
            format!("{provider_name} channel emotes reloaded."),
        ),
        Ok((loaded, false)) => (Some(loaded), no_emotes()),
        Err(FetchError::NotFound) => (None, no_emotes()),
        Err(err) => (
            None,
            format!("Failed to fetch {provider_name} channel emotes. (Error: {err})"),
        ),
    };
    let notice = Loaded::Notice { channel, text };
    Loaded::Many(loaded.into_iter().chain([notice]).collect())
}

fn set(sets: &mut EmoteSets, provider: Provider, emotes: EmoteMap) {
    let emotes = Arc::new(emotes);
    match provider {
        Provider::Bttv => sets.bttv = emotes,
        Provider::Ffz => sets.ffz = emotes,
        Provider::SevenTv => sets.seventv = emotes,
        Provider::Twitch | Provider::Emoji | Provider::Kick | Provider::YouTube => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(name: &str) -> EmoteMap {
        let emote = chatterino_providers::Emote {
            name: name.to_owned(),
            id: name.to_owned(),
            provider: Provider::Bttv,
            images: chatterino_providers::ImageSet::from_urls([None, None, None], [28.0, 28.0]),
            zero_width: false,
            tooltip: String::new(),
            home_page: None,
        };
        EmoteMap::from([(name.to_owned(), Arc::new(emote))])
    }

    #[test]
    fn a_channel_that_is_opened_again_loads_again() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut loader = EmoteLoader::new(
            runtime.handle().clone(),
            chatterino_providers::http_client(),
            crate::Repaint::new(|_| {}),
        );
        // The runtime never runs, so what is asked for stays waiting.
        let waiting = || runtime.metrics().num_alive_tasks();
        let before = waiting();
        loader.channel_opened("forsen");
        loader.load_channel("forsen", "1");
        let asked = waiting() - before;
        assert!(asked > 0);
        // Twitch says the room's ID again with every room mode change.
        loader.load_channel("forsen", "1");
        assert_eq!(waiting() - before, asked);
        loader.channel_opened("forsen");
        loader.load_channel("forsen", "1");
        assert_eq!(waiting() - before, 2 * asked);
    }

    #[test]
    fn provider_toggles_clear_and_ignore_emotes() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut loader = EmoteLoader::new(
            runtime.handle().clone(),
            chatterino_providers::http_client(),
            crate::Repaint::new(|_| {}),
        );
        let mut state = ChatState::default();
        state.open("forsen");
        loader.apply(
            &mut state,
            Loaded::GlobalEmotes(Provider::Bttv, map("FeelsGoodMan")),
        );
        loader.apply(
            &mut state,
            Loaded::ChannelEmotes {
                channel: "forsen".into(),
                provider: Provider::SevenTv,
                emotes: map("forsenE"),
            },
        );
        assert_eq!(state.global_emotes.bttv.len(), 1);
        assert_eq!(state.channel("forsen").unwrap().emotes.seventv.len(), 1);

        let off = EmoteProviders {
            bttv_global: false,
            seventv_channel: false,
            ..EmoteProviders::default()
        };
        loader.set_providers(off, &mut state);
        assert!(state.global_emotes.bttv.is_empty());
        assert!(state.channel("forsen").unwrap().emotes.seventv.is_empty());

        // A fetch that was already running when the provider was turned off.
        loader.apply(
            &mut state,
            Loaded::GlobalEmotes(Provider::Bttv, map("FeelsGoodMan")),
        );
        assert!(state.global_emotes.bttv.is_empty());
        loader.apply(&mut state, Loaded::GlobalEmotes(Provider::Ffz, map("LilZ")));
        assert_eq!(state.global_emotes.ffz.len(), 1);
    }

    #[test]
    fn a_kick_channels_emotes_are_reloaded_from_7tv_alone() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        // Nothing can be reached through this, so every site asked is named
        // in a line that says so.
        chatterino_twitch::install_crypto_provider();
        let nowhere = reqwest::Proxy::all("http://127.0.0.1:9").unwrap();
        let http = reqwest::Client::builder().proxy(nowhere).build().unwrap();
        let mut loader =
            EmoteLoader::new(runtime.handle().clone(), http, crate::Repaint::new(|_| {}));
        let mut state = ChatState::default();
        let wait = |ms| {
            runtime.block_on(async { tokio::time::sleep(Duration::from_millis(ms)).await });
        };
        let mut asked = |channel: &str, sites: usize| {
            state.open(channel);
            loader.rooms.insert(channel.to_owned(), "7".to_owned());
            assert!(loader.reload_channel_emotes(channel, Instant::now()));
            let deadline = Instant::now() + Duration::from_secs(20);
            while state.channel(channel).unwrap().messages.len() < sites {
                assert!(Instant::now() < deadline, "{channel}");
                wait(5);
                loader.poll(&mut state);
            }
            // Whatever else was asked fails just as fast.
            wait(50);
            loader.poll(&mut state);
            let messages = &state.channel(channel).unwrap().messages;
            let mut lines: Vec<String> = messages.iter().map(|m| m.text.to_string()).collect();
            lines.sort();
            lines
        };
        let kick = asked("kick:xqc", 1);
        assert_eq!(kick.len(), 1, "{kick:?}");
        assert!(kick[0].starts_with("Failed to fetch 7TV"), "{kick:?}");
        assert!(kick[0].contains("/users/kick/7"), "{kick:?}");
        let twitch = asked("xqc", 3);
        assert_eq!(twitch.len(), 3, "{twitch:?}");
        assert!(twitch[0].contains("/users/twitch/7"), "{twitch:?}");
    }
}
