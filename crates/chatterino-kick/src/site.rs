//! The endpoints Kick's own website uses. They are undocumented, but need
//! no account.
//!
//! `kick.com` has bot protection, which may refuse a program that isn't a
//! browser. This client says what it is and doesn't try to get around
//! that; a refusal is [`SiteError::Refused`], so the app can say so.
//! `web.kick.com`, which everything but the channel lookup and the emotes
//! uses, has no such protection.

use std::time::Duration;

use serde_json::{Value, json};

use crate::events::{
    ChatMessage, Modes, UserId, flag, items, number, parse_message, required, text, time_ms,
};

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SiteError {
    #[error("There is no such channel on Kick")]
    NotFound,
    /// Kick's bot protection, or a rate limit.
    #[error("Kick refused the request ({0})")]
    Refused(u16),
    #[error("Kick answered with an error ({0})")]
    Status(u16),
    #[error("Can't reach Kick: {0}")]
    Network(String),
    #[error("Kick's answer made no sense: {0}")]
    BadAnswer(&'static str),
}

/// A channel, from its name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Channel {
    /// The broadcaster's user ID, which mod actions and 7TV use.
    pub user_id: UserId,
    pub channel_id: u64,
    pub chatroom_id: u64,
    /// As in the link; may differ from the name asked for.
    pub slug: String,
    /// As shown, e.g. `xQc`.
    pub name: String,
    pub avatar_url: Option<String>,
    pub followers: Option<u64>,
    /// When the chat was made, which is about when the user signed up.
    pub created_at_ms: Option<i64>,
    pub modes: Modes,
    pub livestream: Option<Livestream>,
    /// Badge images by months subscribed, from the fewest.
    pub subscriber_badges: Vec<(u32, String)>,
}

impl Channel {
    pub fn room(&self) -> crate::Room {
        crate::Room {
            channel_id: self.channel_id,
            chatroom_id: self.chatroom_id,
        }
    }

    /// The badge for someone subscribed for `months`: the last one reached.
    pub fn subscriber_badge(&self, months: u32) -> Option<&str> {
        let reached = self.subscriber_badges.iter().rfind(|(m, _)| *m <= months);
        reached.map(|(_, url)| url.as_str())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Livestream {
    /// Tells it from the channel's other streams.
    pub id: Option<u64>,
    pub title: String,
    pub viewers: u64,
    pub started_at_ms: Option<i64>,
}

/// Someone in a channel's chat, whether they are there now or not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Member {
    pub user_id: UserId,
    pub is_owner: bool,
    /// `None` if Kick didn't say.
    pub is_moderator: Option<bool>,
    /// Banned or timed out. `None` if Kick didn't say.
    pub is_banned: Option<bool>,
    pub following_since_ms: Option<i64>,
    /// 0 if they aren't subscribed.
    pub subscribed_months: u64,
}

/// The last messages of a chat, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    pub messages: Vec<ChatMessage>,
}

/// Emotes one can use in a channel, grouped as Kick does: the channel's
/// own, `Global` and `Emojis`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmoteSet {
    pub name: String,
    /// The channel's own emotes rather than Kick's.
    pub is_channel: bool,
    pub emotes: Vec<SiteEmote>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SiteEmote {
    pub id: u64,
    pub name: String,
    pub subscribers_only: bool,
}

/// The kinds of connection Kick has for its chat feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Provider {
    Pusher,
    Centrifugo,
}

impl Provider {
    const ALL: [Self; 2] = [Self::Pusher, Self::Centrifugo];

    fn name(self) -> &'static str {
        match self {
            Self::Pusher => "pusher",
            Self::Centrifugo => "centrifugo",
        }
    }
}

/// A handle to the website's endpoints; cheap to clone.
#[derive(Debug, Clone)]
pub struct Site {
    http: reqwest::Client,
    /// Where `https://host/path` goes instead, as `<mirror>/host/path`.
    mirror: Option<String>,
}

impl Site {
    /// `http` should be [`chatterino_providers::http_client`], which says
    /// what this program is.
    pub fn new(http: reqwest::Client) -> Self {
        Self { http, mirror: None }
    }

    /// Sends every request, and the feed, to a stand-in server for tests.
    pub fn with_mirror(http: reqwest::Client, mirror: &str) -> Self {
        Self {
            http,
            mirror: Some(mirror.trim_end_matches('/').to_owned()),
        }
    }

    fn url(&self, url: &str) -> String {
        match (&self.mirror, url.strip_prefix("https://")) {
            (Some(mirror), Some(rest)) => format!("{mirror}/{rest}"),
            _ => chatterino_providers::resolve_url(url),
        }
    }

    /// [`Self::url`] for `wss://` addresses.
    pub(crate) fn socket_url(&self, url: &str) -> String {
        let https = url.replacen("wss://", "https://", 1);
        let resolved = self.url(&https);
        if resolved == https {
            url.to_owned()
        } else {
            resolved
                .replacen("http://", "ws://", 1)
                .replacen("https://", "wss://", 1)
        }
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value, SiteError> {
        // Without the URL, which would only clutter the message.
        let network = |err: reqwest::Error| SiteError::Network(err.without_url().to_string());
        let response = request
            .timeout(TIMEOUT)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(network)?;
        match response.status().as_u16() {
            200..300 => {}
            404 => return Err(SiteError::NotFound),
            status @ (403 | 429) => return Err(SiteError::Refused(status)),
            status => return Err(SiteError::Status(status)),
        }
        let body = response.text().await.map_err(network)?;
        serde_json::from_str(&body).map_err(|_| SiteError::BadAnswer("not JSON"))
    }

    async fn get(&self, url: &str) -> Result<Value, SiteError> {
        self.send(self.http.get(self.url(url))).await
    }

    async fn post(&self, url: &str, body: &Value) -> Result<Value, SiteError> {
        self.send(self.http.post(self.url(url)).json(body)).await
    }

    /// Looks up a channel by its name (see [`crate::slug::parse`]).
    pub async fn channel(&self, slug: &str) -> Result<Channel, SiteError> {
        let path = |slug: &str| format!("api/v2/channels/{slug}");
        parse_channel(&self.by_name(slug, path).await?)
    }

    /// What someone is in a channel, both by name.
    pub async fn member(&self, channel_slug: &str, user: &str) -> Result<Member, SiteError> {
        let path = |user: &str| format!("api/v2/channels/{channel_slug}/users/{user}");
        parse_member(&self.by_name(user, path).await?)
    }

    /// The emotes of a channel, with Kick's own.
    pub async fn emotes(&self, slug: &str) -> Result<Vec<EmoteSet>, SiteError> {
        let path = |slug: &str| format!("emotes/{slug}");
        Ok(parse_emotes(&self.by_name(slug, path).await?))
    }

    /// Gets the page at `path` for `name`. A user name can have `_` where
    /// the channel's link has `-`, so the second is tried when the first
    /// doesn't exist.
    async fn by_name(&self, name: &str, path: impl Fn(&str) -> String) -> Result<Value, SiteError> {
        // Nothing else belongs in the address.
        let slug = crate::slug::parse(name).ok_or(SiteError::NotFound)?;
        let url = |slug: &str| format!("https://kick.com/{}", path(slug));
        match self.get(&url(&slug)).await {
            Err(SiteError::NotFound) if slug.contains('_') => {
                self.get(&url(&slug.replace('_', "-"))).await
            }
            result => result,
        }
    }

    /// The last messages (about 25) of a channel's chat.
    pub async fn history(&self, channel_id: u64) -> Result<History, SiteError> {
        let url = format!("https://web.kick.com/api/v1/chat/{channel_id}/history");
        Ok(parse_history(&self.get(&url).await?))
    }

    /// Asks where to connect for a channel's chat. `avoid` is a kind of
    /// connection that just failed.
    pub(crate) async fn chat_connection(
        &self,
        channel_id: u64,
        client_id: &str,
        avoid: Option<Provider>,
    ) -> Result<Connection, SiteError> {
        let accepted: Vec<_> = Provider::ALL
            .into_iter()
            .filter(|p| Some(*p) != avoid)
            .map(|p| json!({"provider": p.name()}))
            .collect();
        let url =
            format!("https://web.kick.com/api/v1/realtime/channels/{channel_id}/chat/connection");
        let body = json!({
            "client": {"id": client_id, "type": "web"},
            "capabilities": {"accepted_providers": accepted},
        });
        let answer = self.post(&url, &body).await?;
        items(&answer["data"]["connections"])
            .iter()
            .find_map(Connection::parse)
            .ok_or(SiteError::BadAnswer("no usable connection"))
    }

    /// A guest's token for a Centrifugo connection. It lasts about 45
    /// minutes and says nothing about the user.
    pub(crate) async fn guest_token(&self, client_id: &str) -> Result<String, SiteError> {
        let url = "https://web.kick.com/api/v1/realtime/auth/connection";
        let answer = self.post(url, &json!({"client_id": client_id})).await?;
        required(&answer["data"]["token"]).ok_or(SiteError::BadAnswer("no token"))
    }
}

/// Where to connect for the feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Connection {
    pub provider: Provider,
    pub url: String,
}

impl Connection {
    /// Only addresses at the two services' own domains, over TLS.
    fn parse(value: &Value) -> Option<Self> {
        let credentials = &value["credentials"];
        match value["provider"].as_str()? {
            "pusher" => {
                let simple = |field: &str| {
                    required(&credentials[field])
                        .filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                };
                let (key, cluster) = (simple("app_key")?, simple("cluster")?);
                Some(Self {
                    provider: Provider::Pusher,
                    url: format!(
                        "wss://ws-{cluster}.pusher.com/app/{key}?protocol=7&client=js&version=8.4.0&flash=false"
                    ),
                })
            }
            "centrifugo" => {
                let url = required(&credentials["url"])?;
                let host = url.strip_prefix("wss://")?.split('/').next()?;
                let ours = host.ends_with(".kick.com")
                    && host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
                ours.then_some(Self {
                    provider: Provider::Centrifugo,
                    url,
                })
            }
            other => {
                tracing::debug!("Kick offered an unknown kind of connection: {other}");
                None
            }
        }
    }
}

fn parse_channel(data: &Value) -> Result<Channel, SiteError> {
    let id = |value: &Value, what| {
        number(value)
            .filter(|id| *id != 0)
            .ok_or(SiteError::BadAnswer(what))
    };
    let chatroom = &data["chatroom"];
    let slug = required(&data["slug"]).ok_or(SiteError::BadAnswer("no channel name"))?;
    let mut subscriber_badges: Vec<_> = items(&data["subscriber_badges"])
        .iter()
        .filter_map(|badge| {
            let months = u32::try_from(number(&badge["months"])?).ok()?;
            Some((months, https(&badge["badge_image"]["src"])?))
        })
        .collect();
    subscriber_badges.sort();
    let live = &data["livestream"];
    let is_live = live.is_object() && live["is_live"].as_bool() != Some(false);
    Ok(Channel {
        user_id: UserId(id(&data["user_id"], "no user ID")?),
        channel_id: id(&data["id"], "no channel ID")?,
        chatroom_id: id(&chatroom["id"], "no chatroom ID")?,
        name: required(&data["user"]["username"]).unwrap_or_else(|| slug.clone()),
        slug,
        avatar_url: https(&data["user"]["profile_pic"]),
        followers: number(&data["followers_count"]),
        created_at_ms: time_ms(&chatroom["created_at"]),
        modes: Modes {
            slow: flag(&chatroom["slow_mode"])
                .then(|| number(&chatroom["message_interval"]).unwrap_or(0)),
            followers: flag(&chatroom["followers_mode"])
                .then(|| number(&chatroom["following_min_duration"]).unwrap_or(0)),
            subscribers: flag(&chatroom["subscribers_mode"]),
            emotes: flag(&chatroom["emotes_mode"]),
        },
        livestream: is_live.then(|| parse_livestream(live)),
        subscriber_badges,
    })
}

/// A stream as the website and the chat describe it.
pub(crate) fn parse_livestream(live: &Value) -> Livestream {
    Livestream {
        id: number(&live["id"]).filter(|id| *id != 0),
        title: text(&live["session_title"]),
        viewers: number(&live["viewer_count"]).unwrap_or(0),
        started_at_ms: time_ms(&live["start_time"]).or_else(|| time_ms(&live["created_at"])),
    }
}

/// Whether a member's `banned` tells of a ban: it is null without one.
fn says_banned(banned: &Value) -> bool {
    !matches!(banned, Value::Null | Value::Bool(false))
}

fn parse_member(data: &Value) -> Result<Member, SiteError> {
    let id = number(&data["id"]).filter(|id| *id != 0);
    let is_moderator = &data["is_moderator"];
    Ok(Member {
        user_id: UserId(id.ok_or(SiteError::BadAnswer("no user ID"))?),
        is_owner: flag(&data["is_channel_owner"]),
        is_moderator: (!is_moderator.is_null()).then(|| flag(is_moderator)),
        is_banned: data.get("banned").map(says_banned),
        following_since_ms: time_ms(&data["following_since"]),
        subscribed_months: number(&data["subscribed_for"]).unwrap_or(0),
    })
}

fn parse_history(data: &Value) -> History {
    // Newest first.
    let messages = items(&data["data"]["messages"])
        .iter()
        .rev()
        .filter_map(parse_message)
        .collect();
    History { messages }
}

fn parse_emotes(data: &Value) -> Vec<EmoteSet> {
    items(data)
        .iter()
        .map(|set| {
            // The channel's own set is the channel, so it has a name in its
            // link instead.
            let is_channel = set["slug"].is_string();
            EmoteSet {
                name: text(&set[if is_channel { "slug" } else { "name" }]),
                is_channel,
                emotes: items(&set["emotes"])
                    .iter()
                    .filter_map(|emote| {
                        Some(SiteEmote {
                            id: number(&emote["id"])?,
                            name: required(&emote["name"])?,
                            subscribers_only: flag(&emote["subscribers_only"]),
                        })
                    })
                    .collect(),
            }
        })
        .collect()
}

fn https(value: &Value) -> Option<String> {
    required(value).filter(|url| url.starts_with("https://"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel() -> Value {
        json!({
            "id": 668,
            "user_id": 676,
            "slug": "xqc",
            "followers_count": "941302",
            "subscriber_badges": [
                {"id": 2, "months": 3, "badge_image": {"src": "https://files.kick.com/3"}},
                {"id": 1, "months": 1, "badge_image": {"src": "https://files.kick.com/1"}}
            ],
            "livestream": {
                "id": 31,
                "session_title": "LIVE\nHERE",
                "is_live": true,
                "viewer_count": 123,
                "start_time": "2026-12-22 00:05:21"
            },
            "user": {"id": 676, "username": "xQc", "profile_pic": "https://files.kick.com/p.webp"},
            "chatroom": {
                "id": 669, "slow_mode": true, "message_interval": 5,
                "followers_mode": false, "following_min_duration": 10,
                "subscribers_mode": false, "emotes_mode": true,
                "created_at": "2022-12-02T01:18:42.000000Z"
            }
        })
    }

    #[test]
    fn channels() {
        let c = parse_channel(&channel()).unwrap();
        assert_eq!((c.user_id.0, c.channel_id, c.chatroom_id), (676, 668, 669));
        assert_eq!((c.slug.as_str(), c.name.as_str()), ("xqc", "xQc"));
        assert_eq!(c.followers, Some(941_302));
        assert_eq!(c.created_at_ms, Some(1_669_943_922_000));
        assert_eq!(
            c.modes,
            Modes {
                slow: Some(5),
                followers: None,
                subscribers: false,
                emotes: true
            }
        );
        let live = c.livestream.clone().unwrap();
        assert_eq!((live.title.as_str(), live.viewers), ("LIVE HERE", 123));
        assert_eq!(live.id, Some(31));
        assert_eq!(live.started_at_ms, Some(1_797_897_921_000));
        assert_eq!(c.subscriber_badge(0), None);
        assert_eq!(c.subscriber_badge(2), Some("https://files.kick.com/1"));
        assert_eq!(c.subscriber_badge(40), Some("https://files.kick.com/3"));
    }

    #[test]
    fn a_channel_needs_its_ids() {
        for path in ["/id", "/user_id", "/chatroom/id"] {
            let mut data = channel();
            *data.pointer_mut(path).unwrap() = Value::Null;
            assert!(
                matches!(parse_channel(&data), Err(SiteError::BadAnswer(_))),
                "{path}"
            );
        }
        let mut offline = channel();
        offline["livestream"] = Value::Null;
        assert_eq!(parse_channel(&offline).unwrap().livestream, None);
    }

    #[test]
    fn members() {
        let member = parse_member(&json!({
            "id": 7, "username": "Al", "is_channel_owner": false, "is_moderator": true,
            "badges": [], "following_since": "2026-12-22T02:59:59.000000Z",
            "subscribed_for": 3, "banned": null
        }));
        let expected = Member {
            user_id: UserId(7),
            is_owner: false,
            is_moderator: Some(true),
            is_banned: Some(false),
            following_since_ms: Some(1_797_908_399_000),
            subscribed_months: 3,
        };
        assert_eq!(member, Ok(expected));
        let little = parse_member(&json!({"id": 7})).unwrap();
        assert_eq!(
            (little.is_moderator, little.following_since_ms),
            (None, None)
        );
        assert_eq!(little.is_banned, None);
        let banned = json!({"id": 7, "banned": {"reason": "spam", "permanent": true}});
        assert_eq!(parse_member(&banned).unwrap().is_banned, Some(true));
        assert!(parse_member(&json!({"is_moderator": true})).is_err());
    }

    #[test]
    fn history_is_oldest_first() {
        let sender = json!({"id": 1, "username": "a"});
        let data = json!({"data": {"cursor": "1", "pinned_message": null, "messages": [
            {"id": "3", "type": "message", "sender": sender, "content": "c"},
            {"id": "2", "type": "celebration", "sender": sender, "content": ""},
            {"id": "1", "type": "reply", "sender": sender, "content": "a",
             "metadata": "{\"original_message\":{\"id\":\"0\"}}"},
        ]}});
        let ids: Vec<_> = parse_history(&data)
            .messages
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["1", "3"]);
        assert_eq!(parse_history(&json!({})), History::default());
    }

    #[test]
    fn emotes() {
        let data = json!([
            {"id": 668, "slug": "xqc", "emotes": [
                {"id": 1153261, "channel_id": 668, "name": "xqcLK", "subscribers_only": true}
            ]},
            {"id": "Global", "name": "Global", "emotes": [{"id": 37226, "name": "KEKW"}, {"id": 1}]}
        ]);
        let sets = parse_emotes(&data);
        assert!(sets[0].is_channel && !sets[1].is_channel);
        assert_eq!(sets[0].name, "xqc");
        assert!(sets[0].emotes[0].subscribers_only);
        assert_eq!(sets[1].emotes.len(), 1);
    }

    #[test]
    fn connections() {
        let pusher =
            json!({"provider": "pusher", "credentials": {"app_key": "34bf", "cluster": "us2"}});
        assert!(
            Connection::parse(&pusher)
                .unwrap()
                .url
                .starts_with("wss://ws-us2.pusher.com/app/34bf?")
        );
        let centrifugo = |url: &str| json!({"provider": "centrifugo", "credentials": {"url": url}});
        assert!(
            Connection::parse(&centrifugo(
                "wss://realtime.us-west-2.platform.kick.com/connection/websocket"
            ))
            .is_some()
        );
        for bad in [
            "ws://realtime.kick.com/connection/websocket",
            "wss://kick.com.evil.example/",
            "wss://evil.example?.kick.com/",
            "wss://evil.example#.kick.com/",
            "wss://user@evil.example:1.kick.com/",
        ] {
            assert_eq!(Connection::parse(&centrifugo(bad)), None, "{bad}");
        }
        let odd =
            json!({"provider": "pusher", "credentials": {"app_key": "a/../b", "cluster": "us2"}});
        assert_eq!(Connection::parse(&odd), None);
        assert_eq!(Connection::parse(&json!({"provider": "new"})), None);
    }
}
