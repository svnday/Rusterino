//! What the two kinds of feed connection say, without doing any I/O.
//!
//! Ported from Chatterino7's `KickPusherManager.cpp` and
//! `KickCentrifugoManager.cpp`.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};

use crate::events::{number, text};
use crate::site::Provider;

/// What a frame from the server means.
#[derive(Debug, PartialEq)]
pub(crate) enum Incoming {
    /// Topics can be subscribed now.
    Ready,
    Subscribed(String),
    /// This topic can't be had, at least for now. The rest still work.
    Refused {
        topic: String,
        why: String,
    },
    Published {
        topic: String,
        event: String,
        data: Value,
    },
    /// Send this back.
    Answer(String),
    /// Get a new token this long from now.
    RefreshIn(Duration),
    /// The connection is of no use any more.
    Lost(String),
}

/// How long a silent connection counts as alive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Quiet {
    pub limit: Duration,
    /// Sent once after `limit`; any answer proves the connection works.
    pub probe: Option<String>,
}

#[derive(Debug)]
pub(crate) enum Wire {
    Pusher { quiet: Duration },
    Centrifugo(Centrifugo),
}

#[derive(Debug)]
pub(crate) struct Centrifugo {
    next_id: u64,
    /// What the replies still to come answer.
    pending: HashMap<u64, Request>,
    quiet: Duration,
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Connect,
    Subscribe(String),
    Refresh,
    Other,
}

/// Pusher's own default; the server may ask for less.
const PUSHER_QUIET: Duration = Duration::from_secs(120);
/// Until Centrifugo says how often it pings.
const CENTRIFUGO_QUIET: Duration = Duration::from_secs(40);
/// How late a Centrifugo ping may be.
const PING_GRACE: Duration = Duration::from_secs(15);
/// Centrifugo's "already subscribed".
const ALREADY_SUBSCRIBED: u64 = 105;

impl Wire {
    pub fn new(provider: Provider) -> Self {
        match provider {
            Provider::Pusher => Self::Pusher {
                quiet: PUSHER_QUIET,
            },
            Provider::Centrifugo => Self::Centrifugo(Centrifugo {
                next_id: 1,
                pending: HashMap::new(),
                quiet: CENTRIFUGO_QUIET,
            }),
        }
    }

    /// The first thing to send, if this side speaks first.
    pub fn connect(&mut self, token: &str) -> Option<String> {
        match self {
            Self::Pusher { .. } => None,
            Self::Centrifugo(c) => Some(c.request(
                Request::Connect,
                "connect",
                json!({"token": token, "name": "js"}),
            )),
        }
    }

    pub fn refresh(&mut self, token: &str) -> Option<String> {
        match self {
            Self::Pusher { .. } => None,
            Self::Centrifugo(c) => {
                Some(c.request(Request::Refresh, "refresh", json!({"token": token})))
            }
        }
    }

    /// Frames that subscribe to `topics`.
    pub fn subscribe(&mut self, topics: &[String]) -> Vec<String> {
        match self {
            Self::Pusher { .. } => topics
                .iter()
                .map(|topic| {
                    let data = json!({"auth": "", "channel": topic});
                    json!({"event": "pusher:subscribe", "data": data}).to_string()
                })
                .collect(),
            Self::Centrifugo(c) => {
                let lines: Vec<_> = topics
                    .iter()
                    .map(|topic| {
                        let request = Request::Subscribe(topic.clone());
                        c.request(request, "subscribe", json!({"channel": topic, "flag": 0}))
                    })
                    .collect();
                vec![lines.join("\n")]
            }
        }
    }

    /// Frames that unsubscribe from `topics`.
    pub fn unsubscribe(&mut self, topics: &[String]) -> Vec<String> {
        match self {
            Self::Pusher { .. } => topics
                .iter()
                .map(|topic| {
                    json!({"event": "pusher:unsubscribe", "data": {"channel": topic}}).to_string()
                })
                .collect(),
            Self::Centrifugo(c) => {
                // Answers still to come are out of date.
                c.pending.retain(
                    |_, request| !matches!(request, Request::Subscribe(t) if topics.contains(t)),
                );
                let lines: Vec<_> = topics
                    .iter()
                    .map(|topic| {
                        c.request(Request::Other, "unsubscribe", json!({"channel": topic}))
                    })
                    .collect();
                vec![lines.join("\n")]
            }
        }
    }

    pub fn quiet(&self) -> Quiet {
        match self {
            Self::Pusher { quiet } => Quiet {
                limit: *quiet,
                probe: Some(json!({"event": "pusher:ping", "data": {}}).to_string()),
            },
            // Its server pings, so silence is enough to tell.
            Self::Centrifugo(c) => Quiet {
                limit: c.quiet,
                probe: None,
            },
        }
    }

    pub fn on_text(&mut self, frame: &str) -> Vec<Incoming> {
        match self {
            Self::Pusher { quiet } => {
                let Ok(message) = serde_json::from_str(frame) else {
                    tracing::debug!("Kick sent something that isn't JSON");
                    return Vec::new();
                };
                on_pusher(quiet, &message).into_iter().collect()
            }
            // One message per line.
            Self::Centrifugo(c) => frame
                .lines()
                .filter(|line| !line.trim().is_empty())
                .flat_map(|line| match serde_json::from_str(line) {
                    Ok(message) => c.on_message(&message),
                    Err(_) => {
                        tracing::debug!("Kick sent something that isn't JSON");
                        Vec::new()
                    }
                })
                .collect(),
        }
    }
}

/// Event data is JSON in a string, on both kinds.
fn unpack(data: &Value) -> Value {
    match data {
        Value::String(json) => serde_json::from_str(json).unwrap_or_default(),
        other => other.clone(),
    }
}

fn on_pusher(quiet: &mut Duration, message: &Value) -> Option<Incoming> {
    let topic = text(&message["channel"]);
    let data = unpack(&message["data"]);
    Some(match message["event"].as_str()? {
        "pusher:connection_established" => {
            if let Some(secs) = number(&data["activity_timeout"]).filter(|s| *s >= 5) {
                *quiet = Duration::from_secs(secs).min(PUSHER_QUIET);
            }
            Incoming::Ready
        }
        "pusher_internal:subscription_succeeded" => Incoming::Subscribed(topic),
        "pusher:ping" => Incoming::Answer(json!({"event": "pusher:pong", "data": {}}).to_string()),
        "pusher:pong" => return None,
        "pusher:error" => {
            let why = format!("Pusher error {}: {}", data["code"], text(&data["message"]));
            // Codes from 4000 end the connection; the rest are remarks.
            if number(&data["code"]).is_none_or(|code| code < 4000) {
                tracing::debug!("{why}");
                return None;
            }
            Incoming::Lost(why)
        }
        "pusher:subscription_error" => Incoming::Refused {
            topic,
            why: "Kick refused to open this chat".to_owned(),
        },
        event if event.starts_with("pusher") => {
            tracing::debug!("Unused Pusher message {event}");
            return None;
        }
        event => Incoming::Published {
            topic,
            event: event.to_owned(),
            data,
        },
    })
}

impl Centrifugo {
    fn request(&mut self, request: Request, method: &str, params: Value) -> String {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, request);
        json!({method: params, "id": id}).to_string()
    }

    fn on_message(&mut self, message: &Value) -> Vec<Incoming> {
        // `{}` is the server's ping, and wants the same back.
        if message.as_object().is_some_and(|m| m.is_empty()) {
            return vec![Incoming::Answer("{}".to_owned())];
        }
        if message["push"].is_object() {
            return on_push(&message["push"]).into_iter().collect();
        }
        let request = message["id"]
            .as_u64()
            .and_then(|id| self.pending.remove(&id));
        let Some(request) = request else {
            tracing::debug!("Kick answered something that wasn't asked");
            return Vec::new();
        };
        if message["error"].is_object() {
            let error = &message["error"];
            let detail = format!("({} {})", error["code"], text(&error["message"]));
            return match request {
                Request::Connect => {
                    vec![Incoming::Lost(format!("Kick refused to connect {detail}"))]
                }
                Request::Refresh => {
                    vec![Incoming::Lost(format!(
                        "Kick ended the connection {detail}"
                    ))]
                }
                Request::Subscribe(topic) if number(&error["code"]) == Some(ALREADY_SUBSCRIBED) => {
                    vec![Incoming::Subscribed(topic)]
                }
                Request::Subscribe(topic) => vec![Incoming::Refused {
                    topic,
                    why: format!("Kick refused to open this chat {detail}"),
                }],
                Request::Other => Vec::new(),
            };
        }
        match request {
            Request::Connect => {
                let reply = &message["connect"];
                if let Some(ping) = number(&reply["ping"]).filter(|p| *p > 0) {
                    self.quiet = Duration::from_secs(ping) + PING_GRACE;
                }
                let mut out = vec![Incoming::Ready];
                out.extend(refresh_in(reply));
                out
            }
            Request::Subscribe(topic) => vec![Incoming::Subscribed(topic)],
            Request::Refresh => refresh_in(&message["refresh"]).into_iter().collect(),
            Request::Other => Vec::new(),
        }
    }
}

/// When to refresh a token that runs out: 5 minutes before, or halfway for
/// a short one.
fn refresh_in(reply: &Value) -> Option<Incoming> {
    let ttl = number(&reply["ttl"]).filter(|ttl| *ttl > 0)?;
    if reply["expires"].as_bool() == Some(false) {
        return None;
    }
    let wait = ttl.saturating_sub(300).max(ttl / 2).max(1);
    Some(Incoming::RefreshIn(Duration::from_secs(wait)))
}

fn on_push(push: &Value) -> Option<Incoming> {
    let topic = text(&push["channel"]);
    if push["pub"].is_object() {
        let published = &push["pub"]["data"];
        return Some(Incoming::Published {
            topic,
            event: text(&published["event"]),
            data: unpack(&published["data"]),
        });
    }
    if push["disconnect"].is_object() {
        let reason = text(&push["disconnect"]["reason"]);
        return Some(Incoming::Lost(format!("Kick disconnected: {reason}")));
    }
    if push["unsubscribe"].is_object() {
        return Some(Incoming::Refused {
            topic,
            why: "Kick closed this chat".to_owned(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn pusher() {
        let mut wire = Wire::new(Provider::Pusher);
        assert_eq!(wire.connect("t"), None);
        assert_eq!(wire.quiet().limit, Duration::from_secs(120));
        assert_eq!(
            wire.on_text(r#"{"event":"pusher:connection_established","data":"{\"socket_id\":\"1.2\",\"activity_timeout\":30}"}"#),
            [Incoming::Ready]
        );
        assert_eq!(wire.quiet().limit, Duration::from_secs(30));
        let frames = wire.subscribe(&["chatrooms.1.v2".into(), "channel.2".into()]);
        assert_eq!(frames.len(), 2);
        assert_eq!(
            json(&frames[0]),
            json!({"event": "pusher:subscribe", "data": {"auth": "", "channel": "chatrooms.1.v2"}})
        );
        assert_eq!(
            wire.on_text(r#"{"event":"pusher_internal:subscription_succeeded","data":"{}","channel":"chatrooms.1.v2"}"#),
            [Incoming::Subscribed("chatrooms.1.v2".into())]
        );
        assert_eq!(
            wire.on_text(r#"{"event":"App\\Events\\ChatroomClearEvent","data":"{\"id\":\"x\"}","channel":"chatrooms.1.v2"}"#),
            [Incoming::Published {
                topic: "chatrooms.1.v2".into(),
                event: "App\\Events\\ChatroomClearEvent".into(),
                data: json!({"id": "x"}),
            }]
        );
        let ping = wire.on_text(r#"{"event":"pusher:ping","data":{}}"#);
        assert!(matches!(&ping[..], [Incoming::Answer(a)] if a.contains("pusher:pong")));
        let error = wire.on_text(r#"{"event":"pusher:error","data":{"code":4001,"message":"App key not in this cluster"}}"#);
        assert!(matches!(&error[..], [Incoming::Lost(why)] if why.contains("4001")));
        let remark =
            r#"{"event":"pusher:error","data":{"code":null,"message":"Existing subscription"}}"#;
        assert_eq!(wire.on_text(remark), []);
        assert_eq!(wire.on_text("garbage"), []);
        assert_eq!(wire.on_text("[]"), []);
    }

    #[test]
    fn centrifugo() {
        let mut wire = Wire::new(Provider::Centrifugo);
        assert_eq!(
            json(&wire.connect("tok").unwrap()),
            json!({"connect": {"token": "tok", "name": "js"}, "id": 1})
        );
        assert_eq!(
            wire.on_text(r#"{"id":1,"connect":{"client":"c","expires":true,"ttl":2700,"ping":25,"pong":true}}"#),
            [
                Incoming::Ready,
                Incoming::RefreshIn(Duration::from_secs(2400))
            ]
        );
        assert_eq!(wire.quiet().limit, Duration::from_secs(40));
        assert_eq!(wire.quiet().probe, None);

        // Many requests and replies share a frame.
        let frames = wire.subscribe(&["a".into(), "b".into()]);
        assert_eq!(frames.len(), 1);
        let ids: Vec<_> = frames[0].lines().map(|l| json(l)["id"].clone()).collect();
        assert_eq!(ids, [2, 3]);
        assert_eq!(
            wire.on_text("{\"id\":2,\"subscribe\":{}}\n{\"id\":3,\"subscribe\":{}}\n{}"),
            [
                Incoming::Subscribed("a".into()),
                Incoming::Subscribed("b".into()),
                Incoming::Answer("{}".into()),
            ]
        );
        assert_eq!(
            wire.on_text(r#"{"push":{"channel":"a","pub":{"data":{"event":"App\\Events\\ChatroomClearEvent","data":"{\"id\":\"x\"}"}}}}"#),
            [Incoming::Published {
                topic: "a".into(),
                event: "App\\Events\\ChatroomClearEvent".into(),
                data: json!({"id": "x"}),
            }]
        );

        let refresh = json(&wire.refresh("new").unwrap());
        assert_eq!(refresh, json!({"refresh": {"token": "new"}, "id": 4}));
        assert_eq!(
            wire.on_text(r#"{"id":4,"refresh":{"expires":true,"ttl":60}}"#),
            [Incoming::RefreshIn(Duration::from_secs(30))]
        );
    }

    #[test]
    fn centrifugo_losses() {
        let mut wire = Wire::new(Provider::Centrifugo);
        wire.connect("tok");
        wire.subscribe(&["a".into()]);
        for frame in [
            r#"{"id":1,"error":{"code":109,"message":"token expired"}}"#,
            r#"{"push":{"disconnect":{"code":3000,"reason":"shutdown"}}}"#,
        ] {
            let got = wire.on_text(frame);
            assert!(matches!(&got[..], [Incoming::Lost(_)]), "{frame}: {got:?}");
        }
        // These only concern one topic.
        for frame in [
            r#"{"id":2,"error":{"code":103,"message":"permission denied"}}"#,
            r#"{"push":{"channel":"a","unsubscribe":{"code":2500}}}"#,
        ] {
            let got = wire.on_text(frame);
            assert!(
                matches!(&got[..], [Incoming::Refused { topic, .. }] if topic == "a"),
                "{frame}: {got:?}"
            );
        }
        // Replies nobody waits for.
        assert_eq!(wire.on_text(r#"{"id":99,"subscribe":{}}"#), []);
        wire.subscribe(&["a".into(), "b".into()]);
        wire.unsubscribe(&["a".into()]);
        assert_eq!(
            wire.on_text("{\"id\":3,\"subscribe\":{}}\n{\"id\":4,\"error\":{\"code\":105}}"),
            [Incoming::Subscribed("b".into())]
        );
    }
}
