//! The requests: YouTube's pages, and the chat popup's own endpoint.

use std::io::Read;
use std::time::Duration;

use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};

use crate::page::{self, ChatPage, ChatPageError, Stream};
use crate::parser::{Batch, Continuation, parse_response};
use crate::source::Source;

const SITE: &str = "https://www.youtube.com";
/// YouTube serves its desktop pages, which are the ones we read, to
/// browsers it knows.
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                          (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
/// The answer to the cookie question people in Europe get before any page:
/// only what's necessary.
const CONSENT: &str = "SOCS=CAI";
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_PAGE: usize = 12 * 1024 * 1024;
const MAX_ANSWER: usize = 4 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not reach YouTube: {0}")]
    Http(#[from] reqwest::Error),
    #[error("YouTube answered with an error ({status})")]
    Status {
        status: u16,
        /// How long YouTube asked us to wait.
        retry_after: Option<Duration>,
    },
    #[error("no such channel or stream")]
    NotFound,
    /// The stream has no chat, or it is over.
    #[error("this stream has no live chat")]
    NoChat,
    /// YouTube changed something, or wants to see a person.
    #[error("YouTube sent a page Rusterino can't read")]
    Unexpected,
}

/// Talks to YouTube, as anyone who isn't signed in.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
}

impl Client {
    pub fn new(http: reqwest::Client) -> Self {
        Self::with_base(http, &chatterino_providers::resolve_url(SITE))
    }

    /// A client for a stand-in of youtube.com, for tests.
    pub fn with_base(http: reqwest::Client, base: &str) -> Self {
        Self {
            http,
            base: base.trim_end_matches('/').to_owned(),
        }
    }

    /// Finds the stream `source` means and whether it is live.
    pub async fn look_up(&self, source: &Source) -> Result<Stream, Error> {
        let html = self.page(&source.live_path()).await?;
        // Its page may still name the video, as if it were only over.
        if source.is_video() && page::is_missing_video(&html) {
            return Err(Error::NotFound);
        }
        page::parse_stream_page(&html).ok_or(Error::Unexpected)
    }

    pub(crate) async fn chat_page(&self, video_id: &str) -> Result<ChatPage, Error> {
        let html = self
            .page(&format!("/live_chat?is_popout=1&v={video_id}&hl=en"))
            .await?;
        page::parse_chat_page(&html).map_err(|err| match err {
            ChatPageError::NoChat => Error::NoChat,
            ChatPageError::Unexpected => Error::Unexpected,
        })
    }

    pub(crate) async fn messages(
        &self,
        video_id: &str,
        chat: &ChatPage,
        continuation: &Continuation,
    ) -> Result<Batch, Error> {
        let mut context = chat.context.clone();
        if let (Some(tracking), Some(context)) =
            (&continuation.click_tracking, context.as_object_mut())
        {
            context.insert(
                "clickTracking".to_owned(),
                json!({"clickTrackingParams": tracking}),
            );
        }
        let mut url = format!(
            "{}/youtubei/v1/live_chat/get_live_chat?prettyPrint=false",
            self.base
        );
        if let Some(key) = &chat.api_key {
            url.push_str("&key=");
            url.push_str(key);
        }
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("x-youtube-client-name", Some(&chat.client_name)),
            ("x-youtube-client-version", Some(&chat.client_version)),
            ("x-goog-visitor-id", chat.visitor.as_ref()),
        ] {
            if let Some(value) = value.and_then(|v| HeaderValue::from_str(v).ok()) {
                headers.insert(name, value);
            }
        }
        let request = self
            .http
            .post(url)
            .headers(headers)
            .header(header::ORIGIN, SITE)
            .header(
                header::REFERER,
                format!("{SITE}/live_chat?is_popout=1&v={video_id}"),
            )
            .json(&json!({"context": context, "continuation": continuation.token}));
        let response = match self.send(request).await {
            // The chat of a stream that ended.
            Err(Error::NotFound) => return Ok(Batch::default()),
            other => other?,
        };
        let body = body(response, MAX_ANSWER).await?;
        let answer: Value = serde_json::from_slice(&body).map_err(|_| Error::Unexpected)?;
        Ok(parse_response(&answer))
    }

    async fn page(&self, path: &str) -> Result<String, Error> {
        let request = self
            .http
            .get(format!("{}{path}", self.base))
            .header(header::ACCEPT, "text/html");
        let body = body(self.send(request).await?, MAX_PAGE).await?;
        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response, Error> {
        let response = request
            .timeout(TIMEOUT)
            .header(header::USER_AGENT, USER_AGENT)
            .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .header(header::ACCEPT_ENCODING, "gzip")
            .header(header::COOKIE, CONSENT)
            .send()
            .await?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Err(Error::NotFound);
        }
        if !status.is_success() {
            return Err(Error::Status {
                status: status.as_u16(),
                retry_after: response
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok()?.trim().parse().ok())
                    .map(Duration::from_secs),
            });
        }
        Ok(response)
    }
}

/// The body, unpacked, unless it is longer than `limit`.
async fn body(mut response: Response, limit: usize) -> Result<Vec<u8>, Error> {
    let gzip = response
        .headers()
        .get(header::CONTENT_ENCODING)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip"));
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > limit {
            return Err(Error::Unexpected);
        }
        body.extend_from_slice(&chunk);
    }
    if gzip { unpack(&body, limit) } else { Ok(body) }
}

fn unpack(packed: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    // One more than allowed, to tell a body that is too long.
    flate2::read::MultiGzDecoder::new(packed)
        .take(limit as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| Error::Unexpected)?;
    if out.len() > limit {
        return Err(Error::Unexpected);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn unpacks_up_to_the_limit() {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&[b'x'; 1000]).unwrap();
        let packed = encoder.finish().unwrap();
        assert_eq!(unpack(&packed, 1000).unwrap().len(), 1000);
        assert!(matches!(unpack(&packed, 999), Err(Error::Unexpected)));
        assert!(matches!(unpack(b"nope", 999), Err(Error::Unexpected)));
    }
}
