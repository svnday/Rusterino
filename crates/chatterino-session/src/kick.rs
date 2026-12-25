//! Kick chats: finds the channel of each open one, reads them all through
//! one [`Feed`], and what the add-chat dialogs show about a name while it
//! is typed.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chatterino_core::channel_pick::ChatTarget;
use chatterino_core::platform::{Platform, split_key};
use chatterino_core::{ChatBlock, ChatState, Message, site_chat};
use chatterino_kick::{
    Channel, ChatMessage, EmoteSet, Event, Feed, FeedUpdate, Livestream, Member, Modes, Room, Site,
    SiteError, content, slug,
};
use chatterino_kick_api::Me;
use chatterino_providers::EmoteMap;
use chatterino_settings::{Settings, keys};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::Repaint;
use crate::emotes::EmoteLoader;
use crate::youtube::{TYPING_PAUSE, Tone};

/// How often an open chat's channel is looked up again, for its title and
/// viewers: this long, and up to [`REFRESH_SPREAD`] more so that many
/// chats don't all ask at once.
const REFRESH: Duration = Duration::from_secs(150);
const REFRESH_SPREAD: Duration = Duration::from_secs(60);

/// How soon to look a channel up again that couldn't be. Doubles up to
/// [`MAX_RETRY`], and starts at [`REFUSED_RETRY`] when Kick said no.
const RETRY: Duration = Duration::from_secs(5);
const REFUSED_RETRY: Duration = Duration::from_secs(60);
const MAX_RETRY: Duration = Duration::from_secs(300);

/// Requests to Kick at a time, however many chats are opened at once.
const REQUESTS_AT_ONCE: usize = 3;

/// How often to ask for the messages from before joining.
const HISTORY_TRIES: u32 = 3;

/// How long a look-up may still have a stream or the modes wrong after they
/// changed.
const SETTLE: Duration = Duration::from_secs(60);

/// How long an answer about a typed name holds, and a failure to get one.
const ANSWER_HOLDS: Duration = Duration::from_secs(120);
const FAILURE_HOLDS: Duration = Duration::from_secs(30);

/// Whose emote page has Kick's own emotes, and few others.
const EMOTES_OF: &str = "kick";

/// Work that stops when this is dropped.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// An open chat.
struct Open {
    /// Tells its updates from those of a chat closed and opened again.
    serial: u64,
    /// Looks the channel up, now and every few minutes.
    _look_ups: Task,
    history: Option<Task>,
    /// Asks what the signed-in user is here.
    standing: Option<Task>,
    /// How many messages of theirs there were when that was asked.
    standing_asked_at: u64,
    /// What kept them from chatting then.
    block_asked_at: Option<ChatBlock>,
    /// Kick didn't say what the user is here.
    standing_unclear: bool,
    /// Once it is found.
    channel: Option<Channel>,
    modes: Modes,
    /// When the chat last said that they changed.
    modes_changed: Option<Instant>,
    /// When the chat last said that a stream started, and which, or that it
    /// ended.
    live_event: Option<(Instant, Option<Livestream>)>,
    /// It was said that the channel can't be looked up.
    troubled: bool,
    /// The line last shown about it, so it isn't repeated.
    last_line: String,
}

/// News for one chat.
#[derive(Debug, Clone)]
enum Update {
    LookedUp {
        /// When the request was sent.
        asked: Instant,
        result: Result<Box<Channel>, SiteError>,
    },
    Joined,
    Lost(String),
    History(Vec<ChatMessage>),
    /// What the user with this name is here.
    Standing(String, Result<Member, SiteError>),
    Event(Event),
}

/// An update for the chat with this key and [`Open::serial`].
type ChatUpdate = (String, u64, Update);

/// Sends updates to [`KickChats::poll`].
#[derive(Clone)]
struct Updates {
    tx: Sender<ChatUpdate>,
    repaint: Repaint,
}

impl Updates {
    fn send(&self, key: &str, serial: u64, update: Update) {
        let wait = crate::session::chat_wake(&self.repaint, key);
        if self.tx.send((key.to_owned(), serial, update)).is_ok() {
            self.repaint.request_repaint_after(wait);
        }
    }
}

/// The chats that read a room: more than one when a channel is open by two
/// names.
#[derive(Default)]
struct RoomChats {
    /// The feed has joined it.
    joined: bool,
    /// Their keys and [`Open::serial`]s.
    chats: Vec<(String, u64)>,
}

#[derive(Clone, Default)]
struct Rooms(Arc<Mutex<HashMap<Room, RoomChats>>>);

impl Rooms {
    fn lock(&self) -> MutexGuard<'_, HashMap<Room, RoomChats>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands an update of the feed to the chats that read its room now, so
    /// that a chat opened later doesn't get it.
    fn hand_out(&self, update: FeedUpdate, updates: &Updates) {
        let (room, update) = match update {
            FeedUpdate::Joined(room) => (room, Update::Joined),
            FeedUpdate::Lost(room, why) => (room, Update::Lost(why)),
            FeedUpdate::Event(room, event) => (room, Update::Event(event)),
        };
        let mut rooms = self.lock();
        let Some(room) = rooms.get_mut(&room) else {
            return;
        };
        match update {
            Update::Joined => room.joined = true,
            Update::Lost(_) => room.joined = false,
            _ => {}
        }
        for (key, serial) in &room.chats {
            updates.send(key, *serial, update.clone());
        }
    }
}

/// What a typed name turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookUp {
    Searching,
    Found {
        /// The name in the channel's link.
        slug: String,
        /// The title of the stream, if there is one.
        live: Option<String>,
    },
    NotFound,
    /// Kick couldn't be reached or read.
    Trouble,
}

struct Preview {
    slug: String,
    /// When the result came.
    since: Instant,
    done: bool,
    _task: Task,
    result: LookUp,
}

impl Preview {
    /// Whether to look it up again.
    fn is_old(&self) -> bool {
        self.done && self.since.elapsed() > self.result.holds()
    }
}

/// Kick's own emotes, which everyone can use.
#[derive(Default)]
struct OwnEmotes {
    task: Option<Task>,
    /// For the emote picker and completion.
    images: Arc<EmoteMap>,
    /// By name.
    ids: HashMap<String, u64>,
}

/// A typed name, and what it turned out to be.
type Previewed = (String, LookUp);

pub struct KickChats {
    runtime: Handle,
    site: Site,
    feed: Feed,
    rooms: Rooms,
    open: HashMap<String, Open>,
    next_serial: u64,
    /// Whose turn it is to ask Kick something.
    turns: Arc<Semaphore>,
    updates: Updates,
    received: Receiver<ChatUpdate>,
    preview: Option<Preview>,
    previews: (Sender<Previewed>, Receiver<Previewed>),
    /// Who is signed in.
    me: Option<Me>,
    emotes: OwnEmotes,
    emote_sets: (Sender<Vec<EmoteSet>>, Receiver<Vec<EmoteSet>>),
}

impl KickChats {
    pub fn new(runtime: Handle, http: reqwest::Client, repaint: Repaint) -> Self {
        let site = Site::new(http);
        let (feed, mut news) = {
            let _guard = runtime.enter();
            Feed::start(site.clone())
        };
        let (tx, received) = channel();
        let updates = Updates { tx, repaint };
        let rooms = Rooms::default();
        let (readers, to_chats) = (rooms.clone(), updates.clone());
        // Ends with the feed, when `feed` is dropped.
        runtime.spawn(async move {
            while let Some(update) = news.recv().await {
                readers.hand_out(update, &to_chats);
            }
        });
        Self {
            runtime,
            site,
            feed,
            rooms,
            open: HashMap::new(),
            next_serial: 0,
            turns: Arc::new(Semaphore::new(REQUESTS_AT_ONCE)),
            updates,
            received,
            preview: None,
            previews: channel(),
            me: None,
            emotes: OwnEmotes::default(),
            emote_sets: channel(),
        }
    }

    /// Who is signed in now. Until a message of theirs says so, Kick has to
    /// be asked what they are in each chat.
    pub(crate) fn set_me(&mut self, me: Option<&Me>, state: &mut ChatState) {
        let same = |a: &Me| me.is_some_and(|b| a.user_id == b.user_id && a.name == b.name);
        if self.me.as_ref().map_or(me.is_none(), same) {
            return;
        }
        state.set_site_login(Platform::Kick, me.map(|me| &*me.name));
        self.me = me.cloned();
        let keys: Vec<String> = self.open.keys().cloned().collect();
        for key in keys {
            self.ask_standing(&key, state);
        }
        if self.me.is_some() && self.emotes.task.is_none() {
            self.load_emotes();
        }
    }

    pub(crate) fn site(&self) -> &Site {
        &self.site
    }

    /// The channel of the chat `key`, once it is found.
    pub(crate) fn channel(&self, key: &str) -> Option<&Channel> {
        self.open.get(key)?.channel.as_ref()
    }

    /// Whether the chat `key` is being read, so that it shows what happens
    /// there.
    pub(crate) fn is_joined(&self, key: &str) -> bool {
        let rooms = self.rooms.lock();
        let room = self.channel(key).and_then(|c| rooms.get(&c.room()));
        room.is_some_and(|room| room.joined)
    }

    /// Whether the signed-in user can moderate `chat`. When Kick didn't say,
    /// they can try until a message of theirs has no moderator badge.
    pub(crate) fn can_moderate(&self, chat: &chatterino_core::Channel) -> bool {
        let (Some(me), Some(open)) = (&self.me, self.open.get(&chat.name)) else {
            return false;
        };
        let owns = open.channel.as_ref().map(|c| c.user_id) == Some(me.user_id);
        owns || chat.has_mod_rights() || (open.standing_unclear && !chat.standing_known)
    }

    /// `text` with the names of Kick's own emotes as Kick wants them
    /// (`KickChannel::prepareMessage`).
    pub(crate) fn with_emotes(&self, text: &str) -> String {
        let word = |word: &str| match self.emotes.ids.get(word) {
            Some(id) => content::emote_code(*id, word),
            None => word.to_owned(),
        };
        let words: Vec<String> = text.split_whitespace().map(word).collect();
        words.join(" ")
    }

    fn load_emotes(&mut self) {
        let (site, turns) = (self.site.clone(), self.turns.clone());
        let (tx, repaint) = (self.emote_sets.0.clone(), self.updates.repaint.clone());
        self.emotes.task = Some(Task(self.runtime.spawn(async move {
            let mut wait = REFUSED_RETRY;
            loop {
                let result = {
                    let _turn = turns.acquire().await;
                    site.emotes(EMOTES_OF).await
                };
                match result {
                    Ok(sets) => {
                        let _ = tx.send(sets);
                        repaint.request_repaint();
                        return;
                    }
                    Err(err) => tracing::warn!(%err, "Kick's own emotes"),
                }
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(MAX_RETRY);
            }
        })));
    }

    fn set_emotes(&mut self, sets: Vec<EmoteSet>, state: &mut ChatState) {
        let own = sets.into_iter().filter(|set| !set.is_channel);
        let (mut images, mut ids) = (EmoteMap::new(), HashMap::new());
        for emote in own.flat_map(|set| set.emotes) {
            if !emote.subscribers_only {
                let image = site_chat::emote(&content::emote_url(emote.id), &emote.name);
                images.insert(emote.name.clone(), Arc::new(image));
                ids.insert(emote.name, emote.id);
            }
        }
        self.emotes.images = Arc::new(images);
        self.emotes.ids = ids;
        for key in self.open.keys() {
            if let Some(channel) = state.channel_mut(key) {
                channel.site_emotes = self.emotes.images.clone();
            }
        }
    }

    /// Has Kick say what the signed-in user is in the chat `key`.
    fn ask_standing(&mut self, key: &str, state: &ChatState) {
        let Some(open) = self.open.get_mut(key) else {
            return;
        };
        open.standing_unclear = false;
        open.standing = None;
        let chat = state.channel(key);
        open.standing_asked_at = chat.map_or(0, |c| c.own_messages);
        open.block_asked_at = chat.and_then(|c| c.chat_block);
        let (Some(channel), Some(me)) = (&open.channel, &self.me) else {
            return;
        };
        let (site, turns, updates) = (self.site.clone(), self.turns.clone(), self.updates.clone());
        let (slug, name) = (channel.slug.clone(), me.name.clone());
        let (key, serial) = (key.to_owned(), open.serial);
        open.standing = Some(Task(self.runtime.spawn(async move {
            let member = {
                let _turn = turns.acquire().await;
                site.member(&slug, &name).await
            };
            updates.send(&key, serial, Update::Standing(name, member));
        })));
    }

    /// The page of a chat's channel.
    pub(crate) fn url(&self, key: &str) -> Option<String> {
        let found = self.open.get(key).and_then(|o| o.channel.as_ref());
        let slug = match found {
            Some(channel) => channel.slug.clone(),
            None => slug::parse(split_key(key).1)?,
        };
        Some(format!("https://kick.com/{slug}"))
    }

    /// Reads a chat again from the start, as "Reconnect" asks.
    pub fn reconnect(&mut self, key: &str, state: &mut ChatState) {
        if self.close(key) {
            self.start(key.to_owned(), state);
        }
    }

    /// Starts reading the Kick chats among `state`'s that aren't read yet,
    /// and stops for those that were closed.
    pub(crate) fn sync(&mut self, state: &mut ChatState) {
        let keys: HashSet<&str> = state
            .channels
            .iter()
            .map(|c| c.name.as_str())
            .filter(|name| Platform::of(name) == Platform::Kick)
            .collect();
        let closed: Vec<String> = self
            .open
            .keys()
            .filter(|key| !keys.contains(key.as_str()))
            .cloned()
            .collect();
        let new: Vec<String> = keys
            .into_iter()
            .filter(|key| !self.open.contains_key(*key))
            .map(str::to_owned)
            .collect();
        for key in closed {
            self.close(&key);
        }
        for key in new {
            self.start(key, state);
        }
    }

    fn start(&mut self, key: String, state: &mut ChatState) {
        let Some(slug) = slug::parse(split_key(&key).1) else {
            // Only a hand-edited layout gets here.
            if let Some(channel) = state.channel_mut(&key)
                && channel.messages.is_empty()
            {
                channel.push(Message::system("This isn't a Kick channel."));
            }
            return;
        };
        let serial = self.next_serial;
        self.next_serial += 1;
        let (updates, name) = (self.updates.clone(), key.clone());
        let look_ups = look_ups(self.site.clone(), slug, self.turns.clone(), move |update| {
            updates.send(&name, serial, update);
        });
        if let Some(channel) = state.channel_mut(&key) {
            channel.site_emotes = self.emotes.images.clone();
        }
        self.open.insert(
            key,
            Open {
                serial,
                _look_ups: Task(self.runtime.spawn(look_ups)),
                history: None,
                standing: None,
                standing_asked_at: 0,
                block_asked_at: None,
                standing_unclear: false,
                channel: None,
                modes: Modes::default(),
                modes_changed: None,
                live_event: None,
                troubled: false,
                last_line: String::new(),
            },
        );
    }

    /// Stops reading a chat; whether it was open.
    fn close(&mut self, key: &str) -> bool {
        let Some(open) = self.open.remove(key) else {
            return false;
        };
        if let Some(channel) = &open.channel {
            self.leave(channel.room(), open.serial);
        }
        true
    }

    /// Has the feed report `room` to a chat too. Whether it is joined
    /// already, which the feed only says once.
    fn enter(&self, room: Room, key: &str, serial: u64) -> bool {
        let mut rooms = self.rooms.lock();
        let entry = rooms.entry(room);
        if matches!(entry, Entry::Vacant(_)) {
            self.feed.join(room);
        }
        let room = entry.or_default();
        room.chats.push((key.to_owned(), serial));
        room.joined
    }

    /// Undoes [`Self::enter`]. The feed leaves the room with its last chat.
    fn leave(&self, room: Room, serial: u64) {
        let mut rooms = self.rooms.lock();
        if let Entry::Occupied(mut entry) = rooms.entry(room) {
            entry.get_mut().chats.retain(|(_, s)| *s != serial);
            if entry.get().chats.is_empty() {
                entry.remove();
                self.feed.part(room);
            }
        }
    }

    /// What happened since the last call, for chats that are still open.
    pub(crate) fn poll(
        &mut self,
        state: &mut ChatState,
        settings: &Settings,
        emotes: &mut EmoteLoader,
    ) -> usize {
        if let Some(sets) = self.emote_sets.1.try_iter().last() {
            self.set_emotes(sets, state);
        }
        let updates: Vec<_> = self.received.try_iter().collect();
        let count = updates.len();
        for (key, serial, update) in updates {
            if self.open.get(&key).is_some_and(|o| o.serial == serial) {
                self.apply(&key, update, state, settings, emotes);
            }
        }
        count
    }

    fn apply(
        &mut self,
        key: &str,
        update: Update,
        state: &mut ChatState,
        settings: &Settings,
        emotes: &mut EmoteLoader,
    ) {
        let Some(open) = self.open.get_mut(key) else {
            return;
        };
        match update {
            Update::LookedUp {
                asked,
                result: Ok(found),
            } => {
                open.troubled = false;
                open.show(&found, asked, state, key);
                let (serial, room, user_id) = (open.serial, found.room(), found.user_id);
                let modes = found.modes.clone();
                let before = open.channel.replace(*found).map(|c| c.room());
                // The chat says when they change, but not what changed while
                // it was lost.
                let outdated = (open.modes_changed).is_some_and(|at| asked < at + SETTLE);
                if before != Some(room) || (modes != open.modes && !outdated) {
                    state.set_site_modes(key, crate::kick_message::room_state(&modes));
                    open.modes = modes;
                }
                if before == Some(room) {
                    return;
                }
                emotes.load_kick_channel(key, user_id);
                if let Some(before) = before {
                    self.leave(before, serial);
                }
                if self.enter(room, key, serial) {
                    self.joined(key, state, settings);
                }
                self.ask_standing(key, state);
            }
            Update::LookedUp {
                result: Err(err), ..
            } => {
                if open.channel.is_some() {
                    // The chat goes on without a new title.
                    tracing::debug!(key, %err, "Kick channel look-up");
                    return;
                }
                tracing::warn!(key, %err, "Kick channel look-up");
                let line = match err {
                    SiteError::NotFound => "Kick has no channel with this name.".to_owned(),
                    _ if open.troubled => return,
                    SiteError::Network(_) => "Can't reach Kick right now. Trying again...".into(),
                    err => format!("{err}. Trying again..."),
                };
                open.troubled = true;
                open.say(line, state, key);
            }
            Update::Joined => {
                self.joined(key, state, settings);
                // Nobody says that a ban ended while the chat was lost.
                if state.channel(key).is_some_and(|c| c.chat_block.is_some()) {
                    self.ask_standing(key, state);
                }
            }
            Update::Lost(why) => {
                tracing::warn!(key, why, "Kick chat");
                let line = "Can't reach the Kick chat right now. Trying again...";
                open.say(line.to_owned(), state, key);
            }
            Update::History(messages) => {
                if let Some(about) = &open.channel {
                    crate::kick_message::add_history(state, key, &messages, about);
                }
            }
            Update::Standing(name, member) => {
                if self.me.as_ref().is_none_or(|me| me.name != name) {
                    return;
                }
                let Some(channel) = state.channel_mut(key) else {
                    return;
                };
                let is_banned = member.as_ref().ok().and_then(|m| m.is_banned);
                // A ban since then is a new one.
                if is_banned == Some(false)
                    && channel.chat_block.is_some()
                    && channel.chat_block == open.block_asked_at
                {
                    channel.chat_block = None;
                    channel.set_send_wait(0);
                }
                match member {
                    // A message of theirs since says it too, and knows best.
                    _ if channel.own_messages > open.standing_asked_at => {}
                    Ok(Member {
                        is_moderator: Some(is_moderator),
                        is_owner,
                        ..
                    }) => channel.told_standing(is_moderator, is_owner),
                    Ok(_) => open.standing_unclear = true,
                    Err(err) => {
                        tracing::warn!(key, %err, "Kick standing");
                        open.standing_unclear = true;
                    }
                }
            }
            Update::Event(Event::WentLive(stream)) => {
                open.live_event = Some((Instant::now(), Some(stream.clone())));
                let (Some(about), Some(channel)) = (&open.channel, state.channel_mut(key)) else {
                    return;
                };
                let started = live_stream(about, &stream);
                let known = &channel.live.status;
                // The end of the last one can be missed while the chat is lost.
                if known.live && (stream.id.is_none() || known.stream_id == started.id) {
                    channel.update_stream_title(&stream.title);
                } else {
                    channel.update_stream_status(Some(&started), chrono::Utc::now());
                }
            }
            Update::Event(Event::WentOffline) => {
                open.live_event = Some((Instant::now(), None));
                if let Some(channel) = state.channel_mut(key) {
                    channel.update_stream_status(None, chrono::Utc::now());
                }
            }
            Update::Event(event) => {
                if matches!(event, Event::ModesChanged(_)) {
                    open.modes_changed = Some(Instant::now());
                }
                if let Some(about) = &open.channel {
                    crate::kick_message::apply(state, key, event, about, &mut open.modes);
                }
            }
        }
    }

    /// The chat is live, for the first time or again: says so, and gets
    /// what was written before.
    fn joined(&mut self, key: &str, state: &mut ChatState, settings: &Settings) {
        let Some(open) = self.open.get_mut(key) else {
            return;
        };
        open.say("Joined the chat.".to_owned(), state, key);
        // KickChannel::loadRecentMessages
        let wanted = settings.get(&keys::LOAD_TWITCH_MESSAGE_HISTORY_ON_CONNECT);
        let Some(channel_id) = open.channel.as_ref().map(|c| c.channel_id) else {
            return;
        };
        if !wanted {
            return;
        }
        let (site, turns, updates) = (self.site.clone(), self.turns.clone(), self.updates.clone());
        let (key, serial) = (key.to_owned(), open.serial);
        open.history = Some(Task(self.runtime.spawn(async move {
            for attempt in 1..=HISTORY_TRIES {
                let result = {
                    let _turn = turns.acquire().await;
                    site.history(channel_id).await
                };
                match result {
                    Ok(history) => {
                        updates.send(&key, serial, Update::History(history.messages));
                        return;
                    }
                    Err(err) => tracing::warn!(key, %err, "Kick chat history"),
                }
                tokio::time::sleep(RETRY * attempt).await;
            }
        })));
    }

    /// Looks the channel `slug` up unless that was the last one looked up,
    /// and says what is known so far. Call it whenever the dialog is drawn.
    pub fn look_up(&mut self, slug: &str) -> LookUp {
        for (of, result) in self.previews.1.try_iter() {
            if let Some(preview) = &mut self.preview
                && preview.slug == of
            {
                preview.result = result;
                preview.since = Instant::now();
                preview.done = true;
            }
        }
        let known = self.preview.as_ref().filter(|p| p.slug == slug);
        // What was known stays until there is a new answer.
        let result = known.map_or(LookUp::Searching, |p| p.result.clone());
        if known.is_some_and(|p| !p.is_old()) {
            return result;
        }
        let (site, tx) = (self.site.clone(), self.previews.0.clone());
        let (repaint, wanted) = (self.updates.repaint.clone(), slug.to_owned());
        let task = self.runtime.spawn(async move {
            tokio::time::sleep(TYPING_PAUSE).await;
            let result = match site.channel(&wanted).await {
                Ok(channel) => LookUp::Found {
                    slug: channel.slug,
                    live: channel.livestream.map(|stream| stream.title),
                },
                Err(SiteError::NotFound) => LookUp::NotFound,
                Err(err) => {
                    tracing::warn!(slug = wanted, %err, "Kick look-up");
                    LookUp::Trouble
                }
            };
            let holds = result.holds();
            let _ = tx.send((wanted, result));
            repaint.request_repaint();
            // To ask again while the dialog is still open.
            repaint.request_repaint_after(holds);
        });
        self.preview = Some(Preview {
            slug: slug.to_owned(),
            since: Instant::now(),
            done: false,
            _task: Task(task),
            result: result.clone(),
        });
        result
    }

    /// The chat to open for `text`; `None` for what can't be one or is
    /// known not to exist.
    pub fn target(&self, text: &str) -> Option<ChatTarget> {
        let typed = slug::parse(text)?;
        // Not looked up here: OK shouldn't start a request of its own.
        let preview = self.preview.as_ref().filter(|p| p.slug == typed);
        let slug = match preview.map(|p| &p.result) {
            Some(LookUp::NotFound) => return None,
            // The name in the link can have `-` for a typed `_`.
            Some(LookUp::Found { slug, .. }) => slug,
            _ => &typed,
        };
        Some(ChatTarget {
            key: Platform::Kick.key(slug),
            name: None,
        })
    }
}

impl Open {
    fn say(&mut self, line: String, state: &mut ChatState, key: &str) {
        if self.last_line != line
            && let Some(channel) = state.channel_mut(key)
        {
            channel.push(Message::system(&line));
            self.last_line = line;
        }
    }

    /// Shows the channel's name and whether it is live, as looked up at
    /// `asked`.
    fn show(&self, found: &Channel, asked: Instant, state: &mut ChatState, key: &str) {
        let Some(channel) = state.channel_mut(key) else {
            return;
        };
        channel.update_display_name(&found.name);
        // The chat hears of it before the website's answers do.
        let outdated = self.live_event.as_ref().is_some_and(|(at, live)| {
            let other = match (live, &found.livestream) {
                (Some(told), Some(found)) => told.id.zip(found.id).is_some_and(|(a, b)| a != b),
                (told, found) => told.is_some() != found.is_some(),
            };
            other && asked < *at + SETTLE
        });
        if !outdated {
            let stream = found.livestream.as_ref().map(|s| live_stream(found, s));
            channel.update_stream_status(stream.as_ref(), chrono::Utc::now());
        }
    }
}

/// Looks a channel up until that works, and then every few minutes.
async fn look_ups(site: Site, mut slug: String, turns: Arc<Semaphore>, send: impl Fn(Update)) {
    let mut found = false;
    let mut retry = RETRY;
    loop {
        let (asked, result) = {
            let _turn = turns.acquire().await;
            (Instant::now(), site.channel(&slug).await)
        };
        if let Ok(channel) = &result {
            found = true;
            slug.clone_from(&channel.slug);
        }
        let wait = match &result {
            _ if found => REFRESH + REFRESH_SPREAD.mul_f32(fastrand::f32()),
            Err(SiteError::NotFound) => MAX_RETRY,
            Err(SiteError::Refused(_)) => retry.max(REFUSED_RETRY),
            _ => retry,
        };
        retry = (wait * 2).min(MAX_RETRY);
        let result = result.map(Box::new);
        send(Update::LookedUp { asked, result });
        tokio::time::sleep(wait).await;
    }
}

/// A live stream as the header and tab show Twitch's.
fn live_stream(channel: &Channel, stream: &Livestream) -> chatterino_helix::Stream {
    let started = stream
        .started_at_ms
        .and_then(chrono::DateTime::from_timestamp_millis);
    // This names the stream's log file, so the chat and the website have to
    // agree on it. When it started can differ by a moment.
    let id = match (stream.id, started) {
        (Some(id), _) => id.to_string(),
        (None, Some(at)) => at.timestamp().to_string(),
        (None, None) => String::new(),
    };
    chatterino_helix::Stream {
        id,
        user_name: channel.name.clone(),
        title: stream.title.clone(),
        kind: "live".to_owned(),
        viewer_count: stream.viewers,
        started_at: started.map_or_else(String::new, |at| at.to_rfc3339()),
        ..chatterino_helix::Stream::default()
    }
}

impl LookUp {
    fn holds(&self) -> Duration {
        match self {
            Self::Trouble => FAILURE_HOLDS,
            _ => ANSWER_HOLDS,
        }
    }

    /// The line under the field.
    pub fn text(&self) -> String {
        match self {
            Self::Searching => "Looking it up...".to_owned(),
            Self::NotFound => "No Kick channel with that name.".to_owned(),
            Self::Trouble => "Can't reach Kick right now.".to_owned(),
            Self::Found { live, .. } => match live.as_deref() {
                None => "Not live. The chat is open anyway.".to_owned(),
                Some("") => "Live now".to_owned(),
                Some(title) => format!("Live now: {title}"),
            },
        }
    }

    pub fn tone(&self) -> Tone {
        match self {
            Self::Found { live: Some(_), .. } => Tone::Live,
            Self::NotFound | Self::Trouble => Tone::Error,
            _ => Tone::Quiet,
        }
    }
}

#[cfg(test)]
mod tests {
    use chatterino_kick::{Ban, Sender as Author, SiteEmote, User, UserId};

    use super::*;

    const KEY: &str = "kick:xqc";

    /// The chats, on a runtime that never runs: nothing is asked for, and
    /// the tests say what comes back.
    struct Setup {
        _runtime: tokio::runtime::Runtime,
        chats: KickChats,
        emotes: EmoteLoader,
        settings: Settings,
        state: ChatState,
    }

    impl Setup {
        fn new(keys: &[&str]) -> Self {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let (handle, http) = (
                runtime.handle().clone(),
                chatterino_providers::http_client(),
            );
            let mut setup = Self {
                _runtime: runtime,
                chats: KickChats::new(handle.clone(), http.clone(), Repaint::none()),
                emotes: EmoteLoader::new(handle, http, Repaint::none()),
                settings: Settings::in_memory(),
                state: ChatState::default(),
            };
            for key in keys {
                setup.state.open(key);
            }
            setup.chats.sync(&mut setup.state);
            setup
        }

        fn poll(&mut self) {
            let (state, emotes) = (&mut self.state, &mut self.emotes);
            self.chats.poll(state, &self.settings, emotes);
        }

        /// The look-up of `key` got this answer.
        fn looked_up(&mut self, key: &str, result: Result<Channel, SiteError>) {
            let update = Update::LookedUp {
                asked: Instant::now(),
                result: result.map(Box::new),
            };
            let serial = self.chats.open[key].serial;
            self.chats.updates.send(key, serial, update);
            self.poll();
        }

        /// The feed reported this; it isn't polled yet.
        fn feed(&self, update: FeedUpdate) {
            self.chats.rooms.hand_out(update, &self.chats.updates);
        }

        fn lines(&self, key: &str) -> Vec<&str> {
            let messages = &self.state.channel(key).unwrap().messages;
            messages.iter().map(|m| &*m.text).collect()
        }

        fn is_live(&self) -> bool {
            self.state.channel(KEY).unwrap().live.status.live
        }
    }

    fn found(live: Option<&str>) -> Channel {
        Channel {
            user_id: UserId(7),
            channel_id: 1,
            chatroom_id: 2,
            slug: "xqc".to_owned(),
            name: "xQc".to_owned(),
            livestream: live.map(|title| Livestream {
                id: Some(31),
                title: title.to_owned(),
                viewers: 5,
                started_at_ms: Some(1_700_000_000_000),
            }),
            ..Channel::default()
        }
    }

    fn message(id: &str) -> Event {
        Event::Message(Box::new(ChatMessage {
            id: id.to_owned(),
            sender: Author {
                user: User {
                    id: UserId(9),
                    name: "Bob".to_owned(),
                    slug: "bob".to_owned(),
                },
                ..Author::default()
            },
            content: id.to_owned(),
            ..ChatMessage::default()
        }))
    }

    #[test]
    fn a_chat_opened_again_gets_nothing_of_the_old_one() {
        let mut s = Setup::new(&[KEY]);
        let room = found(None).room();
        s.looked_up(KEY, Ok(found(None)));
        s.feed(FeedUpdate::Joined(room));
        s.feed(FeedUpdate::Event(room, message("one")));
        s.poll();
        assert_eq!(s.lines(KEY), ["Joined the chat.", "one"]);

        // Closed with this on its way, and opened again.
        s.feed(FeedUpdate::Event(room, message("late")));
        s.state.channels.clear();
        s.chats.sync(&mut s.state);
        assert!(s.chats.open.is_empty() && s.chats.rooms.lock().is_empty());
        s.state.open(KEY);
        s.chats.sync(&mut s.state);
        s.poll();
        s.feed(FeedUpdate::Event(room, message("no reader")));
        s.poll();
        assert!(s.lines(KEY).is_empty());

        s.looked_up(KEY, Ok(found(None)));
        s.feed(FeedUpdate::Event(room, message("two")));
        s.poll();
        assert_eq!(s.lines(KEY), ["two"]);
        s.chats.reconnect(KEY, &mut s.state);
        assert!(s.chats.rooms.lock().is_empty());
        assert_eq!(s.chats.open.len(), 1);
    }

    #[test]
    fn a_room_is_left_with_its_last_chat() {
        let other = "kick:x_qc";
        let mut s = Setup::new(&[KEY, other]);
        let room = found(None).room();
        s.looked_up(KEY, Ok(found(None)));
        s.feed(FeedUpdate::Joined(room));
        // The feed won't say again that it has joined.
        s.looked_up(other, Ok(found(None)));
        assert_eq!(s.lines(other), ["Joined the chat."]);
        s.feed(FeedUpdate::Event(room, message("hi")));
        s.poll();
        assert_eq!(s.lines(KEY), s.lines(other));

        s.state.channels.retain(|c| c.name != KEY);
        s.chats.sync(&mut s.state);
        assert_eq!(s.chats.rooms.lock()[&room].chats.len(), 1);
        s.state.channels.clear();
        s.chats.sync(&mut s.state);
        assert!(s.chats.rooms.lock().is_empty());
    }

    #[test]
    fn trouble_is_said_once() {
        let mut s = Setup::new(&[KEY]);
        let network = || Err(SiteError::Network("no route".to_owned()));
        s.looked_up(KEY, network());
        s.looked_up(KEY, Err(SiteError::Status(500)));
        s.looked_up(KEY, network());
        let mut lines = vec!["Can't reach Kick right now. Trying again..."];
        assert_eq!(s.lines(KEY), lines);
        s.looked_up(KEY, Err(SiteError::NotFound));
        s.looked_up(KEY, Err(SiteError::NotFound));
        lines.push("Kick has no channel with this name.");
        assert_eq!(s.lines(KEY), lines);

        let room = found(None).room();
        s.looked_up(KEY, Ok(found(None)));
        for _ in 0..2 {
            s.feed(FeedUpdate::Joined(room));
            s.feed(FeedUpdate::Lost(room, "gone".to_owned()));
        }
        // Not shown while the chat works.
        s.looked_up(KEY, network());
        let trouble = "Can't reach the Kick chat right now. Trying again...";
        lines.extend(["Joined the chat.", trouble, "Joined the chat.", trouble]);
        assert_eq!(s.lines(KEY), lines);
    }

    #[test]
    fn the_chat_knows_first_that_a_stream_starts_or_ends() {
        let mut s = Setup::new(&[KEY]);
        let room = found(None).room();
        s.looked_up(KEY, Ok(found(None)));
        assert!(!s.is_live());
        let started = Livestream {
            viewers: 0,
            ..found(Some("new")).livestream.unwrap()
        };
        s.feed(FeedUpdate::Event(room, Event::WentLive(started)));
        s.poll();
        // Its log and its uptime start now.
        let status = s.state.channel(KEY).unwrap().live.status.clone();
        assert_eq!((&*status.stream_id, &*status.title), ("31", "new"));
        assert!(!status.uptime.is_empty());
        // The website doesn't know yet.
        s.looked_up(KEY, Ok(found(None)));
        assert!(s.is_live());
        s.looked_up(KEY, Ok(found(Some("newer"))));
        let status = &s.state.channel(KEY).unwrap().live.status;
        assert_eq!((status.title.as_str(), status.viewer_count), ("newer", 5));
        assert_eq!(status.stream_id, "31", "still the same log");
        s.feed(FeedUpdate::Event(room, Event::WentOffline));
        s.looked_up(KEY, Ok(found(Some("newer"))));
        assert!(!s.is_live());
        // Long after, what the website says counts.
        let long_ago = Instant::now().checked_sub(SETTLE * 2).unwrap();
        s.chats.open.get_mut(KEY).unwrap().live_event = Some((long_ago, None));
        s.looked_up(KEY, Ok(found(Some("again"))));
        assert!(s.is_live());
    }

    #[test]
    fn a_new_stream_replaces_one_whose_end_was_missed() {
        let mut s = Setup::new(&[KEY]);
        let room = found(None).room();
        let stream = |id, title: &str| Livestream {
            id,
            viewers: 0,
            started_at_ms: Some(chrono::Utc::now().timestamp_millis()),
            title: title.to_owned(),
        };
        let status = |s: &Setup| s.state.channel(KEY).unwrap().live.status.clone();
        s.looked_up(KEY, Ok(found(Some("old"))));
        let old = status(&s);
        assert!(old.live && old.uptime_seconds > 0);

        // The same one, or one Kick gives no ID for: only the title is new.
        for (id, title) in [(Some(31), "same"), (None, "unknown")] {
            s.feed(FeedUpdate::Event(room, Event::WentLive(stream(id, title))));
            s.poll();
            let now = status(&s);
            assert_eq!((&*now.stream_id, &*now.title), ("31", title));
            assert_eq!(
                (now.uptime_seconds, now.viewer_count),
                (old.uptime_seconds, 5)
            );
        }

        let started = Event::WentLive(stream(Some(32), "new"));
        s.feed(FeedUpdate::Event(room, started));
        s.poll();
        let new = status(&s);
        assert_eq!((&*new.stream_id, &*new.title), ("32", "new"));
        assert!(new.live && new.uptime_seconds < 60, "{new:?}");

        // The website doesn't know yet.
        s.looked_up(KEY, Ok(found(Some("old"))));
        assert_eq!(status(&s), new);
        let mut later = found(Some("newer"));
        later.livestream.as_mut().unwrap().id = Some(32);
        s.looked_up(KEY, Ok(later));
        let now = status(&s);
        assert_eq!((&*now.stream_id, &*now.title), ("32", "newer"));
        // Long after, what the website says counts.
        let long_ago = Instant::now().checked_sub(SETTLE * 2).unwrap();
        s.chats
            .open
            .get_mut(KEY)
            .unwrap()
            .live_event
            .as_mut()
            .unwrap()
            .0 = long_ago;
        s.looked_up(KEY, Ok(found(Some("again"))));
        assert_eq!(status(&s).stream_id, "31");
    }

    #[test]
    fn modes_that_changed_while_the_chat_was_lost_are_noticed() {
        let slow = |secs| Modes {
            slow: secs,
            ..Modes::default()
        };
        let with = |secs| Channel {
            modes: slow(secs),
            ..found(None)
        };
        let shown = |s: &Setup| s.state.channel(KEY).unwrap().room_state.slow;
        let mut s = Setup::new(&[KEY]);
        let room = found(None).room();
        s.looked_up(KEY, Ok(with(Some(30))));
        assert!(!s.chats.is_joined(KEY));
        s.feed(FeedUpdate::Joined(room));
        assert!(s.chats.is_joined(KEY));
        s.feed(FeedUpdate::Lost(room, "gone".to_owned()));
        assert!(!s.chats.is_joined(KEY));
        s.feed(FeedUpdate::Joined(room));
        s.poll();
        assert_eq!(shown(&s), Some(30));
        s.looked_up(KEY, Ok(with(None)));
        assert_eq!(shown(&s), Some(0));
        // The website doesn't know yet.
        s.feed(FeedUpdate::Event(room, Event::ModesChanged(slow(Some(5)))));
        s.looked_up(KEY, Ok(with(None)));
        assert_eq!(shown(&s), Some(5));
    }

    #[test]
    fn a_typed_name_opens_the_channel_that_was_found() {
        let mut s = Setup::new(&[]);
        let key = |s: &Setup, text: &str| s.chats.target(text).map(|t| t.key);
        assert_eq!(key(&s, "kick.com/Some_One").unwrap(), "kick:some_one");
        assert_eq!(key(&s, "two words"), None);
        assert_eq!(s.chats.look_up("some_one"), LookUp::Searching);
        let answer = |s: &mut Setup, result: LookUp| {
            let _ = s.chats.previews.0.send(("some_one".to_owned(), result));
            s.chats.look_up("some_one").text()
        };
        let live = LookUp::Found {
            slug: "some-one".to_owned(),
            live: Some("Chess".to_owned()),
        };
        assert_eq!(answer(&mut s, live), "Live now: Chess");
        assert_eq!(key(&s, "Some_One").unwrap(), "kick:some-one");
        let text = answer(&mut s, LookUp::NotFound);
        assert_eq!(text, "No Kick channel with that name.");
        assert_eq!(key(&s, "some_one"), None);
        assert!(key(&s, "someone").is_some());
    }

    fn me(id: u64, name: &str) -> Me {
        Me {
            user_id: UserId(id),
            name: name.to_owned(),
            avatar_url: None,
        }
    }

    #[test]
    fn who_can_moderate() {
        let mut s = Setup::new(&[KEY]);
        s.looked_up(KEY, Ok(found(None)));
        let can = |s: &Setup| s.chats.can_moderate(s.state.channel(KEY).unwrap());
        let standing = |s: &mut Setup, name: &str, member| {
            let serial = s.chats.open[KEY].serial;
            let update = Update::Standing(name.to_owned(), member);
            s.chats.updates.send(KEY, serial, update);
            s.poll();
        };
        let member = |is_moderator| {
            Ok(Member {
                is_moderator,
                ..Member::default()
            })
        };
        let sign_in = |s: &mut Setup, who: Option<Me>| s.chats.set_me(who.as_ref(), &mut s.state);
        assert!(!can(&s), "signed out");

        sign_in(&mut s, Some(me(7, "xQc")));
        assert!(can(&s), "the streamer");

        sign_in(&mut s, Some(me(8, "Mod")));
        assert!(!can(&s), "nothing known yet");
        standing(&mut s, "Mod", member(Some(true)));
        assert!(can(&s));
        // About who was signed in before.
        standing(&mut s, "xQc", member(Some(false)));
        assert!(can(&s));

        sign_in(&mut s, Some(me(9, "Bob")));
        assert!(!can(&s), "what was known was about someone else");
        standing(&mut s, "Bob", member(Some(false)));
        assert!(!can(&s));

        // Bob writes, and is made a moderator after that.
        let room = found(None).room();
        s.feed(FeedUpdate::Event(room, message("hi")));
        s.poll();
        assert_eq!(s.state.channel(KEY).unwrap().own_messages, 1);
        s.chats.reconnect(KEY, &mut s.state);
        s.looked_up(KEY, Ok(found(None)));
        standing(&mut s, "Bob", member(Some(true)));
        assert!(can(&s));
        // This time the message is newer than the question.
        s.chats.ask_standing(KEY, &s.state);
        s.feed(FeedUpdate::Event(room, message("again")));
        standing(&mut s, "Bob", member(Some(true)));
        assert!(!can(&s));

        sign_in(&mut s, Some(me(10, "Ann")));
        standing(&mut s, "Ann", Err(SiteError::Refused(403)));
        assert!(can(&s), "Kick didn't say");
        let chat = s.state.channel_mut(KEY).unwrap();
        chat.standing_known = true;
        assert!(!can(&s), "a message of theirs had no badge");

        sign_in(&mut s, None);
        assert!(!can(&s));
    }

    #[test]
    fn a_ban_lifted_while_the_chat_was_lost_is_noticed() {
        let mut s = Setup::new(&[KEY]);
        let room = found(None).room();
        let bob = User {
            id: UserId(9),
            name: "Bob".to_owned(),
            slug: "bob".to_owned(),
        };
        let blocked = |s: &Setup| {
            let chat = s.state.channel(KEY).unwrap();
            let now = Instant::now();
            (
                chat.chat_block_text(now).is_some(),
                chat.send_wait_text(now).is_some(),
            )
        };
        s.chats.set_me(Some(&me(9, "Bob")), &mut s.state);
        s.looked_up(KEY, Ok(found(None)));
        s.feed(FeedUpdate::Joined(room));
        let ban = |s: &mut Setup, minutes| {
            s.feed(FeedUpdate::Event(
                room,
                Event::Banned(Ban {
                    user: bob.clone(),
                    minutes,
                    ..Ban::default()
                }),
            ));
            s.poll();
        };
        let answer = |s: &mut Setup, is_banned: Result<_, SiteError>| {
            let member = is_banned.map(|is_banned| Member {
                is_banned,
                ..Member::default()
            });
            let update = Update::Standing("Bob".to_owned(), member);
            let serial = s.chats.open[KEY].serial;
            s.chats.updates.send(KEY, serial, update);
            s.poll();
        };
        for minutes in [None, Some(1_500)] {
            ban(&mut s, minutes);
            let banned = (true, minutes.is_some());
            assert_eq!(blocked(&s), banned);
            s.chats.open.get_mut(KEY).unwrap().standing = None;
            s.feed(FeedUpdate::Lost(room, "gone".to_owned()));
            s.feed(FeedUpdate::Joined(room));
            s.poll();
            assert!(s.chats.open[KEY].standing.is_some(), "Kick is asked");
            for unclear in [Ok(None), Ok(Some(true)), Err(SiteError::Refused(403))] {
                answer(&mut s, unclear);
                assert_eq!(blocked(&s), banned);
            }
            answer(&mut s, Ok(Some(false)));
            assert_eq!(blocked(&s), (false, false));
        }

        // "Reconnect" asks as well.
        ban(&mut s, None);
        s.chats.reconnect(KEY, &mut s.state);
        s.looked_up(KEY, Ok(found(None)));
        // The answer can be older than what the chat says.
        ban(&mut s, Some(5));
        answer(&mut s, Ok(Some(false)));
        assert_eq!(blocked(&s), (true, true));
        s.chats.reconnect(KEY, &mut s.state);
        s.looked_up(KEY, Ok(found(None)));
        answer(&mut s, Ok(Some(false)));
        assert_eq!(blocked(&s), (false, false));
    }

    #[test]
    fn own_emotes_are_sent_as_kick_wants_them() {
        let mut s = Setup::new(&[KEY]);
        let emote = |id, name: &str, subscribers_only| SiteEmote {
            id,
            name: name.to_owned(),
            subscribers_only,
        };
        let set = |is_channel, emotes| EmoteSet {
            name: String::new(),
            is_channel,
            emotes,
        };
        let sets = vec![
            set(true, vec![emote(1, "theirs", false)]),
            set(
                false,
                vec![emote(37226, "KEKW", false), emote(2, "paid", true)],
            ),
        ];
        s.chats.set_emotes(sets, &mut s.state);
        let text = |text: &str| s.chats.with_emotes(text);
        assert_eq!(text("so KEKW  KEKW!"), "so [emote:37226:KEKW] KEKW!");
        assert_eq!(text("theirs paid kekw"), "theirs paid kekw");
        let chat = s.state.channel(KEY).unwrap();
        assert!(chat.site_emotes.contains_key("KEKW"));
        assert_eq!(chat.site_emotes.len(), 1);
    }
}
