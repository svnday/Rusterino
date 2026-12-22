//! The live chat feed: joins chats and reports what happens in them.
//!
//! Chats are spread over as few connections as fit. Each connection asks
//! Kick where to connect, joins its chats, and starts over with a growing
//! delay when it is lost. If a kind of connection fails before any chat is
//! joined, the next try asks for the other kind.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::events::{self, Event};
use crate::site::{Provider, Site};
use crate::wire::{Incoming, Wire};

/// Chats per connection. Each needs six topics, and a Centrifugo server
/// allows 128 per connection unless set otherwise.
const ROOMS_PER_CONNECTION: usize = 16;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long joining may take before the connection counts as broken.
const JOIN_TIMEOUT: Duration = Duration::from_secs(15);
/// How long an answer to a probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// How soon to try again to join a chat Kick refused while others work.
/// Doubles up to [`MAX_REJOIN`] while it keeps refusing.
const REJOIN: Duration = Duration::from_secs(15);
const MAX_REJOIN: Duration = Duration::from_secs(60);
/// How soon to ask again for a token that couldn't be fetched.
const TOKEN_RETRY: Duration = Duration::from_secs(30);
/// A connection that lasted this long was fine, so the next delay is short.
const STABLE: Duration = Duration::from_secs(60);
/// Far more than any event needs.
const MAX_FRAME: usize = 4 << 20;

/// The IDs a chat is joined by; see [`crate::Channel::room`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Room {
    pub channel_id: u64,
    pub chatroom_id: u64,
}

impl Room {
    /// Where nearly everything arrives. The chat counts as joined once
    /// this is.
    fn main_topic(self) -> String {
        format!("chatrooms.{}.v2", self.chatroom_id)
    }

    /// All topics, as Chatterino7 joins them (except predictions).
    fn topics(self) -> [String; 5] {
        let (room, channel) = (self.chatroom_id, self.channel_id);
        [
            self.main_topic(),
            format!("chatrooms.{room}"),
            format!("chatroom_{room}"),
            format!("channel.{channel}"),
            format!("channel_{channel}"),
        ]
    }
}

/// What the feed reports.
#[derive(Debug, Clone, PartialEq)]
pub enum FeedUpdate {
    /// The chat is live, for the first time or again. Messages from before
    /// this are in [`Site::history`].
    Joined(Room),
    /// The chat isn't live; the feed keeps trying. Sent once until the
    /// chat is joined again.
    Lost(Room, String),
    Event(Room, Event),
}

/// A handle to the feed. Dropping every handle stops it.
#[derive(Debug, Clone)]
pub struct Feed {
    commands: mpsc::UnboundedSender<Command>,
}

#[derive(Debug, Clone, Copy)]
enum Command {
    Join(Room),
    Part(Room),
}

type Updates = mpsc::UnboundedSender<FeedUpdate>;

impl Feed {
    /// Starts the feed on the current Tokio runtime. It only connects once
    /// a chat is joined.
    pub fn start(site: Site) -> (Self, mpsc::UnboundedReceiver<FeedUpdate>) {
        chatterino_twitch::install_crypto_provider();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (updates, update_rx) = mpsc::unbounded_channel();
        tokio::spawn(manage(site, command_rx, updates));
        (Self { commands }, update_rx)
    }

    pub fn join(&self, room: Room) {
        let _ = self.commands.send(Command::Join(room));
    }

    pub fn part(&self, room: Room) {
        let _ = self.commands.send(Command::Part(room));
    }
}

/// Hands chats to connections.
async fn manage(site: Site, mut commands: mpsc::UnboundedReceiver<Command>, updates: Updates) {
    struct Shard {
        rooms: Vec<Room>,
        commands: mpsc::UnboundedSender<Command>,
    }
    let mut shards: Vec<Shard> = Vec::new();
    while let Some(command) = commands.recv().await {
        match command {
            Command::Join(room) => {
                if shards.iter().any(|s| s.rooms.contains(&room)) {
                    continue;
                }
                let free = shards
                    .iter()
                    .position(|s| s.rooms.len() < ROOMS_PER_CONNECTION);
                let shard = match free {
                    Some(at) => &mut shards[at],
                    None => {
                        let (tx, rx) = mpsc::unbounded_channel();
                        tokio::spawn(Link::new(site.clone(), updates.clone()).run(rx));
                        shards.push(Shard {
                            rooms: Vec::new(),
                            commands: tx,
                        });
                        shards.last_mut().expect("just pushed")
                    }
                };
                shard.rooms.push(room);
                let _ = shard.commands.send(command);
            }
            Command::Part(room) => {
                for shard in &mut shards {
                    if let Some(at) = shard.rooms.iter().position(|r| *r == room) {
                        shard.rooms.swap_remove(at);
                        let _ = shard.commands.send(command);
                    }
                }
                // Dropping an empty one closes its connection.
                shards.retain(|s| !s.rooms.is_empty());
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoomState {
    /// Not joined yet, and nobody was told anything.
    New,
    Joined,
    /// [`FeedUpdate::Lost`] was sent.
    Lost,
}

/// One connection and its chats.
struct Link {
    site: Site,
    updates: Updates,
    rooms: BTreeMap<Room, RoomState>,
    client_id: String,
    /// The kind of connection that failed last.
    avoid: Option<Provider>,
    /// Counts the connections, see [`Link::open`].
    attempt: usize,
    /// Why there is no connection right now, once one was lost.
    down: Option<String>,
}

/// Why a connection ended.
enum End {
    /// Nobody wants it any more.
    Stopped,
    Lost(String),
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type TokenRequest = Pin<Box<dyn Future<Output = Result<String, crate::SiteError>> + Send>>;

/// An open connection, ready to talk.
struct Opened {
    provider: Provider,
    socket: Socket,
    /// For Centrifugo.
    token: String,
}

impl Link {
    fn new(site: Site, updates: Updates) -> Self {
        Self {
            site,
            updates,
            rooms: BTreeMap::new(),
            client_id: client_id(),
            avoid: None,
            attempt: 0,
            down: None,
        }
    }

    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let mut backoff = Backoff::default();
        loop {
            // The first chat to join comes right after the start.
            while self.rooms.is_empty() {
                match commands.recv().await {
                    Some(command) => self.apply(command),
                    None => return,
                }
            }
            let started = Instant::now();
            let end = match self.open(&mut commands).await {
                Some(Ok(opened)) => self.talk(opened, &mut commands).await,
                Some(Err(why)) => End::Lost(why),
                None => End::Stopped,
            };
            let End::Lost(why) = end else {
                return;
            };
            let delay = {
                if started.elapsed() >= STABLE {
                    backoff = Backoff::default();
                }
                backoff.next()
            };
            tracing::info!("Kick chat connection lost ({why}), next try in {delay:?}");
            let rooms: Vec<_> = self.rooms.keys().copied().collect();
            for room in rooms {
                self.lose(room, &why);
            }
            self.down = Some(why);
            if self
                .meanwhile(&mut commands, tokio::time::sleep(delay))
                .await
                .is_none()
            {
                return;
            }
        }
    }

    /// Joins or parts while not connected.
    fn apply(&mut self, command: Command) {
        match command {
            Command::Join(room) => {
                self.rooms.entry(room).or_insert(RoomState::New);
                if let Some(why) = self.down.clone() {
                    self.lose(room, &why);
                }
            }
            Command::Part(room) => {
                self.rooms.remove(&room);
            }
        }
    }

    /// Notes that a chat isn't live, and says so the first time.
    fn lose(&mut self, room: Room, why: &str) {
        if let Some(state) = self.rooms.get_mut(&room)
            && *state != RoomState::Lost
        {
            *state = RoomState::Lost;
            let _ = self.updates.send(FeedUpdate::Lost(room, why.to_owned()));
        }
    }

    /// Waits for `future`, taking commands meanwhile. `None` to stop.
    async fn meanwhile<T>(
        &mut self,
        commands: &mut mpsc::UnboundedReceiver<Command>,
        future: impl Future<Output = T>,
    ) -> Option<T> {
        tokio::pin!(future);
        loop {
            tokio::select! {
                done = &mut future => return Some(done),
                command = commands.recv() => self.apply(command?),
            }
        }
    }

    /// Asks where to connect and does so. `None` to stop.
    async fn open(
        &mut self,
        commands: &mut mpsc::UnboundedReceiver<Command>,
    ) -> Option<Result<Opened, String>> {
        // Kick wants a channel here, though the answer serves them all. Take
        // turns, so that one it rejects can't keep the others out.
        let turn = self.attempt % self.rooms.len().max(1);
        self.attempt = self.attempt.wrapping_add(1);
        let channel_id = self.rooms.keys().nth(turn).map_or(0, |r| r.channel_id);
        let (site, client_id, avoid) = (self.site.clone(), self.client_id.clone(), self.avoid);
        let result = self
            .meanwhile(commands, async move {
                let connection = site
                    .chat_connection(channel_id, &client_id, avoid)
                    .await
                    .map_err(|err| (None, err.to_string()))?;
                let provider = connection.provider;
                let failed = |why: String| (Some(provider), why);
                let token = match provider {
                    Provider::Pusher => String::new(),
                    Provider::Centrifugo => site
                        .guest_token(&client_id)
                        .await
                        .map_err(|err| failed(err.to_string()))?,
                };
                let url = site.socket_url(&connection.url);
                let config = WebSocketConfig::default()
                    .max_message_size(Some(MAX_FRAME))
                    .max_frame_size(Some(MAX_FRAME));
                let connect =
                    tokio_tungstenite::connect_async_with_config(url, Some(config), false);
                match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
                    Ok(Ok((socket, _))) => Ok(Opened {
                        provider,
                        socket,
                        token,
                    }),
                    Ok(Err(err)) => Err(failed(format!("can't connect: {err}"))),
                    Err(_) => Err(failed("connecting took too long".to_owned())),
                }
            })
            .await?;
        Some(result.map_err(|(provider, why)| {
            // Without a provider, Kick had none to offer: allow all again.
            self.avoid = provider;
            why
        }))
    }

    /// Runs an open connection until it ends.
    async fn talk(
        &mut self,
        opened: Opened,
        commands: &mut mpsc::UnboundedReceiver<Command>,
    ) -> End {
        let provider = opened.provider;
        let mut session = Session {
            wire: Wire::new(provider),
            ready: false,
            topics: HashMap::new(),
            joining: BTreeSet::new(),
            join_by: Some(Instant::now() + JOIN_TIMEOUT),
            refused: BTreeSet::new(),
            rejoin_at: None,
            rejoin: REJOIN,
            any_joined: false,
        };
        let (mut sink, mut stream) = opened.socket.split();
        let mut outgoing: Vec<String> = session.wire.connect(&opened.token).into_iter().collect();
        let mut last_heard = Instant::now();
        let mut probed = false;
        let mut refresh_at: Option<Instant> = None;
        let mut token: Option<TokenRequest> = None;

        let end = loop {
            for text in outgoing.drain(..) {
                let sending = sink.send(WsMessage::text(text));
                match tokio::time::timeout(CONNECT_TIMEOUT, sending).await {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => return self.failed(&session, provider, err.to_string()),
                    Err(_) => {
                        return self.failed(&session, provider, "sending took too long".into());
                    }
                }
            }
            let quiet = session.wire.quiet();
            let silent_at = last_heard
                + quiet.limit
                + if probed {
                    PROBE_TIMEOUT
                } else {
                    Duration::ZERO
                };
            let next = [
                Some(silent_at),
                session.join_by,
                session.rejoin_at,
                refresh_at,
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(silent_at);

            tokio::select! {
                command = commands.recv() => match command {
                    None => break End::Stopped,
                    Some(command) => {
                        let known = match command {
                            Command::Join(room) => self.rooms.contains_key(&room),
                            Command::Part(room) => !self.rooms.contains_key(&room),
                        };
                        self.apply(command);
                        if session.ready && !known {
                            outgoing = match command {
                                Command::Join(room) => session.join([room]),
                                Command::Part(room) => session.part(room),
                            };
                        }
                    }
                },
                frame = stream.next() => {
                    last_heard = Instant::now();
                    probed = false;
                    let text = match frame {
                        Some(Ok(WsMessage::Text(text))) => text.to_string(),
                        Some(Ok(WsMessage::Binary(bytes))) => {
                            String::from_utf8_lossy(&bytes).into_owned()
                        }
                        Some(Ok(WsMessage::Close(frame))) => {
                            let why = frame.map_or_else(String::new, |f| format!(" ({} {})", f.code, f.reason));
                            break End::Lost(format!("Kick closed the connection{why}"));
                        }
                        Some(Ok(_)) => continue,
                        Some(Err(err)) => break End::Lost(err.to_string()),
                        None => break End::Lost("Kick closed the connection".to_owned()),
                    };
                    let mut lost = None;
                    for incoming in session.wire.on_text(&text) {
                        match incoming {
                            Incoming::Ready => {
                                session.ready = true;
                                self.down = None;
                                session.join_by = None;
                                let rooms: Vec<_> = self.rooms.keys().copied().collect();
                                outgoing.extend(session.join(rooms));
                            }
                            Incoming::Subscribed(topic) => self.on_subscribed(&mut session, &topic),
                            Incoming::Refused { topic, why } => {
                                // The side topics aren't worth a fuss.
                                if let Some(room) = session.main_room(&topic) {
                                    session.refuse(room);
                                    self.lose(room, &why);
                                    if self.is_useless(&session) {
                                        lost = Some(why);
                                    }
                                }
                            }
                            Incoming::Published { topic, event, data } => {
                                if let Some(room) = session.topics.get(&topic) {
                                    match events::parse(&event, &data) {
                                        Some(Event::Other(name)) => {
                                            tracing::debug!("Unused Kick event {name}");
                                        }
                                        Some(event) => {
                                            let _ = self.updates.send(FeedUpdate::Event(*room, event));
                                        }
                                        None => tracing::debug!("Incomplete Kick event {event}"),
                                    }
                                }
                            }
                            Incoming::Answer(text) => outgoing.push(text),
                            Incoming::RefreshIn(wait) => refresh_at = Some(Instant::now() + wait),
                            Incoming::Lost(why) => lost = Some(why),
                        }
                    }
                    if let Some(why) = lost {
                        break End::Lost(why);
                    }
                }
                new = wait_for(&mut token) => {
                    token = None;
                    match new {
                        Ok(new) => outgoing.extend(session.wire.refresh(&new)),
                        Err(err) => {
                            tracing::debug!("No new token for Kick's chat feed: {err}");
                            refresh_at = Some(Instant::now() + TOKEN_RETRY);
                        }
                    }
                }
                () = tokio::time::sleep_until(next) => {
                    let now = Instant::now();
                    if session.join_by.is_some_and(|at| at <= now) {
                        let why = "Joining took too long";
                        for room in std::mem::take(&mut session.joining) {
                            session.refuse(room);
                            self.lose(room, why);
                        }
                        if !session.ready || self.is_useless(&session) {
                            break End::Lost(why.to_owned());
                        }
                    }
                    if session.rejoin_at.is_some_and(|at| at <= now) {
                        outgoing.extend(session.join_refused());
                    }
                    if refresh_at.is_some_and(|at| at <= now) {
                        refresh_at = None;
                        let (site, client_id) = (self.site.clone(), self.client_id.clone());
                        token = Some(Box::pin(async move { site.guest_token(&client_id).await }));
                    }
                    if silent_at <= now {
                        match quiet.probe {
                            Some(probe) if !probed => {
                                probed = true;
                                outgoing.push(probe);
                            }
                            _ => break End::Lost("Kick went silent".to_owned()),
                        }
                    }
                }
            }
        };
        // Say goodbye, but don't wait long for it.
        let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
        match end {
            End::Lost(why) => self.failed(&session, provider, why),
            End::Stopped => End::Stopped,
        }
    }

    /// Notes which kind of connection failed, if it never worked.
    fn failed(&mut self, session: &Session, provider: Provider, why: String) -> End {
        if !session.any_joined {
            self.avoid = Some(provider);
        }
        End::Lost(why)
    }

    /// Whether every chat was refused. Another connection, maybe of the other
    /// kind, may do better.
    fn is_useless(&self, session: &Session) -> bool {
        session.joining.is_empty()
            && !session.refused.is_empty()
            && !self.rooms.values().any(|s| *s == RoomState::Joined)
    }

    fn on_subscribed(&mut self, session: &mut Session, topic: &str) {
        let Some(room) = session.main_room(topic) else {
            return;
        };
        session.joined(room);
        if let Some(state) = self.rooms.get_mut(&room)
            && *state != RoomState::Joined
        {
            *state = RoomState::Joined;
            let _ = self.updates.send(FeedUpdate::Joined(room));
        }
    }
}

/// What one open connection has going on.
struct Session {
    wire: Wire,
    /// It takes subscriptions.
    ready: bool,
    topics: HashMap<String, Room>,
    /// Chats asked for but not confirmed yet.
    joining: BTreeSet<Room>,
    /// When to give up on those, or on the connection becoming ready.
    join_by: Option<Instant>,
    /// Chats Kick refused, and when to ask for them again.
    refused: BTreeSet<Room>,
    rejoin_at: Option<Instant>,
    /// How long to wait then.
    rejoin: Duration,
    any_joined: bool,
}

impl Session {
    fn join(&mut self, rooms: impl IntoIterator<Item = Room>) -> Vec<String> {
        let mut topics = Vec::new();
        for room in rooms {
            self.joining.insert(room);
            for topic in room.topics() {
                self.topics.insert(topic.clone(), room);
                topics.push(topic);
            }
        }
        if topics.is_empty() {
            return Vec::new();
        }
        self.join_by = Some(Instant::now() + JOIN_TIMEOUT);
        self.wire.subscribe(&topics)
    }

    fn part(&mut self, room: Room) -> Vec<String> {
        let topics = room.topics();
        for topic in &topics {
            self.topics.remove(topic);
        }
        self.refused.remove(&room);
        self.settle(room);
        self.wire.unsubscribe(&topics)
    }

    fn joined(&mut self, room: Room) {
        self.any_joined = true;
        // The answer may come late, after giving up on it.
        self.refused.remove(&room);
        self.settle(room);
        if self.refused.is_empty() {
            self.rejoin_at = None;
            if self.joining.is_empty() {
                self.rejoin = REJOIN;
            }
        }
    }

    fn refuse(&mut self, room: Room) {
        self.settle(room);
        self.refused.insert(room);
        self.rejoin_at.get_or_insert(Instant::now() + self.rejoin);
    }

    /// Asks again for the chats Kick refused. Anything half joined is left
    /// first, since a topic can't be joined twice.
    fn join_refused(&mut self) -> Vec<String> {
        self.rejoin_at = None;
        self.rejoin = (self.rejoin * 2).min(MAX_REJOIN);
        let rooms = std::mem::take(&mut self.refused);
        let topics: Vec<_> = rooms.iter().flat_map(|r| r.topics()).collect();
        if topics.is_empty() {
            return Vec::new();
        }
        let mut frames = self.wire.unsubscribe(&topics);
        frames.extend(self.join(rooms));
        frames
    }

    /// `room` isn't being waited for any more.
    fn settle(&mut self, room: Room) {
        self.joining.remove(&room);
        if self.joining.is_empty() && self.ready {
            self.join_by = None;
        }
    }

    /// The chat whose main topic this is.
    fn main_room(&self, topic: &str) -> Option<Room> {
        let room = *self.topics.get(topic)?;
        (topic == room.main_topic()).then_some(room)
    }
}

/// The answer to a token request, or never if there is none.
async fn wait_for(request: &mut Option<TokenRequest>) -> Result<String, crate::SiteError> {
    match request {
        Some(request) => request.await,
        None => std::future::pending().await,
    }
}

/// 1, 2, 4, ... 60 seconds, each up to a quarter longer so that not
/// everyone comes back at the same moment.
#[derive(Debug, Default)]
struct Backoff {
    step: u32,
}

impl Backoff {
    fn next(&mut self) -> Duration {
        let secs = (1u64 << self.step.min(6)).min(60);
        self.step += 1;
        Duration::from_millis(secs * fastrand::u64(1000..=1250))
    }
}

/// A random UUID (version 4). Kick wants one per connection; it isn't tied
/// to the user and changes with every start.
fn client_id() -> String {
    let id = fastrand::u128(..);
    let id = (id & !(0xf << 76) & !(0x3 << 62)) | (0x4 << 76) | (0x2 << 62);
    let hex = format!("{id:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session {
            wire: Wire::new(Provider::Centrifugo),
            ready: true,
            topics: HashMap::new(),
            joining: BTreeSet::new(),
            join_by: None,
            refused: BTreeSet::new(),
            rejoin_at: None,
            rejoin: REJOIN,
            any_joined: false,
        }
    }

    #[test]
    fn a_late_answer_ends_the_retries() {
        let room = Room {
            channel_id: 2,
            chatroom_id: 1,
        };
        let mut session = session();
        session.join([room]);
        assert!(session.join_by.is_some());
        session.refuse(room);
        assert!(session.join_by.is_none() && session.rejoin_at.is_some());
        session.joined(room);
        assert!(session.refused.is_empty() && session.rejoin_at.is_none());
    }

    #[test]
    fn retries_start_clean_and_get_rarer() {
        let room = Room {
            channel_id: 2,
            chatroom_id: 1,
        };
        let mut session = session();
        session.join([room]);
        for secs in [30, 60, 60] {
            session.refuse(room);
            let frames = session.join_refused();
            assert!(frames[0].contains("unsubscribe") && frames[1].contains("\"subscribe"));
            assert_eq!(session.rejoin, Duration::from_secs(secs));
            assert!(session.joining.contains(&room) && session.rejoin_at.is_none());
        }
        session.joined(room);
        assert_eq!(session.rejoin, REJOIN);
    }

    #[test]
    fn client_ids_are_uuids() {
        for _ in 0..100 {
            let id = client_id();
            let parts: Vec<_> = id.split('-').map(str::len).collect();
            assert_eq!(parts, [8, 4, 4, 4, 12]);
            assert_eq!(id.as_bytes()[14], b'4');
            assert!(b"89ab".contains(&id.as_bytes()[19]), "{id}");
        }
    }

    #[test]
    fn backoff_grows_to_a_minute() {
        let mut backoff = Backoff::default();
        for low in [1, 2, 4, 8, 16, 32, 60, 60] {
            let ms = backoff.next().as_millis();
            assert!((low * 1000..=low * 1250).contains(&ms), "{low}: {ms}");
        }
    }
}
