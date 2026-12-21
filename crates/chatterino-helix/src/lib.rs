//! The Twitch Helix API client.
//!
//! Ported from `src/providers/twitch/api/Helix.cpp`, `Helix.hpp` and
//! `HelixEnums.hpp`. Each C++ method with success and failure callbacks is
//! an `async fn` here that returns `Result<T, Error>`. The C++ per-endpoint
//! error enums (`HelixBanUserError`, `HelixGetChattersError`, ...) are
//! folded into one [`ErrorKind`]; each method documents the kinds it can
//! return, and maps HTTP statuses and Twitch messages to them exactly like
//! its C++ counterpart.
//!
//! [`Helix`] is a cheap handle: clone it into tasks freely. Like the C++
//! singleton, it holds the current account's client ID and token, which
//! [`Helix::update`] replaces when the account changes.

mod error;
mod models;

use std::sync::{Arc, RwLock};
use std::time::Duration;

use reqwest::Method;
use serde::de::DeserializeOwned;

pub use error::{Error, ErrorKind};
pub use models::*;

/// Helix requests time out after 5 seconds, like `Helix::makeRequest`.
const TIMEOUT: Duration = Duration::from_secs(5);

/// `NUM_CHATTERS_TO_FETCH`: chatters asked for per page.
const NUM_CHATTERS_TO_FETCH: usize = 1000;
/// `NUM_MODERATORS_TO_FETCH_PER_REQUEST`.
const NUM_MODERATORS_TO_FETCH_PER_REQUEST: usize = 100;

const BASE_URL: &str = "https://api.twitch.tv/helix/";

#[derive(Default)]
struct Credentials {
    client_id: String,
    oauth_token: String,
}

/// A handle to the Helix API, like the C++ `IHelix`/`getHelix()`.
#[derive(Clone)]
pub struct Helix {
    http: reqwest::Client,
    base_url: Arc<str>,
    credentials: Arc<RwLock<Credentials>>,
}

impl std::fmt::Debug for Helix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Helix")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

/// What a request returned: the HTTP status and body.
struct Response {
    status: u16,
    body: String,
}

impl Response {
    fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        serde_json::from_str(&self.body).map_err(|err| Error {
            kind: ErrorKind::Unknown,
            status: Some(self.status),
            message: format!("Bad JSON response: {err}"),
        })
    }
}

/// A failed request before it is mapped to an endpoint's error kinds:
/// `status` is `None` when no HTTP response came back.
#[derive(Debug)]
struct Failure {
    status: Option<u16>,
    /// Twitch's `message`, or the network error when there is no status.
    message: String,
}

impl Failure {
    /// Maps the failure with `classify(status, message)`; a failure without
    /// a status is always `Unknown` with the network error, as in C++.
    fn into_error(self, classify: impl FnOnce(u16, &str) -> ErrorKind) -> Error {
        let kind = match self.status {
            Some(status) => classify(status, &self.message),
            None => ErrorKind::Unknown,
        };
        Error {
            kind,
            status: self.status,
            message: self.message,
        }
    }
}

fn starts_with_ci(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// The error kinds shared by endpoints that only tell "Missing scope" and
/// forward everything else: 400 and 401 forward, 403 is not authorized.
fn classify_scope_or_forward(status: u16, message: &str) -> ErrorKind {
    match status {
        400 => ErrorKind::Forwarded,
        401 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
        401 => ErrorKind::Forwarded,
        403 => ErrorKind::UserNotAuthorized,
        429 => ErrorKind::Ratelimited,
        _ => ErrorKind::Unknown,
    }
}

/// The 401 handling shared by the moderator and VIP endpoints: missing
/// scope, "incorrect user authorization" (and, for VIPs, "the id in
/// broadcaster_id must match the user id") mean not authorized, the rest
/// is forwarded.
fn classify_401(message: &str, broadcaster_mismatch: bool) -> ErrorKind {
    if starts_with_ci(message, "Missing scope") {
        ErrorKind::UserMissingScope
    } else if message.eq_ignore_ascii_case("incorrect user authorization")
        || (broadcaster_mismatch
            && starts_with_ci(message, "the id in broadcaster_id must match the user id"))
    {
        ErrorKind::UserNotAuthorized
    } else {
        ErrorKind::Forwarded
    }
}

impl Helix {
    /// A client for the real Helix API (or `CHATTERINO_MIRROR`'s copy of
    /// it), with no account yet.
    pub fn new(http: reqwest::Client) -> Self {
        Self::with_base_url(http, &chatterino_providers::resolve_url(BASE_URL))
    }

    /// A client for a Helix-compatible server at `base_url`, for tests.
    pub fn with_base_url(http: reqwest::Client, base_url: &str) -> Self {
        let mut base = base_url.to_owned();
        if !base.ends_with('/') {
            base.push('/');
        }
        Self {
            http,
            base_url: base.into(),
            credentials: Arc::default(),
        }
    }

    /// Sets the account requests are made as (`Helix::update`). An `oauth:`
    /// prefix on the token is ignored.
    pub fn update(&self, client_id: &str, oauth_token: &str) {
        let mut creds = self.credentials.write().unwrap_or_else(|e| e.into_inner());
        creds.client_id = client_id.to_owned();
        creds.oauth_token = oauth_token.trim().trim_start_matches("oauth:").to_owned();
    }

    /// Whether a token is set; most endpoints need one.
    pub fn has_credentials(&self) -> bool {
        let creds = self.credentials.read().unwrap_or_else(|e| e.into_inner());
        !creds.oauth_token.is_empty()
    }

    /// `Helix::makeRequest`: the URL, a 5 second timeout and the account's
    /// `Client-ID` and bearer token.
    fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
    ) -> reqwest::RequestBuilder {
        debug_assert!(!path.starts_with('/'));
        let (client_id, token) = {
            let creds = self.credentials.read().unwrap_or_else(|e| e.into_inner());
            if creds.client_id.is_empty() {
                tracing::debug!("Helix request {path} without a client ID");
            }
            if creds.oauth_token.is_empty() {
                tracing::debug!("Helix request {path} without an OAuth token");
            }
            (creds.client_id.clone(), creds.oauth_token.clone())
        };
        let url = format!("{}{path}", self.base_url);
        let mut builder = self
            .http
            .request(method, url)
            .timeout(TIMEOUT)
            .header("Accept", "application/json")
            .header("Client-ID", client_id)
            .header("Authorization", format!("Bearer {token}"));
        if !query.is_empty() {
            builder = builder.query(query);
        }
        builder
    }

    /// Sends a request; a 2xx status is success, anything else a
    /// [`Failure`] carrying Twitch's `message`.
    async fn send(&self, builder: reqwest::RequestBuilder) -> Result<Response, Failure> {
        let response = builder.send().await.map_err(|err| Failure {
            status: None,
            message: err.to_string(),
        })?;
        let status = response.status().as_u16();
        let body = response.text().await.map_err(|err| Failure {
            status: Some(status),
            message: err.to_string(),
        })?;
        if (200..300).contains(&status) {
            return Ok(Response { status, body });
        }
        let message = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("message")?.as_str().map(str::to_owned))
            .unwrap_or_default();
        Err(Failure {
            status: Some(status),
            message,
        })
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Response, Failure> {
        self.send(self.request(Method::GET, path, query)).await
    }

    // ---------------------------------------------------------------- users

    /// `Helix::fetchUsers`: users by ID and/or login.
    /// <https://dev.twitch.tv/docs/api/reference#get-users>
    pub async fn fetch_users(&self, ids: &[&str], logins: &[&str]) -> Result<Vec<User>, Error> {
        let query: Vec<_> = ids
            .iter()
            .map(|id| ("id", *id))
            .chain(logins.iter().map(|login| ("login", *login)))
            .collect();
        let response = self
            .get("users", &query)
            .await
            .map_err(|f| f.into_error(|_, _| ErrorKind::Unknown))?;
        Ok(response.json::<Data<User>>()?.data)
    }

    /// `Helix::getUserByName`. A user that doesn't exist is an `Unknown`
    /// error, as the C++ calls its failure callback.
    pub async fn get_user_by_name(&self, login: &str) -> Result<User, Error> {
        first_or_not_found(self.fetch_users(&[], &[login]).await?)
    }

    /// `Helix::getUserById`.
    pub async fn get_user_by_id(&self, id: &str) -> Result<User, Error> {
        first_or_not_found(self.fetch_users(&[id], &[]).await?)
    }

    /// `Helix::loadBlocks`: the accounts's blocked users, at most 1000.
    /// <https://dev.twitch.tv/docs/api/reference#get-user-block-list>
    ///
    /// Errors: `UserMissingScope`, `UserNotAuthorized`, `Forwarded`, `Unknown`.
    pub async fn get_user_blocks(&self, user_id: &str) -> Result<Vec<Block>, Error> {
        const BLOCK_LIMIT: usize = 1000;
        let mut result = Vec::new();
        let mut cursor = String::new();
        loop {
            let mut query = vec![("broadcaster_id", user_id), ("first", "100")];
            if !cursor.is_empty() {
                query.push(("after", cursor.as_str()));
            }
            let response = self
                .get("users/blocks", &query)
                .await
                .map_err(|f| f.into_error(classify_list_error))?;
            let page: Page<Block> = response.json()?;
            if page.data.is_empty() {
                return Ok(result);
            }
            result.extend(page.data);
            cursor = page.pagination.cursor.unwrap_or_default();
            if cursor.is_empty() || result.len() >= BLOCK_LIMIT {
                return Ok(result);
            }
        }
    }

    /// `Helix::getUserEmotes`: every emote the user can use, all pages.
    /// <https://dev.twitch.tv/docs/api/reference#get-user-emotes>
    ///
    /// Errors: `UserMissingScope`, `Forwarded`, `Unknown`.
    pub async fn get_user_emotes(&self, user_id: &str) -> Result<Vec<UserEmote>, Error> {
        let mut result = Vec::new();
        let mut cursor = String::new();
        loop {
            let mut query = vec![("user_id", user_id)];
            if !cursor.is_empty() {
                query.push(("after", cursor.as_str()));
            }
            let response = self.get("chat/emotes/user", &query).await.map_err(|f| {
                f.into_error(|status, message| match status {
                    401 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
                    _ => ErrorKind::Forwarded,
                })
            })?;
            let page: Page<UserEmote> = response.json()?;
            let empty = page.data.is_empty();
            result.extend(page.data);
            cursor = page.pagination.cursor.unwrap_or_default();
            if empty || cursor.is_empty() {
                return Ok(result);
            }
        }
    }

    /// `Helix::getFollowedChannel`: whether `user_id` follows
    /// `broadcaster_id`.
    /// <https://dev.twitch.tv/docs/api/reference#get-followed-channels>
    ///
    /// Errors forward Twitch's message.
    pub async fn get_followed_channel(
        &self,
        user_id: &str,
        broadcaster_id: &str,
    ) -> Result<bool, Error> {
        let response = self
            .get(
                "channels/followed",
                &[("user_id", user_id), ("broadcaster_id", broadcaster_id)],
            )
            .await
            .map_err(|f| f.into_error(|_, _| ErrorKind::Forwarded))?;
        let data: Data<serde_json::Value> = response.json()?;
        Ok(data.data.first().is_some_and(serde_json::Value::is_object))
    }

    /// `Helix::getChannelEmotes`: a channel's sub, bits and follower emotes.
    /// <https://dev.twitch.tv/docs/api/reference#get-channel-emotes>
    pub async fn get_channel_emotes(&self, broadcaster_id: &str) -> Result<Vec<UserEmote>, Error> {
        let response = self
            .get("chat/emotes", &[("broadcaster_id", broadcaster_id)])
            .await
            .map_err(|f| f.into_error(|_, _| ErrorKind::Unknown))?;
        Ok(response.json::<Data<UserEmote>>()?.data)
    }

    /// `Helix::blockUser`. The C++ reports any failure the same way.
    /// <https://dev.twitch.tv/docs/api/reference#block-user>
    pub async fn block_user(&self, target_user_id: &str) -> Result<(), Error> {
        self.send(self.request(
            Method::PUT,
            "users/blocks",
            &[("target_user_id", target_user_id)],
        ))
        .await
        .map_err(|f| f.into_error(|_, _| ErrorKind::Unknown))?;
        Ok(())
    }

    /// `Helix::unblockUser`.
    /// <https://dev.twitch.tv/docs/api/reference#unblock-user>
    pub async fn unblock_user(&self, target_user_id: &str) -> Result<(), Error> {
        self.send(self.request(
            Method::DELETE,
            "users/blocks",
            &[("target_user_id", target_user_id)],
        ))
        .await
        .map_err(|f| f.into_error(|_, _| ErrorKind::Unknown))?;
        Ok(())
    }

    /// `Helix::sendWhisper`.
    /// <https://dev.twitch.tv/docs/api/reference#send-whisper>
    ///
    /// Errors: `WhisperSelf`, `NoVerifiedPhone`, `RecipientBlockedUser`,
    /// `UserMissingScope`, `UserNotAuthorized`, `Ratelimited`, `Forwarded`,
    /// `Unknown`.
    pub async fn send_whisper(
        &self,
        from_user_id: &str,
        to_user_id: &str,
        message: &str,
    ) -> Result<(), Error> {
        let response = self
            .send(
                self.request(
                    Method::POST,
                    "whispers",
                    &[("from_user_id", from_user_id), ("to_user_id", to_user_id)],
                )
                .json(&serde_json::json!({ "message": message })),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 if starts_with_ci(message, "A user cannot whisper themself") => {
                        ErrorKind::WhisperSelf
                    }
                    400 => ErrorKind::Forwarded,
                    401 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
                    401 if starts_with_ci(
                        message,
                        "the sender does not have a verified phone number",
                    ) =>
                    {
                        ErrorKind::NoVerifiedPhone
                    }
                    401 | 404 => ErrorKind::Forwarded,
                    403 if starts_with_ci(
                        message,
                        "The recipient's settings prevent this sender from whispering them",
                    ) =>
                    {
                        ErrorKind::RecipientBlockedUser
                    }
                    403 => ErrorKind::UserNotAuthorized,
                    429 => ErrorKind::Ratelimited,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("sending a whisper", response.status, 204);
        Ok(())
    }

    /// `Helix::updateUserChatColor`.
    /// <https://dev.twitch.tv/docs/api/reference#update-user-chat-color>
    ///
    /// Errors: `InvalidColor`, `UserMissingScope`, `Forwarded`, `Unknown`.
    pub async fn update_user_chat_color(&self, user_id: &str, color: &str) -> Result<(), Error> {
        let response = self
            .send(
                self.request(Method::PUT, "chat/color", &[])
                    .json(&serde_json::json!({ "user_id": user_id, "color": color })),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 if starts_with_ci(message, "invalid color") => ErrorKind::InvalidColor,
                    400 => ErrorKind::Forwarded,
                    401 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
                    401 => ErrorKind::Forwarded,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("updating the chat color", response.status, 204);
        Ok(())
    }

    /// `Helix::getChannelFollowers`: the follower count, and when `user_id`
    /// is given, whether and since when that user follows.
    /// <https://dev.twitch.tv/docs/api/reference/#get-channel-followers>
    ///
    /// Errors forward Twitch's message (`Forwarded`), or "Unknown error".
    pub async fn get_channel_followers(
        &self,
        broadcaster_id: &str,
        user_id: Option<&str>,
    ) -> Result<ChannelFollowers, Error> {
        debug_assert!(!broadcaster_id.is_empty());
        let mut query = vec![("broadcaster_id", broadcaster_id)];
        if let Some(user) = user_id.filter(|u| !u.is_empty()) {
            query.push(("user_id", user));
        }
        let response = self.get("channels/followers", &query).await.map_err(|f| {
            let mut err = f.into_error(|_, _| ErrorKind::Forwarded);
            if err.message.is_empty() {
                err.kind = ErrorKind::Unknown;
                err.message = "Unknown error".to_owned();
            }
            err
        })?;
        let page: FollowersPage = response.json()?;
        Ok(ChannelFollowers {
            total: page.total,
            specified_follower: user_id
                .filter(|u| !u.is_empty())
                .and_then(|_| page.data.into_iter().next()),
        })
    }

    // -------------------------------------------------------------- streams

    /// `Helix::fetchStreams`: the live streams among these users. A 401 is
    /// `UserNotAuthorized`, which the app treats as an expired login, like
    /// the C++ `loginExpired` signal.
    /// <https://dev.twitch.tv/docs/api/reference#get-streams>
    pub async fn fetch_streams(
        &self,
        user_ids: &[&str],
        user_logins: &[&str],
    ) -> Result<Vec<Stream>, Error> {
        let query: Vec<_> = user_ids
            .iter()
            .map(|id| ("user_id", *id))
            .chain(user_logins.iter().map(|login| ("user_login", *login)))
            .collect();
        let response = self
            .get("streams", &query)
            .await
            .map_err(|f| f.into_error(login_expired_or_unknown))?;
        Ok(response.json::<Data<Stream>>()?.data)
    }

    /// `Helix::getStreamById`: `Some` if the user is live.
    pub async fn get_stream_by_id(&self, user_id: &str) -> Result<Option<Stream>, Error> {
        Ok(self
            .fetch_streams(&[user_id], &[])
            .await?
            .into_iter()
            .next())
    }

    /// `Helix::getStreamByName`: `Some` if the user is live.
    pub async fn get_stream_by_name(&self, login: &str) -> Result<Option<Stream>, Error> {
        Ok(self.fetch_streams(&[], &[login]).await?.into_iter().next())
    }

    /// `Helix::getFollowedChannels`: every channel `user_id` follows,
    /// following the cursor through all pages (100 per page).
    /// <https://dev.twitch.tv/docs/api/reference/#get-followed-channels>
    ///
    /// Errors forward Twitch's message (`Forwarded`), or "Unknown error".
    pub async fn get_followed_channels(
        &self,
        user_id: &str,
    ) -> Result<Vec<FollowedChannel>, Error> {
        self.get_all_pages("channels/followed", user_id).await
    }

    /// `Helix::getFollowedStreams`: the live streams among the channels
    /// `user_id` follows, through all pages.
    /// <https://dev.twitch.tv/docs/api/reference/#get-followed-streams>
    pub async fn get_followed_streams(&self, user_id: &str) -> Result<Vec<Stream>, Error> {
        self.get_all_pages("streams/followed", user_id).await
    }

    /// `Helix::paginate` with `user_id` and `first=100`.
    async fn get_all_pages<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        user_id: &str,
    ) -> Result<Vec<T>, Error> {
        let mut all = Vec::new();
        let mut cursor = String::new();
        loop {
            let mut query = vec![("user_id", user_id), ("first", "100")];
            if !cursor.is_empty() {
                query.push(("after", cursor.as_str()));
            }
            let response = self.get(path, &query).await.map_err(|f| {
                let mut err = f.into_error(|_, _| ErrorKind::Forwarded);
                if err.message.is_empty() {
                    err.kind = ErrorKind::Unknown;
                    err.message = "Unknown error".to_owned();
                }
                err
            })?;
            let page: Page<T> = response.json()?;
            all.extend(page.data);
            cursor = page.pagination.cursor.unwrap_or_default();
            if cursor.is_empty() {
                return Ok(all);
            }
        }
    }

    // ---------------------------------------------------------------- games

    /// `Helix::fetchGames`: games (categories) by ID and/or name.
    /// <https://dev.twitch.tv/docs/api/reference#get-games>
    pub async fn fetch_games(&self, ids: &[&str], names: &[&str]) -> Result<Vec<Game>, Error> {
        debug_assert!(ids.len() + names.len() > 0);
        let query: Vec<_> = ids
            .iter()
            .map(|id| ("id", *id))
            .chain(names.iter().map(|name| ("name", *name)))
            .collect();
        let response = self
            .get("games", &query)
            .await
            .map_err(|f| f.into_error(|_, _| ErrorKind::Unknown))?;
        Ok(response.json::<Data<Game>>()?.data)
    }

    /// `Helix::searchGames`.
    /// <https://dev.twitch.tv/docs/api/reference#search-categories>
    pub async fn search_games(&self, query: &str) -> Result<Vec<Game>, Error> {
        let response = self
            .get("search/categories", &[("query", query)])
            .await
            .map_err(|f| f.into_error(|_, _| ErrorKind::Unknown))?;
        Ok(response.json::<Data<Game>>()?.data)
    }

    /// `Helix::getGameById`.
    pub async fn get_game_by_id(&self, id: &str) -> Result<Game, Error> {
        first_or_not_found(self.fetch_games(&[id], &[]).await?)
    }

    // ------------------------------------------------------------- channels

    /// `Helix::fetchChannels`: channel information (title, game, language).
    /// <https://dev.twitch.tv/docs/api/reference#get-channel-information>
    pub async fn fetch_channels(
        &self,
        broadcaster_ids: &[&str],
    ) -> Result<Vec<ChannelInfo>, Error> {
        let query: Vec<_> = broadcaster_ids
            .iter()
            .map(|id| ("broadcaster_id", *id))
            .collect();
        let response = self
            .get("channels", &query)
            .await
            .map_err(|f| f.into_error(login_expired_or_unknown))?;
        Ok(response.json::<Data<ChannelInfo>>()?.data)
    }

    /// `Helix::getChannel`.
    pub async fn get_channel(&self, broadcaster_id: &str) -> Result<ChannelInfo, Error> {
        let response = self
            .get("channels", &[("broadcaster_id", broadcaster_id)])
            .await
            .map_err(|f| f.into_error(|_, _| ErrorKind::Unknown))?;
        first_or_not_found(response.json::<Data<ChannelInfo>>()?.data)
    }

    // ----------------------------------------------------- chatters and mods

    /// `Helix::getChatters`: follows the cursor until `max_chatters` logins
    /// are collected or there are no more pages.
    /// <https://dev.twitch.tv/docs/api/reference#get-chatters>
    ///
    /// Errors: `UserMissingScope`, `UserNotAuthorized`, `Forwarded`, `Unknown`.
    pub async fn get_chatters(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        max_chatters: usize,
    ) -> Result<Chatters, Error> {
        let mut result = Chatters::default();
        let first = NUM_CHATTERS_TO_FETCH.to_string();
        let mut cursor = String::new();
        loop {
            let mut query = vec![
                ("broadcaster_id", broadcaster_id),
                ("moderator_id", moderator_id),
                ("first", first.as_str()),
            ];
            if !cursor.is_empty() {
                query.push(("after", cursor.as_str()));
            }
            let response = self
                .get("chat/chatters", &query)
                .await
                .map_err(|f| f.into_error(classify_list_error))?;
            let page: ChattersPage = response.json()?;
            result
                .chatters
                .extend(page.data.into_iter().map(|c| c.user_login));
            result.total = page.total;
            cursor = page.pagination.cursor.unwrap_or_default();
            if cursor.is_empty() || result.chatters.len() >= max_chatters {
                return Ok(result);
            }
        }
    }

    /// `Helix::getCheermotes`: the cheermote sets of a channel (global
    /// ones included).
    /// <https://dev.twitch.tv/docs/api/reference#get-cheermotes>
    pub async fn get_cheermotes(&self, broadcaster_id: &str) -> Result<Vec<CheermoteSet>, Error> {
        let response = self
            .get("bits/cheermotes", &[("broadcaster_id", broadcaster_id)])
            .await
            .map_err(|f| f.into_error(|_, _| ErrorKind::Unknown))?;
        Ok(response.json::<Data<CheermoteSet>>()?.data)
    }

    /// `Helix::getModerators`: follows the cursor until `max_moderators` are
    /// collected or there are no more pages.
    /// <https://dev.twitch.tv/docs/api/reference#get-moderators>
    ///
    /// Errors: `UserMissingScope`, `UserNotAuthorized`, `Forwarded`, `Unknown`.
    pub async fn get_moderators(
        &self,
        broadcaster_id: &str,
        max_moderators: usize,
    ) -> Result<Vec<ChannelUser>, Error> {
        let mut result = Vec::new();
        let first = NUM_MODERATORS_TO_FETCH_PER_REQUEST.to_string();
        let mut cursor = String::new();
        loop {
            let mut query = vec![
                ("broadcaster_id", broadcaster_id),
                ("first", first.as_str()),
            ];
            if !cursor.is_empty() {
                query.push(("after", cursor.as_str()));
            }
            let response = self
                .get("moderation/moderators", &query)
                .await
                .map_err(|f| f.into_error(classify_list_error))?;
            let page: Page<ChannelUser> = response.json()?;
            result.extend(page.data);
            cursor = page.pagination.cursor.unwrap_or_default();
            if cursor.is_empty() || result.len() >= max_moderators {
                return Ok(result);
            }
        }
    }

    /// `Helix::getChannelVIPs`: the first 100 VIPs (Twitch's maximum).
    /// <https://dev.twitch.tv/docs/api/reference#get-vips>
    ///
    /// Errors: `UserMissingScope`, `UserNotBroadcaster`, `UserNotAuthorized`,
    /// `Ratelimited`, `Forwarded`, `Unknown`.
    pub async fn get_channel_vips(&self, broadcaster_id: &str) -> Result<Vec<ChannelUser>, Error> {
        let response = self
            .send(
                self.request(
                    Method::GET,
                    "channels/vips",
                    &[("broadcaster_id", broadcaster_id), ("first", "100")],
                )
                .header("Content-Type", "application/json"),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    401 if message.eq_ignore_ascii_case(
                        "The ID in broadcaster_id must match the user ID found in the request's OAuth token.",
                    ) =>
                    {
                        ErrorKind::UserNotBroadcaster
                    }
                    _ => classify_scope_or_forward(status, message),
                })
            })?;
        Ok(response.json::<Data<ChannelUser>>()?.data)
    }

    // ----------------------------------------------------------- moderation

    /// `Helix::banUser`: bans `user_id`, or times them out when `duration`
    /// (seconds) is given.
    /// <https://dev.twitch.tv/docs/api/reference#ban-user>
    ///
    /// Errors: `TargetBanned`, `CannotBanUser`, `ConflictingOperation`,
    /// `UserMissingScope`, `UserNotAuthorized`, `Ratelimited`, `Forwarded`,
    /// `Unknown`.
    pub async fn ban_user(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        user_id: &str,
        duration: Option<u32>,
        reason: &str,
    ) -> Result<(), Error> {
        let mut data = serde_json::json!({ "reason": reason, "user_id": user_id });
        if let Some(duration) = duration {
            data["duration"] = duration.into();
        }
        let response = self
            .send(
                self.request(
                    Method::POST,
                    "moderation/bans",
                    &[
                        ("broadcaster_id", broadcaster_id),
                        ("moderator_id", moderator_id),
                    ],
                )
                .json(&serde_json::json!({ "data": data })),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 if starts_with_ci(
                        message,
                        "The user specified in the user_id field is already banned",
                    ) =>
                    {
                        ErrorKind::TargetBanned
                    }
                    400 if starts_with_ci(
                        message,
                        "The user specified in the user_id field may not be banned",
                    ) =>
                    {
                        ErrorKind::CannotBanUser
                    }
                    409 => ErrorKind::ConflictingOperation,
                    _ => classify_scope_or_forward(status, message),
                })
            })?;
        warn_unexpected_status("banning a user", response.status, 200);
        Ok(())
    }

    /// `Helix::unbanUser`: unbans or untimes-out a user.
    /// <https://dev.twitch.tv/docs/api/reference#unban-user>
    ///
    /// Errors: `TargetNotBanned`, `ConflictingOperation`, `UserMissingScope`,
    /// `UserNotAuthorized`, `Ratelimited`, `Forwarded`, `Unknown`.
    pub async fn unban_user(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        user_id: &str,
    ) -> Result<(), Error> {
        let response = self
            .send(self.request(
                Method::DELETE,
                "moderation/bans",
                &[
                    ("broadcaster_id", broadcaster_id),
                    ("moderator_id", moderator_id),
                    ("user_id", user_id),
                ],
            ))
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 if starts_with_ci(
                        message,
                        "The user in the user_id query parameter is not banned",
                    ) =>
                    {
                        ErrorKind::TargetNotBanned
                    }
                    409 => ErrorKind::ConflictingOperation,
                    401 if message.eq_ignore_ascii_case("incorrect user authorization")
                        || starts_with_ci(
                            message,
                            "the id in broadcaster_id must match the user id",
                        ) =>
                    {
                        ErrorKind::UserNotAuthorized
                    }
                    _ => classify_scope_or_forward(status, message),
                })
            })?;
        warn_unexpected_status("unbanning a user", response.status, 204);
        Ok(())
    }

    /// `Helix::addChannelModerator`.
    /// <https://dev.twitch.tv/docs/api/reference#add-channel-moderator>
    ///
    /// Errors: `TargetAlreadyModded`, `TargetIsVIP`, `UserMissingScope`,
    /// `UserNotAuthorized`, `Ratelimited`, `Forwarded`, `Unknown`.
    pub async fn add_channel_moderator(
        &self,
        broadcaster_id: &str,
        user_id: &str,
    ) -> Result<(), Error> {
        let response = self
            .send(self.request(
                Method::POST,
                "moderation/moderators",
                &[("broadcaster_id", broadcaster_id), ("user_id", user_id)],
            ))
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    401 => classify_401(message, false),
                    400 if message.eq_ignore_ascii_case("user is already a mod") => {
                        ErrorKind::TargetAlreadyModded
                    }
                    400 => ErrorKind::Forwarded,
                    422 => ErrorKind::TargetIsVIP,
                    429 => ErrorKind::Ratelimited,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("adding a moderator", response.status, 204);
        Ok(())
    }

    /// `Helix::removeChannelModerator`.
    /// <https://dev.twitch.tv/docs/api/reference#remove-channel-moderator>
    ///
    /// Errors: `TargetNotModded`, `UserMissingScope`, `UserNotAuthorized`,
    /// `Ratelimited`, `Forwarded`, `Unknown`.
    pub async fn remove_channel_moderator(
        &self,
        broadcaster_id: &str,
        user_id: &str,
    ) -> Result<(), Error> {
        let response = self
            .send(self.request(
                Method::DELETE,
                "moderation/moderators",
                &[("broadcaster_id", broadcaster_id), ("user_id", user_id)],
            ))
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 if message.eq_ignore_ascii_case("user is not a mod") => {
                        ErrorKind::TargetNotModded
                    }
                    400 => ErrorKind::Forwarded,
                    401 => classify_401(message, false),
                    429 => ErrorKind::Ratelimited,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("unmodding user", response.status, 204);
        Ok(())
    }

    /// `Helix::addChannelVIP`.
    /// <https://dev.twitch.tv/docs/api/reference#add-channel-vip>
    ///
    /// Errors: `UserMissingScope`, `UserNotAuthorized`, `Ratelimited`,
    /// `Forwarded`, `Unknown`.
    pub async fn add_channel_vip(&self, broadcaster_id: &str, user_id: &str) -> Result<(), Error> {
        let response = self
            .send(self.request(
                Method::POST,
                "channels/vips",
                &[("broadcaster_id", broadcaster_id), ("user_id", user_id)],
            ))
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 | 409 | 422 | 425 => ErrorKind::Forwarded,
                    401 => classify_401(message, true),
                    429 => ErrorKind::Ratelimited,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("adding channel VIP", response.status, 204);
        Ok(())
    }

    /// `Helix::removeChannelVIP`.
    /// <https://dev.twitch.tv/docs/api/reference#remove-channel-vip>
    ///
    /// Errors: `UserMissingScope`, `UserNotAuthorized`, `Ratelimited`,
    /// `Forwarded`, `Unknown`.
    pub async fn remove_channel_vip(
        &self,
        broadcaster_id: &str,
        user_id: &str,
    ) -> Result<(), Error> {
        let response = self
            .send(self.request(
                Method::DELETE,
                "channels/vips",
                &[("broadcaster_id", broadcaster_id), ("user_id", user_id)],
            ))
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 | 409 | 422 => ErrorKind::Forwarded,
                    401 => classify_401(message, true),
                    429 => ErrorKind::Ratelimited,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("removing channel VIP", response.status, 204);
        Ok(())
    }

    /// `Helix::deleteChatMessages`: deletes one message, or clears the chat
    /// when `message_id` is `None` (`/clear`).
    /// <https://dev.twitch.tv/docs/api/reference#delete-chat-messages>
    ///
    /// Errors: `MessageUnavailable` (404), `UserMissingScope`, `Forwarded`,
    /// `Unknown`.
    pub async fn delete_chat_messages(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        message_id: Option<&str>,
    ) -> Result<(), Error> {
        let mut query = vec![
            ("broadcaster_id", broadcaster_id),
            ("moderator_id", moderator_id),
        ];
        if let Some(id) = message_id.filter(|id| !id.is_empty()) {
            query.push(("message_id", id));
        }
        let response = self
            .send(self.request(Method::DELETE, "moderation/chat", &query))
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    404 => ErrorKind::MessageUnavailable,
                    400 | 403 => ErrorKind::Forwarded,
                    401 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
                    401 => ErrorKind::Forwarded,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("deleting chat messages", response.status, 204);
        Ok(())
    }

    /// `Helix::warnUser`: warns `user_id`; `reason` is required.
    /// <https://dev.twitch.tv/docs/api/reference#warn-chat-user>
    ///
    /// Errors: `CannotWarnUser`, `ConflictingOperation`, `UserMissingScope`,
    /// `UserNotAuthorized`, `Ratelimited`, `Forwarded`, `Unknown`.
    pub async fn warn_user(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        user_id: &str,
        reason: &str,
    ) -> Result<(), Error> {
        let response = self
            .send(
                self.request(
                    Method::POST,
                    "moderation/warnings",
                    &[
                        ("broadcaster_id", broadcaster_id),
                        ("moderator_id", moderator_id),
                    ],
                )
                .json(&serde_json::json!({
                    "data": { "reason": reason, "user_id": user_id }
                })),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 if starts_with_ci(
                        message,
                        "The user specified in the user_id field may not be warned",
                    ) =>
                    {
                        ErrorKind::CannotWarnUser
                    }
                    409 => ErrorKind::ConflictingOperation,
                    _ => classify_scope_or_forward(status, message),
                })
            })?;
        warn_unexpected_status("warning a user", response.status, 200);
        Ok(())
    }

    /// `Helix::updateChatSettings`: patches the room's chat settings with
    /// `payload` (`emote_mode`, `slow_mode`, ...).
    /// <https://dev.twitch.tv/docs/api/reference#update-chat-settings>
    ///
    /// Errors: `OutOfRange`, `UserMissingScope`, `UserNotAuthorized`,
    /// `Ratelimited`, `Forwarded`, `Unknown`.
    pub async fn update_chat_settings(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        payload: &serde_json::Value,
    ) -> Result<(), Error> {
        let response = self
            .send(
                self.request(
                    Method::PATCH,
                    "chat/settings",
                    &[
                        ("broadcaster_id", broadcaster_id),
                        ("moderator_id", moderator_id),
                    ],
                )
                .json(payload),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 if message.contains("must be in the range") => ErrorKind::OutOfRange,
                    400 | 409 | 422 | 425 => ErrorKind::Forwarded,
                    401 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
                    401 => ErrorKind::Forwarded,
                    403 => ErrorKind::UserNotAuthorized,
                    429 => ErrorKind::Ratelimited,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("updating chat settings", response.status, 200);
        Ok(())
    }

    /// `Helix::updateEmoteMode`.
    pub async fn update_emote_mode(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        on: bool,
    ) -> Result<(), Error> {
        let payload = serde_json::json!({ "emote_mode": on });
        self.update_chat_settings(broadcaster_id, moderator_id, &payload)
            .await
    }

    /// `Helix::updateFollowerMode`: `Some(minutes)` turns it on.
    pub async fn update_follower_mode(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        minutes: Option<i64>,
    ) -> Result<(), Error> {
        let mut payload = serde_json::json!({ "follower_mode": minutes.is_some() });
        if let Some(minutes) = minutes {
            payload["follower_mode_duration"] = minutes.into();
        }
        self.update_chat_settings(broadcaster_id, moderator_id, &payload)
            .await
    }

    /// `Helix::updateSlowMode`: `Some(seconds)` turns it on.
    pub async fn update_slow_mode(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        seconds: Option<i64>,
    ) -> Result<(), Error> {
        let mut payload = serde_json::json!({ "slow_mode": seconds.is_some() });
        if let Some(seconds) = seconds {
            payload["slow_mode_wait_time"] = seconds.into();
        }
        self.update_chat_settings(broadcaster_id, moderator_id, &payload)
            .await
    }

    /// `Helix::updateSubscriberMode`.
    pub async fn update_subscriber_mode(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        on: bool,
    ) -> Result<(), Error> {
        let payload = serde_json::json!({ "subscriber_mode": on });
        self.update_chat_settings(broadcaster_id, moderator_id, &payload)
            .await
    }

    /// `Helix::updateUniqueChatMode`.
    pub async fn update_unique_chat_mode(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        on: bool,
    ) -> Result<(), Error> {
        let payload = serde_json::json!({ "unique_chat_mode": on });
        self.update_chat_settings(broadcaster_id, moderator_id, &payload)
            .await
    }

    /// `Helix::addSuspiciousUser`: marks `user_id` as monitored, or
    /// restricted when `restricted`.
    /// <https://dev.twitch.tv/docs/api/reference#add-suspicious-status-to-chat-user>
    ///
    /// Errors: always `Forwarded` with Twitch's message (or the HTTP
    /// error), or `Unknown` with the network error, like the C++ string
    /// callback.
    pub async fn add_suspicious_user(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        user_id: &str,
        restricted: bool,
    ) -> Result<(), Error> {
        let status = if restricted {
            "RESTRICTED"
        } else {
            "ACTIVE_MONITORING"
        };
        let response = self
            .send(
                self.request(
                    Method::POST,
                    "moderation/suspicious_users",
                    &[
                        ("broadcaster_id", broadcaster_id),
                        ("moderator_id", moderator_id),
                    ],
                )
                .json(&serde_json::json!({ "user_id": user_id, "status": status })),
            )
            .await
            .map_err(forwarded_or_status)?;
        warn_unexpected_status("treating a suspicious user", response.status, 200);
        Ok(())
    }

    /// `Helix::removeSuspiciousUser`: removes a user's monitored or
    /// restricted status. Errors like [`Self::add_suspicious_user`].
    /// <https://dev.twitch.tv/docs/api/reference#remove-suspicious-status-from-chat-user>
    pub async fn remove_suspicious_user(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        user_id: &str,
    ) -> Result<(), Error> {
        let response = self
            .send(self.request(
                Method::DELETE,
                "moderation/suspicious_users",
                &[
                    ("broadcaster_id", broadcaster_id),
                    ("moderator_id", moderator_id),
                    ("user_id", user_id),
                ],
            ))
            .await
            .map_err(forwarded_or_status)?;
        warn_unexpected_status("un-treating a suspicious user", response.status, 200);
        Ok(())
    }

    /// `Helix::updateShieldMode`: turns shield mode on or off; returns
    /// whether it is now active.
    /// <https://dev.twitch.tv/docs/api/reference#update-shield-mode-status>
    ///
    /// Errors: `UserMissingScope`, `MissingPermission`, `Forwarded`,
    /// `Unknown`.
    pub async fn update_shield_mode(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        active: bool,
    ) -> Result<bool, Error> {
        let response = self
            .send(
                self.request(
                    Method::PUT,
                    "moderation/shield_mode",
                    &[
                        ("broadcaster_id", broadcaster_id),
                        ("moderator_id", moderator_id),
                    ],
                )
                .json(&serde_json::json!({ "is_active": active })),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
                    400 | 401 => ErrorKind::Forwarded,
                    403 if starts_with_ci(message, "Requester does not have permissions") => {
                        ErrorKind::MissingPermission
                    }
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("updating shield mode", response.status, 200);
        let body: Data<ShieldModeStatus> = response.json()?;
        Ok(body.data.first().is_some_and(|s| s.is_active))
    }

    /// `Helix::sendChatAnnouncement`. `color` is `primary`, `blue`,
    /// `green`, `orange` or `purple`.
    /// <https://dev.twitch.tv/docs/api/reference#send-chat-announcement>
    ///
    /// Errors: `UserMissingScope`, `Forwarded`, `Unknown`.
    pub async fn send_chat_announcement(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        message: &str,
        color: &str,
    ) -> Result<(), Error> {
        let response = self
            .send(
                self.request(
                    Method::POST,
                    "chat/announcements",
                    &[
                        ("broadcaster_id", broadcaster_id),
                        ("moderator_id", moderator_id),
                    ],
                )
                .json(&serde_json::json!({ "message": message, "color": color })),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 | 403 => ErrorKind::Forwarded,
                    401 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
                    401 => ErrorKind::Forwarded,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("sending an announcement", response.status, 204);
        Ok(())
    }

    /// `Helix::startRaid`.
    /// <https://dev.twitch.tv/docs/api/reference#start-a-raid>
    ///
    /// Errors: `CantRaidYourself`, `UserMissingScope`, `UserNotAuthorized`,
    /// `Ratelimited`, `Forwarded`, `Unknown`.
    pub async fn start_raid(&self, from_id: &str, to_id: &str) -> Result<(), Error> {
        self.send(self.request(
            Method::POST,
            "raids",
            &[
                ("from_broadcaster_id", from_id),
                ("to_broadcaster_id", to_id),
            ],
        ))
        .await
        .map_err(|f| {
            f.into_error(|status, message| match status {
                400 if message.eq_ignore_ascii_case(
                    "The IDs in from_broadcaster_id and to_broadcaster_id cannot be the same.",
                ) =>
                {
                    ErrorKind::CantRaidYourself
                }
                400 | 409 => ErrorKind::Forwarded,
                401 => classify_401_broadcaster(message),
                429 => ErrorKind::Ratelimited,
                _ => ErrorKind::Unknown,
            })
        })?;
        Ok(())
    }

    /// `Helix::cancelRaid`.
    /// <https://dev.twitch.tv/docs/api/reference#cancel-a-raid>
    ///
    /// Errors: `NoRaidPending`, `UserMissingScope`, `UserNotAuthorized`,
    /// `Ratelimited`, `Forwarded`, `Unknown`.
    pub async fn cancel_raid(&self, broadcaster_id: &str) -> Result<(), Error> {
        let response = self
            .send(self.request(
                Method::DELETE,
                "raids",
                &[("broadcaster_id", broadcaster_id)],
            ))
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    401 => classify_401_broadcaster(message),
                    404 => ErrorKind::NoRaidPending,
                    429 => ErrorKind::Ratelimited,
                    _ => ErrorKind::Unknown,
                })
            })?;
        warn_unexpected_status("canceling a raid", response.status, 204);
        Ok(())
    }

    /// `Helix::sendShoutout`.
    /// <https://dev.twitch.tv/docs/api/reference#send-a-shoutout>
    ///
    /// Errors: `UserIsBroadcaster`, `BroadcasterNotLive`,
    /// `UserNotAuthorized`, `UserMissingScope`, `Ratelimited`, `Unknown`
    /// (with "Twitch internal server error" for an empty 500).
    pub async fn send_shoutout(
        &self,
        from_id: &str,
        to_id: &str,
        moderator_id: &str,
    ) -> Result<(), Error> {
        let response = self
            .send(
                self.request(
                    Method::POST,
                    "chat/shoutouts",
                    &[
                        ("from_broadcaster_id", from_id),
                        ("to_broadcaster_id", to_id),
                        ("moderator_id", moderator_id),
                    ],
                )
                .header("Content-Type", "application/json"),
            )
            .await
            .map_err(|f| {
                let mut error = f.into_error(|status, message| match status {
                    400 if starts_with_ci(message, "The broadcaster may not give themselves a Shoutout.") => {
                        ErrorKind::UserIsBroadcaster
                    }
                    400 if starts_with_ci(
                        message,
                        "The broadcaster is not streaming live or does not have one or more viewers.",
                    ) =>
                    {
                        ErrorKind::BroadcasterNotLive
                    }
                    400 | 403 => ErrorKind::UserNotAuthorized,
                    401 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
                    401 => ErrorKind::UserNotAuthorized,
                    429 => ErrorKind::Ratelimited,
                    _ => ErrorKind::Unknown,
                });
                if error.status == Some(500) && error.message.is_empty() {
                    error.message = "Twitch internal server error".to_owned();
                }
                error
            })?;
        warn_unexpected_status("sending a shoutout", response.status, 204);
        Ok(())
    }

    /// `Helix::startCommercial`.
    /// <https://dev.twitch.tv/docs/api/reference#start-commercial>
    ///
    /// Errors: `UserMissingScope`, `BroadcasterNotStreaming`,
    /// `MissingLengthParameter`, `TokenMustMatchBroadcaster`,
    /// `Ratelimited`, `Forwarded`, `Unknown`.
    pub async fn start_commercial(
        &self,
        broadcaster_id: &str,
        length: i32,
    ) -> Result<CommercialResponse, Error> {
        let response = self
            .send(
                self.request(Method::POST, "channels/commercial", &[])
                    .json(&serde_json::json!({
                        "broadcaster_id": broadcaster_id,
                        "length": length,
                    })),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    400 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
                    400 if message.to_lowercase().contains(
                        "to start a commercial, the broadcaster must be streaming live.",
                    ) =>
                    {
                        ErrorKind::BroadcasterNotStreaming
                    }
                    400 if starts_with_ci(message, "Missing required parameter") => {
                        ErrorKind::MissingLengthParameter
                    }
                    400 => ErrorKind::Forwarded,
                    401 if message.to_lowercase().contains(
                        "the id in broadcaster_id must match the user id found in the request's oauth token.",
                    ) =>
                    {
                        ErrorKind::TokenMustMatchBroadcaster
                    }
                    401 => ErrorKind::Forwarded,
                    429 => ErrorKind::Ratelimited,
                    _ => ErrorKind::Unknown,
                })
            })?;
        let body: Data<CommercialResponse> = response.json()?;
        body.data.into_iter().next().ok_or_else(|| Error {
            kind: ErrorKind::Unknown,
            status: Some(response.status),
            message: "Twitch didn't send any information about this error.".to_owned(),
        })
    }

    /// `Helix::createClip`.
    /// <https://dev.twitch.tv/docs/api/reference#create-clip>
    ///
    /// Errors: `ClipsUnavailable` (503), `UserNotAuthenticated` (401),
    /// `ClipsDisabled`, `ClipsRestricted`, `ClipsRestrictedCategory`,
    /// `Unknown` (also for a network error, with its text).
    pub async fn create_clip(
        &self,
        broadcaster_id: &str,
        title: &str,
        duration: Option<i32>,
    ) -> Result<Clip, Error> {
        let duration = duration.map(|d| d.to_string());
        let mut query = vec![("broadcaster_id", broadcaster_id)];
        if !title.is_empty() {
            query.push(("title", title));
        }
        if let Some(d) = &duration {
            query.push(("duration", d.as_str()));
        }
        let response = self
            .send(
                self.request(Method::POST, "clips", &query)
                    .header("Content-Type", "application/json"),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, message| match status {
                    503 => ErrorKind::ClipsUnavailable,
                    401 => ErrorKind::UserNotAuthenticated,
                    403 if message.contains("restricted for this channel") => {
                        ErrorKind::ClipsDisabled
                    }
                    403 if message.contains("User does not have permissions") => {
                        ErrorKind::ClipsRestricted
                    }
                    403 if message.contains("restricted for this category") => {
                        ErrorKind::ClipsRestrictedCategory
                    }
                    _ => ErrorKind::Unknown,
                })
            })?;
        let body: Data<Clip> = response.json()?;
        body.data.into_iter().next().ok_or_else(|| Error {
            kind: ErrorKind::Unknown,
            status: Some(response.status),
            message: "No clip was created".to_owned(),
        })
    }

    /// `Helix::createStreamMarker`: `description` is left out when empty.
    /// <https://dev.twitch.tv/docs/api/reference#create-stream-marker>
    ///
    /// Errors: `UserNotAuthorized` (403), `UserNotAuthenticated` (401),
    /// `Unknown`.
    pub async fn create_stream_marker(
        &self,
        broadcaster_id: &str,
        description: &str,
    ) -> Result<StreamMarker, Error> {
        let mut payload = serde_json::json!({ "user_id": broadcaster_id });
        if !description.is_empty() {
            payload["description"] = description.into();
        }
        let response = self
            .send(
                self.request(Method::POST, "streams/markers", &[])
                    .json(&payload),
            )
            .await
            .map_err(|f| {
                f.into_error(|status, _| match status {
                    403 => ErrorKind::UserNotAuthorized,
                    401 => ErrorKind::UserNotAuthenticated,
                    _ => ErrorKind::Unknown,
                })
            })?;
        let body: Data<StreamMarker> = response.json()?;
        first_or_not_found(body.data)
    }

    /// `Helix::updateChannel`: sets whichever of the game ID, language and
    /// title are not empty; does nothing when all are.
    /// <https://dev.twitch.tv/docs/api/reference#modify-channel-information>
    ///
    /// Errors: `UserMissingScope`, `UserNotAuthorized`, `Ratelimited`,
    /// `Forwarded`, `Unknown`.
    pub async fn update_channel(
        &self,
        broadcaster_id: &str,
        game_id: &str,
        language: &str,
        title: &str,
    ) -> Result<(), Error> {
        let mut payload = serde_json::Map::new();
        if !game_id.is_empty() {
            payload.insert("game_id".to_owned(), game_id.into());
        }
        if !language.is_empty() {
            payload.insert("broadcaster_language".to_owned(), language.into());
        }
        if !title.is_empty() {
            payload.insert("title".to_owned(), title.into());
        }
        if payload.is_empty() {
            return Ok(());
        }
        self.send(
            self.request(
                Method::PATCH,
                "channels",
                &[("broadcaster_id", broadcaster_id)],
            )
            .json(&payload),
        )
        .await
        .map_err(|f| {
            f.into_error(|status, message| match status {
                401 => classify_401_broadcaster(message),
                400 | 403 => ErrorKind::Forwarded,
                429 => ErrorKind::Ratelimited,
                _ => ErrorKind::Unknown,
            })
        })?;
        Ok(())
    }

    /// `Helix::createPoll`: `points_per_vote` above 0 turns on channel
    /// points voting.
    /// <https://dev.twitch.tv/docs/api/reference#create-poll>
    ///
    /// Errors: `Forwarded` with Twitch's message (or the HTTP status), or
    /// `Unknown` with the network error.
    pub async fn create_poll(
        &self,
        broadcaster_id: &str,
        title: &str,
        choices: &[String],
        duration_secs: i64,
        points_per_vote: i64,
    ) -> Result<(), Error> {
        let choices: Vec<_> = choices
            .iter()
            .map(|c| serde_json::json!({ "title": c }))
            .collect();
        let mut payload = serde_json::json!({
            "broadcaster_id": broadcaster_id,
            "title": title,
            "duration": duration_secs,
            "choices": choices,
        });
        if points_per_vote > 0 {
            payload["channel_points_voting_enabled"] = true.into();
            payload["channel_points_per_vote"] = points_per_vote.into();
        }
        let response = self
            .send(self.request(Method::POST, "polls", &[]).json(&payload))
            .await
            .map_err(forwarded_or_status)?;
        warn_unexpected_status("creating a poll", response.status, 200);
        Ok(())
    }

    /// `Helix::getPolls` with no IDs: the latest `first` polls.
    /// <https://dev.twitch.tv/docs/api/reference#get-polls>
    ///
    /// Errors like [`Self::create_poll`].
    pub async fn get_polls(&self, broadcaster_id: &str, first: u32) -> Result<Vec<Poll>, Error> {
        let first = first.to_string();
        let response = self
            .get(
                "polls",
                &[("broadcaster_id", broadcaster_id), ("first", &first)],
            )
            .await
            .map_err(forwarded_or_status)?;
        Ok(response.json::<Data<Poll>>()?.data)
    }

    /// `Helix::endPoll`: ends a poll, hiding it right away (`ARCHIVED`)
    /// or not (`TERMINATED`). Errors like [`Self::create_poll`].
    /// <https://dev.twitch.tv/docs/api/reference#end-poll>
    pub async fn end_poll(
        &self,
        broadcaster_id: &str,
        id: &str,
        immediately_hide: bool,
    ) -> Result<Poll, Error> {
        let status = if immediately_hide {
            "ARCHIVED"
        } else {
            "TERMINATED"
        };
        let response = self
            .send(
                self.request(Method::PATCH, "polls", &[])
                    .json(&serde_json::json!({
                        "broadcaster_id": broadcaster_id,
                        "id": id,
                        "status": status,
                    })),
            )
            .await
            .map_err(forwarded_or_status)?;
        warn_unexpected_status("ending a poll", response.status, 200);
        first_or_not_found(response.json::<Data<Poll>>()?.data)
    }

    /// `Helix::createPrediction`. Errors like [`Self::create_poll`].
    /// <https://dev.twitch.tv/docs/api/reference#create-prediction>
    pub async fn create_prediction(
        &self,
        broadcaster_id: &str,
        title: &str,
        outcomes: &[String],
        duration_secs: i64,
    ) -> Result<(), Error> {
        let outcomes: Vec<_> = outcomes
            .iter()
            .map(|o| serde_json::json!({ "title": o }))
            .collect();
        let response = self
            .send(
                self.request(Method::POST, "predictions", &[])
                    .json(&serde_json::json!({
                        "broadcaster_id": broadcaster_id,
                        "title": title,
                        "prediction_window": duration_secs,
                        "outcomes": outcomes,
                    })),
            )
            .await
            .map_err(forwarded_or_status)?;
        warn_unexpected_status("creating a prediction", response.status, 200);
        Ok(())
    }

    /// `Helix::getPredictions` with no IDs. Errors like
    /// [`Self::create_poll`].
    /// <https://dev.twitch.tv/docs/api/reference#get-predictions>
    pub async fn get_predictions(
        &self,
        broadcaster_id: &str,
        first: u32,
    ) -> Result<Vec<Prediction>, Error> {
        let first = first.to_string();
        let response = self
            .get(
                "predictions",
                &[("broadcaster_id", broadcaster_id), ("first", &first)],
            )
            .await
            .map_err(forwarded_or_status)?;
        Ok(response.json::<Data<Prediction>>()?.data)
    }

    /// `Helix::endPrediction`: refunds (`CANCELED`), locks (no winner) or
    /// resolves it with `winning_outcome_id`. Errors like
    /// [`Self::create_poll`].
    /// <https://dev.twitch.tv/docs/api/reference#end-prediction>
    pub async fn end_prediction(
        &self,
        broadcaster_id: &str,
        id: &str,
        refund_points: bool,
        winning_outcome_id: &str,
    ) -> Result<Prediction, Error> {
        let mut payload = serde_json::json!({ "broadcaster_id": broadcaster_id, "id": id });
        if refund_points {
            payload["status"] = "CANCELED".into();
        } else if winning_outcome_id.is_empty() {
            payload["status"] = "LOCKED".into();
        } else {
            payload["status"] = "RESOLVED".into();
            payload["winning_outcome_id"] = winning_outcome_id.into();
        }
        let response = self
            .send(
                self.request(Method::PATCH, "predictions", &[])
                    .json(&payload),
            )
            .await
            .map_err(forwarded_or_status)?;
        warn_unexpected_status("ending a prediction", response.status, 200);
        first_or_not_found(response.json::<Data<Prediction>>()?.data)
    }

    /// `Helix::sendChatMessage`: `/pin <text>` and the "Helix" chat send protocol.
    /// <https://dev.twitch.tv/docs/api/reference#send-chat-message>
    ///
    /// Errors: `UserMissingScope`, `Forbidden`, `MessageTooLarge`,
    /// `Forwarded`, `Unknown`.
    pub async fn send_chat_message(
        &self,
        broadcaster_id: &str,
        sender_id: &str,
        message: &str,
        pin: bool,
        reply_parent_message_id: Option<&str>,
    ) -> Result<SentMessage, Error> {
        let mut body = serde_json::json!({
            "broadcaster_id": broadcaster_id,
            "sender_id": sender_id,
            "message": message,
        });
        if pin {
            body["pin"] = serde_json::Value::Bool(true);
        }
        if let Some(parent) = reply_parent_message_id {
            body["reply_parent_message_id"] = parent.into();
        }
        let response = self
            .send(self.request(Method::POST, "chat/messages", &[]).json(&body))
            .await
            .map_err(|f| {
                let status = f.status;
                let mut error = f.into_error(|status, message| match status {
                    401 if starts_with_ci(message, "User access token requires the") => {
                        ErrorKind::UserMissingScope
                    }
                    401 => ErrorKind::Forwarded,
                    403 => ErrorKind::Forbidden,
                    422 => ErrorKind::MessageTooLarge,
                    _ => ErrorKind::Unknown,
                });
                if error.message.is_empty()
                    && let Some(status) = status
                {
                    error.message = format!("Twitch internal server error ({status})");
                }
                error
            })?;
        warn_unexpected_status("sending chat message", response.status, 200);
        // An empty answer reads as "not sent", like HelixSentMessage({}).
        Ok(response
            .json::<Data<SentMessage>>()?
            .data
            .into_iter()
            .next()
            .unwrap_or_default())
    }

    /// `Helix::pinChatMessage` (`update` false) and
    /// `Helix::updatePinnedChatMessage` (`update` true).
    /// <https://dev.twitch.tv/docs/api/reference#pin-chat-message>
    ///
    /// Errors: `BadRequest`, `UserMissingScope`, `Forbidden`,
    /// `MessageNotFound`, `AlreadyPinned` (pinning only), `Forwarded`,
    /// `Unknown`.
    pub async fn pin_chat_message(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        message_id: &str,
        duration_seconds: Option<i64>,
        update: bool,
    ) -> Result<(), Error> {
        let mut body = serde_json::json!({
            "broadcaster_id": broadcaster_id,
            "moderator_id": moderator_id,
            "message_id": message_id,
        });
        if let Some(secs) = duration_seconds {
            body["duration_seconds"] = secs.into();
        }
        let method = if update { Method::PATCH } else { Method::PUT };
        self.send(self.request(method, "chat/pins", &[]).json(&body))
            .await
            .map_err(|f| pin_error(f, !update))?;
        Ok(())
    }

    /// `Helix::getPinnedChatMessage`: the pinned message, if any.
    /// <https://dev.twitch.tv/docs/api/reference#get-pinned-chat-message>
    pub async fn get_pinned_chat_message(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
    ) -> Result<Option<PinnedChatMessage>, Error> {
        let response = self
            .send(self.request(
                Method::GET,
                "chat/pins",
                &[
                    ("broadcaster_id", broadcaster_id),
                    ("moderator_id", moderator_id),
                ],
            ))
            .await
            .map_err(forwarded_or_status)?;
        Ok(response
            .json::<Data<PinnedChatMessage>>()?
            .data
            .into_iter()
            .next())
    }

    /// `Helix::getSharedChatSession`: the broadcaster IDs in the channel's
    /// shared chat session, empty when there is none.
    /// <https://dev.twitch.tv/docs/api/reference#get-shared-chat-session>
    pub async fn get_shared_chat_session(
        &self,
        broadcaster_id: &str,
    ) -> Result<Vec<String>, Error> {
        #[derive(serde::Deserialize)]
        struct Participant {
            broadcaster_id: String,
        }
        #[derive(serde::Deserialize)]
        struct Session {
            #[serde(default)]
            participants: Vec<Participant>,
        }
        let response = self
            .send(self.request(
                Method::GET,
                "shared_chat/session",
                &[("broadcaster_id", broadcaster_id)],
            ))
            .await
            .map_err(forwarded_or_status)?;
        Ok(response
            .json::<Data<Session>>()?
            .data
            .into_iter()
            .next()
            .map(|s| {
                s.participants
                    .into_iter()
                    .map(|p| p.broadcaster_id)
                    .collect()
            })
            .unwrap_or_default())
    }

    /// `Helix::unpinChatMessage`.
    /// <https://dev.twitch.tv/docs/api/reference#unpin-chat-message>
    ///
    /// Errors: `UserMissingScope`, `Forbidden`, `MessageNotFound`,
    /// `Forwarded`, `Unknown`.
    pub async fn unpin_chat_message(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        message_id: &str,
    ) -> Result<(), Error> {
        self.send(self.request(
            Method::DELETE,
            "chat/pins",
            &[
                ("broadcaster_id", broadcaster_id),
                ("moderator_id", moderator_id),
                ("message_id", message_id),
            ],
        ))
        .await
        .map_err(|f| {
            let mut error = f.into_error(|status, _| match status {
                401 => ErrorKind::UserMissingScope,
                403 => ErrorKind::Forbidden,
                404 => ErrorKind::MessageNotFound,
                _ => ErrorKind::Forwarded,
            });
            if error.message.is_empty()
                && let Some(status) = error.status
            {
                error.message = status.to_string();
            }
            error
        })?;
        Ok(())
    }

    /// `Helix::manageAutoModMessages`: allows or denies a message AutoMod
    /// held. `action` is `"ALLOW"` or `"DENY"`.
    /// <https://dev.twitch.tv/docs/api/reference#manage-held-automod-messages>
    ///
    /// Errors: `MessageAlreadyProcessed` (400), `UserNotAuthenticated`
    /// (401), `UserNotAuthorized` (403), `MessageNotFound` (404), `Unknown`.
    pub async fn manage_automod_messages(
        &self,
        user_id: &str,
        msg_id: &str,
        action: &str,
    ) -> Result<(), Error> {
        self.send(
            self.request(Method::POST, "moderation/automod/message", &[])
                .json(&serde_json::json!({
                    "user_id": user_id,
                    "msg_id": msg_id,
                    "action": action,
                })),
        )
        .await
        .map_err(|f| {
            f.into_error(|status, _| match status {
                400 => ErrorKind::MessageAlreadyProcessed,
                401 => ErrorKind::UserNotAuthenticated,
                403 => ErrorKind::UserNotAuthorized,
                404 => ErrorKind::MessageNotFound,
                _ => ErrorKind::Unknown,
            })
        })?;
        Ok(())
    }
}

/// `getChatters`/`getModerators`: 401 "Missing scope" or an "OAuth token"
/// complaint, 403 not authorized, 400 forwarded.
/// 401 on broadcaster-only endpoints (raids, channel updates): missing
/// scope, "must match the user ID" means not the broadcaster, the rest is
/// forwarded.
fn classify_401_broadcaster(message: &str) -> ErrorKind {
    if starts_with_ci(message, "Missing scope") {
        ErrorKind::UserMissingScope
    } else if message.eq_ignore_ascii_case(
        "The ID in broadcaster_id must match the user ID found in the request's OAuth token.",
    ) {
        ErrorKind::UserNotAuthorized
    } else {
        ErrorKind::Forwarded
    }
}

fn classify_list_error(status: u16, message: &str) -> ErrorKind {
    match status {
        400 => ErrorKind::Forwarded,
        401 if starts_with_ci(message, "Missing scope") => ErrorKind::UserMissingScope,
        401 if message.contains("OAuth token") => ErrorKind::UserNotAuthorized,
        401 => ErrorKind::Forwarded,
        403 => ErrorKind::UserNotAuthorized,
        _ => ErrorKind::Unknown,
    }
}

/// `fetchStreams`/`fetchChannels`: a 401 means the login expired.
fn login_expired_or_unknown(status: u16, _message: &str) -> ErrorKind {
    if status == 401 {
        ErrorKind::UserNotAuthorized
    } else {
        ErrorKind::Unknown
    }
}

/// The suspicious-user endpoints report a plain string: Twitch's
/// `message`, or the HTTP status when it has none.
fn forwarded_or_status(failure: Failure) -> Error {
    let Some(status) = failure.status else {
        return failure.into_error(|_, _| ErrorKind::Unknown);
    };
    let message = if failure.message.is_empty() {
        status.to_string()
    } else {
        failure.message
    };
    Error {
        kind: ErrorKind::Forwarded,
        status: Some(status),
        message,
    }
}

/// The pin endpoints' errors by status; an empty message becomes the
/// status.
fn pin_error(failure: Failure, can_conflict: bool) -> Error {
    let mut error = failure.into_error(|status, _| match status {
        400 => ErrorKind::BadRequest,
        401 => ErrorKind::UserMissingScope,
        403 => ErrorKind::Forbidden,
        404 => ErrorKind::MessageNotFound,
        409 if can_conflict => ErrorKind::AlreadyPinned,
        _ => ErrorKind::Forwarded,
    });
    if error.message.is_empty()
        && let Some(status) = error.status
    {
        error.message = status.to_string();
    }
    error
}

fn warn_unexpected_status(what: &str, status: u16, expected: u16) {
    if status != expected {
        tracing::warn!(
            "Success result for {what} was {status} but we expected it to be {expected}"
        );
    }
}

fn first_or_not_found<T>(items: Vec<T>) -> Result<T, Error> {
    items.into_iter().next().ok_or_else(|| Error {
        kind: ErrorKind::Unknown,
        status: Some(200),
        message: "Not found".to_owned(),
    })
}

mod eventsub;
pub use eventsub::SubscriptionRequest;

#[cfg(test)]
mod tests;
