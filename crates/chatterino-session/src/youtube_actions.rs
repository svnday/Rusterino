//! Acting in YouTube chats as the signed-in user: sending, deleting,
//! timeouts, bans and unbans.
//!
//! People are told apart by their channel ID: names aren't unique and
//! change. Before the first message, timeout or ban in a chat YouTube is
//! asked whose video it is, and nothing happens when that isn't the channel
//! the split shows.
//!
//! YouTube has no list of bans, and an unban needs the ID that making the
//! ban returned. So those are kept in `youtube-bans.json`, next to
//! `settings.json`. Timeouts can't be taken back at all.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chatterino_youtube_api::{BanId, Error, ErrorKind, LiveMessage, MAX_TIMEOUT, YouTube};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::{OnceCell, oneshot};

use crate::Repaint;
use crate::people::Person;

const FILE_NAME: &str = "youtube-bans.json";
/// For [`crate::youtube_account::is_fake`].
const FAKE_FILE_NAME: &str = "youtube-bans.fake.json";

/// A chat to act in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    /// Its key in the app.
    pub key: String,
    pub video_id: String,
    /// Whose video the split shows (`UC…`).
    pub owner_id: String,
    /// Who the user is signed in as (`UC…`).
    pub by: String,
}

/// A message to delete, as the split shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub author_id: String,
    pub text: String,
    pub time: DateTime<Utc>,
    /// The split has another message that can be taken for this one
    /// ([`Self::looks_like`]).
    pub has_twin: bool,
}

/// How far off the official time of a message can be: the two APIs may round
/// differently.
const NEAR: TimeDelta = TimeDelta::seconds(2);

impl Target {
    /// Whether `text`, written at `time` by the same person, can be taken for
    /// this message. The official times of both can be off.
    pub fn looks_like(&self, text: &str, time: DateTime<Utc>) -> bool {
        (time - self.time).abs() <= NEAR * 2 && same_words(text, &self.text)
    }
}

fn same_words(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

/// What an action came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    /// It shows up when YouTube shows it to everyone.
    Sent,
    /// The message with this ID in the split.
    Deleted {
        id: String,
    },
    TimedOut {
        person: Person,
        length: Duration,
    },
    /// `liftable`: [`YouTubeActions::unban`] can take it back.
    Banned {
        person: Person,
        liftable: bool,
    },
    Unbanned {
        person: Person,
    },
    /// `what` didn't happen, as a sentence without its period.
    Failed {
        what: String,
        error: Error,
    },
}

pub struct Outcome {
    /// The chat it was in.
    pub key: String,
    /// Whom it was done as.
    pub youtube: YouTube,
    pub done: Done,
}

/// Why [`YouTubeActions::unban`] can't.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoUnban {
    /// They are timed out until then, which YouTube can't take back.
    TimedOut(DateTime<Utc>),
    /// They were banned here, but YouTube didn't return an ID.
    NoId,
    /// Nobody here banned them.
    NotOurs,
}

/// What may only be done once at a time: a double click must not pay for
/// two bans.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Subject {
    /// Someone (by ID) in the chats of a channel (by ID).
    Person(String, String),
    Message(String),
}

struct Update {
    subject: Option<Subject>,
    outcome: Outcome,
}

/// What the background tasks share.
#[derive(Default)]
struct Shared {
    /// Written by the tasks themselves: a ban's ID must not get lost when
    /// the app closes.
    bans: Mutex<Bans>,
    /// The live chat ID of each video.
    live_chats: Mutex<HashMap<String, Arc<OnceCell<String>>>>,
    /// Deleting by the split's message ID failed, and the official ID was
    /// another one: look that up first from now on.
    ids_differ: AtomicBool,
}

pub struct YouTubeActions {
    runtime: Handle,
    repaint: Repaint,
    shared: Arc<Shared>,
    /// Resolves when the last message to each video has been dealt with, so
    /// that messages arrive in the order they were typed.
    sending: HashMap<String, oneshot::Receiver<()>>,
    busy: HashSet<Subject>,
    /// How many actions haven't come to an end.
    running: usize,
    updates: (Sender<Update>, Receiver<Update>),
}

/// The person is still being acted on; nothing more was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy;

impl YouTubeActions {
    pub fn load(runtime: Handle, repaint: Repaint, settings_dir: Option<&Path>) -> Self {
        let file_name = if crate::youtube_account::is_fake() {
            FAKE_FILE_NAME
        } else {
            FILE_NAME
        };
        Self {
            runtime,
            repaint,
            shared: Arc::new(Shared {
                bans: Mutex::new(Bans::load(settings_dir.map(|dir| dir.join(file_name)))),
                ..Shared::default()
            }),
            sending: HashMap::new(),
            busy: HashSet::new(),
            running: 0,
            updates: channel(),
        }
    }

    /// Sends a message. It shows up when YouTube shows it to everyone.
    pub fn send(&mut self, youtube: &YouTube, chat: &Chat, text: &str) {
        let (sent, last) = oneshot::channel();
        let before = self.sending.insert(chat.video_id.clone(), last);
        let (shared, api, text) = (self.shared.clone(), youtube.clone(), text.to_owned());
        let to = chat.clone();
        self.spawn(youtube, chat, None, async move {
            if let Some(before) = before {
                // An error only means that the one before is over.
                let _ = before.await;
            }
            let result = async {
                let live_chat = shared.live_chat(&api, &to).await?;
                api.send_message(&live_chat, &text).await
            }
            .await;
            drop(sent);
            shared.forget_ended(&to, &result);
            match result {
                Ok(_) => Done::Sent,
                Err(error) => Done::Failed {
                    what: "Your message wasn't sent".to_owned(),
                    error,
                },
            }
        });
    }

    /// Deletes a message.
    pub fn delete(&mut self, youtube: &YouTube, chat: &Chat, target: Target) {
        let subject = Subject::Message(target.id.clone());
        if !self.busy.insert(subject.clone()) {
            // It is being deleted already.
            return;
        }
        let (shared, api, to) = (self.shared.clone(), youtube.clone(), chat.clone());
        self.spawn(youtube, chat, Some(subject), async move {
            let result = delete(&shared, &api, &to, &target).await;
            shared.forget_ended(&to, &result);
            match result {
                Ok(()) => Done::Deleted { id: target.id },
                Err(error) => Done::Failed {
                    what: "The message wasn't deleted".to_owned(),
                    error,
                },
            }
        });
    }

    /// Times someone out, which can't be taken back.
    pub fn time_out(
        &mut self,
        youtube: &YouTube,
        chat: &Chat,
        person: &Person,
        length: Duration,
    ) -> Result<(), Busy> {
        let subject = self.start_on(chat, person)?;
        let (shared, api) = (self.shared.clone(), youtube.clone());
        let (to, person) = (chat.clone(), person.clone());
        self.spawn(youtube, chat, Some(subject), async move {
            let result = async {
                let live_chat = shared.live_chat(&api, &to).await?;
                api.time_out(&live_chat, &person.id, length).await
            }
            .await;
            shared.forget_ended(&to, &result);
            match result {
                Ok(()) => {
                    let place = Place::new(&to, &person);
                    let until = Utc::now() + length;
                    shared.bans().timed_out(place, &person.name, until);
                    Done::TimedOut { person, length }
                }
                Err(error) => Done::Failed {
                    what: format!("{} wasn't timed out", person.name),
                    error,
                },
            }
        });
        Ok(())
    }

    /// Bans someone for good.
    pub fn ban(&mut self, youtube: &YouTube, chat: &Chat, person: &Person) -> Result<(), Busy> {
        let subject = self.start_on(chat, person)?;
        let (shared, api) = (self.shared.clone(), youtube.clone());
        let (to, person) = (chat.clone(), person.clone());
        self.spawn(youtube, chat, Some(subject), async move {
            let result = async {
                let live_chat = shared.live_chat(&api, &to).await?;
                api.ban(&live_chat, &person.id).await
            }
            .await;
            shared.forget_ended(&to, &result);
            match result {
                Ok(ban_id) => {
                    let (place, liftable) = (Place::new(&to, &person), ban_id.is_some());
                    shared.bans().banned(place, &person.name, ban_id);
                    Done::Banned { person, liftable }
                }
                Err(error) => Done::Failed {
                    what: format!("{} wasn't banned", person.name),
                    error,
                },
            }
        });
        Ok(())
    }

    /// Whether [`Self::unban`] can lift a ban of `person_id` on the channel
    /// `owner_id`, for someone signed in as `by`.
    pub fn can_unban(
        &self,
        by: &str,
        owner_id: &str,
        person_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), NoUnban> {
        (self.shared.bans()).can_unban(by, owner_id, person_id, now)
    }

    /// Reads the saved bans again, for what another running copy of the app
    /// has done.
    pub fn refresh_bans(&self) {
        self.shared.bans().read();
    }

    /// Lifts a ban that was made here. Check with [`Self::can_unban`] first:
    /// without an ID this does nothing.
    pub fn unban(&mut self, youtube: &YouTube, chat: &Chat, person: &Person) -> Result<(), Busy> {
        let place = Place::new(chat, person);
        let ban_id = (self.shared.bans())
            .get(&place.by, &place.owner, &place.person)
            .and_then(|record| record.ban_id.clone());
        let Some(ban_id) = ban_id else {
            return Ok(());
        };
        let subject = self.start_on(chat, person)?;
        let (shared, api, person) = (self.shared.clone(), youtube.clone(), person.clone());
        self.spawn(youtube, chat, Some(subject), async move {
            let result = api.unban(&ban_id).await;
            let gone = |error: &Error| error.kind == ErrorKind::NotFound;
            if result.as_ref().err().is_none_or(gone) {
                shared.bans().remove(place);
            }
            match result {
                Ok(()) => Done::Unbanned { person },
                Err(error) => Done::Failed {
                    what: format!("{} wasn't unbanned", person.name),
                    error,
                },
            }
        });
        Ok(())
    }

    /// Those whom `by` timed out or banned from here on the channel
    /// `owner_id`.
    pub fn banned(&self, by: &str, owner_id: &str) -> Vec<Person> {
        let bans = self.shared.bans();
        let people = bans.records.get(by).and_then(|own| own.get(owner_id));
        let people = people.into_iter().flatten();
        people
            .map(|(id, record)| Person {
                id: id.clone(),
                name: record.name.clone(),
            })
            .collect()
    }

    /// Call when the app closes: gives what is under way a moment to finish.
    pub fn shutdown(&mut self) {
        const LONGEST: Duration = Duration::from_secs(3);
        let give_up = Instant::now() + LONGEST;
        while self.running > 0 {
            let left = give_up.saturating_duration_since(Instant::now());
            let Ok(update) = self.updates.1.recv_timeout(left) else {
                break;
            };
            self.finish(update);
        }
        let mut bans = self.shared.bans();
        if !bans.unsaved.is_empty() {
            bans.read();
            bans.save();
        }
    }

    fn start_on(&mut self, chat: &Chat, person: &Person) -> Result<Subject, Busy> {
        let subject = Subject::Person(chat.owner_id.clone(), person.id.clone());
        if self.busy.insert(subject.clone()) {
            Ok(subject)
        } else {
            Err(Busy)
        }
    }

    /// What came of the actions since the last call. Call once per frame.
    pub fn poll(&mut self) -> Vec<Outcome> {
        let updates: Vec<Update> = self.updates.1.try_iter().collect();
        updates.into_iter().map(|u| self.finish(u)).collect()
    }

    fn finish(&mut self, update: Update) -> Outcome {
        self.running = self.running.saturating_sub(1);
        if let Some(subject) = &update.subject {
            self.busy.remove(subject);
        }
        update.outcome
    }

    fn spawn(
        &mut self,
        youtube: &YouTube,
        chat: &Chat,
        subject: Option<Subject>,
        action: impl Future<Output = Done> + Send + 'static,
    ) {
        self.running += 1;
        let (send, repaint) = (self.updates.0.clone(), self.repaint.clone());
        let (key, youtube) = (chat.key.clone(), youtube.clone());
        self.runtime.spawn(async move {
            let done = action.await;
            let _ = send.send(Update {
                subject,
                outcome: Outcome { key, youtube, done },
            });
            repaint.request_repaint();
        });
    }
}

impl Shared {
    /// The ID of the video's chat, looked up once.
    async fn live_chat(&self, api: &YouTube, chat: &Chat) -> Result<String, Error> {
        let cell = self
            .live_chats()
            .entry(chat.video_id.clone())
            .or_default()
            .clone();
        cell.get_or_try_init(|| async {
            let video = api.live_video(&chat.video_id).await?;
            if video.channel_id != chat.owner_id {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    "This stream belongs to another channel than this split.",
                ));
            }
            Ok(video.live_chat_id)
        })
        .await
        .cloned()
    }

    /// A chat that ended may get a new ID when the stream goes on.
    fn forget_ended<T>(&self, chat: &Chat, result: &Result<T, Error>) {
        if let Err(error) = result
            && matches!(error.kind, ErrorKind::ChatEnded | ErrorKind::NotFound)
        {
            self.live_chats().remove(&chat.video_id);
        }
    }

    fn bans(&self) -> std::sync::MutexGuard<'_, Bans> {
        self.bans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn live_chats(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<OnceCell<String>>>> {
        self.live_chats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The split's message IDs come from YouTube's website, and the official API
/// may know the same message by another one. Then it is looked up by its
/// author, time and text.
async fn delete(shared: &Shared, api: &YouTube, chat: &Chat, target: &Target) -> Result<(), Error> {
    if !shared.ids_differ.load(Ordering::Relaxed) {
        match api.delete_message(&target.id).await {
            // If it may have worked, what looks like it now is another one.
            Err(error) if is_unknown_id(&error) && !error.may_have_worked() => {}
            result => return result,
        }
    }
    let live_chat = shared.live_chat(api, chat).await?;
    let recent = api.recent_messages(&live_chat).await?;
    let Some(found) = find(target, &recent) else {
        return Err(Error::new(
            ErrorKind::NotFound,
            "YouTube can't find it any more. Delete it on YouTube.",
        ));
    };
    if found.id != target.id {
        shared.ids_differ.store(true, Ordering::Relaxed);
    }
    api.delete_message(&found.id).await
}

fn is_unknown_id(error: &Error) -> bool {
    matches!(error.kind, ErrorKind::NotFound | ErrorKind::Other)
}

/// `target` among the official API's messages. Never a guess: the author has
/// to be the same, and the exact time too, or the text of only this message.
/// The one meant can be gone from the list while one like it is there.
fn find<'a>(target: &Target, recent: &'a [LiveMessage]) -> Option<&'a LiveMessage> {
    /// Nobody sends two messages this close to each other. The text can
    /// differ: each API has its own way to write emojis.
    const SAME: TimeDelta = TimeDelta::milliseconds(20);
    let off = |m: &LiveMessage| (m.published - target.time).abs();
    let theirs = || recent.iter().filter(|m| m.author_id == target.author_id);
    let exact = theirs()
        .filter(|m| m.id == target.id || off(m) <= SAME)
        .min_by_key(|m| (m.id != target.id, off(m)));
    if exact.is_some() || target.has_twin {
        return exact;
    }
    let mut similar = theirs().filter(|m| off(m) <= NEAR && same_words(&m.text, &target.text));
    similar.next().filter(|_| similar.next().is_none())
}

/// Whose ban a [`Record`] is about: by the channel ID each has.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    /// Who did it. YouTube lets nobody else lift it.
    by: String,
    /// In whose chats.
    owner: String,
    person: String,
}

impl Place {
    fn new(chat: &Chat, person: &Person) -> Self {
        Self {
            by: chat.by.clone(),
            owner: chat.owner_id.clone(),
            person: person.id.clone(),
        }
    }
}

/// By [`Place::by`], [`Place::owner`] and [`Place::person`].
type Records = HashMap<String, HashMap<String, HashMap<String, Record>>>;

fn set(records: &mut Records, place: Place, record: Option<Record>) {
    let owners = records.entry(place.by).or_default();
    let people = owners.entry(place.owner).or_default();
    match record {
        Some(record) => drop(people.insert(place.person, record)),
        None => drop(people.remove(&place.person)),
    }
}

/// The bans and timeouts made here.
#[derive(Default)]
struct Bans {
    path: Option<PathBuf>,
    records: Records,
    /// What the file doesn't have yet, because writing it failed.
    unsaved: Vec<(Place, Option<Record>)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Record {
    name: String,
    /// What lifting a ban takes. YouTube says it only once.
    #[serde(skip_serializing_if = "Option::is_none")]
    ban_id: Option<BanId>,
    /// When the last timeout ends; `None` after a ban. With an ID too, there
    /// was a ban before it, which YouTube may still have.
    #[serde(skip_serializing_if = "Option::is_none")]
    until: Option<DateTime<Utc>>,
}

impl Bans {
    fn load(path: Option<PathBuf>) -> Self {
        let mut bans = Self {
            path,
            ..Self::default()
        };
        bans.read();
        bans
    }

    fn read(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        let text = std::fs::read_to_string(path);
        match text.map(|text| serde_json::from_str(&text).map_err(std::io::Error::from)) {
            Ok(Ok(records)) => self.records = records,
            // No ban yet.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
            Err(err) if err.kind() != std::io::ErrorKind::InvalidData => {
                tracing::warn!("could not read {}: {err}", path.display());
                return;
            }
            Ok(Err(err)) | Err(err) => {
                tracing::warn!("could not read {}: {err}", path.display());
                // The IDs in it can't be had again, so it isn't written over.
                let _ = std::fs::rename(path, path.with_extension("unreadable.json"));
                return;
            }
        }
        for (place, record) in &self.unsaved {
            set(&mut self.records, place.clone(), record.clone());
        }
    }

    fn get(&self, by: &str, owner_id: &str, person_id: &str) -> Option<&Record> {
        self.records.get(by)?.get(owner_id)?.get(person_id)
    }

    fn can_unban(
        &self,
        by: &str,
        owner_id: &str,
        person_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), NoUnban> {
        match self.get(by, owner_id, person_id) {
            Some(Record {
                until: Some(until), ..
            }) if now < *until => Err(NoUnban::TimedOut(*until)),
            Some(Record {
                ban_id: Some(_), ..
            }) => Ok(()),
            Some(Record { until: None, .. }) => Err(NoUnban::NoId),
            _ => Err(NoUnban::NotOurs),
        }
    }

    fn banned(&mut self, place: Place, name: &str, ban_id: Option<BanId>) {
        self.change(place, |_| {
            Some(Record {
                name: name.to_owned(),
                ban_id,
                until: None,
            })
        });
    }

    fn timed_out(&mut self, place: Place, name: &str, until: DateTime<Utc>) {
        self.change(place, |record| {
            Some(Record {
                name: name.to_owned(),
                until: Some(until),
                ban_id: record.and_then(|record| record.ban_id),
            })
        });
    }

    fn remove(&mut self, place: Place) {
        self.change(place, |_| None);
    }

    fn change(&mut self, place: Place, change: impl FnOnce(Option<Record>) -> Option<Record>) {
        // Another running copy of the app may have added some.
        self.read();
        let record = self.get(&place.by, &place.owner, &place.person);
        let record = change(record.cloned());
        self.unsaved.retain(|(other, _)| *other != place);
        self.unsaved.push((place.clone(), record.clone()));
        set(&mut self.records, place, record);
        self.save();
    }

    fn save(&mut self) {
        let now = Utc::now();
        self.records.retain(|_, owners| {
            owners.retain(|_, people| {
                people.retain(|_, record| {
                    record.ban_id.is_some() || record.until.is_none_or(|until| now < until)
                });
                !people.is_empty()
            });
            !owners.is_empty()
        });
        let Some(path) = &self.path else {
            return;
        };
        let written = serde_json::to_string_pretty(&self.records)
            .map_err(std::io::Error::other)
            .and_then(|json| {
                let tmp = path.with_extension("json.tmp");
                std::fs::write(&tmp, json)?;
                std::fs::rename(&tmp, path)
            });
        match written {
            Ok(()) => self.unsaved.clear(),
            Err(err) => tracing::warn!("could not save {}: {err}", path.display()),
        }
    }
}

/// The length for a timeout of `seconds`, or why YouTube can't.
pub fn timeout_length(seconds: i64) -> Result<Duration, &'static str> {
    match u64::try_from(seconds).map(Duration::from_secs) {
        Ok(length) if length > MAX_TIMEOUT => {
            Err("YouTube's longest timeout is 24 hours. Use /ban for longer.")
        }
        Ok(length) if !length.is_zero() => Ok(length),
        _ => Err("That isn't a length for a timeout."),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    use chatterino_signin::Secret;
    use chatterino_youtube_api::{Endpoints, OAuthClient, SharedQuota};

    use super::*;

    const ME: &str = "UCmmmmmmmmmmmmmmmmmmmmmm";
    const OWNER: &str = "UCoooooooooooooooooooooo";
    const VIEWER: &str = "UCvvvvvvvvvvvvvvvvvvvvvv";
    const VIDEO: &str = "aaaaaaaaaaa";

    /// Answers `METHOD path` (without `/youtube/v3/`) and its body.
    type Answer = fn(&str, &str) -> (u16, String);

    struct Test {
        runtime: tokio::runtime::Runtime,
        youtube: YouTube,
        requests: Arc<Mutex<Vec<String>>>,
        dir: PathBuf,
    }

    impl Test {
        fn new(name: &str, answer: Answer) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let log = requests.clone();
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let log = log.clone();
                    std::thread::spawn(move || {
                        let mut data = Vec::new();
                        let mut chunk = [0; 4096];
                        let (line, body) = loop {
                            let n = stream.read(&mut chunk).unwrap();
                            data.extend_from_slice(&chunk[..n]);
                            let text = String::from_utf8_lossy(&data).into_owned();
                            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                                continue;
                            };
                            let length = head
                                .to_lowercase()
                                .split_once("content-length: ")
                                .map_or(0, |(_, rest)| {
                                    rest.lines().next().unwrap().parse().unwrap()
                                });
                            if n == 0 || body.len() >= length {
                                let line = head.lines().next().unwrap().to_owned();
                                break (line, body.to_owned());
                            }
                        };
                        let line = line
                            .trim_end_matches(" HTTP/1.1")
                            .replace("/youtube/v3/", "");
                        let (status, answer) = if line == "POST /token" {
                            let token = r#"{"access_token":"a","expires_in":3599}"#;
                            (200, token.to_owned())
                        } else {
                            log.lock().unwrap().push(format!("{line} {body}"));
                            answer(&line, &body)
                        };
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\
                             Connection: close\r\n\r\n{answer}",
                            answer.len()
                        );
                    });
                }
            });
            let dir = std::env::temp_dir().join(format!(
                "rusterino-yt-actions-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let client = OAuthClient::new("1-a.apps.googleusercontent.com", "s").unwrap();
            Self {
                runtime: tokio::runtime::Runtime::new().unwrap(),
                youtube: YouTube::new(
                    &Endpoints::local(&base).unwrap(),
                    client,
                    Secret::new("r"),
                    SharedQuota::default(),
                ),
                requests,
                dir,
            }
        }

        fn actions(&self) -> YouTubeActions {
            YouTubeActions::load(
                self.runtime.handle().clone(),
                Repaint::none(),
                Some(&self.dir),
            )
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for Test {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The next outcome. `poll` may bring several, so they are kept.
    #[track_caller]
    fn outcome(actions: &mut YouTubeActions) -> Outcome {
        let give_up = Instant::now() + Duration::from_secs(10);
        loop {
            let first = actions.updates.1.try_recv();
            if let Ok(first) = first {
                return actions.finish(first);
            }
            assert!(Instant::now() < give_up);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[track_caller]
    fn wait(done: impl Fn() -> bool) {
        let give_up = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < give_up);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[track_caller]
    fn failure(actions: &mut YouTubeActions) -> (String, Error) {
        match outcome(actions).done {
            Done::Failed { what, error } => (what, error),
            done => panic!("{done:?}"),
        }
    }

    fn chat() -> Chat {
        Chat {
            key: "youtube:@owner".to_owned(),
            video_id: VIDEO.to_owned(),
            owner_id: OWNER.to_owned(),
            by: ME.to_owned(),
        }
    }

    fn place() -> Place {
        Place::new(&chat(), &viewer())
    }

    fn ban_id(id: &str) -> Option<BanId> {
        Some(BanId(id.to_owned()))
    }

    fn viewer() -> Person {
        Person {
            id: VIEWER.to_owned(),
            name: "viewer".to_owned(),
        }
    }

    fn video(line: &str) -> Option<(u16, String)> {
        line.starts_with("GET videos").then(|| {
            let video = format!(
                r#"{{"items":[{{"id":"{VIDEO}","snippet":{{"channelId":"{OWNER}"}},
                "liveStreamingDetails":{{"activeLiveChatId":"chat"}}}}]}}"#
            );
            (200, video)
        })
    }

    fn error(status: u16, reason: &str) -> (u16, String) {
        let body = format!(r#"{{"error":{{"errors":[{{"reason":"{reason}"}}]}}}}"#);
        (status, body)
    }

    #[test]
    fn sends_in_the_order_typed() {
        let test = Test::new("order", |line, body| {
            video(line).unwrap_or_else(|| {
                if body.contains("first") {
                    std::thread::sleep(Duration::from_millis(100));
                }
                (200, r#"{"id":"m"}"#.to_owned())
            })
        });
        let mut actions = test.actions();
        for text in ["first", "second", "third"] {
            actions.send(&test.youtube, &chat(), text);
        }
        wait(|| test.requests().len() == 4);
        let requests = test.requests();
        assert!(requests[0].starts_with("GET videos"));
        for (request, text) in requests[1..].iter().zip(["first", "second", "third"]) {
            assert!(request.contains(text), "{requests:?}");
            assert!(request.contains(r#""liveChatId":"chat""#));
        }
        let mut sent = 0;
        while sent < 3 {
            assert_eq!(outcome(&mut actions).done, Done::Sent);
            sent += 1;
        }
    }

    #[test]
    fn does_nothing_in_another_channels_chat() {
        let test = Test::new("other-owner", |line, _| video(line).unwrap());
        let mut actions = test.actions();
        let other = Chat {
            owner_id: "UCxxxxxxxxxxxxxxxxxxxxxx".to_owned(),
            ..chat()
        };
        actions.ban(&test.youtube, &other, &viewer()).unwrap();
        let (what, error) = failure(&mut actions);
        assert_eq!(what, "viewer wasn't banned");
        assert!(error.message.starts_with("This stream belongs"));
        assert_eq!(test.requests().len(), 1);
        assert!(
            actions
                .can_unban(ME, &other.owner_id, VIEWER, Utc::now())
                .is_err()
        );
    }

    #[test]
    fn a_ban_can_be_lifted_after_a_restart() {
        let test = Test::new("unban", |line, _| {
            video(line).unwrap_or_else(|| match line {
                "DELETE liveChat/bans?id=ban-1" => (204, String::new()),
                _ => (200, r#"{"id":"ban-1"}"#.to_owned()),
            })
        });
        let mut actions = test.actions();
        actions.ban(&test.youtube, &chat(), &viewer()).unwrap();
        // A double click.
        assert_eq!(actions.ban(&test.youtube, &chat(), &viewer()), Err(Busy));
        let said = outcome(&mut actions);
        assert_eq!(said.key, "youtube:@owner");
        let (person, liftable) = (viewer(), true);
        assert_eq!(said.done, Done::Banned { person, liftable });

        let mut actions = test.actions();
        assert_eq!(actions.can_unban(ME, OWNER, VIEWER, Utc::now()), Ok(()));
        assert_eq!(actions.banned(ME, OWNER), [viewer()]);
        // YouTube lets nobody else lift it.
        let other = actions.can_unban(OWNER, OWNER, VIEWER, Utc::now());
        assert_eq!(other, Err(NoUnban::NotOurs));
        assert_eq!(actions.banned(OWNER, OWNER), []);

        actions.unban(&test.youtube, &chat(), &viewer()).unwrap();
        let person = viewer();
        assert_eq!(outcome(&mut actions).done, Done::Unbanned { person });
        for actions in [actions, test.actions()] {
            let refused = actions.can_unban(ME, OWNER, VIEWER, Utc::now());
            assert_eq!(refused, Err(NoUnban::NotOurs));
        }
        assert_eq!(test.requests().len(), 3, "{:?}", test.requests());
    }

    #[test]
    fn a_ban_without_an_id_cannot_be_lifted() {
        let test = Test::new("no-id", |line, _| {
            video(line).unwrap_or((200, "{}".to_owned()))
        });
        let mut actions = test.actions();
        actions.ban(&test.youtube, &chat(), &viewer()).unwrap();
        let (person, liftable) = (viewer(), false);
        assert_eq!(
            outcome(&mut actions).done,
            Done::Banned { person, liftable }
        );
        let refused = actions.can_unban(ME, OWNER, VIEWER, Utc::now());
        assert_eq!(refused, Err(NoUnban::NoId));
        // So there is nothing to ask YouTube.
        actions.unban(&test.youtube, &chat(), &viewer()).unwrap();
        assert!(actions.busy.is_empty());
        assert_eq!(test.requests().len(), 2);
    }

    #[test]
    fn unreadable_bans_are_kept_aside() {
        let test = Test::new("unreadable", |_, _| unreachable!());
        let file = test.dir.join(FILE_NAME);
        std::fs::write(&file, "{ half of it").unwrap();
        let actions = test.actions();
        (actions.shared.bans()).banned(place(), "viewer", ban_id("b"));
        let aside = file.with_extension("unreadable.json");
        assert_eq!(std::fs::read_to_string(aside).unwrap(), "{ half of it");
        assert_eq!(
            test.actions().can_unban(ME, OWNER, VIEWER, Utc::now()),
            Ok(())
        );
    }

    #[test]
    fn a_timeout_hides_an_older_ban() {
        let test = Test::new("both", |_, _| unreachable!());
        let actions = test.actions();
        let now = Utc::now();
        let until = now + TimeDelta::minutes(10);
        actions.shared.bans().banned(place(), "viewer", ban_id("b"));
        actions.shared.bans().timed_out(place(), "viewer", until);
        for actions in [actions, test.actions()] {
            let can = |now| actions.can_unban(ME, OWNER, VIEWER, now);
            assert_eq!(can(now), Err(NoUnban::TimedOut(until)));
            assert_eq!(can(until), Ok(()));
            // A new ban has an ID of its own, or none.
            actions.shared.bans().banned(place(), "viewer", None);
            assert_eq!(can(now), Err(NoUnban::NoId));
            actions.shared.bans().banned(place(), "viewer", ban_id("b"));
            actions.shared.bans().timed_out(place(), "viewer", until);
        }
    }

    #[test]
    fn a_ban_that_is_gone_is_forgotten() {
        let test = Test::new("gone", |_, _| error(404, "liveChatBanNotFound"));
        let mut actions = test.actions();
        actions.shared.bans().banned(place(), "viewer", ban_id("b"));
        actions.unban(&test.youtube, &chat(), &viewer()).unwrap();
        assert_eq!(failure(&mut actions).0, "viewer wasn't unbanned");
        let can = test.actions().can_unban(ME, OWNER, VIEWER, Utc::now());
        assert_eq!(can, Err(NoUnban::NotOurs));
    }

    #[test]
    fn a_ban_is_saved_while_the_app_closes() {
        let test = Test::new("closing", |line, _| {
            video(line).unwrap_or_else(|| {
                std::thread::sleep(Duration::from_millis(100));
                (200, r#"{"id":"ban-1"}"#.to_owned())
            })
        });
        let mut actions = test.actions();
        actions.ban(&test.youtube, &chat(), &viewer()).unwrap();
        actions.shutdown();
        let can = test.actions().can_unban(ME, OWNER, VIEWER, Utc::now());
        assert_eq!(can, Ok(()));
    }

    #[test]
    fn a_ban_that_could_not_be_saved_is_saved_later() {
        let test = Test::new("unsaved", |_, _| unreachable!());
        let mut other = place();
        other.person = OWNER.to_owned();
        let actions = test.actions();
        let bans = || actions.shared.bans();
        bans().banned(other.clone(), "other", ban_id("a"));
        // Nothing can be written there.
        let tmp = test.dir.join(FILE_NAME).with_extension("json.tmp");
        std::fs::create_dir(&tmp).unwrap();
        bans().banned(place(), "viewer", ban_id("b"));
        bans().remove(other);
        let saved = |person| {
            let actions = test.actions();
            actions.can_unban(ME, OWNER, person, Utc::now()).is_ok()
        };
        assert!(!saved(VIEWER) && saved(OWNER));
        actions.refresh_bans();
        assert_eq!(actions.banned(ME, OWNER), [viewer()]);
        std::fs::remove_dir(&tmp).unwrap();
        test.actions().shutdown();
        assert!(!saved(VIEWER));
        let mut actions = actions;
        actions.shutdown();
        assert!(saved(VIEWER) && !saved(OWNER));
    }

    #[test]
    fn a_timeout_cannot_be_lifted() {
        let test = Test::new("timeout", |line, body| {
            video(line).unwrap_or_else(|| {
                assert!(body.contains(r#""banDurationSeconds":"600""#));
                assert!(body.contains(VIEWER));
                (200, r#"{"id":"ban-1"}"#.to_owned())
            })
        });
        let mut actions = test.actions();
        let length = timeout_length(600).unwrap();
        actions
            .time_out(&test.youtube, &chat(), &viewer(), length)
            .unwrap();
        let person = viewer();
        assert_eq!(
            outcome(&mut actions).done,
            Done::TimedOut { person, length }
        );
        let now = Utc::now();
        let refused = actions.can_unban(ME, OWNER, VIEWER, now);
        assert!(matches!(refused, Err(NoUnban::TimedOut(until)) if until > now));
        let later = now + TimeDelta::seconds(601);
        assert_eq!(
            actions.can_unban(ME, OWNER, VIEWER, later),
            Err(NoUnban::NotOurs)
        );
    }

    fn at(millis: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_766_372_400_000 + millis).unwrap()
    }

    fn target(text: &str) -> Target {
        Target {
            id: "web-id".to_owned(),
            author_id: VIEWER.to_owned(),
            text: text.to_owned(),
            time: at(0),
            has_twin: false,
        }
    }

    #[test]
    fn deletes_by_the_official_id() {
        let test = Test::new("delete", |line, _| {
            video(line).unwrap_or_else(|| match line {
                "DELETE liveChat/messages?id=official" => (204, String::new()),
                l if l.starts_with("DELETE") => error(404, "liveChatMessageNotFound"),
                _ => {
                    let time = at(0).to_rfc3339();
                    let message = format!(
                        r#"{{"items":[{{"id":"official","snippet":{{"authorChannelId":"{VIEWER}",
                        "publishedAt":"{time}","displayMessage":"hi  there"}}}}]}}"#
                    );
                    (200, message)
                }
            })
        });
        let mut actions = test.actions();
        for _ in 0..2 {
            actions.delete(&test.youtube, &chat(), target("hi there"));
            actions.delete(&test.youtube, &chat(), target("hi there"));
            let id = "web-id".to_owned();
            assert_eq!(outcome(&mut actions).done, Done::Deleted { id });
        }
        let requests = test.requests();
        let tried = |id: &str| {
            let start = format!("DELETE liveChat/messages?id={id} ");
            requests.iter().filter(|r| r.starts_with(&start)).count()
        };
        // The second time it knows better than to try the split's ID.
        assert_eq!((tried("web-id"), tried("official")), (1, 2), "{requests:?}");
    }

    #[test]
    fn a_message_is_not_deleted_for_its_twin() {
        // The one meant is gone already; another one reads the same.
        let test = Test::new("twin", |line, _| {
            video(line).unwrap_or_else(|| match line {
                "DELETE liveChat/messages?id=web-id" => error(404, "liveChatMessageNotFound"),
                l if l.starts_with("DELETE") => (204, String::new()),
                _ => {
                    let time = at(1_000).to_rfc3339();
                    let message = format!(
                        r#"{{"items":[{{"id":"twin","snippet":{{"authorChannelId":"{VIEWER}",
                        "publishedAt":"{time}","displayMessage":"hi there"}}}}]}}"#
                    );
                    (200, message)
                }
            })
        });
        let mut actions = test.actions();
        let with_twin = Target {
            has_twin: true,
            ..target("hi there")
        };
        for _ in 0..2 {
            actions.delete(&test.youtube, &chat(), with_twin.clone());
            let (what, error) = failure(&mut actions);
            assert_eq!(what, "The message wasn't deleted");
            assert!(error.message.starts_with("YouTube can't find it any more"));
        }
        let requests = test.requests();
        let tried = |id: &str| {
            let start = format!("DELETE liveChat/messages?id={id} ");
            requests.iter().filter(|r| r.starts_with(&start)).count()
        };
        // It says nothing about how the IDs are.
        assert_eq!((tried("web-id"), tried("twin")), (2, 0), "{requests:?}");
    }

    #[test]
    fn a_delete_that_may_have_worked_is_not_tried_again() {
        let test = Test::new("maybe", |_, _| error(503, "backendError"));
        let mut actions = test.actions();
        actions.delete(&test.youtube, &chat(), target("hi there"));
        let (_, error) = failure(&mut actions);
        assert!(error.may_have_worked());
        assert_eq!(test.requests().len(), 1, "{:?}", test.requests());
    }

    #[test]
    fn never_guesses_which_message_is_meant() {
        let message = |id: &str, author: &str, millis: i64, text: &str| LiveMessage {
            id: id.to_owned(),
            author_id: author.to_owned(),
            published: at(millis),
            text: text.to_owned(),
        };
        let found = |list: &[LiveMessage]| find(&target("gg :wave:"), list).map(|m| m.id.clone());
        let other = "UCxxxxxxxxxxxxxxxxxxxxxx";
        assert_eq!(
            found(&[
                message("1", other, 0, "gg :wave:"),
                message("2", VIEWER, 5_000, "gg :wave:"),
                message("3", VIEWER, 900, "gg"),
            ]),
            None
        );
        // The same text twice: only the one at the same moment.
        let first = message("1", VIEWER, 1_500, "gg :wave:");
        let second = |millis| message("2", VIEWER, millis, "gg :wave:");
        assert_eq!(found(&[first.clone(), second(300)]), None);
        assert_eq!(found(&[first, second(15)]), Some("2".to_owned()));
        // The split has another one like it, which YouTube's list may have
        // instead of the one meant.
        let with_twin = Target {
            has_twin: true,
            ..target("gg :wave:")
        };
        assert_eq!(find(&with_twin, &[second(300)]), None);
        for exact in [second(15), message("web-id", VIEWER, 300, "gg :wave:")] {
            let list = [exact];
            assert_eq!(find(&with_twin, &list), Some(&list[0]));
        }
        // Written differently, but at the same moment.
        assert_eq!(
            found(&[message("1", VIEWER, 0, "gg \u{1f44b}")]),
            Some("1".to_owned())
        );
        // The same ID after all.
        assert_eq!(
            found(&[
                message("1", VIEWER, 0, "gg :wave:"),
                message("web-id", VIEWER, 9_000, "edited"),
            ]),
            Some("web-id".to_owned())
        );
    }

    #[test]
    fn timeouts_have_youtubes_limits() {
        assert_eq!(timeout_length(86_400), Ok(MAX_TIMEOUT));
        for seconds in [-5, 0, 86_401, i64::MAX] {
            assert!(timeout_length(seconds).is_err(), "{seconds}");
        }
    }
}
