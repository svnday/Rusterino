//! The calls themselves.
//!
//! <https://developers.google.com/youtube/v3/live/docs>

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chatterino_signin::Secret;
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{Error, ErrorKind, from_response};
use crate::oauth::{self, AccessToken, Tokens};
use crate::quota::{Call, Quota};
use crate::{Endpoints, OAuthClient};

/// The longest message YouTube takes, in characters.
pub const MAX_MESSAGE: usize = 200;

/// The longest timeout YouTube takes.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(86_400);

/// The day's count, shared with whoever shows and saves it.
pub type SharedQuota = Arc<Mutex<Quota>>;

/// A YouTube channel, which is what a person is in chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    /// `UC…`
    pub id: String,
    pub title: String,
    /// `@name`; old channels may have none.
    pub handle: Option<String>,
    pub picture: Option<String>,
}

/// A video with a live chat that takes messages now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveVideo {
    pub live_chat_id: String,
    /// Whose video it is (`UC…`).
    pub channel_id: String,
}

/// A chat message as the official API sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveMessage {
    pub id: String,
    /// `UC…`
    pub author_id: String,
    pub published: DateTime<Utc>,
    pub text: String,
}

/// What [`YouTube::unban`] needs. YouTube has no way to look it up later, so
/// it must be kept. Only bans have one here, as timeouts can't be lifted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BanId(pub String);

/// A signed-in user. Clones are cheap and share the access token.
#[derive(Clone)]
pub struct YouTube(Arc<Inner>);

struct Inner {
    http: reqwest::Client,
    endpoints: Endpoints,
    client: OAuthClient,
    refresh_token: Secret,
    /// Locked while a new one is on its way, so calls at the same time ask
    /// for only one.
    access: tokio::sync::Mutex<Access>,
    quota: SharedQuota,
}

#[derive(Default)]
struct Access {
    token: Option<AccessToken>,
    /// The last time none came, for everyone who was waiting for it.
    failed: Option<(Instant, Error)>,
}

impl std::fmt::Debug for YouTube {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("YouTube")
    }
}

impl YouTube {
    /// For a sign-in from an earlier run. Calls fail with
    /// [`ErrorKind::SignedOut`] when it has ended since.
    pub fn new(
        endpoints: &Endpoints,
        client: OAuthClient,
        refresh_token: Secret,
        quota: SharedQuota,
    ) -> Self {
        Self::with(endpoints, client, refresh_token, None, quota)
    }

    /// For a sign-in that just finished.
    pub fn from_tokens(
        endpoints: &Endpoints,
        client: OAuthClient,
        tokens: Tokens,
        quota: SharedQuota,
    ) -> Self {
        Self::with(
            endpoints,
            client,
            tokens.refresh_token,
            Some(tokens.access),
            quota,
        )
    }

    fn with(
        endpoints: &Endpoints,
        client: OAuthClient,
        refresh_token: Secret,
        access: Option<AccessToken>,
        quota: SharedQuota,
    ) -> Self {
        Self(Arc::new(Inner {
            http: endpoints.http_client(),
            endpoints: endpoints.clone(),
            client,
            refresh_token,
            access: tokio::sync::Mutex::new(Access {
                token: access,
                failed: None,
            }),
            quota,
        }))
    }

    /// Whether both are the same sign-in, not only the same person.
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The same sign-in with a new client secret.
    #[must_use]
    pub fn with_client(&self, client: OAuthClient) -> Self {
        let Inner {
            endpoints,
            refresh_token,
            quota,
            ..
        } = &*self.0;
        Self::new(endpoints, client, refresh_token.clone(), quota.clone())
    }

    /// Keeps the user signed in: whoever has it (and the client) can act as
    /// them. Belongs in the keychain.
    pub fn refresh_token(&self) -> &Secret {
        &self.0.refresh_token
    }

    /// The channel the user signed in with. 1 unit.
    pub async fn my_channel(&self) -> Result<Channel, Error> {
        let list: List<ChannelItem> = self
            .get(
                Call::Channel,
                "channels",
                &[("part", "id,snippet"), ("mine", "true")],
            )
            .await?;
        let item = list.items.into_iter().next().ok_or_else(|| {
            Error::new(
                ErrorKind::NoChannel,
                "This Google account has no YouTube channel.",
            )
        })?;
        if !is_channel_id(&item.id) {
            return Err(Error::unexpected("the channel"));
        }
        Ok(Channel {
            id: item.id,
            title: item.snippet.title,
            handle: item.snippet.custom_url.filter(|handle| !handle.is_empty()),
            picture: item
                .snippet
                .thumbnails
                .default
                .map(|picture| picture.url)
                .filter(|url| url.starts_with("https://")),
        })
    }

    /// The live chat of a video, which every other call needs. 1 unit.
    pub async fn live_video(&self, video_id: &str) -> Result<LiveVideo, Error> {
        if !is_video_id(video_id) {
            return Err(Error::new(
                ErrorKind::Invalid,
                "That isn't a YouTube video.",
            ));
        }
        let list: List<VideoItem> = self
            .get(
                Call::Video,
                "videos",
                &[("part", "liveStreamingDetails,snippet"), ("id", video_id)],
            )
            .await?;
        let item = list
            .items
            .into_iter()
            .find(|item| item.id == video_id)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "YouTube can't find this stream."))?;
        let live_chat_id = item
            .live_streaming_details
            .and_then(|details| details.active_live_chat_id)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::ChatEnded,
                    "This stream has no live chat right now.",
                )
            })?;
        Ok(LiveVideo {
            live_chat_id,
            channel_id: item.snippet.channel_id,
        })
    }

    /// Sends a message and returns its ID, if YouTube tells. 20 units.
    pub async fn send_message(
        &self,
        live_chat_id: &str,
        text: &str,
    ) -> Result<Option<String>, Error> {
        let text = text.replace(['\r', '\n'], " ");
        let text = text.trim();
        if text.is_empty() {
            return Err(Error::new(ErrorKind::Invalid, "The message is empty."));
        }
        let snippet = json!({
            "liveChatId": live_chat_id,
            "type": "textMessageEvent",
            "textMessageDetails": { "messageText": text },
        });
        self.insert(Call::Send, "liveChat/messages", &snippet).await
    }

    /// Deletes a message, one's own or (as a moderator) anyone's. 20 units.
    pub async fn delete_message(&self, message_id: &str) -> Result<(), Error> {
        self.delete(Call::Delete, "liveChat/messages", message_id)
            .await
    }

    /// The chat's latest messages (up to 75), oldest first. 5 units.
    pub async fn recent_messages(&self, live_chat_id: &str) -> Result<Vec<LiveMessage>, Error> {
        let list: List<MessageItem> = self
            .get(
                Call::ListMessages,
                "liveChat/messages",
                &[("part", "id,snippet"), ("liveChatId", live_chat_id)],
            )
            .await?;
        Ok(list
            .items
            .into_iter()
            .filter_map(|item| {
                Some(LiveMessage {
                    id: item.id,
                    author_id: item.snippet.author_channel_id?,
                    published: item.snippet.published_at?,
                    text: item
                        .snippet
                        .text_message_details
                        .map(|details| details.message_text)
                        .or(item.snippet.display_message)?,
                })
            })
            .collect())
    }

    /// Times someone out, for whole seconds up to [`MAX_TIMEOUT`]. YouTube
    /// can't take that back: it only runs out. 200 units.
    pub async fn time_out(
        &self,
        live_chat_id: &str,
        channel_id: &str,
        length: Duration,
    ) -> Result<(), Error> {
        // Never rounded or cut to something the moderator didn't ask for.
        if length < Duration::from_secs(1) || length > MAX_TIMEOUT {
            return Err(Error::new(
                ErrorKind::Invalid,
                "A YouTube timeout can be 1 second to 24 hours long.",
            ));
        }
        let mut snippet = ban_snippet(live_chat_id, channel_id)?;
        snippet["type"] = "temporary".into();
        // The API wants its 64-bit numbers as text.
        snippet["banDurationSeconds"] = length.as_secs().to_string().into();
        self.insert(Call::Ban, "liveChat/bans", &snippet).await?;
        Ok(())
    }

    /// Bans someone for good. Without an ID in the answer they are banned
    /// all the same, but [`Self::unban`] can't lift it. 200 units.
    pub async fn ban(&self, live_chat_id: &str, channel_id: &str) -> Result<Option<BanId>, Error> {
        let mut snippet = ban_snippet(live_chat_id, channel_id)?;
        snippet["type"] = "permanent".into();
        let id = self.insert(Call::Ban, "liveChat/bans", &snippet).await?;
        Ok(id.map(BanId))
    }

    /// Lifts a ban. YouTube says the same when there was none (any more).
    /// 200 units.
    pub async fn unban(&self, ban: &BanId) -> Result<(), Error> {
        self.delete(Call::Unban, "liveChat/bans", &ban.0).await
    }

    /// Makes something and returns its ID. An answer that can't be read
    /// isn't an error: Google said that it worked.
    async fn insert(
        &self,
        call: Call,
        path: &str,
        snippet: &serde_json::Value,
    ) -> Result<Option<String>, Error> {
        let body = json!({ "snippet": snippet });
        let answer = self
            .send(call, Method::POST, path, &[("part", "snippet")], Some(body))
            .await?;
        let made = serde_json::from_str::<Id>(&answer).ok();
        if made.is_none() {
            tracing::warn!("YouTube API: {path}: no ID in the answer");
        }
        Ok(made.map(|made| made.id).filter(|id| !id.is_empty()))
    }

    async fn delete(&self, call: Call, path: &str, id: &str) -> Result<(), Error> {
        if id.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "There is nothing to delete.",
            ));
        }
        self.send(call, Method::DELETE, path, &[("id", id)], None)
            .await?;
        Ok(())
    }

    async fn get<T: DeserializeOwned>(
        &self,
        call: Call,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, Error> {
        let body = self.send(call, Method::GET, path, query, None).await?;
        serde_json::from_str(&body).map_err(|err| {
            tracing::warn!("YouTube API: {path}: {err}");
            Error::unexpected(path)
        })
    }

    /// One call, with a new access token when Google no longer takes the
    /// old one. Nothing else is tried twice: a message or a ban whose answer
    /// got lost may have gone through.
    async fn send(
        &self,
        call: Call,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<serde_json::Value>,
    ) -> Result<String, Error> {
        let url = format!("{}{path}", self.0.endpoints.api);
        let reads = method == Method::GET;
        let unsure = |err: Error| {
            if reads {
                err
            } else {
                err.but_may_have_worked()
            }
        };
        let mut refused = None;
        loop {
            let access = self.access(refused.as_ref()).await?;
            let sent = Utc::now();
            let mut request = self
                .0
                .http
                .request(method.clone(), &url)
                .query(query)
                .bearer_auth(access.expose());
            if let Some(body) = &body {
                request = request.json(body);
            }
            let response = match request.send().await {
                Ok(response) => response,
                // Nothing was sent.
                Err(err) if err.is_connect() => return Err(Error::network(err)),
                Err(err) => {
                    self.quota().spend(sent, call);
                    return Err(unsure(Error::network(err)));
                }
            };
            let status = response.status().as_u16();
            let text = response.text().await;
            if (200..300).contains(&status) {
                self.quota().took(sent, call);
                return match text {
                    Err(err) if reads => Err(Error::network(err)),
                    // It worked, whatever else Google had to say.
                    text => Ok(text.unwrap_or_default()),
                };
            }
            let err = from_response(call, status, &text.unwrap_or_default());
            if err.kind == ErrorKind::SignInRefused && refused.is_none() {
                refused = Some(access);
                continue;
            }
            match err.kind {
                ErrorKind::QuotaExceeded => self.quota().refused(sent, call),
                // Not charged to the project, as far as Google says.
                ErrorKind::RateLimited | ErrorKind::SignInRefused | ErrorKind::ApiNotEnabled => {}
                // Google charges for failed calls too. It says "at least one
                // unit", so this may count too many, never too few.
                _ => self.quota().spend(sent, call),
            }
            tracing::debug!("YouTube API: {path}: {status}: {err}");
            // Whatever broke on Google's side may have broken afterwards.
            return Err(if status >= 500 { unsure(err) } else { err });
        }
    }

    /// An access token that Google should take: not `refused`, the one it
    /// just didn't.
    async fn access(&self, refused: Option<&Secret>) -> Result<Secret, Error> {
        let asked = Instant::now();
        let mut access = self.0.access.lock().await;
        if let Some(access) = &access.token
            && access.is_fresh()
            && Some(&access.token) != refused
        {
            return Ok(access.token.clone());
        }
        // Not one try after the other: a ban shouldn't happen a minute after
        // the click.
        if let Some((when, error)) = &access.failed
            && *when > asked
        {
            return Err(error.clone());
        }
        access.token = None;
        let new = oauth::refresh(&self.0.endpoints, &self.0.client, &self.0.refresh_token).await;
        match new {
            Ok(new) => {
                let token = new.token.clone();
                access.token = Some(new);
                Ok(token)
            }
            Err(error) => {
                access.failed = Some((Instant::now(), error.clone()));
                Err(error)
            }
        }
    }

    fn quota(&self) -> std::sync::MutexGuard<'_, Quota> {
        self.0.quota.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn ban_snippet(live_chat_id: &str, channel_id: &str) -> Result<serde_json::Value, Error> {
    if !is_channel_id(channel_id) {
        return Err(Error::new(
            ErrorKind::Invalid,
            "Rusterino doesn't know this person's YouTube channel.",
        ));
    }
    Ok(json!({
        "liveChatId": live_chat_id,
        "bannedUserDetails": { "channelId": channel_id },
    }))
}

/// Whether `id` looks like a channel's: `UC` and 22 more characters.
pub fn is_channel_id(id: &str) -> bool {
    id.len() == 24 && id.starts_with("UC") && id.bytes().all(is_id_byte)
}

fn is_video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(is_id_byte)
}

fn is_id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

#[derive(Deserialize)]
struct List<T> {
    #[serde(default = "Vec::new")]
    items: Vec<T>,
}

#[derive(Deserialize)]
struct Id {
    id: String,
}

#[derive(Deserialize)]
struct ChannelItem {
    id: String,
    snippet: ChannelSnippet,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelSnippet {
    #[serde(default)]
    title: String,
    custom_url: Option<String>,
    #[serde(default)]
    thumbnails: Thumbnails,
}

#[derive(Default, Deserialize)]
struct Thumbnails {
    default: Option<Thumbnail>,
}

#[derive(Deserialize)]
struct Thumbnail {
    #[serde(default)]
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VideoItem {
    id: String,
    snippet: VideoSnippet,
    live_streaming_details: Option<StreamingDetails>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VideoSnippet {
    #[serde(default)]
    channel_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamingDetails {
    active_live_chat_id: Option<String>,
}

#[derive(Deserialize)]
struct MessageItem {
    id: String,
    snippet: MessageSnippet,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageSnippet {
    author_channel_id: Option<String>,
    published_at: Option<DateTime<Utc>>,
    display_message: Option<String>,
    text_message_details: Option<TextDetails>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextDetails {
    #[serde(default)]
    message_text: String,
}

#[cfg(test)]
mod id_tests {
    use super::*;

    #[test]
    fn tells_ids_apart() {
        assert!(is_channel_id("UCuAXFkgsw1L7xaCfnd5JJOw"));
        assert!(is_video_id("dQw4w9WgXcQ"));
        for id in [
            "",
            "UC",
            "@handle",
            "UCuAXFkgsw1L7xaCfnd5JJO",
            "UCuAXFkgsw1L7xaCfnd5JJ&w",
        ] {
            assert!(!is_channel_id(id), "{id}");
        }
        for id in ["", "dQw4w9WgXc", "dQw4w9WgXc,", "dQw4w9WgXcQQ"] {
            assert!(!is_video_id(id), "{id}");
        }
    }
}
