//! YouTube chats: a reader ([`chatterino_youtube::Chat`]) for each open
//! one, and what the add-chat dialogs show about a name while it is typed.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use chatterino_core::platform::{Platform, split_key};
use chatterino_core::{ChatState, Message};
use chatterino_settings::Settings;
use chatterino_youtube::{Chat, Client, Error, Event, Source, Status, Stream};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use crate::Repaint;
use crate::youtube_message::Show;

/// How long typing has to pause before the name is looked up.
const TYPING_PAUSE: Duration = Duration::from_millis(400);

/// An open chat.
struct Open {
    /// Dropping it stops reading.
    _chat: Chat,
    /// Tells its events from those of a chat closed and opened again.
    serial: u64,
    /// What is live there, with its chat open.
    stream: Option<Stream>,
    /// The line last shown about it, so it isn't repeated.
    last_line: String,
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
    task: JoinHandle<()>,
    result: LookUp,
    /// The streamer's handle, when what was typed is that handle's
    /// current stream: the chat to open then, as it goes on with the next
    /// stream.
    handle: Option<String>,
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

/// The chat to open for a typed name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Its key ([`chatterino_core::platform`]).
    pub key: String,
    /// What to call its tab when the key wouldn't say much, as with a
    /// single stream's ID.
    pub title: Option<String>,
}

pub struct YouTubeChats {
    runtime: Handle,
    client: Client,
    repaint: Repaint,
    open: HashMap<String, Open>,
    next_serial: u64,
    events: (Sender<(String, u64, Event)>, Receiver<(String, u64, Event)>),
    preview: Option<Preview>,
    previews: (Sender<Previewed>, Receiver<Previewed>),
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
        }
    }

    /// What is live in an open chat; `None` while nothing is.
    pub fn stream(&self, key: &str) -> Option<&Stream> {
        self.open.get(key)?.stream.as_ref()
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
                last_line: String::new(),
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
                preview.handle = done.handle;
            }
        }
        if let Some(preview) = &self.preview
            && preview.source == *source
        {
            return preview.result.clone();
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
            };
            send(result.clone(), None);
            if let LookUp::Found(stream) = &result
                && let Some(handle) = lasting_handle(&client, &wanted, stream).await
            {
                send(result, Some(handle));
            }
        });
        self.preview = Some(Preview {
            source: source.clone(),
            task,
            result: LookUp::Searching,
            handle: None,
        });
        LookUp::Searching
    }

    /// The chat to open for `text`; `None` for what can't be one or is
    /// known not to exist.
    pub fn target(&mut self, text: &str) -> Option<Target> {
        let source = Source::parse(text)?;
        // Not looked up here: OK shouldn't start a request of its own.
        let preview = self.preview.as_ref().filter(|p| p.source == source);
        if preview.is_some_and(|p| p.result == LookUp::NotFound) {
            return None;
        }
        if let Some(handle) = preview.and_then(|p| p.handle.as_deref()) {
            return Some(Target {
                key: Platform::YouTube.key(&format!("@{handle}")),
                title: None,
            });
        }
        let title = match preview.map(|p| &p.result) {
            Some(LookUp::Found(stream)) if !matches!(source, Source::Handle(_)) => {
                Some(stream.channel_name.clone()).filter(|name| !name.is_empty())
            }
            _ => None,
        };
        Some(Target {
            key: Platform::YouTube.key(&source.to_string()),
            title,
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
        let line = match event {
            Event::Joined(stream) => {
                let now = chrono::Utc::now();
                if stream.status == Status::Live {
                    channel.update_stream_status(Some(&live_stream(&stream)), now);
                } else {
                    channel.update_display_name(&stream.channel_name);
                }
                let line = match stream.status {
                    Status::Upcoming => "Joined the chat. The stream hasn't started yet.",
                    _ => "Joined the chat.",
                };
                open.stream = Some(stream);
                line.to_owned()
            }
            Event::Waiting(stream) => {
                open.stream = None;
                if !stream.channel_name.is_empty() {
                    channel.update_display_name(&stream.channel_name);
                }
                let live = (stream.status == Status::Live).then(|| live_stream(&stream));
                channel.update_stream_status(live.as_ref(), chrono::Utc::now());
                waiting_line(key, &stream).to_owned()
            }
            Event::Trouble(why) => {
                tracing::warn!(key, why, "YouTube chat");
                "Can't reach the YouTube chat right now. Trying again...".to_owned()
            }
            Event::NotFound => {
                open.stream = None;
                "YouTube has no channel or stream with this name.".to_owned()
            }
            Event::Chat { actions, history } => {
                crate::youtube_message::apply(state, key, actions, history, show);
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
