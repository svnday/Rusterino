//! The feed and the lookups against a stand-in for Kick's servers.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chatterino_kick::{Event, Feed, FeedUpdate, Room, Site, SiteError};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

/// How the stand-in behaves.
#[derive(Clone, Default)]
struct Rules {
    /// The kinds of connection to offer, best first.
    providers: Vec<&'static str>,
    /// Kinds whose WebSocket is refused.
    broken: Vec<&'static str>,
    /// Topics refused on Centrifugo.
    refused: Vec<String>,
    /// Channels that can't be asked for a connection.
    gone: Vec<u64>,
    /// How long a Centrifugo token lasts, in seconds.
    ttl: u64,
}

#[derive(Default)]
struct Seen {
    /// The kinds accepted in each request for a connection.
    accepted: Vec<Vec<String>>,
    tokens: u32,
    /// Everything received over WebSockets.
    frames: Vec<Value>,
    sockets_opened: u32,
    sockets_closed: u32,
    user_agents: Vec<String>,
}

#[derive(Clone)]
enum Push {
    Event {
        topic: String,
        event: &'static str,
        data: Value,
    },
    Ping,
    Drop,
}

struct Kick {
    site: Site,
    seen: Arc<Mutex<Seen>>,
    push: broadcast::Sender<Push>,
}

impl Kick {
    async fn start(rules: Rules) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mirror = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::<Mutex<Seen>>::default();
        let (push, _) = broadcast::channel(64);
        tokio::spawn({
            let (seen, push) = (seen.clone(), push.clone());
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(serve(stream, rules.clone(), seen.clone(), push.subscribe()));
                }
            }
        });
        let site = Site::with_mirror(chatterino_providers::http_client(), &mirror);
        Self { site, seen, push }
    }

    fn event(&self, room: Room, event: &'static str, data: Value) {
        let topic = format!("chatrooms.{}.v2", room.chatroom_id);
        let _ = self.push.send(Push::Event { topic, event, data });
    }

    fn clear(&self, room: Room) {
        self.event(room, "App\\Events\\ChatroomClearEvent", json!({"id": "x"}));
    }

    fn seen<T>(&self, read: impl FnOnce(&Seen) -> T) -> T {
        read(&self.seen.lock().unwrap())
    }

    /// Waits until the server has seen something.
    async fn until(&self, what: &str, done: impl Fn(&Seen) -> bool) {
        for _ in 0..500 {
            if self.seen(&done) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never saw {what}");
    }
}

async fn serve(
    stream: TcpStream,
    rules: Rules,
    seen: Arc<Mutex<Seen>>,
    push: broadcast::Receiver<Push>,
) {
    // Look at the request without taking it, to tell WebSockets apart.
    let mut buf = vec![0; 8192];
    let head = loop {
        let n = stream.peek(&mut buf).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
        if head.contains("\r\n\r\n") {
            break head;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    if head.contains("upgrade: websocket") {
        serve_socket(stream, rules, seen, push).await;
    } else {
        serve_http(stream, rules, seen).await;
    }
}

async fn serve_http(mut stream: TcpStream, rules: Rules, seen: Arc<Mutex<Seen>>) {
    let mut request = Vec::new();
    let (head, body) = loop {
        let mut chunk = [0; 4096];
        let n = stream.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        request.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&request).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let wanted = head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .map_or(0, |(_, v)| v.trim().parse().unwrap());
        if body.len() >= wanted {
            break (head.to_owned(), body.to_owned());
        }
    };
    let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
    let (status, answer) = {
        let mut seen = seen.lock().unwrap();
        if let Some((_, agent)) = head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
        {
            seen.user_agents.push(agent.trim().to_owned());
        }
        let body: Value = serde_json::from_str(&body).unwrap_or_default();
        answer(&path, &body, &rules, &mut seen)
    };
    let answer = answer.to_string();
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
        answer.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
}

fn answer(path: &str, body: &Value, rules: &Rules, seen: &mut Seen) -> (u16, Value) {
    match path {
        "/kick.com/api/v2/channels/some-one" => (
            200,
            json!({"id": 2, "user_id": 3, "slug": "some-one", "user": {"username": "Some_One"},
                   "chatroom": {"id": 1}}),
        ),
        "/kick.com/api/v2/channels/guarded" => (403, json!({"error": "Request blocked"})),
        "/web.kick.com/api/v1/realtime/auth/connection" => {
            assert_eq!(body["client_id"].as_str().map(str::len), Some(36));
            seen.tokens += 1;
            (
                200,
                json!({"data": {"token": format!("guest-{}", seen.tokens)}}),
            )
        }
        path if rules
            .gone
            .iter()
            .any(|id| path.contains(&format!("/channels/{id}/"))) =>
        {
            (404, json!({}))
        }
        path if path.starts_with("/web.kick.com/api/v1/realtime/channels/") => {
            let accepted: Vec<String> = body["capabilities"]["accepted_providers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["provider"].as_str().unwrap().to_owned())
                .collect();
            let offers: Vec<_> = rules
                .providers
                .iter()
                .filter(|p| accepted.iter().any(|a| a == *p))
                .map(|provider| {
                    let credentials = match *provider {
                        "pusher" => json!({"app_key": "key", "cluster": "us2"}),
                        _ => json!({"url": "wss://realtime.test.kick.com/connection/websocket"}),
                    };
                    json!({"provider": provider, "credentials": credentials})
                })
                .collect();
            seen.accepted.push(accepted);
            (200, json!({"data": {"connections": offers}}))
        }
        _ => (404, json!({"message": "Channel not found.", "status": 404})),
    }
}

async fn serve_socket(
    stream: TcpStream,
    rules: Rules,
    seen: Arc<Mutex<Seen>>,
    mut push: broadcast::Receiver<Push>,
) {
    let mut path = String::new();
    #[allow(clippy::result_large_err)]
    let note = |request: &Request, response: Response| {
        path = request.uri().to_string();
        // Only browsers send an origin; this isn't one.
        assert!(request.headers().get("origin").is_none());
        Ok(response)
    };
    let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(stream, note).await else {
        return;
    };
    let provider = match path.as_str() {
        "/realtime.test.kick.com/connection/websocket" => "centrifugo",
        path if path.starts_with("/ws-us2.pusher.com/app/key?protocol=7") => "pusher",
        path => panic!("unexpected socket {path}"),
    };
    seen.lock().unwrap().sockets_opened += 1;
    if rules.broken.contains(&provider) {
        return;
    }
    let pusher = provider == "pusher";
    if pusher {
        let hello = json!({"event": "pusher:connection_established",
                           "data": "{\"socket_id\":\"1.1\",\"activity_timeout\":120}"});
        let _ = socket.send(Message::text(hello.to_string())).await;
    }
    let mut topics: Vec<String> = Vec::new();
    loop {
        tokio::select! {
            frame = socket.next() => {
                let text = match frame {
                    Some(Ok(Message::Text(text))) => text.to_string(),
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                };
                for line in text.lines() {
                    let line: Value = serde_json::from_str(line).unwrap();
                    seen.lock().unwrap().frames.push(line.clone());
                    let reply = if pusher {
                        let topic = &line["data"]["channel"];
                        match line["event"].as_str().unwrap() {
                            "pusher:subscribe" => {
                                topics.push(topic.as_str().unwrap().to_owned());
                                json!({"event": "pusher_internal:subscription_succeeded",
                                       "channel": topic, "data": "{}"})
                            }
                            "pusher:unsubscribe" => {
                                topics.retain(|t| t != topic);
                                continue;
                            }
                            _ => continue,
                        }
                    } else if line["connect"].is_object() {
                        json!({"id": line["id"], "connect": {"expires": true, "ttl": rules.ttl, "ping": 25, "pong": true}})
                    } else if line["refresh"].is_object() {
                        json!({"id": line["id"], "refresh": {"expires": true, "ttl": rules.ttl}})
                    } else if line["subscribe"].is_object() {
                        let topic = line["subscribe"]["channel"].as_str().unwrap().to_owned();
                        if rules.refused.contains(&topic) {
                            json!({"id": line["id"], "error": {"code": 103, "message": "permission denied"}})
                        } else {
                            topics.push(topic);
                            json!({"id": line["id"], "subscribe": {}})
                        }
                    } else if line["unsubscribe"].is_object() {
                        topics.retain(|t| *t != line["unsubscribe"]["channel"]);
                        json!({"id": line["id"], "unsubscribe": {}})
                    } else {
                        continue;
                    };
                    let _ = socket.send(Message::text(reply.to_string())).await;
                }
            }
            pushed = push.recv() => match pushed {
                Ok(Push::Event { topic, event, data }) if topics.contains(&topic) => {
                    let data = data.to_string();
                    let frame = if pusher {
                        json!({"event": event, "channel": topic, "data": data})
                    } else {
                        json!({"push": {"channel": topic, "pub": {"data": {"event": event, "data": data}}}})
                    };
                    let _ = socket.send(Message::text(frame.to_string())).await;
                }
                Ok(Push::Event { .. }) => {}
                Ok(Push::Ping) => {
                    let ping = if pusher { r#"{"event":"pusher:ping","data":{}}"# } else { "{}" };
                    let _ = socket.send(Message::text(ping)).await;
                }
                Ok(Push::Drop) | Err(_) => break,
            },
        }
    }
    seen.lock().unwrap().sockets_closed += 1;
}

fn room(id: u64) -> Room {
    Room {
        channel_id: id + 1000,
        chatroom_id: id,
    }
}

fn rules(providers: &[&'static str]) -> Rules {
    Rules {
        providers: providers.to_vec(),
        ttl: 2700,
        ..Rules::default()
    }
}

async fn next(updates: &mut mpsc::UnboundedReceiver<FeedUpdate>) -> FeedUpdate {
    tokio::time::timeout(Duration::from_secs(10), updates.recv())
        .await
        .expect("no update in time")
        .expect("the feed stopped")
}

async fn joins_and_reports(provider: &'static str) {
    let kick = Kick::start(rules(&[provider])).await;
    let (feed, mut updates) = Feed::start(kick.site.clone());
    feed.join(room(1));
    feed.join(room(1));
    assert_eq!(next(&mut updates).await, FeedUpdate::Joined(room(1)));

    let message = json!({"id": "m1", "content": "hi", "sender": {"id": 5, "username": "A"}});
    kick.event(room(1), "App\\Events\\ChatMessageEvent", message);
    let FeedUpdate::Event(from, Event::Message(message)) = next(&mut updates).await else {
        panic!("not a message");
    };
    assert_eq!((from, message.content.as_str()), (room(1), "hi"));

    // Other chats' events don't arrive, and a ping gets its answer.
    kick.clear(room(2));
    let _ = kick.push.send(Push::Ping);
    kick.until("the answer to the ping", |seen| {
        seen.frames
            .iter()
            .any(|f| *f == json!({}) || f["event"] == "pusher:pong")
    })
    .await;

    // Joining while connected uses the same connection.
    feed.join(room(2));
    assert_eq!(next(&mut updates).await, FeedUpdate::Joined(room(2)));
    kick.clear(room(2));
    assert_eq!(
        next(&mut updates).await,
        FeedUpdate::Event(room(2), Event::Cleared)
    );
    feed.part(room(2));
    kick.until("the unsubscribe", |seen| {
        seen.frames
            .iter()
            .filter(|f| f["event"] == "pusher:unsubscribe" || f["unsubscribe"].is_object())
            .count()
            == 5
    })
    .await;
    kick.clear(room(2));
    kick.clear(room(1));
    assert_eq!(
        next(&mut updates).await,
        FeedUpdate::Event(room(1), Event::Cleared)
    );
    assert_eq!(kick.seen(|s| (s.sockets_opened, s.sockets_closed)), (1, 0));

    drop(feed);
    kick.until("the goodbye", |seen| seen.sockets_closed == 1)
        .await;
    assert_eq!(updates.recv().await, None);
    // It never pretends to be a browser.
    kick.seen(|seen| {
        assert!(!seen.user_agents.is_empty());
        for agent in &seen.user_agents {
            assert!(agent.starts_with("chatterino-rust/"), "{agent}");
        }
    });
}

#[tokio::test]
async fn joins_and_reports_over_pusher() {
    joins_and_reports("pusher").await;
}

#[tokio::test]
async fn joins_and_reports_over_centrifugo() {
    joins_and_reports("centrifugo").await;
}

#[tokio::test]
async fn comes_back_after_a_loss() {
    let kick = Kick::start(rules(&["centrifugo", "pusher"])).await;
    let (feed, mut updates) = Feed::start(kick.site.clone());
    feed.join(room(1));
    assert_eq!(next(&mut updates).await, FeedUpdate::Joined(room(1)));
    let _ = kick.push.send(Push::Drop);
    assert!(matches!(next(&mut updates).await, FeedUpdate::Lost(r, _) if r == room(1)));
    // Joined while there is no connection.
    feed.join(room(2));
    assert!(matches!(next(&mut updates).await, FeedUpdate::Lost(r, _) if r == room(2)));
    let mut joined = [next(&mut updates).await, next(&mut updates).await];
    joined.sort_by_key(|u| format!("{u:?}"));
    assert_eq!(
        joined,
        [FeedUpdate::Joined(room(1)), FeedUpdate::Joined(room(2))]
    );
    // It worked before, so the same kinds are fine again.
    kick.seen(|seen| {
        assert_eq!(seen.accepted.len(), 2);
        assert!(seen.accepted.iter().all(|a| a.len() == 2));
    });
}

#[tokio::test]
async fn tries_the_other_kind_of_connection() {
    let kick = Kick::start(Rules {
        broken: vec!["centrifugo"],
        ..rules(&["centrifugo", "pusher"])
    })
    .await;
    let (feed, mut updates) = Feed::start(kick.site.clone());
    feed.join(room(1));
    assert!(matches!(next(&mut updates).await, FeedUpdate::Lost(..)));
    assert_eq!(next(&mut updates).await, FeedUpdate::Joined(room(1)));
    kick.seen(|seen| {
        assert_eq!(seen.accepted[0], ["pusher", "centrifugo"]);
        assert_eq!(seen.accepted[1], ["pusher"]);
    });
}

#[tokio::test]
async fn one_refused_chat_leaves_the_others_alone() {
    let kick = Kick::start(Rules {
        refused: vec!["chatrooms.2.v2".into(), "chatroom_1".into()],
        ..rules(&["centrifugo"])
    })
    .await;
    let (feed, mut updates) = Feed::start(kick.site.clone());
    feed.join(room(1));
    assert_eq!(next(&mut updates).await, FeedUpdate::Joined(room(1)));
    feed.join(room(2));
    assert!(matches!(next(&mut updates).await, FeedUpdate::Lost(r, _) if r == room(2)));
    kick.clear(room(1));
    assert_eq!(
        next(&mut updates).await,
        FeedUpdate::Event(room(1), Event::Cleared)
    );
    assert_eq!(kick.seen(|s| s.sockets_opened), 1);
}

#[tokio::test]
async fn tries_the_other_kind_when_every_chat_is_refused() {
    let kick = Kick::start(Rules {
        refused: vec!["chatrooms.1.v2".into(), "chatrooms.2.v2".into()],
        ..rules(&["centrifugo", "pusher"])
    })
    .await;
    let (feed, mut updates) = Feed::start(kick.site.clone());
    feed.join(room(1));
    feed.join(room(2));
    for _ in 0..2 {
        assert!(matches!(next(&mut updates).await, FeedUpdate::Lost(..)));
    }
    for _ in 0..2 {
        assert!(matches!(next(&mut updates).await, FeedUpdate::Joined(_)));
    }
    assert_eq!(kick.seen(|s| s.accepted[1].clone()), ["pusher"]);
}

#[tokio::test]
async fn a_missing_channel_cannot_keep_the_others_out() {
    let kick = Kick::start(Rules {
        gone: vec![room(1).channel_id],
        ..rules(&["pusher"])
    })
    .await;
    let (feed, mut updates) = Feed::start(kick.site.clone());
    feed.join(room(1));
    assert!(matches!(next(&mut updates).await, FeedUpdate::Lost(r, _) if r == room(1)));
    feed.join(room(2));
    assert!(matches!(next(&mut updates).await, FeedUpdate::Lost(r, _) if r == room(2)));
    for _ in 0..2 {
        assert!(matches!(next(&mut updates).await, FeedUpdate::Joined(_)));
    }
}

#[tokio::test]
async fn reopening_a_chat_reports_it_once() {
    for provider in ["centrifugo", "pusher"] {
        let kick = Kick::start(rules(&[provider])).await;
        let (feed, mut updates) = Feed::start(kick.site.clone());
        feed.join(room(1));
        assert_eq!(next(&mut updates).await, FeedUpdate::Joined(room(1)));
        feed.join(room(2));
        feed.part(room(2));
        feed.join(room(2));
        assert_eq!(next(&mut updates).await, FeedUpdate::Joined(room(2)));
        kick.until("both requests", |seen| {
            let asked = |f: &&Value| {
                f["subscribe"]["channel"] == "chatrooms.2.v2"
                    || (f["event"] == "pusher:subscribe"
                        && f["data"]["channel"] == "chatrooms.2.v2")
            };
            seen.frames.iter().filter(asked).count() == 2
        })
        .await;
        kick.clear(room(2));
        assert_eq!(
            next(&mut updates).await,
            FeedUpdate::Event(room(2), Event::Cleared)
        );
    }
}

#[tokio::test]
async fn refreshes_its_token() {
    let kick = Kick::start(Rules {
        ttl: 2,
        ..rules(&["centrifugo"])
    })
    .await;
    let (feed, mut updates) = Feed::start(kick.site.clone());
    feed.join(room(1));
    assert_eq!(next(&mut updates).await, FeedUpdate::Joined(room(1)));
    kick.until("a refresh", |seen| {
        seen.frames
            .iter()
            .any(|f| f["refresh"]["token"] == "guest-2")
    })
    .await;
    assert_eq!(kick.seen(|s| s.sockets_opened), 1);
}

#[tokio::test]
async fn many_chats_share_a_few_connections() {
    let kick = Kick::start(rules(&["centrifugo"])).await;
    let (feed, mut updates) = Feed::start(kick.site.clone());
    for id in 1..=20 {
        feed.join(room(id));
    }
    for _ in 1..=20 {
        assert!(matches!(next(&mut updates).await, FeedUpdate::Joined(_)));
    }
    assert_eq!(kick.seen(|s| s.sockets_opened), 2);
    for id in 17..=20 {
        feed.part(room(id));
    }
    kick.until("an empty connection closing", |s| s.sockets_closed == 1)
        .await;
}

#[tokio::test]
async fn looks_up_channels() {
    let kick = Kick::start(rules(&[])).await;
    let channel = kick.site.channel("some_one").await.unwrap();
    assert_eq!(channel.slug, "some-one");
    assert_eq!(channel.name, "Some_One");
    assert_eq!((channel.room().chatroom_id, channel.user_id.0), (1, 3));
    for name in ["nobody", "some-one/../guarded", ""] {
        assert_eq!(kick.site.channel(name).await, Err(SiteError::NotFound));
    }
    assert_eq!(
        kick.site.channel("guarded").await,
        Err(SiteError::Refused(403))
    );
}
