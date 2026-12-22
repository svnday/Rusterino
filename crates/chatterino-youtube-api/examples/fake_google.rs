//! A stand-in for Google's sign-in and the YouTube Data API, to try
//! Settings > YouTube and the mod tools without an account:
//!
//! ```sh
//! cargo run -p chatterino-youtube-api --example fake_google
//! RUSTERINO_FAKE_GOOGLE=http://127.0.0.1:6690 cargo run
//! ```
//!
//! Any client ID ending in `.apps.googleusercontent.com` and any secret
//! work. The sign-in page lets everyone in at once. A client whose secret
//! has one of these words in it fails in that way: `noapi` (the API isn't
//! switched on), `nochannel`, `badclient`, `quota`.
//!
//! Mod tools only work in the chats of the channel they are about to act in,
//! so to try them in a chat that is live, pass whose it is:
//! `--example fake_google -- UC...`. Nothing reaches YouTube.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

const ADDRESS: &str = "127.0.0.1:6690";

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let listener = TcpListener::bind(ADDRESS).await?;
    println!("fake Google at http://{ADDRESS}");
    let owner: Arc<str> = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "UCbbbbbbbbbbbbbbbbbbbbbb".to_owned())
        .into();
    let next = Arc::new(AtomicU64::new(1));
    loop {
        let (stream, _) = listener.accept().await?;
        let (next, owner) = (next.clone(), owner.clone());
        tokio::spawn(async move {
            let _ = serve(stream, &next, &owner).await;
        });
    }
}

async fn serve(mut stream: TcpStream, next: &AtomicU64, owner: &str) -> std::io::Result<()> {
    let mut data = Vec::new();
    let (head, body) = loop {
        if stream.read_buf(&mut data).await? == 0 {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&data).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = header(head, "content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if body.len() >= length {
            break (head.to_owned(), body.to_owned());
        }
    };
    let mut first = head.lines().next().unwrap_or_default().split(' ');
    let method = first.next().unwrap_or_default();
    let target = first.next().unwrap_or_default();
    let Ok(url) = Url::parse(&format!("http://{ADDRESS}{target}")) else {
        return Ok(());
    };
    let is_form = header(&head, "content-type").is_some_and(|t| t.contains("urlencoded"));
    let form = if is_form { body.as_str() } else { "" };
    let params: HashMap<String, String> = url
        .query_pairs()
        .chain(url::form_urlencoded::parse(form.as_bytes()))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    println!("{method} {target} {body}");

    let get = |name: &str| params.get(name).cloned().unwrap_or_default();
    // The access token carries the secret, so that later calls know how to
    // fail.
    let secret = header(&head, "authorization").unwrap_or_default();
    let id = next.fetch_add(1, Ordering::Relaxed);
    let (status, answer) = match (method, url.path()) {
        ("GET", "/auth") => {
            let Ok(mut back) = Url::parse(&get("redirect_uri")) else {
                return Ok(());
            };
            back.query_pairs_mut()
                .append_pair("state", &get("state"))
                .append_pair("code", &format!("4/fake-{id}"));
            let response =
                format!("HTTP/1.1 302 Found\r\nLocation: {back}\r\nContent-Length: 0\r\n\r\n");
            return stream.write_all(response.as_bytes()).await;
        }
        ("POST", "/token") if get("client_secret").contains("badclient") => {
            (401, json!({"error": "invalid_client"}))
        }
        ("POST", "/token") => (
            200,
            json!({
                "access_token": format!("access-{}", get("client_secret")),
                "refresh_token": format!("refresh-{id}"),
                "expires_in": 3599,
                "scope": "https://www.googleapis.com/auth/youtube.force-ssl",
                "token_type": "Bearer",
            }),
        ),
        ("POST", "/revoke") => (200, json!({})),
        _ if secret.contains("noapi") => failure(
            403,
            "accessNotConfigured",
            "YouTube Data API v3 has not been used in project 1234 before or it is disabled.",
        ),
        _ if secret.contains("quota") => failure(403, "quotaExceeded", "Quota exceeded."),
        ("GET", "/youtube/v3/channels") if secret.contains("nochannel") => {
            (200, json!({"items": []}))
        }
        ("GET", "/youtube/v3/channels") => (
            200,
            json!({"items": [{"id": "UCaaaaaaaaaaaaaaaaaaaaaa", "snippet": {
                "title": "Fake Moderator", "customUrl": "@fakemoderator", "thumbnails": {},
            }}]}),
        ),
        ("GET", "/youtube/v3/videos") => (
            200,
            json!({"items": [{"id": get("id"), "snippet": {"channelId": owner},
                "liveStreamingDetails": {"activeLiveChatId": format!("chat-{}", get("id"))}}]}),
        ),
        ("GET", "/youtube/v3/liveChat/messages") => (200, json!({"items": []})),
        ("POST", "/youtube/v3/liveChat/messages" | "/youtube/v3/liveChat/bans") => {
            (200, json!({"id": format!("fake-{id}")}))
        }
        ("DELETE", _) => (204, Value::Null),
        _ => failure(404, "notFound", "Not here."),
    };
    let answer = if answer.is_null() {
        String::new()
    } else {
        answer.to_string()
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
        answer.len()
    );
    stream.write_all(response.as_bytes()).await
}

fn failure(code: u16, reason: &str, message: &str) -> (u16, Value) {
    (
        code,
        json!({"error": {"code": code, "message": message, "errors": [{"reason": reason}]}}),
    )
}

fn header(head: &str, name: &str) -> Option<String> {
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim().to_owned())
}
