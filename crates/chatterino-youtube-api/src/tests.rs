//! The whole way through, against a stand-in for Google on this computer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chatterino_signin::{Secret, SignInError};
use chrono::Utc;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use crate::*;

const ME: &str = "UCaaaaaaaaaaaaaaaaaaaaaa";
const THEM: &str = "UCbbbbbbbbbbbbbbbbbbbbbb";
const VIDEO: &str = "dQw4w9WgXcQ";

#[derive(Debug, Clone)]
struct Request {
    /// `POST /token`
    line: String,
    params: HashMap<String, String>,
    bearer: Option<String>,
    body: String,
}

impl Request {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

/// Answers every request with `answer` and keeps them all.
struct Google {
    endpoints: Endpoints,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Google {
    async fn start(answer: impl Fn(&Request) -> (u16, Value) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let kept = requests.clone();
        let answer = Arc::new(answer);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (kept, answer) = (kept.clone(), answer.clone());
                tokio::spawn(async move {
                    let (stream, request) = read(stream).await;
                    let (status, body) = answer(&request);
                    kept.lock().unwrap().push(request);
                    respond(stream, status, &body).await;
                });
            }
        });
        Self {
            endpoints: Endpoints::local(&format!("http://127.0.0.1:{port}")).unwrap(),
            requests,
        }
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    fn lines(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.line).collect()
    }

    fn youtube(&self, quota: &SharedQuota) -> YouTube {
        YouTube::new(
            &self.endpoints,
            client(),
            Secret::new("refresh-1"),
            quota.clone(),
        )
    }
}

async fn read(mut stream: TcpStream) -> (TcpStream, Request) {
    let mut data = Vec::new();
    let (head, body) = loop {
        assert_ne!(stream.read_buf(&mut data).await.unwrap(), 0);
        let text = String::from_utf8_lossy(&data).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = header(head, "content-length").map_or(0, |v| v.parse().unwrap());
        if body.len() >= length {
            break (head.to_owned(), body.to_owned());
        }
    };
    let mut first = head.lines().next().unwrap().split(' ');
    let method = first.next().unwrap();
    let url = Url::parse(&format!("http://x{}", first.next().unwrap())).unwrap();
    let is_form = header(&head, "content-type").is_some_and(|t| t.contains("urlencoded"));
    let form = if is_form { body.as_str() } else { "" };
    let params = url
        .query_pairs()
        .chain(url::form_urlencoded::parse(form.as_bytes()))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let request = Request {
        line: format!("{method} {}", url.path()),
        params,
        bearer: header(&head, "authorization").map(|v| v.replace("Bearer ", "")),
        body,
    };
    (stream, request)
}

fn header(head: &str, name: &str) -> Option<String> {
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim().to_owned())
}

async fn respond(mut stream: TcpStream, status: u16, body: &Value) {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
}

fn client() -> OAuthClient {
    OAuthClient::new("1-a.apps.googleusercontent.com", "GOCSPX-s").unwrap()
}

fn failure(status: u16, reason: &str) -> (u16, Value) {
    (
        status,
        json!({"error": {"code": status, "message": "m", "errors": [{"reason": reason}]}}),
    )
}

fn access(token: &str) -> (u16, Value) {
    (
        200,
        json!({"access_token": token, "expires_in": 3599, "token_type": "Bearer"}),
    )
}

/// Goes back to the app like the browser does.
async fn come_back(sign_in_url: &str, answer: &str) -> Request {
    let url = Url::parse(sign_in_url).unwrap();
    let params: HashMap<String, String> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let back = Url::parse(&params["redirect_uri"]).unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", back.port().unwrap()))
        .await
        .unwrap();
    let request = format!(
        "GET {}?state={}&{answer} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        back.path(),
        params["state"]
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    Request {
        line: sign_in_url.to_owned(),
        params,
        bearer: None,
        body: response,
    }
}

#[tokio::test]
async fn signs_in_and_says_who() {
    let google = Google::start(|request| match request.line.as_str() {
        "POST /token" => (
            200,
            json!({
                "access_token": "access-1", "expires_in": 3599, "refresh_token": "refresh-1",
                "scope": "https://www.googleapis.com/auth/youtube.force-ssl",
                "token_type": "Bearer",
            }),
        ),
        "GET /youtube/v3/channels" => (
            200,
            json!({"items": [{"id": ME, "snippet": {
                "title": "Me", "customUrl": "@me",
                "thumbnails": {"default": {"url": "https://yt3.example/a.jpg"}}
            }}]}),
        ),
        _ => failure(404, "notFound"),
    })
    .await;
    let sign_in = SignIn::start(&google.endpoints, &client()).await.unwrap();
    let url = sign_in.url().to_owned();
    // The secret and the verifier stay here.
    assert!(!url.contains("GOCSPX"));
    let allowed = tokio::spawn(sign_in.wait());
    let asked = come_back(
        &url,
        "code=4%2Fcode&scope=x&iss=https%3A%2F%2Faccounts.google.com",
    )
    .await;
    assert_eq!(asked.params["prompt"], "select_account consent");
    assert_eq!(asked.params["code_challenge_method"], "S256");
    let allowed = allowed.await.unwrap().unwrap();
    assert!(!format!("{allowed:?}").contains("4/code"));
    let tokens = allowed.tokens().await.unwrap();
    assert_eq!(tokens.refresh_token.expose(), "refresh-1");
    assert!(!format!("{tokens:?}").contains("-1"));

    let exchange = google.requests().remove(0);
    for (name, value) in [
        ("grant_type", "authorization_code"),
        ("code", "4/code"),
        ("client_id", "1-a.apps.googleusercontent.com"),
        ("client_secret", "GOCSPX-s"),
        ("redirect_uri", asked.params["redirect_uri"].as_str()),
    ] {
        assert_eq!(exchange.params[name], value);
    }
    assert!(!url.contains(&exchange.params["code_verifier"]));

    let quota = SharedQuota::default();
    let youtube = YouTube::from_tokens(&google.endpoints, client(), tokens, quota.clone());
    let me = youtube.my_channel().await.unwrap();
    assert_eq!(
        me,
        Channel {
            id: ME.to_owned(),
            title: "Me".to_owned(),
            handle: Some("@me".to_owned()),
            picture: Some("https://yt3.example/a.jpg".to_owned()),
        }
    );
    // The access token from the sign-in was enough.
    assert_eq!(google.lines(), ["POST /token", "GET /youtube/v3/channels"]);
    assert_eq!(google.requests()[1].bearer.as_deref(), Some("access-1"));
    assert_eq!(quota.lock().unwrap().used(Utc::now()), 1);
}

#[tokio::test]
async fn a_sign_in_can_fail_in_the_browser_or_at_google() {
    let google = Google::start(|request| match request.params["code"].as_str() {
        "bad-client" => (401, json!({"error": "invalid_client"})),
        "narrow" => (
            200,
            json!({"access_token": "a", "expires_in": 9, "refresh_token": "r", "scope": "openid"}),
        ),
        "no-refresh" => access("a"),
        _ => (
            400,
            json!({"error": "x", "error_description": "Odd <b>thing</b>"}),
        ),
    })
    .await;
    let mut errors = Vec::new();
    for answer in [
        "error=access_denied",
        "code=bad-client",
        "code=narrow",
        "code=no-refresh",
        "code=y",
    ] {
        let sign_in = SignIn::start(&google.endpoints, &client()).await.unwrap();
        let url = sign_in.url().to_owned();
        let finish = tokio::spawn(async move {
            let allowed = sign_in.wait().await?;
            Ok::<_, SignInFailed>(allowed.tokens().await?)
        });
        come_back(&url, answer).await;
        errors.push(finish.await.unwrap().unwrap_err());
    }
    assert_eq!(
        errors[0],
        SignInFailed::Browser(SignInError::Denied("access_denied"))
    );
    let kinds: Vec<ErrorKind> = errors[1..]
        .iter()
        .map(|err| match err {
            SignInFailed::Google(err) => err.kind,
            SignInFailed::Browser(err) => panic!("{err}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ErrorKind::BadClient,
            ErrorKind::NotAllowed,
            ErrorKind::Other,
            ErrorKind::Other
        ]
    );
    assert_eq!(
        errors[4].to_string(),
        "Google didn't accept the sign-in: Odd thing"
    );
}

#[tokio::test]
async fn sends_and_moderates() {
    let google = Google::start(|request| match request.line.as_str() {
        "POST /token" => access("access-1"),
        "GET /youtube/v3/videos" => (
            200,
            json!({"items": [{"id": VIDEO, "snippet": {"channelId": THEM},
                "liveStreamingDetails": {"activeLiveChatId": "chat-1"}}]}),
        ),
        "GET /youtube/v3/liveChat/messages" => (
            200,
            json!({"items": [
                {"id": "m1", "snippet": {"type": "textMessageEvent", "authorChannelId": THEM,
                    "publishedAt": "2026-12-22T03:00:00.123456+00:00",
                    "displayMessage": "hi", "textMessageDetails": {"messageText": "hi"}}},
                {"id": "m2", "snippet": {"type": "tombstone", "authorChannelId": THEM,
                    "publishedAt": "2026-12-22T03:00:01+00:00"}},
            ]}),
        ),
        "POST /youtube/v3/liveChat/messages" => (200, json!({"id": "m3"})),
        "POST /youtube/v3/liveChat/bans" => (200, json!({"id": "ban-1"})),
        line if line.starts_with("DELETE ") => (204, Value::Null),
        _ => failure(500, "internalError"),
    })
    .await;
    let quota = SharedQuota::default();
    let youtube = google.youtube(&quota);
    let video = youtube.live_video(VIDEO).await.unwrap();
    assert_eq!(
        (video.live_chat_id.as_str(), video.channel_id.as_str()),
        ("chat-1", THEM)
    );
    assert_eq!(
        youtube
            .send_message("chat-1", " one\ntwo ")
            .await
            .unwrap()
            .as_deref(),
        Some("m3")
    );
    let messages = youtube.recent_messages("chat-1").await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(
        (messages[0].id.as_str(), messages[0].text.as_str()),
        ("m1", "hi")
    );
    youtube.delete_message("m1").await.unwrap();
    let five_minutes = Duration::from_secs(300);
    youtube
        .time_out("chat-1", THEM, five_minutes)
        .await
        .unwrap();
    let ban = youtube.ban("chat-1", THEM).await.unwrap();
    youtube.unban(&ban.unwrap()).await.unwrap();

    let requests = google.requests();
    // One access token for all of it.
    assert_eq!(
        google
            .lines()
            .iter()
            .filter(|l| *l == "POST /token")
            .count(),
        1
    );
    assert_eq!(requests[0].params["refresh_token"], "refresh-1");
    assert_eq!(
        requests[2].json(),
        json!({"snippet": {"liveChatId": "chat-1", "type": "textMessageEvent",
            "textMessageDetails": {"messageText": "one two"}}})
    );
    assert_eq!(requests[4].params["id"], "m1");
    assert_eq!(
        requests[5].json(),
        json!({"snippet": {"liveChatId": "chat-1", "type": "temporary",
            "banDurationSeconds": "300", "bannedUserDetails": {"channelId": THEM}}})
    );
    assert_eq!(
        requests[6].json(),
        json!({"snippet": {"liveChatId": "chat-1", "type": "permanent",
            "bannedUserDetails": {"channelId": THEM}}})
    );
    assert_eq!(requests[7].params["id"], "ban-1");
    assert_eq!(
        quota.lock().unwrap().used(Utc::now()),
        1 + 20 + 5 + 20 + 3 * 200
    );
}

#[tokio::test]
async fn refuses_what_would_hit_the_wrong_target() {
    let google = Google::start(|_| access("a")).await;
    let youtube = google.youtube(&SharedQuota::default());
    let day = Duration::from_secs(86_400);
    for who in ["", "@them", "12345"] {
        let err = youtube.ban("chat-1", who).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Invalid, "{who}");
        let err = youtube.time_out("chat-1", who, day).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Invalid, "{who}");
    }
    for length in [Duration::ZERO, day + Duration::from_secs(1)] {
        let err = youtube.time_out("chat-1", THEM, length).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Invalid, "{length:?}");
    }
    for err in [
        youtube.delete_message("").await.unwrap_err(),
        youtube.unban(&BanId(String::new())).await.unwrap_err(),
        youtube.send_message("chat-1", " \n").await.unwrap_err(),
        youtube.live_video("x").await.unwrap_err(),
    ] {
        assert_eq!(err.kind, ErrorKind::Invalid);
    }
    assert!(google.requests().is_empty());
}

#[tokio::test]
async fn a_refused_access_token_is_renewed_once() {
    // Google takes only the second one.
    let count = Mutex::new(0);
    let google = Google::start(move |request| match request.line.as_str() {
        "POST /token" => {
            let mut count = count.lock().unwrap();
            *count += 1;
            access(&format!("access-{count}"))
        }
        _ if request.bearer.as_deref() == Some("access-2") => (200, json!({"id": "m"})),
        _ => failure(401, "authError"),
    })
    .await;
    let youtube = google.youtube(&SharedQuota::default());
    youtube.send_message("chat-1", "hi").await.unwrap();
    assert_eq!(google.requests().len(), 4);
    // And is kept.
    youtube.send_message("chat-1", "hi").await.unwrap();
    assert_eq!(google.requests().len(), 5);

    let google = Google::start(|request| match request.line.as_str() {
        "POST /token" => access("a"),
        _ => failure(401, "authError"),
    })
    .await;
    let err = google
        .youtube(&SharedQuota::default())
        .send_message("chat-1", "hi")
        .await
        .unwrap_err();
    // Google just gave out a new token, so the sign-in hasn't ended.
    assert_eq!(err.kind, ErrorKind::SignInRefused);
    assert_eq!(google.requests().len(), 4);
}

#[tokio::test]
async fn an_ended_sign_in_is_told_apart_from_no_internet() {
    let google = Google::start(|_| {
        (400, json!({"error": "invalid_grant", "error_description": "Token has been expired or revoked."}))
    })
    .await;
    let youtube = google.youtube(&SharedQuota::default());
    let err = youtube.my_channel().await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::SignedOut);

    // Nobody listens there.
    let port = TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let nowhere = Endpoints::local(&format!("http://127.0.0.1:{port}")).unwrap();
    let quota = SharedQuota::default();
    let youtube = YouTube::new(&nowhere, client(), Secret::new("r"), quota.clone());
    let err = youtube.my_channel().await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Network);
    assert!(!err.message.contains("127.0.0.1"), "{err}");
    let err = youtube.send_message("chat-1", "hi").await.unwrap_err();
    assert!(!err.may_have_worked());
    assert_eq!(quota.lock().unwrap().used(Utc::now()), 0);
}

#[tokio::test]
async fn failed_calls_count_and_are_not_repeated() {
    let google = Google::start(|request| match request.line.as_str() {
        "POST /token" => access("a"),
        "POST /youtube/v3/liveChat/bans" => failure(500, "internalError"),
        _ => failure(403, "quotaExceeded"),
    })
    .await;
    let quota = SharedQuota::default();
    let youtube = google.youtube(&quota);
    youtube.ban("chat-1", THEM).await.unwrap_err();
    assert_eq!(google.requests().len(), 2);
    let now = Utc::now();
    assert_eq!(quota.lock().unwrap().used(now), 200);
    let err = youtube.send_message("chat-1", "hi").await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::QuotaExceeded);
}

#[tokio::test]
async fn says_whether_it_may_have_worked() {
    let answer = |status, body: Value| {
        Google::start(move |request| match request.line.as_str() {
            "POST /token" => access("a"),
            _ => (status, body.clone()),
        })
    };
    // It worked, only without an ID.
    for body in [Value::Null, json!({}), json!([])] {
        let youtube = answer(200, body).await.youtube(&SharedQuota::default());
        assert_eq!(youtube.send_message("chat-1", "hi").await, Ok(None));
        assert_eq!(youtube.ban("chat-1", THEM).await, Ok(None));
    }
    for (status, maybe) in [(500, true), (503, true), (400, false), (403, false)] {
        let youtube = answer(status, Value::Null)
            .await
            .youtube(&SharedQuota::default());
        let err = youtube.ban("chat-1", THEM).await.unwrap_err();
        assert_eq!(err.may_have_worked(), maybe, "{status}");
        let err = youtube.live_video(VIDEO).await.unwrap_err();
        assert!(!err.may_have_worked(), "{status}");
    }
    // The connection breaks after the request.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (stream, request) = read(stream).await;
            if request.line == "POST /token" {
                respond(stream, 200, &access("a").1).await;
            }
        }
    });
    let endpoints = Endpoints::local(&format!("http://127.0.0.1:{port}")).unwrap();
    let youtube = YouTube::new(
        &endpoints,
        client(),
        Secret::new("r"),
        SharedQuota::default(),
    );
    let err = youtube.ban("chat-1", THEM).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Network);
    assert!(err.may_have_worked());
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let elsewhere = Google::start(|_| access("stolen")).await;
    let to = elsewhere.endpoints.token.to_string();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (mut stream, _) = read(stream).await;
            let response = format!(
                "HTTP/1.1 307 X\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let endpoints = Endpoints::local(&format!("http://127.0.0.1:{port}")).unwrap();
    let youtube = YouTube::new(
        &endpoints,
        client(),
        Secret::new("r"),
        SharedQuota::default(),
    );
    youtube.my_channel().await.unwrap_err();
    assert!(elsewhere.requests().is_empty());
}

#[tokio::test]
async fn signs_out() {
    let google = Google::start(|request| match request.params["token"].as_str() {
        "gone" => (400, json!({"error": "invalid_token"})),
        "broken" => (500, json!({"error": "server_error"})),
        _ => (200, json!({})),
    })
    .await;
    for (token, ok) in [("refresh-1", true), ("gone", true), ("broken", false)] {
        let result = revoke(&google.endpoints, &Secret::new(token)).await;
        assert_eq!(result.is_ok(), ok, "{token}");
    }
    assert_eq!(google.lines()[0], "POST /revoke");
}

#[tokio::test]
async fn calls_that_wait_for_a_token_fail_together() {
    let google = Google::start(|_| (503, Value::Null)).await;
    let youtube = google.youtube(&SharedQuota::default());
    let (a, b, c) = tokio::join!(
        youtube.send_message("chat-1", "a"),
        youtube.send_message("chat-1", "b"),
        youtube.ban("chat-1", THEM),
    );
    assert!(a.is_err() && b.is_err() && !c.unwrap_err().may_have_worked());
    assert_eq!(google.lines(), ["POST /token"]);
    // The next one tries again.
    youtube.send_message("chat-1", "d").await.unwrap_err();
    assert_eq!(google.requests().len(), 2);
}
