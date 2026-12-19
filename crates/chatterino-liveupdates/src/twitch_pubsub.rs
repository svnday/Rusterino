//! Twitch PubSub (`wss://pubsub-edge.twitch.tv`), for the topics
//! chatterino7 listens to: `community-points-channel-v1` (channel point
//! redemptions) and `pinned-chat-updates-v1`, plus the `polls` and
//! `predictions-channel-v1` topics Moltorino listens to for its poll and
//! prediction banners.
//!
//! Ported from `providers/twitch/PubSubManager.cpp`, `PubSubClient.cpp`
//! and `pubsubmessages/` (`Base`, `Listen`, `Unlisten`, `Message`,
//! `ChannelPoints`, `PinnedChatUpdates`, Moltorino's `PredictionEvent`).
//! None of these topics needs a token, so anonymous users listen too.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::pool::{Pool, Protocol};

/// `TWITCH_PUBSUB_URL`.
pub const URL: &str = "wss://pubsub-edge.twitch.tv";

/// `PubSub`'s default `heartbeatInterval`.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subscription {
    /// `listenToChannelPointRewards`.
    ChannelPoints { channel_id: String },
    /// `listenToPinnedChatUpdates`.
    PinnedChatUpdates { channel_id: String },
    /// Moltorino `listenToPolls`.
    Polls { channel_id: String },
    /// Moltorino `listenToPredictions`.
    Predictions { channel_id: String },
}

impl Subscription {
    fn topic(&self) -> String {
        match self {
            Self::ChannelPoints { channel_id } => {
                format!("community-points-channel-v1.{channel_id}")
            }
            Self::PinnedChatUpdates { channel_id } => {
                format!("pinned-chat-updates-v1.{channel_id}")
            }
            Self::Polls { channel_id } => format!("polls.{channel_id}"),
            Self::Predictions { channel_id } => {
                format!("predictions-channel-v1.{channel_id}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `pointReward.redeemed`: a reward was redeemed (`reward-redeemed`,
    /// `automatic-reward-redeemed`); the redemption JSON, whose
    /// `channel_id` names the channel.
    Redeemed { redemption: Value },
    /// `pinnedChatUpdates.pinned`: a message was pinned, or its pin
    /// changed (`pin-message`, `update-message`).
    Pinned { channel_id: String },
    /// `pinnedChatUpdates.unpinned` (`unpin-message`).
    Unpinned { channel_id: String },
    /// `poll.updated`: `kind` is `POLL_CREATE`, `POLL_UPDATE`,
    /// `POLL_COMPLETE`, `POLL_TERMINATE`, `POLL_ARCHIVE` or `POLL_END`;
    /// `data` is the message's `data` (holding `poll`).
    Poll {
        channel_id: String,
        kind: String,
        data: Value,
    },
    /// `prediction.updated`: `kind` is `event-created`, `event-updated`,
    /// `event-locked`, `event-resolved` or `event-canceled`; `data` holds
    /// `event`.
    Prediction {
        channel_id: String,
        kind: String,
        data: Value,
    },
}

/// `generateUuid`: only matched against responses, so it just has to be
/// unique.
fn nonce() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    format!(
        "{nanos:016x}{:016x}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// `PubSubListenMessage` / `PubSubUnlistenMessage::toJson`.
fn encode(kind: &str, sub: &Subscription) -> String {
    json!({
        "type": kind,
        "nonce": nonce(),
        "data": { "topics": [sub.topic()] },
    })
    .to_string()
}

/// What one message means for us.
#[derive(Debug, PartialEq)]
enum Parsed {
    Pong,
    Reconnect,
    Event(Event),
    Ignored,
}

/// `PubSubClient::onMessage` and `handleMessageResponse`.
fn parse(text: &str) -> Parsed {
    let Ok(json) = serde_json::from_str::<Value>(text) else {
        tracing::debug!("Unable to parse incoming pubsub message {text}");
        return Parsed::Ignored;
    };
    let str_of = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    match json.get("type").and_then(Value::as_str) {
        Some("PONG") => Parsed::Pong,
        Some("RECONNECT") => Parsed::Reconnect,
        Some("RESPONSE") => {
            if let Some(error) = str_of(&json, "error").filter(|e| !e.is_empty()) {
                tracing::debug!("PubSub error {error} on nonce {:?}", str_of(&json, "nonce"));
            }
            Parsed::Ignored
        }
        Some("MESSAGE") => {
            let data = json.get("data").cloned().unwrap_or(Value::Null);
            let topic = str_of(&data, "topic").unwrap_or_default();
            let inner = str_of(&data, "message")
                .and_then(|m| serde_json::from_str::<Value>(&m).ok())
                .filter(Value::is_object);
            if topic.starts_with("community-points-channel-v1.") {
                let Some(inner) = inner else {
                    tracing::debug!("Malformed community-points-channel-v1 message");
                    return Parsed::Ignored;
                };
                return match inner.get("type").and_then(Value::as_str) {
                    Some("reward-redeemed" | "automatic-reward-redeemed") => {
                        let redemption = inner
                            .pointer("/data/redemption")
                            .filter(|r| r.is_object())
                            .cloned()
                            .unwrap_or_else(|| Value::Object(Default::default()));
                        Parsed::Event(Event::Redeemed { redemption })
                    }
                    other => {
                        tracing::debug!("Invalid point event type: {other:?}");
                        Parsed::Ignored
                    }
                };
            }
            if let Some(channel_id) = topic.strip_prefix("polls.") {
                return match inner.as_ref().and_then(|i| i.get("type")?.as_str()) {
                    Some(
                        kind @ ("POLL_CREATE" | "POLL_UPDATE" | "POLL_COMPLETE" | "POLL_TERMINATE"
                        | "POLL_ARCHIVE" | "POLL_END"),
                    ) => Parsed::Event(Event::Poll {
                        channel_id: channel_id.to_owned(),
                        kind: kind.to_owned(),
                        data: inner
                            .as_ref()
                            .and_then(|i| i.get("data"))
                            .cloned()
                            .unwrap_or(Value::Null),
                    }),
                    other => {
                        tracing::debug!("Invalid poll event type: {other:?}");
                        Parsed::Ignored
                    }
                };
            }
            if let Some(channel_id) = topic.strip_prefix("predictions-channel-v1.") {
                return match inner.as_ref().and_then(|i| i.get("type")?.as_str()) {
                    Some(
                        kind @ ("event-created" | "event-updated" | "event-locked"
                        | "event-resolved" | "event-canceled"),
                    ) => Parsed::Event(Event::Prediction {
                        channel_id: channel_id.to_owned(),
                        kind: kind.to_owned(),
                        data: inner
                            .as_ref()
                            .and_then(|i| i.get("data"))
                            .cloned()
                            .unwrap_or(Value::Null),
                    }),
                    other => {
                        tracing::debug!("Invalid prediction event type: {other:?}");
                        Parsed::Ignored
                    }
                };
            }
            let Some(channel_id) = topic
                .strip_prefix("pinned-chat-updates-v1.")
                .map(str::to_owned)
            else {
                return Parsed::Ignored;
            };
            let Some(inner) = inner else {
                tracing::debug!("Malformed pinned-chat-updates-v1 message");
                return Parsed::Ignored;
            };
            match inner.get("type").and_then(Value::as_str) {
                Some("pin-message" | "update-message") => {
                    Parsed::Event(Event::Pinned { channel_id })
                }
                Some("unpin-message") => Parsed::Event(Event::Unpinned { channel_id }),
                other => {
                    tracing::debug!("Invalid pinned-chat-updates-v1 event type: {other:?}");
                    Parsed::Ignored
                }
            }
        }
        other => {
            tracing::debug!("Unknown PubSub message type: {other:?}");
            Parsed::Ignored
        }
    }
}

/// `PubSubClient::lastHeartbeat_`, set once open.
#[derive(Debug, Default)]
pub struct Heartbeat {
    last: Option<Instant>,
}

pub struct PubSub;

impl Protocol for PubSub {
    type Subscription = Subscription;
    type Event = Event;
    type Connection = Heartbeat;

    /// `PubSubClient::MAX_LISTENS`.
    const MAX_SUBSCRIPTIONS: usize = 50;

    fn new_connection(&self) -> Heartbeat {
        Heartbeat::default()
    }

    fn on_open(&self, conn: &mut Heartbeat, now: Instant) {
        conn.last = Some(now);
    }

    fn encode_subscribe(&self, sub: &Subscription) -> String {
        encode("LISTEN", sub)
    }

    fn encode_unsubscribe(&self, sub: &Subscription) -> String {
        encode("UNLISTEN", sub)
    }

    fn on_message(&self, conn: &mut Heartbeat, text: &str, now: Instant) -> (Vec<Event>, bool) {
        match parse(text) {
            Parsed::Pong => {
                conn.last = Some(now);
                (Vec::new(), false)
            }
            // Twitch asks clients to reconnect before a server restart;
            // the pool opens a new connection and listens again.
            Parsed::Reconnect => (Vec::new(), true),
            Parsed::Event(event) => (vec![event], false),
            Parsed::Ignored => (Vec::new(), false),
        }
    }

    /// `checkHeartbeat`: close when no `PONG` came for 1.5 intervals.
    fn check(&self, conn: &Heartbeat, now: Instant) -> bool {
        conn.last
            .is_some_and(|last| now.duration_since(last) > HEARTBEAT_INTERVAL.mul_f32(1.5))
    }

    fn heartbeat(&self, _conn: &Heartbeat) -> Option<String> {
        Some(r#"{"type":"PING"}"#.to_owned())
    }

    fn check_interval(&self, conns: &[&Heartbeat]) -> Option<Duration> {
        (!conns.is_empty()).then_some(HEARTBEAT_INTERVAL)
    }
}

/// `PubSub` (the manager).
#[derive(Clone)]
pub struct TwitchPubSub {
    pool: Pool<PubSub>,
}

impl TwitchPubSub {
    /// Connects lazily to `url` ([`URL`] normally).
    pub fn start(url: &str) -> (Self, mpsc::UnboundedReceiver<Event>) {
        let (pool, events) = Pool::start(url, PubSub);
        (Self { pool }, events)
    }

    /// `listenToChannelPointRewards`; listening twice does nothing.
    pub fn listen_to_channel_point_rewards(&self, channel_id: &str) {
        self.pool.subscribe(Subscription::ChannelPoints {
            channel_id: channel_id.to_owned(),
        });
    }

    /// `listenToPinnedChatUpdates`; listening twice does nothing.
    pub fn listen_to_pinned_chat_updates(&self, channel_id: &str) {
        self.pool.subscribe(Subscription::PinnedChatUpdates {
            channel_id: channel_id.to_owned(),
        });
    }

    /// Moltorino `listenToPolls`; listening twice does nothing.
    pub fn listen_to_polls(&self, channel_id: &str) {
        self.pool.subscribe(Subscription::Polls {
            channel_id: channel_id.to_owned(),
        });
    }

    /// Moltorino `listenToPredictions`; listening twice does nothing.
    pub fn listen_to_predictions(&self, channel_id: &str) {
        self.pool.subscribe(Subscription::Predictions {
            channel_id: channel_id.to_owned(),
        });
    }

    pub fn unlisten_pinned_chat_updates(&self, channel_id: &str) {
        self.pool.unsubscribe(Subscription::PinnedChatUpdates {
            channel_id: channel_id.to_owned(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listens_like_cpp() {
        let sub = Subscription::PinnedChatUpdates {
            channel_id: "11148817".into(),
        };
        let listen: Value = serde_json::from_str(&PubSub.encode_subscribe(&sub)).unwrap();
        assert_eq!(listen["type"], "LISTEN");
        assert_eq!(
            listen["data"],
            json!({"topics": ["pinned-chat-updates-v1.11148817"]})
        );
        assert!(!listen["nonce"].as_str().unwrap().is_empty());
        let unlisten: Value = serde_json::from_str(&PubSub.encode_unsubscribe(&sub)).unwrap();
        assert_eq!(unlisten["type"], "UNLISTEN");
        assert_ne!(listen["nonce"], unlisten["nonce"]);
    }

    fn message(topic: &str, inner: &str) -> String {
        json!({"type": "MESSAGE", "data": {"topic": topic, "message": inner}}).to_string()
    }

    #[test]
    fn parses_pin_updates() {
        let topic = "pinned-chat-updates-v1.1";
        let pinned = Parsed::Event(Event::Pinned {
            channel_id: "1".into(),
        });
        assert_eq!(
            parse(&message(topic, r#"{"type":"pin-message","data":{}}"#)),
            pinned
        );
        assert_eq!(
            parse(&message(topic, r#"{"type":"update-message","data":{}}"#)),
            pinned
        );
        assert_eq!(
            parse(&message(topic, r#"{"type":"unpin-message","data":{}}"#)),
            Parsed::Event(Event::Unpinned {
                channel_id: "1".into()
            })
        );
        assert_eq!(
            parse(&message(topic, r#"{"type":"other"}"#)),
            Parsed::Ignored
        );
        assert_eq!(parse(&message(topic, "not json")), Parsed::Ignored);
        assert_eq!(
            parse(&message("community-points-channel-v1.1", r#"{"type":"x"}"#)),
            Parsed::Ignored
        );
        assert_eq!(parse(r#"{"type":"PONG"}"#), Parsed::Pong);
        assert_eq!(parse(r#"{"type":"RECONNECT"}"#), Parsed::Reconnect);
        assert_eq!(
            parse(r#"{"type":"RESPONSE","nonce":"n","error":""}"#),
            Parsed::Ignored
        );
    }

    #[test]
    fn parses_redemptions() {
        let topic = "community-points-channel-v1.1";
        let inner = r#"{"type":"reward-redeemed","data":{"redemption":{"channel_id":"1","reward":{"id":"r"}}}}"#;
        assert_eq!(
            parse(&message(topic, inner)),
            Parsed::Event(Event::Redeemed {
                redemption: json!({"channel_id": "1", "reward": {"id": "r"}})
            })
        );
        let auto =
            r#"{"type":"automatic-reward-redeemed","data":{"redemption":{"channel_id":"1"}}}"#;
        assert!(matches!(
            parse(&message(topic, auto)),
            Parsed::Event(Event::Redeemed { .. })
        ));
        assert_eq!(
            parse(&message(topic, r#"{"type":"redemption-status-update"}"#)),
            Parsed::Ignored
        );
        let listen: Value =
            serde_json::from_str(&PubSub.encode_subscribe(&Subscription::ChannelPoints {
                channel_id: "1".into(),
            }))
            .unwrap();
        assert_eq!(listen["data"]["topics"][0], topic);
    }

    #[test]
    fn parses_polls_and_predictions() {
        let poll = r#"{"type":"POLL_UPDATE","data":{"poll":{"poll_id":"p"}}}"#;
        assert_eq!(
            parse(&message("polls.7", poll)),
            Parsed::Event(Event::Poll {
                channel_id: "7".into(),
                kind: "POLL_UPDATE".into(),
                data: json!({"poll": {"poll_id": "p"}}),
            })
        );
        assert_eq!(
            parse(&message("polls.7", r#"{"type":"POLL_MODERATE"}"#)),
            Parsed::Ignored
        );
        let pred = r#"{"type":"event-locked","data":{"event":{"id":"e"}}}"#;
        assert_eq!(
            parse(&message("predictions-channel-v1.7", pred)),
            Parsed::Event(Event::Prediction {
                channel_id: "7".into(),
                kind: "event-locked".into(),
                data: json!({"event": {"id": "e"}}),
            })
        );
        let listen: Value =
            serde_json::from_str(&PubSub.encode_subscribe(&Subscription::Predictions {
                channel_id: "7".into(),
            }))
            .unwrap();
        assert_eq!(listen["data"]["topics"][0], "predictions-channel-v1.7");
    }

    #[test]
    fn heartbeat_times_out() {
        let t0 = Instant::now();
        let mut conn = PubSub.new_connection();
        assert!(!PubSub.check(&conn, t0 + Duration::from_secs(60)));
        PubSub.on_open(&mut conn, t0);
        assert!(!PubSub.check(&conn, t0 + Duration::from_secs(22)));
        assert!(PubSub.check(&conn, t0 + Duration::from_secs(23)));
        PubSub.on_message(
            &mut conn,
            r#"{"type":"PONG"}"#,
            t0 + Duration::from_secs(20),
        );
        assert!(!PubSub.check(&conn, t0 + Duration::from_secs(40)));
        assert_eq!(
            PubSub.heartbeat(&conn).as_deref(),
            Some(r#"{"type":"PING"}"#)
        );
        assert_eq!(PubSub.check_interval(&[]), None);
        assert_eq!(PubSub.check_interval(&[&conn]), Some(HEARTBEAT_INTERVAL));
    }
}
