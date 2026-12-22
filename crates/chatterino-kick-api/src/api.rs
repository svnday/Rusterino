//! The endpoints. <https://docs.kick.com/apis>

use std::hash::{DefaultHasher, Hash, Hasher};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use chatterino_kick::UserId;
use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::{Instant, timeout_at};
use unicode_segmentation::UnicodeSegmentation;

use crate::Login;
use crate::error::{Error, message_in, network};

const HOST: &str = "https://api.kick.com";
const TIMEOUT: Duration = Duration::from_secs(10);
/// How long after asking for it something may still be done. A ban must not
/// come minutes later, when the user has given up on it.
const PATIENCE: Duration = Duration::from_secs(10);

/// Characters as a person counts them.
const MAX_MESSAGE_CHARS: usize = 500;
const MAX_MESSAGE_BYTES: usize = 2048;
pub const MAX_REASON_CHARS: usize = 100;
/// Channels per request for [`KickApi::live`].
const MAX_CHANNELS: usize = 50;

/// Whose channel to act in. Its own type, so that it can't be mixed up with
/// the user to act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Broadcaster(pub UserId);

/// Whom to act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Target(pub UserId);

/// A chat message's ID, a UUID.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MessageId(String);

impl MessageId {
    pub fn new(id: &str) -> Result<Self, Error> {
        let valid = id.len() == 36
            && id.bytes().enumerate().all(|(at, b)| match at {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            });
        if valid {
            Ok(Self(id.to_owned()))
        } else {
            Err(Error::Invalid("This message has no ID that Kick knows"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How long to time someone out: 1 minute to 7 days, in whole minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeoutLength(u64);

impl TimeoutLength {
    pub const MAX_MINUTES: u64 = 10_080;

    /// Rounds to the nearest minute, as Chatterino7 does.
    pub fn from_secs(secs: u64) -> Result<Self, Error> {
        if secs < 60 {
            return Err(Error::Invalid(
                "Timeouts shorter than one minute are not supported on Kick.",
            ));
        }
        let (minutes, rest) = (secs / 60, secs % 60);
        // Halves go to the even minute, like `std::chrono::round`.
        let up = rest > 30 || (rest == 30 && minutes % 2 == 1);
        let minutes = minutes + u64::from(up);
        if minutes > Self::MAX_MINUTES {
            return Err(Error::Invalid(
                "Timeouts longer than 7 days are not supported on Kick.",
            ));
        }
        Ok(Self(minutes))
    }

    pub fn minutes(self) -> u64 {
        self.0
    }
}

/// The signed-in user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    pub user_id: UserId,
    pub name: String,
    pub avatar_url: Option<String>,
}

/// A channel's live status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveChannel {
    pub user_id: UserId,
    pub is_live: bool,
    pub title: String,
    pub category: String,
    pub viewers: u64,
    /// As Kick writes it, in RFC 3339.
    pub started_at: Option<String>,
}

/// What has to be done one after the other, in the order it was asked for.
#[derive(Debug, Clone, Copy, Hash)]
enum Line {
    /// An unban must not overtake the ban before it.
    Person(Broadcaster, Target),
    /// Messages to one chat.
    Chat(Broadcaster),
}

/// Whoever has their line's lock is next. Lines are told apart by a hash:
/// two that share a lock only wait for each other now and then.
type Turns = [Arc<Mutex<()>>; 64];

/// Is done when it is someone's turn, and lasts until the result is dropped.
type Place = Pin<Box<dyn Future<Output = OwnedMutexGuard<()>> + Send>>;

/// Something that was asked for just now.
struct Asked {
    /// It isn't done after this.
    deadline: Instant,
    /// Its place in the [`Line`], if it needs one.
    place: Option<Place>,
}

/// Acts on Kick as one signed-in user; cheap to clone. Signing in as
/// someone else takes a new one.
///
/// Messages to a chat are sent, and actions on a person done, in the order
/// of the calls to [`send`](Self::send), [`ban`](Self::ban) and so on,
/// whatever order the futures are run in. A future that isn't run holds up
/// the ones after it, until it is dropped.
#[derive(Debug, Clone)]
pub struct KickApi {
    http: reqwest::Client,
    base_url: String,
    login: Login,
    turns: Arc<Turns>,
}

impl KickApi {
    pub fn new(login: Login) -> Self {
        Self::with_base_url(login, &crate::resolve(HOST))
    }

    /// For tests.
    pub fn with_base_url(login: Login, base_url: &str) -> Self {
        Self {
            http: crate::http_client(base_url),
            base_url: base_url.trim_end_matches('/').to_owned(),
            login,
            turns: Arc::new(std::array::from_fn(|_| Arc::default())),
        }
    }

    pub fn login(&self) -> &Login {
        &self.login
    }

    /// Who is signed in.
    pub async fn me(&self) -> Result<Me, Error> {
        let asked = self.ask(None);
        let data = self.request(asked, Method::GET, "users", &[], None);
        let data = data.await?;
        let me = &data[0];
        let (Some(user_id), Some(name)) = (id(&me["user_id"]), text(&me["name"])) else {
            return Err(Error::BadAnswer);
        };
        Ok(Me {
            user_id,
            name,
            avatar_url: text(&me["profile_picture"]).filter(|u| u.starts_with("https://")),
        })
    }

    /// Sends a message and returns its ID. Emotes must be written as
    /// `chatterino_kick::content::emote_code` does.
    pub fn send(
        &self,
        channel: Broadcaster,
        content: &str,
        reply_to: Option<&MessageId>,
    ) -> impl Future<Output = Result<Option<String>, Error>> + Send + use<> {
        let asked = self.ask(Some(Line::Chat(channel)));
        let body = message(channel, content, reply_to);
        let api = self.clone();
        async move {
            let body = body?;
            let data = api.request(asked, Method::POST, "chat", &[], Some(&body));
            let data = data.await?;
            match data["is_sent"].as_bool() {
                Some(true) => Ok(text(&data["message_id"])),
                Some(false) => Err(Error::NotSent),
                None => Err(Error::Unclear),
            }
        }
    }

    pub async fn delete_message(&self, message: &MessageId) -> Result<(), Error> {
        let path = format!("chat/{}", message.as_str());
        self.request(self.ask(None), Method::DELETE, &path, &[], None)
            .await
            .map(drop)
    }

    /// Bans someone for good. For a while, see [`Self::timeout`].
    pub fn ban(
        &self,
        channel: Broadcaster,
        target: Target,
        reason: &str,
    ) -> impl Future<Output = Result<(), Error>> + Send + use<> {
        let body = punishment(channel, target, None, reason);
        self.moderate(Method::POST, channel, target, body)
    }

    pub fn timeout(
        &self,
        channel: Broadcaster,
        target: Target,
        length: TimeoutLength,
        reason: &str,
    ) -> impl Future<Output = Result<(), Error>> + Send + use<> {
        let body = punishment(channel, target, Some(length), reason);
        self.moderate(Method::POST, channel, target, body)
    }

    /// Lifts a ban or a timeout.
    pub fn unban(
        &self,
        channel: Broadcaster,
        target: Target,
    ) -> impl Future<Output = Result<(), Error>> + Send + use<> {
        self.moderate(Method::DELETE, channel, target, ids(channel, target))
    }

    fn moderate(
        &self,
        method: Method,
        channel: Broadcaster,
        target: Target,
        body: Result<Value, Error>,
    ) -> impl Future<Output = Result<(), Error>> + Send + use<> {
        let asked = self.ask(Some(Line::Person(channel, target)));
        let api = self.clone();
        async move {
            api.request(asked, method, "moderation/bans", &[], Some(&body?))
                .await
                .map(drop)
        }
    }

    /// The live status of channels. Those Kick doesn't know are left out.
    /// After an error nothing is known, so keep what was known before.
    pub async fn live(&self, channels: &[Broadcaster]) -> Result<Vec<LiveChannel>, Error> {
        let mut out = Vec::new();
        for chunk in channels.chunks(MAX_CHANNELS) {
            let query: Vec<_> = chunk
                .iter()
                .map(|c| ("broadcaster_user_id", c.0.to_string()))
                .collect();
            let asked = self.ask(None);
            let data = self.request(asked, Method::GET, "channels", &query, None);
            let data = data.await?;
            // Without a list, they aren't all offline: nobody knows.
            let found = data.as_array().ok_or(Error::BadAnswer)?;
            out.extend(found.iter().filter_map(|c| {
                let stream = &c["stream"];
                Some(LiveChannel {
                    user_id: id(&c["broadcaster_user_id"])?,
                    is_live: stream["is_live"] == json!(true),
                    title: text(&c["stream_title"]).unwrap_or_default(),
                    category: text(&c["category"]["name"]).unwrap_or_default(),
                    viewers: stream["viewer_count"].as_u64().unwrap_or(0),
                    // Kick has the year 1 for a channel that isn't live.
                    started_at: text(&stream["start_time"]).filter(|t| !t.starts_with("0001-")),
                })
            }));
        }
        Ok(out)
    }

    /// Makes a request and returns the answer's `data`. If Kick refuses the
    /// login, it is renewed and the request made once more; anything else
    /// is never repeated, as it may have worked.
    async fn request(
        &self,
        Asked { deadline, place }: Asked,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Value, Error> {
        let is_question = method == Method::GET;
        // Waits in line and for the login at the same time, so that everyone
        // in line shares one renewal, even if it fails.
        let _turn = before(deadline, async {
            let turn = async {
                Ok(match place {
                    Some(place) => Some(place.await),
                    None => None,
                })
            };
            let (turn, _) = tokio::try_join!(turn, self.login.access(None))?;
            Ok(turn)
        })
        .await?;
        // Again, as they may have signed out while it stood in line.
        let mut token = before(deadline, self.login.access(None)).await?;
        for last_try in [false, true] {
            let mut request = self
                .http
                .request(
                    method.clone(),
                    format!("{}/public/v1/{path}", self.base_url),
                )
                .timeout(TIMEOUT)
                .header("Accept", "application/json")
                .bearer_auth(token.expose());
            if !query.is_empty() {
                request = request.query(query);
            }
            if let Some(body) = body {
                request = request.json(body);
            }
            let no_answer = |err: reqwest::Error| {
                if err.is_connect() || is_question {
                    Error::Unreachable(network(err))
                } else {
                    Error::NoAnswer(network(err))
                }
            };
            let response = request.send().await.map_err(no_answer)?;
            let status = response.status().as_u16();
            if status == 401 && !last_try && self.login.can_replace(&token) {
                token = before(deadline, self.login.access(Some(&token))).await?;
                continue;
            }
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()?.trim().parse().ok())
                .map(Duration::from_secs);
            let body = response.text().await;
            if (200..300).contains(&status) {
                let body = body.map_err(no_answer)?;
                // Deleting answers with nothing at all.
                if body.trim().is_empty() && (status == 204 || method == Method::DELETE) {
                    return Ok(Value::Null);
                }
                return match serde_json::from_str(&body) {
                    Ok(Value::Object(mut answer)) => Ok(answer.remove("data").unwrap_or_default()),
                    _ if is_question => Err(Error::BadAnswer),
                    _ => Err(Error::Unclear),
                };
            }
            // The status says it all if the rest got lost.
            let message = message_in(&body.unwrap_or_default());
            tracing::debug!("Kick answered {status} to {method} {path}: {message}");
            return Err(match status {
                401 => Error::Unauthorized(message),
                403 => Error::Forbidden(message),
                404 => Error::NotFound(message),
                429 => Error::RateLimited(retry_after),
                500.. if is_question => Error::Down(status),
                500.. => Error::Server(status),
                _ => Error::Rejected(message),
            });
        }
        unreachable!("the last try always returns")
    }

    /// Notes when something was asked for, and gets it in line.
    fn ask(&self, line: Option<Line>) -> Asked {
        let place = line.map(|line| {
            let mut hash = DefaultHasher::new();
            line.hash(&mut hash);
            let turn = &self.turns[hash.finish() as usize % self.turns.len()];
            let mut place: Place = Box::pin(turn.clone().lock_owned());
            // It gets in line when it is first polled, so do that now.
            let poll = place.as_mut().poll(&mut Context::from_waker(Waker::noop()));
            match poll {
                Poll::Ready(turn) => Box::pin(std::future::ready(turn)),
                Poll::Pending => place,
            }
        });
        Asked {
            deadline: Instant::now() + PATIENCE,
            place,
        }
    }
}

/// Waits for something that has to be done before `deadline`.
async fn before<T>(
    deadline: Instant,
    work: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    match timeout_at(deadline, work).await {
        Ok(Err(err)) => Err(err),
        // Looks again, as the computer may have slept until just now, which
        // counts on Windows.
        Ok(Ok(done)) if Instant::now() < deadline => Ok(done),
        _ => Err(Error::TooLate),
    }
}

fn message(
    channel: Broadcaster,
    content: &str,
    reply_to: Option<&MessageId>,
) -> Result<Value, Error> {
    check_message(content)?;
    let mut body = json!({
        "broadcaster_user_id": known(channel.0)?,
        "content": content,
        "type": "user",
    });
    if let Some(reply_to) = reply_to {
        body["reply_to_message_id"] = json!(reply_to.as_str());
    }
    Ok(body)
}

fn punishment(
    channel: Broadcaster,
    target: Target,
    length: Option<TimeoutLength>,
    reason: &str,
) -> Result<Value, Error> {
    let mut body = ids(channel, target)?;
    // Without this, Kick bans for good.
    if let Some(length) = length {
        body["duration"] = json!(length.minutes());
    }
    let reason = reason.trim();
    if !reason.is_empty() {
        let reason: String = reason.chars().take(MAX_REASON_CHARS).collect();
        body["reason"] = json!(reason);
    }
    Ok(body)
}

/// The IDs a mod action needs.
fn ids(channel: Broadcaster, target: Target) -> Result<Value, Error> {
    Ok(json!({
        "broadcaster_user_id": known(channel.0)?,
        "user_id": known(target.0)?,
    }))
}

/// Refuses the 0 that stands for an unknown user.
fn known(UserId(id): UserId) -> Result<u64, Error> {
    if id == 0 {
        return Err(Error::Invalid("Kick didn't say who this user is"));
    }
    Ok(id)
}

/// Whether Kick takes `content` as a message.
pub fn check_message(content: &str) -> Result<(), Error> {
    if content.trim().is_empty() {
        return Err(Error::Invalid("The message is empty"));
    }
    if content.graphemes(true).count() > MAX_MESSAGE_CHARS {
        return Err(Error::Invalid(
            "The message is too long for Kick (500 characters at most)",
        ));
    }
    if content.len() > MAX_MESSAGE_BYTES {
        return Err(Error::Invalid(
            "The message is too long for Kick (emoji and some alphabets count for more)",
        ));
    }
    Ok(())
}

fn id(value: &Value) -> Option<UserId> {
    value.as_u64().filter(|id| *id != 0).map(UserId)
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_lengths() {
        let minutes = |secs| TimeoutLength::from_secs(secs).map(TimeoutLength::minutes);
        assert_eq!(minutes(60), Ok(1));
        assert_eq!(minutes(89), Ok(1));
        assert_eq!(minutes(90), Ok(2));
        assert_eq!(minutes(150), Ok(2));
        assert_eq!(minutes(600), Ok(10));
        assert_eq!(minutes(7 * 24 * 3600), Ok(10_080));
        for bad in [0, 1, 59, 7 * 24 * 3600 + 60, u64::MAX] {
            assert!(minutes(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn message_ids() {
        let id = "01a29bb1-03a0-7762-b2b3-cb688ed20bd4";
        assert_eq!(MessageId::new(id).unwrap().as_str(), id);
        for bad in [
            "",
            "abc",
            "../moderation/bans",
            "01a29bb1-03a0-7762-b2b3-cb688ed20bd4/",
            "01a29bb1/03a0-7762-b2b3-cb688ed20bd4",
            "01a29bb1-03a0-7762-b2b3-cb688ed20bdg",
        ] {
            assert!(MessageId::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn message_lengths() {
        assert!(check_message(" ").is_err());
        assert!(check_message(&"a".repeat(500)).is_ok());
        assert!(check_message(&"a".repeat(501)).is_err());
        // One character to a person, seven to Unicode, 25 bytes.
        let family = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
        assert!(check_message(&family.repeat(81)).is_ok());
        assert!(check_message(&family.repeat(82)).is_err());
    }
}
