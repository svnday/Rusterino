//! YouTube chats: a reader ([`chatterino_youtube::Chat`]) for each open
//! one, and what the add-chat dialogs show about a name while it is typed.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chatterino_core::channel_pick::ChatTarget;
use chatterino_core::platform::{Platform, split_key};
use chatterino_core::{ChatState, Message};
use chatterino_settings::Settings;
use chatterino_youtube::{Chat, Client, Error, Event, Source, Status, Stream};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use crate::Repaint;
use crate::youtube_message::{Me, Show};

/// How long typing has to pause before the name is looked up.
pub(crate) const TYPING_PAUSE: Duration = Duration::from_millis(400);

/// How long an answer about a name holds, and one that there is none:
/// that may only be the connection.
const ANSWER_HOLDS: Duration = Duration::from_secs(60);
const FAILURE_HOLDS: Duration = Duration::from_secs(10);

/// An open chat.
struct Open {
    /// Dropping it stops reading.
    _chat: Chat,
    /// Tells its events from those of a chat closed and opened again.
    serial: u64,
    /// What is live there, with its chat open.
    stream: Option<Stream>,
    /// Whose channel it is (`UC…`), also while nothing is live.
    owner_id: Option<String>,
    /// The line last shown about it, so it isn't repeated.
    last_line: String,
    /// That line says that the chat can't be read.
    troubled: bool,
}

/// What a typed name turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookUp {
    Searching,
    Found(Stream),
    NotFound,
    /// YouTube couldn't be reached or read.
    Trouble,
}

/// How a [`LookUp`] is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    Live,
    Error,
}

struct Preview {
    source: Source,
    /// When the result came.
    since: Instant,
    done: bool,
    task: JoinHandle<()>,
    result: LookUp,
    /// The streamer's handle, when what was typed is that handle's
    /// current stream: the chat to open then, as it goes on with the next
    /// stream.
    handle: Option<String>,
}

impl Preview {
    /// Whether to look it up again.
    fn is_old(&self) -> bool {
        let holds = match self.result {
            LookUp::NotFound | LookUp::Trouble => FAILURE_HOLDS,
            _ => ANSWER_HOLDS,
        };
        self.done && self.since.elapsed() > holds
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Previewed {
    source: Source,
    result: LookUp,
    handle: Option<String>,
}

/// An event of the chat with this key and [`Open::serial`].
type ChatEvent = (String, u64, Event);

pub struct YouTubeChats {
    runtime: Handle,
    client: Client,
    repaint: Repaint,
    open: HashMap<String, Open>,
    next_serial: u64,
    events: (Sender<ChatEvent>, Receiver<ChatEvent>),
    preview: Option<Preview>,
    previews: (Sender<Previewed>, Receiver<Previewed>),
    /// Who is signed in.
    pub(crate) me: Option<Me>,
}

impl YouTubeChats {
    pub fn new(runtime: Handle, http: reqwest::Client, repaint: Repaint) -> Self {
        Self {
            runtime,
            client: Client::new(http),
            repaint,
            open: HashMap::new(),
            next_serial: 0,
            events: channel(),
            preview: None,
            previews: channel(),
            me: None,
        }
    }

    /// What is live in an open chat; `None` while nothing is.
    pub fn stream(&self, key: &str) -> Option<&Stream> {
        self.open.get(key)?.stream.as_ref()
    }

    /// Whose chat an open one is (`UC…`), once YouTube said so.
    pub fn owner_id(&self, key: &str) -> Option<&str> {
        self.open.get(key)?.owner_id.as_deref()
    }

    /// The stream that is live in a chat, or else the page it is read from.
    pub(crate) fn url(&self, key: &str) -> Option<String> {
        let live = self.stream(key).and_then(|s| s.video_id.clone());
        let source = live.map_or_else(
            || Source::parse(split_key(key).1),
            |id| Some(Source::Video(id)),
        );
        source.map(|source| source.url())
    }

    /// Reads a chat again from the start, as "Reconnect" asks.
    pub fn reconnect(&mut self, key: &str, state: &mut ChatState) {
        if self.open.remove(key).is_some() {
            self.start(key.to_owned(), state);
        }
    }

    /// Starts reading the YouTube chats among `state`'s that aren't read
    /// yet, and stops for those that were closed.
    pub(crate) fn sync(&mut self, state: &mut ChatState) {
        let keys: HashSet<&str> = state
            .channels
            .iter()
            .map(|c| c.name.as_str())
            .filter(|name| Platform::of(name) == Platform::YouTube)
            .collect();
        self.open.retain(|key, _| keys.contains(key.as_str()));
        let new: Vec<String> = keys
            .into_iter()
            .filter(|key| !self.open.contains_key(*key))
            .map(str::to_owned)
            .collect();
        for key in new {
            self.start(key, state);
        }
    }

    fn start(&mut self, key: String, state: &mut ChatState) {
        let Some(source) = Source::parse(split_key(&key).1) else {
            // Only a hand-edited layout gets here.
            if let Some(channel) = state.channel_mut(&key)
                && channel.messages.is_empty()
            {
                channel.push(Message::system("This isn't a YouTube channel or stream."));
            }
            return;
        };
        let serial = self.next_serial;
        self.next_serial += 1;
        let (tx, repaint, name) = (self.events.0.clone(), self.repaint.clone(), key.clone());
        let chat = Chat::start(&self.runtime, self.client.clone(), source, move |event| {
            let wait = crate::session::chat_wake(&repaint, &name);
            if tx.send((name.clone(), serial, event)).is_ok() {
                repaint.request_repaint_after(wait);
            }
        });
        self.open.insert(
            key,
            Open {
                _chat: chat,
                serial,
                stream: None,
                owner_id: None,
                last_line: String::new(),
                troubled: false,
            },
        );
    }

    /// Looks `source` up unless that was the last one looked up, and says
    /// what is known so far. Call it whenever the dialog is drawn.
    pub fn look_up(&mut self, source: &Source) -> LookUp {
        for done in self.previews.1.try_iter() {
            if let Some(preview) = &mut self.preview
                && preview.source == done.source
            {
                preview.result = done.result;
                preview.since = Instant::now();
                preview.done = true;
                preview.handle = done.handle;
            }
        }
        let known = self.preview.take().filter(|p| p.source == *source);
        if let Some(preview) = &known
            && !preview.is_old()
        {
            let result = preview.result.clone();
            self.preview = known;
            return result;
        }
        let (client, tx) = (self.client.clone(), self.previews.0.clone());
        let (repaint, wanted) = (self.repaint.clone(), source.clone());
        let task = self.runtime.spawn(async move {
            tokio::time::sleep(TYPING_PAUSE).await;
            let result = match client.look_up(&wanted).await {
                Ok(stream) => LookUp::Found(stream),
                Err(Error::NotFound) => LookUp::NotFound,
                Err(err) => {
                    tracing::warn!(source = %wanted, %err, "YouTube look-up");
                    LookUp::Trouble
                }
            };
            let send = |result, handle| {
                let _ = tx.send(Previewed {
                    source: wanted.clone(),
                    result,
                    handle,
                });
                repaint.request_repaint();
                // To ask again while the dialog is still open.
                repaint.request_repaint_after(FAILURE_HOLDS);
            };
            send(result.clone(), None);
            if let LookUp::Found(stream) = &result
                && let Some(handle) = lasting_handle(&client, &wanted, stream).await
            {
                send(result, Some(handle));
            }
        });
        // What was known stays until there is a new answer.
        let (result, handle) = known.map_or((LookUp::Searching, None), |mut old| {
            (old.result.clone(), old.handle.take())
        });
        self.preview = Some(Preview {
            source: source.clone(),
            since: Instant::now(),
            done: false,
            task,
            result: result.clone(),
            handle,
        });
        result
    }

    /// The chat to open for `text`; `None` for what can't be one or is
    /// known not to exist.
    pub fn target(&mut self, text: &str) -> Option<ChatTarget> {
        let source = Source::parse(text)?;
        // Not looked up here: OK shouldn't start a request of its own.
        let preview = self.preview.as_ref().filter(|p| p.source == source);
        if preview.is_some_and(|p| p.result == LookUp::NotFound) {
            return None;
        }
        if let Some(handle) = preview.and_then(|p| p.handle.as_deref()) {
            return Some(ChatTarget {
                key: Platform::YouTube.key(&format!("@{handle}")),
                name: None,
            });
        }
        let name = match preview.map(|p| &p.result) {
            Some(LookUp::Found(stream)) if !matches!(source, Source::Handle(_)) => {
                Some(stream.channel_name.clone()).filter(|name| !name.is_empty())
            }
            _ => None,
        };
        Some(ChatTarget {
            key: Platform::YouTube.key(&source.to_string()),
            name,
        })
    }

    /// Events since the last call, for chats that are still open.
    pub(crate) fn poll(&mut self, state: &mut ChatState, settings: &Settings) -> usize {
        let events: Vec<_> = self.events.1.try_iter().collect();
        let count = events.len();
        if count == 0 {
            return 0;
        }
        let show = Show::from_settings(settings);
        for (key, serial, event) in events {
            if self.open.get(&key).is_some_and(|o| o.serial == serial) {
                self.apply(&key, event, state, show);
            }
        }
        count
    }

    fn apply(&mut self, key: &str, event: Event, state: &mut ChatState, show: Show) {
        let Some(open) = self.open.get_mut(key) else {
            return;
        };
        let Some(channel) = state.channel_mut(key) else {
            return;
        };
        let was_troubled = std::mem::take(&mut open.troubled);
        let line = match event {
            Event::Joined(stream) => {
                let now = chrono::Utc::now();
                if stream.status == Status::Live {
                    channel.update_stream_status(Some(&live_stream(&stream)), now);
                } else {
                    channel.update_display_name(&stream.channel_name);
                }
                let started = open
                    .stream
                    .as_ref()
                    .is_some_and(|before| before.video_id == stream.video_id);
                let line = match stream.status {
                    // The chat was open already; that it is live is said.
                    _ if started && !was_troubled => open.last_line.as_str(),
                    Status::Upcoming => "Joined the chat. The stream hasn't started yet.",
                    _ => "Joined the chat.",
                };
                let line = line.to_owned();
                if stream.channel_id.is_some() {
                    open.owner_id.clone_from(&stream.channel_id);
                }
                open.stream = Some(stream);
                line
            }
            Event::Waiting(stream) => {
                open.stream = None;
                if stream.channel_id.is_some() {
                    open.owner_id.clone_from(&stream.channel_id);
                }
                if !stream.channel_name.is_empty() {
                    channel.update_display_name(&stream.channel_name);
                }
                let live = (stream.status == Status::Live).then(|| live_stream(&stream));
                channel.update_stream_status(live.as_ref(), chrono::Utc::now());
                waiting_line(key, &stream).to_owned()
            }
            Event::Trouble(why) => {
                tracing::warn!(key, why, "YouTube chat");
                open.troubled = true;
                "Can't reach the YouTube chat right now. Trying again...".to_owned()
            }
            Event::NotFound => {
                open.stream = None;
                channel.update_stream_status(None, chrono::Utc::now());
                "YouTube has no channel or stream with this name.".to_owned()
            }
            Event::Chat { actions, history } => {
                open.troubled = was_troubled;
                let me = self.me.as_ref();
                crate::youtube_message::apply(state, key, actions, history, (show, me));
                return;
            }
        };
        if open.last_line != line {
            channel.push(Message::system(&line));
            open.last_line = line;
        }
    }
}

/// The streamer's handle, if following it shows the same stream as
/// `source`, which isn't a handle.
async fn lasting_handle(client: &Client, source: &Source, stream: &Stream) -> Option<String> {
    let handle = stream.handle.as_ref()?;
    match source {
        Source::Handle(_) => None,
        Source::Channel(_) | Source::Legacy(_) => Some(handle.clone()),
        // A second stream of the same channel, an unlisted or an ended one
        // is wanted for itself.
        Source::Video(_) if stream.status != Status::Live => None,
        Source::Video(id) => {
            let current = client
                .look_up(&Source::Handle(handle.to_lowercase()))
                .await
                .ok()?;
            (current.video_id.as_ref() == Some(id)).then(|| handle.clone())
        }
    }
}

/// A live stream as the header and tab show Twitch's. The pages don't
/// always say since when or for how many viewers, so those stay out.
fn live_stream(stream: &Stream) -> chatterino_helix::Stream {
    chatterino_helix::Stream {
        id: stream.video_id.clone().unwrap_or_default(),
        user_name: stream.channel_name.clone(),
        title: stream.title.clone(),
        kind: "live".to_owned(),
        ..chatterino_helix::Stream::default()
    }
}

fn waiting_line(key: &str, stream: &Stream) -> &'static str {
    let video = matches!(Source::parse(split_key(key).1), Some(Source::Video(_)));
    match stream.status {
        Status::Live => "The chat is turned off for this stream.",
        _ if video => "This stream isn't live.",
        _ => "Not live. The chat opens when the stream starts.",
    }
}

impl LookUp {
    /// The line under the field.
    pub fn text(&self, source: &Source) -> String {
        match self {
            Self::Searching => "Looking it up...".to_owned(),
            Self::NotFound if source.is_video() => "No YouTube stream with that link.".to_owned(),
            Self::NotFound => "No YouTube channel with that name.".to_owned(),
            Self::Trouble => "Can't reach YouTube right now.".to_owned(),
            Self::Found(stream) => match stream.status {
                Status::Live if stream.title.is_empty() => "Live now".to_owned(),
                Status::Live => format!("Live now: {}", stream.title),
                Status::Upcoming if source.is_video() => format!("Scheduled: {}", stream.title),
                Status::Offline if source.is_video() => "This stream isn't live.".to_owned(),
                _ => "Not live. Chat opens when the stream starts.".to_owned(),
            },
        }
    }

    pub fn tone(&self) -> Tone {
        match self {
            Self::Found(stream) if stream.status == Status::Live => Tone::Live,
            Self::NotFound | Self::Trouble => Tone::Error,
            _ => Tone::Quiet,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "youtube:@early";

    #[test]
    fn every_outage_and_its_end_is_said() {
        // It never runs, so nothing is asked for.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let http = chatterino_providers::http_client();
        let mut chats = YouTubeChats::new(runtime.handle().clone(), http, Repaint::none());
        let mut state = ChatState::default();
        state.open(KEY);
        chats.sync(&mut state);
        let show = Show::from_settings(&Settings::in_memory());
        let stream = Stream {
            video_id: Some("jfKfPfyJRdk".to_owned()),
            status: Status::Live,
            channel_id: None,
            handle: None,
            channel_name: "Early".to_owned(),
            title: String::new(),
        };
        let mut apply = |event: Event| chats.apply(KEY, event, &mut state, show);
        // The second is what a scheduled stream sends once it is live.
        apply(Event::Joined(stream.clone()));
        apply(Event::Joined(stream.clone()));
        for _ in 0..2 {
            apply(Event::Trouble("no route".to_owned()));
            apply(Event::Trouble("no route".to_owned()));
            apply(Event::Joined(stream.clone()));
        }
        let messages = &state.channel(KEY).unwrap().messages;
        let lines: Vec<&str> = messages.iter().map(|m| &*m.text).collect();
        let trouble = "Can't reach the YouTube chat right now. Trying again...";
        let joined = "Joined the chat.";
        assert_eq!(
            lines,
            ["Early is live!", joined, trouble, joined, trouble, joined]
        );
    }
}
