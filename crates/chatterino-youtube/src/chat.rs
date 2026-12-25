//! Following a source: waiting for the stream, reading its chat, and
//! starting over when either stops.

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};

use crate::client::{Client, Error};
use crate::page::{Status, Stream};
use crate::source::Source;
use crate::types::Action;

/// Tries in a row before a request counts as failed.
const TRIES: u32 = 3;
/// Answers in a row after which a chat counts as working again. Fewer
/// may only mean that YouTube refuses every question after the first.
const STABLE: u32 = 10;

/// How long to wait for what.
#[derive(Debug, Clone, Copy)]
struct Pace {
    /// How often to look whether a channel went live. Each look is a page
    /// of about 200 KB.
    look_again: Duration,
    /// The same for a single stream that isn't on.
    look_again_video: Duration,
    /// How often, while the chat of a scheduled stream is open, whether it
    /// has started.
    started: Duration,
    /// How soon after a stream ended: it may only have dropped.
    after_end: Duration,
    /// Between questions while people are chatting…
    busy: Duration,
    /// …and at most, once nobody is.
    quiet: Duration,
    /// Between tries when YouTube can't be reached or read.
    backoff: [Duration; 5],
    /// At least this long when YouTube says "too many requests"…
    slow_down: Duration,
    /// …and at most this long, whatever it asks for.
    slowest: Duration,
}

const PACE: Pace = Pace {
    look_again: Duration::from_secs(90),
    look_again_video: Duration::from_secs(300),
    started: Duration::from_secs(60),
    after_end: Duration::from_secs(20),
    busy: Duration::from_secs(1),
    quiet: Duration::from_secs(3),
    backoff: [
        Duration::from_secs(2),
        Duration::from_secs(5),
        Duration::from_secs(15),
        Duration::from_secs(30),
        Duration::from_secs(60),
    ],
    slow_down: Duration::from_secs(30),
    slowest: Duration::from_secs(300),
};

/// What happens in a followed chat.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Not live (any more); it is watched and joined once it is.
    Waiting(Stream),
    /// The chat is open. For a scheduled stream that is before it starts,
    /// and this comes a second time once it is live.
    Joined(Stream),
    /// New messages and deletions. `history` for the ones from before we
    /// joined.
    Chat { actions: Vec<Action>, history: bool },
    /// YouTube can't be reached or read. Said once; [`Event::Joined`] or
    /// [`Event::Waiting`] follows when it works again, for a chat that was
    /// open before once it has worked for a while.
    Trouble(String),
    /// There is no such channel or stream. The last event.
    NotFound,
}

/// A followed source. Dropping it stops following.
#[derive(Debug)]
pub struct Chat {
    task: JoinHandle<()>,
}

impl Chat {
    /// Follows `source`, calling `on_event` from a task on `runtime`.
    pub fn start(
        runtime: &Handle,
        client: Client,
        source: Source,
        on_event: impl FnMut(Event) + Send + 'static,
    ) -> Self {
        Self::start_with(runtime, client, source, PACE, on_event)
    }

    fn start_with(
        runtime: &Handle,
        client: Client,
        source: Source,
        pace: Pace,
        on_event: impl FnMut(Event) + Send + 'static,
    ) -> Self {
        let follower = Follower {
            client,
            source,
            pace,
            on_event: Box::new(on_event),
            told: None,
            seen: Seen::default(),
            failures: 0,
        };
        Self {
            task: runtime.spawn(follower.run()),
        }
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// What was last said about the source, so nothing is said twice.
#[derive(Debug, Clone, PartialEq)]
enum Told {
    Waiting(Stream),
    Joined(Joined),
    /// And the chat that was open before, if one was.
    Trouble(Option<Joined>),
}

/// The chat of this video, before the stream started or since.
type Joined = (String, Status);

struct Follower {
    client: Client,
    source: Source,
    pace: Pace,
    on_event: Box<dyn FnMut(Event) + Send>,
    told: Option<Told>,
    seen: Seen,
    /// Rounds in a row that failed.
    failures: usize,
}

impl Follower {
    async fn run(mut self) {
        loop {
            let wait = match self.round().await {
                Ok(wait) => {
                    self.failures = 0;
                    wait
                }
                Err(Error::NotFound) => {
                    (self.on_event)(Event::NotFound);
                    return;
                }
                Err(err) => self.failed(&err),
            };
            sleep(wait).await;
        }
    }

    /// Looks the source up and, if there is a chat, reads it to its end.
    /// Returns when to look again.
    async fn round(&mut self) -> Result<Duration, Error> {
        let stream = self.client.look_up(&self.source).await?;
        let Some(video_id) = self.readable(&stream) else {
            return Ok(self.wait_for(stream));
        };
        match self.read(&video_id, stream.clone()).await {
            // That it ended is said once it turns out not to be back on.
            Ok(()) => Ok(self.pace.after_end),
            // Live, but with the chat turned off.
            Err(Error::NoChat) => Ok(self.wait_for(stream)),
            // The page was there a moment ago.
            Err(Error::NotFound) => Err(Error::Unexpected),
            Err(err) => Err(err),
        }
    }

    /// The video whose chat to read. A channel's next scheduled stream
    /// can be weeks away, so only its live one counts; a scheduled stream
    /// someone picked is wanted for itself.
    fn readable(&self, stream: &Stream) -> Option<String> {
        match stream.status {
            Status::Live => {}
            Status::Upcoming if self.source.is_video() => {}
            _ => return None,
        }
        stream.video_id.clone()
    }

    fn wait_for(&mut self, stream: Stream) -> Duration {
        if self.told != Some(Told::Waiting(stream.clone())) {
            self.told = Some(Told::Waiting(stream.clone()));
            (self.on_event)(Event::Waiting(stream));
        }
        if self.source.is_video() {
            self.pace.look_again_video
        } else {
            // Not all channels at the same moment.
            self.pace.look_again.mul_f64(1.0 + fastrand::f64() / 10.0)
        }
    }

    fn failed(&mut self, err: &Error) -> Duration {
        tracing::warn!(source = %self.source, %err, "YouTube chat");
        let wait = self.pace.backoff[self.failures.min(self.pace.backoff.len() - 1)];
        self.failures += 1;
        let wait = match err {
            Error::Status {
                status: 429,
                retry_after,
            } => wait
                .max(retry_after.unwrap_or_default())
                .clamp(self.pace.slow_down, self.pace.slowest),
            _ => wait,
        };
        // One hiccup isn't worth a line in the chat, a long wait is.
        let told = matches!(self.told, Some(Told::Trouble(_)));
        if (self.failures > 1 || wait >= self.pace.slow_down) && !told {
            self.told = Some(Told::Trouble(match self.told.take() {
                Some(Told::Joined(chat)) => Some(chat),
                _ => None,
            }));
            (self.on_event)(Event::Trouble(err.to_string()));
        }
        wait
    }

    /// Says that the chat of `video_id` is open, and says so again once the
    /// stream has started. After trouble a chat that was open before is only
    /// back once it is `stable`: it may break again after every first answer.
    fn joined(&mut self, video_id: &str, stream: &Stream, stable: bool) {
        let chat = (video_id.to_owned(), stream.status);
        let known = match &self.told {
            Some(Told::Joined(before)) => *before == chat,
            Some(Told::Trouble(Some(before))) => *before == chat && !stable,
            _ => false,
        };
        if !known {
            self.told = Some(Told::Joined(chat));
            (self.on_event)(Event::Joined(stream.clone()));
        }
    }

    /// Reads a chat until it is over.
    async fn read(&mut self, video_id: &str, mut stream: Stream) -> Result<(), Error> {
        let page = self.client.chat_page(video_id).await?;
        let mut continuation = page.continuation.clone();
        let mut history = !self.seen.is_of(video_id);
        let mut pause = self.pace.busy;
        let mut tries = 0;
        let mut answers = 0;
        let mut checked = Instant::now();
        loop {
            if stream.status == Status::Upcoming
                && answers > 0
                && checked.elapsed() >= self.pace.started
            {
                checked = Instant::now();
                // Only a detail: the chat goes on if this fails.
                if let Ok(now) = self.client.look_up(&self.source).await
                    && now.status == Status::Live
                    && now.video_id.as_deref() == Some(video_id)
                {
                    stream = now;
                    self.joined(video_id, &stream, answers >= STABLE);
                }
            }
            let batch = match self.client.messages(video_id, &page, &continuation).await {
                Ok(batch) => batch,
                Err(err) => {
                    tries += 1;
                    // An address that stopped working needs a new page;
                    // a lost connection only another try.
                    if tries >= TRIES || !matches!(err, Error::Http(_)) {
                        return Err(err);
                    }
                    sleep(self.pace.backoff[0]).await;
                    continue;
                }
            };
            tries = 0;
            answers += 1;
            if answers == 1 {
                self.seen.start(video_id);
            } else if answers == STABLE {
                self.failures = 0;
            }
            self.joined(video_id, &stream, answers >= STABLE);
            let actions = if answers == 1 {
                without_old_timeouts(batch.actions)
            } else {
                batch.actions
            };
            let actions = self.seen.only_new(actions);
            let quiet = actions.is_empty();
            if !quiet {
                (self.on_event)(Event::Chat { actions, history });
            }
            history = false;
            let Some(next) = batch.next else {
                return Ok(());
            };
            pause = if quiet {
                (pause * 3 / 2).min(self.pace.quiet)
            } else {
                self.pace.busy
            };
            sleep(
                next.timeout
                    .map_or(pause, |t| t.clamp(self.pace.busy / 2, pause)),
            )
            .await;
            continuation = next;
        }
    }
}

/// The first answer tells what happened before. Someone who was timed out
/// then and has written since loses only what they wrote before: the
/// listener may have their newer messages already.
fn without_old_timeouts(actions: Vec<Action>) -> Vec<Action> {
    let by = |action: &Action, author: &str| match action {
        Action::Add(m) if m.author.channel_id == author => Some(m.id.clone()),
        _ => None,
    };
    let mut out = Vec::with_capacity(actions.len());
    for (at, action) in actions.iter().enumerate() {
        match action {
            Action::DeleteAuthor { channel_id }
                if actions[at..].iter().any(|a| by(a, channel_id).is_some()) =>
            {
                let before = actions[..at].iter().filter_map(|a| by(a, channel_id));
                out.extend(before.map(|id| Action::Delete { id }));
            }
            action => out.push(action.clone()),
        }
    }
    out
}

/// The messages already passed on: joining again brings the last ones
/// again.
#[derive(Debug, Default)]
struct Seen {
    video_id: String,
    ids: HashSet<String>,
    order: VecDeque<String>,
}

impl Seen {
    /// More than YouTube sends of the past.
    const LIMIT: usize = 2000;

    /// Whether messages of this chat were passed on before.
    fn is_of(&self, video_id: &str) -> bool {
        self.video_id == video_id
    }

    /// Forgets the messages of any other chat.
    fn start(&mut self, video_id: &str) {
        if !self.is_of(video_id) {
            *self = Self {
                video_id: video_id.to_owned(),
                ..Self::default()
            };
        }
    }

    fn only_new(&mut self, actions: Vec<Action>) -> Vec<Action> {
        actions
            .into_iter()
            .filter_map(|action| match action {
                Action::Add(message) => self.add(&message.id).then_some(Action::Add(message)),
                Action::Replace { id, message } => {
                    let known = self.ids.contains(&id);
                    let new = self.add(&message.id);
                    if known {
                        Some(Action::Replace { id, message })
                    } else {
                        // A message that was held for review: until now
                        // there was only an empty place for it.
                        new.then_some(Action::Add(message))
                    }
                }
                other => Some(other),
            })
            .collect()
    }

    fn add(&mut self, id: &str) -> bool {
        if !self.ids.insert(id.to_owned()) {
            return false;
        }
        self.order.push_back(id.to_owned());
        if self.order.len() > Self::LIMIT
            && let Some(old) = self.order.pop_front()
        {
            self.ids.remove(&old);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    use super::*;

    const VIDEO: &str = "jfKfPfyJRdk";

    const FAST: Pace = {
        let ms = Duration::from_millis(5);
        Pace {
            look_again: ms,
            look_again_video: ms,
            started: ms,
            after_end: ms,
            busy: ms,
            quiet: ms,
            backoff: [ms; 5],
            slow_down: Duration::from_millis(10),
            slowest: Duration::from_millis(10),
        }
    };

    /// Answers requests for youtube.com with whatever `answer` says for
    /// the path and body: a status and a body.
    async fn serve(answer: impl Fn(&str, &str) -> (u16, String) + Send + Sync + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let answer = Arc::new(answer);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let answer = answer.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let (head, body_len) = loop {
                        let mut buf = [0; 4096];
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        request.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&request).into_owned();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")?
                                        .trim()
                                        .parse::<usize>()
                                        .ok()
                                })
                                .unwrap_or(0);
                            if body.len() >= length {
                                break (head.to_owned(), length);
                            }
                        }
                    };
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let body = &text[text.len() - body_len..];
                    let path = head.split(' ').nth(1).unwrap_or_default();
                    let (status, body) = answer(path, body);
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        base
    }

    fn stream_page(live: bool) -> String {
        let player = json!({
            "videoDetails": {"videoId": VIDEO, "title": "t", "author": "Early", "isLive": live},
            "microformat": {"playerMicroformatRenderer": {
                "liveBroadcastDetails": {"isLiveNow": live}}}
        });
        format!("var ytInitialPlayerResponse = {player};")
    }

    fn channel_page() -> String {
        let data = json!({"metadata": {"channelMetadataRenderer": {"title": "Early"}}});
        format!("var ytInitialData = {data};")
    }

    fn popup() -> String {
        let config = json!({"INNERTUBE_CONTEXT": {"client": {"clientVersion": "1"}}});
        let data = json!({"contents": {"liveChatRenderer": {"continuations": [
            {"timedContinuationData": {"continuation": "0", "timeoutMs": 1}}]}}});
        format!("ytcfg.set({config});var ytInitialData = {data};")
    }

    fn answer(ids: &[&str], next: Option<&str>) -> String {
        let actions: Vec<Value> = ids
            .iter()
            .map(|id| {
                json!({"addChatItemAction": {"item": {"liveChatTextMessageRenderer": {
                "id": id, "message": {"runs": [{"text": id}]}}}}})
            })
            .collect();
        let next: Vec<Value> = next
            .iter()
            .map(|token| json!({"timedContinuationData": {"continuation": token, "timeoutMs": 1}}))
            .collect();
        json!({"continuationContents": {"liveChatContinuation": {
            "actions": actions, "continuations": next}}})
        .to_string()
    }

    fn follow(base: &str, source: &str) -> (Chat, mpsc::UnboundedReceiver<Event>) {
        follow_at(base, source, FAST)
    }

    fn follow_at(base: &str, source: &str, pace: Pace) -> (Chat, mpsc::UnboundedReceiver<Event>) {
        let client = Client::with_base(chatterino_providers::http_client(), base);
        let (tx, rx) = mpsc::unbounded_channel();
        let chat = Chat::start_with(
            &Handle::current(),
            client,
            Source::parse(source).unwrap(),
            pace,
            move |event| {
                let _ = tx.send(event);
            },
        );
        (chat, rx)
    }

    /// An event in short.
    async fn next(events: &mut mpsc::UnboundedReceiver<Event>) -> String {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event in time")
            .expect("still following");
        match event {
            Event::Waiting(_) => "waiting".to_owned(),
            Event::Joined(stream) => format!("joined {}", stream.video_id.unwrap()),
            Event::Chat { actions, history } => {
                let ids: Vec<String> = actions
                    .iter()
                    .map(|a| match a {
                        Action::Add(m) => m.id.clone(),
                        other => format!("{other:?}"),
                    })
                    .collect();
                format!("{}{}", if history { "history " } else { "" }, ids.join(" "))
            }
            Event::Trouble(_) => "trouble".to_owned(),
            Event::NotFound => "not found".to_owned(),
        }
    }

    #[tokio::test]
    async fn waits_reads_and_waits_again() {
        // Offline for two looks, then live until its chat ends.
        let looks = Mutex::new(0);
        let base = serve(move |path, body| {
            if path == "/@early/live" {
                let mut looks = looks.lock().unwrap();
                *looks += 1;
                return (
                    200,
                    if *looks == 3 {
                        stream_page(true)
                    } else {
                        channel_page()
                    },
                );
            }
            if path.starts_with("/live_chat?") {
                assert!(path.contains(&format!("v={VIDEO}")));
                return (200, popup());
            }
            assert!(path.starts_with("/youtubei/v1/live_chat/get_live_chat"));
            let body: Value = serde_json::from_str(body).unwrap();
            assert_eq!(body["context"]["client"]["clientVersion"], "1");
            let answer = match body["continuation"].as_str().unwrap() {
                "0" => answer(&["a", "b"], Some("1")),
                "1" => answer(&[], Some("2")),
                "2" => answer(&["b", "c"], None),
                other => panic!("{other}"),
            };
            (200, answer)
        })
        .await;
        let (_chat, mut events) = follow(&base, "@Early");
        for expected in [
            "waiting",
            "joined jfKfPfyJRdk",
            "history a b",
            "c",
            "waiting",
        ] {
            assert_eq!(next(&mut events).await, expected);
        }
    }

    #[tokio::test]
    async fn says_when_a_scheduled_stream_starts() {
        let looks = Mutex::new(0);
        let base = serve(move |path, _| {
            if path.starts_with("/live/") {
                let mut looks = looks.lock().unwrap();
                *looks += 1;
                let mut page = stream_page(*looks > 2);
                if *looks <= 2 {
                    page = page.replace("\"isLive\":false", "\"isUpcoming\":true");
                }
                return (200, page);
            }
            if path.starts_with("/live_chat?") {
                return (200, popup());
            }
            (200, answer(&["a"], Some("1")))
        })
        .await;
        let (_chat, mut events) = follow(&base, &format!("youtu.be/{VIDEO}"));
        for expected in ["joined jfKfPfyJRdk", "history a", "joined jfKfPfyJRdk"] {
            assert_eq!(next(&mut events).await, expected);
        }
    }

    #[tokio::test]
    async fn a_scheduled_stream_that_starts_during_a_hiccup_is_noticed() {
        let (looks, answers) = (Mutex::new(0), Mutex::new(0));
        let base = serve(move |path, _| {
            if path.starts_with("/live/") {
                let mut looks = looks.lock().unwrap();
                *looks += 1;
                let mut page = stream_page(*looks > 1);
                if *looks == 1 {
                    page = page.replace("\"isLive\":false", "\"isUpcoming\":true");
                }
                return (200, page);
            }
            if path.starts_with("/live_chat?") {
                return (200, popup());
            }
            let mut answers = answers.lock().unwrap();
            *answers += 1;
            match *answers {
                2 => (403, String::new()),
                10 => (200, answer(&["b"], Some("1"))),
                _ => (200, answer(&["a"], Some("1"))),
            }
        })
        .await;
        let pace = Pace {
            started: Duration::from_secs(600),
            ..FAST
        };
        let (_chat, mut events) = follow_at(&base, &format!("youtu.be/{VIDEO}"), pace);
        for expected in ["joined jfKfPfyJRdk", "history a", "joined jfKfPfyJRdk", "b"] {
            assert_eq!(next(&mut events).await, expected);
        }
    }

    #[test]
    fn an_old_timeout_spares_what_was_written_since() {
        let add = |id: &str, author: &str| {
            let mut batch = crate::parse_response(&json!({"continuationContents": {
                "liveChatContinuation": {"actions": [{"addChatItemAction": {"item": {
                    "liveChatTextMessageRenderer": {"id": id, "authorExternalChannelId": author,
                        "message": {"runs": [{"text": id}]}}}}}]}}}));
            batch.actions.remove(0)
        };
        let timeout = |author: &str| Action::DeleteAuthor {
            channel_id: author.to_owned(),
        };
        let (a, b, c) = (add("a", "X"), add("b", "Y"), add("c", "X"));
        assert_eq!(
            without_old_timeouts(vec![
                a.clone(),
                b.clone(),
                timeout("X"),
                timeout("Y"),
                c.clone()
            ]),
            [a, b, Action::Delete { id: "a".to_owned() }, timeout("Y"), c]
        );
    }

    #[tokio::test]
    async fn joins_again_without_repeating_messages() {
        // The second answer fails; the same chat is opened again.
        let answers = Mutex::new(0);
        let base = serve(move |path, _| {
            if path.starts_with("/live/") {
                return (200, stream_page(true));
            }
            if path.starts_with("/live_chat?") {
                return (200, popup());
            }
            let mut answers = answers.lock().unwrap();
            *answers += 1;
            match *answers {
                1 => (200, answer(&["a"], Some("1"))),
                2 => (403, String::new()),
                3 => (200, answer(&["a", "b"], Some("1"))),
                _ => (200, answer(&[], Some("1"))),
            }
        })
        .await;
        let (_chat, mut events) = follow(&base, &format!("youtu.be/{VIDEO}"));
        for expected in ["joined jfKfPfyJRdk", "history a", "b"] {
            assert_eq!(next(&mut events).await, expected);
        }
    }

    #[tokio::test]
    async fn trouble_is_said_once() {
        let looks = Mutex::new(0);
        let base = serve(move |_, _| {
            let mut looks = looks.lock().unwrap();
            *looks += 1;
            match *looks {
                1..=4 => (429, String::new()),
                5 => (200, "<html>are you a person?</html>".to_owned()),
                _ => (200, channel_page()),
            }
        })
        .await;
        let (_chat, mut events) = follow(&base, "@early");
        assert_eq!(next(&mut events).await, "trouble");
        assert_eq!(next(&mut events).await, "waiting");
    }

    #[tokio::test]
    async fn an_unknown_channel_ends_it() {
        let base = serve(|_, _| (404, String::new())).await;
        let (_chat, mut events) = follow(&base, "@nobody");
        assert_eq!(next(&mut events).await, "not found");
        assert!(events.recv().await.is_none(), "nothing follows any more");
    }

    #[tokio::test]
    async fn a_stream_without_chat_waits() {
        let base = serve(|path, _| {
            if path.starts_with("/live_chat?") {
                let config = json!({"INNERTUBE_CONTEXT": {"client": {"clientVersion": "1"}}});
                return (
                    200,
                    format!("ytcfg.set({config});var ytInitialData = {{\"contents\":{{}}}};"),
                );
            }
            (200, stream_page(true))
        })
        .await;
        let (_chat, mut events) = follow(&base, "@early");
        assert_eq!(next(&mut events).await, "waiting");
    }

    #[test]
    fn seen_forgets_the_oldest() {
        let mut seen = Seen::default();
        seen.start("a");
        for i in 0..=Seen::LIMIT {
            assert!(seen.add(&i.to_string()));
        }
        assert!(!seen.add("1"));
        assert!(seen.add("0"));
        seen.start("a");
        assert!(seen.is_of("a") && !seen.add("0"));
        seen.start("b");
        assert!(!seen.is_of("a") && seen.add("1"));
    }

    #[test]
    fn replacements_of_unknown_messages_are_new_ones() {
        let message = |id: &str| {
            Box::new(crate::Message {
                id: id.to_owned(),
                timestamp_usec: None,
                author: crate::Author::default(),
                body: Vec::new(),
                kind: crate::Kind::Chat,
            })
        };
        let replace = |id: &str, new: &str| Action::Replace {
            id: id.to_owned(),
            message: message(new),
        };
        let mut seen = Seen::default();
        assert_eq!(
            seen.only_new(vec![
                Action::Add(message("a")),
                replace("a", "b"),
                // Held for review, then let through.
                replace("held", "c"),
                // After joining again.
                Action::Add(message("b")),
                Action::Add(message("c")),
            ]),
            [
                Action::Add(message("a")),
                replace("a", "b"),
                Action::Add(message("c"))
            ]
        );
    }

    #[tokio::test]
    async fn a_failed_first_answer_does_not_make_history_new() {
        let answers = Mutex::new(0);
        let base = serve(move |path, _| {
            if path.starts_with("/live/") {
                return (200, stream_page(true));
            }
            if path.starts_with("/live_chat?") {
                return (200, popup());
            }
            let mut answers = answers.lock().unwrap();
            *answers += 1;
            match *answers {
                1 => (403, String::new()),
                2 => (200, answer(&["old"], Some("1"))),
                _ => (200, answer(&[], Some("1"))),
            }
        })
        .await;
        let (_chat, mut events) = follow(&base, &format!("youtu.be/{VIDEO}"));
        for expected in ["joined jfKfPfyJRdk", "history old"] {
            assert_eq!(next(&mut events).await, expected);
        }
    }

    #[tokio::test]
    async fn a_chat_that_breaks_after_every_first_answer_is_trouble() {
        let base = serve(move |path, body| {
            if path.starts_with("/live/") {
                return (200, stream_page(true));
            }
            if path.starts_with("/live_chat?") {
                return (200, popup());
            }
            if body.contains("\"continuation\":\"0\"") {
                (200, answer(&["a"], Some("1")))
            } else {
                (403, String::new())
            }
        })
        .await;
        let (_chat, mut events) = follow(&base, &format!("youtu.be/{VIDEO}"));
        for expected in ["joined jfKfPfyJRdk", "history a", "trouble"] {
            assert_eq!(next(&mut events).await, expected);
        }
    }

    #[tokio::test]
    async fn a_chat_that_keeps_breaking_is_one_trouble() {
        // Six times only the first question is answered, then all are.
        let (opened, answers) = (Mutex::new(0), Mutex::new(0));
        let base = serve(move |path, body| {
            if path.starts_with("/live/") {
                return (200, stream_page(true));
            }
            if path.starts_with("/live_chat?") {
                *opened.lock().unwrap() += 1;
                return (200, popup());
            }
            if body.contains("\"continuation\":\"0\"") {
                return (200, answer(&["a"], Some("1")));
            }
            if *opened.lock().unwrap() <= 6 {
                return (403, String::new());
            }
            let mut answers = answers.lock().unwrap();
            *answers += 1;
            let new: &[&str] = if *answers > 15 { &["b"] } else { &[] };
            (200, answer(new, Some("1")))
        })
        .await;
        let (_chat, mut events) = follow(&base, &format!("youtu.be/{VIDEO}"));
        for expected in [
            "joined jfKfPfyJRdk",
            "history a",
            "trouble",
            "joined jfKfPfyJRdk",
            "b",
        ] {
            assert_eq!(next(&mut events).await, expected);
        }
    }

    #[tokio::test]
    async fn a_stream_that_starts_while_there_is_trouble_is_said_at_once() {
        // The chat breaks after every first answer.
        let looks = Mutex::new(0);
        let base = serve(move |path, body| {
            if path.starts_with("/live/") {
                let mut looks = looks.lock().unwrap();
                *looks += 1;
                let mut page = stream_page(*looks > 4);
                if *looks <= 4 {
                    page = page.replace("\"isLive\":false", "\"isUpcoming\":true");
                }
                return (200, page);
            }
            if path.starts_with("/live_chat?") {
                return (200, popup());
            }
            if body.contains("\"continuation\":\"0\"") {
                (200, answer(&["a"], Some("1")))
            } else {
                (403, String::new())
            }
        })
        .await;
        let (_chat, mut events) = follow(&base, &format!("youtu.be/{VIDEO}"));
        for expected in [
            "joined jfKfPfyJRdk",
            "history a",
            "trouble",
            "joined jfKfPfyJRdk",
            "trouble",
        ] {
            assert_eq!(next(&mut events).await, expected);
        }
    }

    #[tokio::test]
    async fn the_first_join_after_trouble_is_said_at_once() {
        // Nothing works for two looks, and the chat never answers twice.
        let looks = Mutex::new(0);
        let base = serve(move |path, body| {
            if path.starts_with("/live/") {
                let mut looks = looks.lock().unwrap();
                *looks += 1;
                return match *looks {
                    1..=2 => (500, String::new()),
                    _ => (200, stream_page(true)),
                };
            }
            if path.starts_with("/live_chat?") {
                return (200, popup());
            }
            if body.contains("\"continuation\":\"0\"") {
                (200, answer(&["a"], Some("1")))
            } else {
                (403, String::new())
            }
        })
        .await;
        let (_chat, mut events) = follow(&base, &format!("youtu.be/{VIDEO}"));
        for expected in ["trouble", "joined jfKfPfyJRdk", "history a", "trouble"] {
            assert_eq!(next(&mut events).await, expected);
        }
    }
}
