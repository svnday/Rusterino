//! Tests against a tiny local HTTP server that answers with canned replies.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

/// A request the fake server received.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    /// Path and query, e.g. `/streams?user_login=a`.
    target: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

type Reply = Box<dyn Fn(&Seen) -> (u16, String) + Send + Sync>;

/// Starts a server that answers every request with `reply`; returns its
/// base URL and the requests it saw.
async fn serve(reply: Reply) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let reply = Arc::new(reply);
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let reply = reply.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // Read headers, then Content-Length bytes of body.
                let (head_end, content_length) = loop {
                    let n = socket.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                        let len = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        break (pos + 4, len);
                    }
                };
                while buf.len() < head_end + content_length {
                    let n = socket.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let mut lines = head.lines();
                let mut first = lines.next().unwrap().split(' ');
                let seen = Seen {
                    method: first.next().unwrap().to_owned(),
                    target: first.next().unwrap().to_owned(),
                    headers: lines
                        .filter_map(|l| l.split_once(':'))
                        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
                        .collect(),
                    body: String::from_utf8_lossy(&buf[head_end..]).to_string(),
                };
                let (status, body) = reply(&seen);
                log.lock().unwrap().push(seen);
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}/"), seen)
}

async fn helix(reply: Reply) -> (Helix, Arc<Mutex<Vec<Seen>>>) {
    let (url, seen) = serve(reply).await;
    let helix = Helix::with_base_url(chatterino_providers::http_client(), &url);
    helix.update("clientid", "oauth:token123");
    (helix, seen)
}

fn error(status: u16, message: &str) -> (u16, String) {
    (
        status,
        serde_json::json!({ "error": "x", "status": status, "message": message }).to_string(),
    )
}

#[tokio::test]
async fn sends_credentials_and_parses_users() {
    let (helix, seen) = helix(Box::new(|_| {
        (
            200,
            r#"{"data":[{"id":"11148817","login":"pajlada","display_name":"pajlada","created_at":"2010-03-27T11:22:50Z","profile_image_url":"https://img/p.png"}]}"#.into(),
        )
    }))
    .await;
    let user = helix.get_user_by_name("pajlada").await.unwrap();
    assert_eq!(user.id, "11148817");
    assert_eq!(user.created_at, "2010-03-27T11:22:50Z");
    assert_eq!(user.description, "", "missing fields default to empty");

    let req = seen.lock().unwrap()[0].clone();
    assert_eq!(req.method, "GET");
    assert_eq!(req.target, "/users?login=pajlada");
    assert_eq!(req.header("Client-ID"), Some("clientid"));
    assert_eq!(req.header("Authorization"), Some("Bearer token123"));
    assert_eq!(req.header("Accept"), Some("application/json"));
}

#[tokio::test]
async fn missing_user_is_an_error() {
    let (helix, _) = helix(Box::new(|_| (200, r#"{"data":[]}"#.into()))).await;
    assert!(helix.get_user_by_id("1").await.is_err());
}

#[tokio::test]
async fn streams_offline_live_and_expired_login() {
    let (helix, seen) = helix(Box::new(|req| {
        if req.target.contains("user_login=live") {
            (
                200,
                r#"{"data":[{"id":"1","user_login":"live","game_name":"Just Chatting","type":"live","title":"hi","viewer_count":1234,"started_at":"2026-12-11T01:00:00Z","tags":["English"]}]}"#.into(),
            )
        } else if req.target.contains("user_login=expired") {
            error(401, "Invalid OAuth token")
        } else {
            (200, r#"{"data":[]}"#.into())
        }
    }))
    .await;
    let live = helix.get_stream_by_name("live").await.unwrap().unwrap();
    assert_eq!(live.viewer_count, 1234);
    assert_eq!(live.kind, "live");
    assert_eq!(live.tags, ["English"]);
    assert!(helix.get_stream_by_name("offline").await.unwrap().is_none());
    let err = helix.get_stream_by_name("expired").await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::UserNotAuthorized);
    assert_eq!(err.status, Some(401));

    helix.fetch_streams(&["1", "2"], &["x"]).await.unwrap();
    assert_eq!(
        seen.lock().unwrap().last().unwrap().target,
        "/streams?user_id=1&user_id=2&user_login=x"
    );
}

#[tokio::test]
async fn followers_total_and_specified_user() {
    let (helix, seen) = helix(Box::new(|req| {
        if req.target.contains("broadcaster_id=bad") {
            error(400, "Invalid broadcaster_id")
        } else {
            (
                200,
                r#"{"total":42,"data":[{"user_id":"7","user_login":"bob","user_name":"Bob","followed_at":"2020-01-01T00:00:00Z"}]}"#.into(),
            )
        }
    }))
    .await;
    let all = helix.get_channel_followers("1", None).await.unwrap();
    assert_eq!(all.total, 42);
    assert!(all.specified_follower.is_none());
    let bob = helix.get_channel_followers("1", Some("7")).await.unwrap();
    assert_eq!(
        bob.specified_follower.unwrap().followed_at,
        "2020-01-01T00:00:00Z"
    );
    assert_eq!(
        seen.lock().unwrap()[1].target,
        "/channels/followers?broadcaster_id=1&user_id=7"
    );
    let err = helix.get_channel_followers("bad", None).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (ErrorKind::Forwarded, "Invalid broadcaster_id")
    );
}

#[tokio::test]
async fn chatters_follow_the_cursor_until_the_limit() {
    let (helix, seen) = helix(Box::new(|req| {
        let body = if req.target.contains("after=page2") {
            r#"{"data":[{"user_login":"c"}],"total":3,"pagination":{}}"#
        } else {
            r#"{"data":[{"user_login":"a"},{"user_login":"b"}],"total":3,"pagination":{"cursor":"page2"}}"#
        };
        (200, body.into())
    }))
    .await;
    let all = helix.get_chatters("1", "2", 5000).await.unwrap();
    assert_eq!(all.chatters.len(), 3);
    assert_eq!(all.total, 3);
    assert_eq!(
        seen.lock().unwrap()[0].target,
        "/chat/chatters?broadcaster_id=1&moderator_id=2&first=1000"
    );
    // Stops once it has enough, without fetching page 2.
    let first = helix.get_chatters("1", "2", 2).await.unwrap();
    assert_eq!(first.chatters.len(), 2);
    assert_eq!(seen.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn followed_channels_follow_the_cursor() {
    let (helix, seen) = helix(Box::new(|req| {
        let body = if req.target.contains("after=p2") {
            r#"{"data":[{"broadcaster_id":"2","broadcaster_login":"b","broadcaster_name":"B","followed_at":"x"}],"pagination":{}}"#
        } else {
            r#"{"data":[{"broadcaster_id":"1","broadcaster_login":"a","broadcaster_name":"A","followed_at":"x"}],"pagination":{"cursor":"p2"}}"#
        };
        (200, body.into())
    }))
    .await;
    let all = helix.get_followed_channels("7").await.unwrap();
    let logins: Vec<_> = all.iter().map(|c| c.broadcaster_login.as_str()).collect();
    assert_eq!(logins, ["a", "b"]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].target, "/channels/followed?user_id=7&first=100");
    assert_eq!(
        seen[1].target,
        "/channels/followed?user_id=7&first=100&after=p2"
    );
}

#[tokio::test]
async fn followed_streams_are_parsed_and_errors_forwarded() {
    let (helix, seen) = helix(Box::new(|req| {
        if req.target.contains("user_id=bad") {
            error(401, "Missing scope: user:read:follows")
        } else {
            (
                200,
                r#"{"data":[{"user_id":"1","user_login":"a","user_name":"A","game_name":"G","title":"T","viewer_count":5,"started_at":"2026-01-01T00:00:00Z"}],"pagination":{}}"#.into(),
            )
        }
    }))
    .await;
    let streams = helix.get_followed_streams("7").await.unwrap();
    assert_eq!(streams.len(), 1);
    assert_eq!(
        (streams[0].viewer_count, streams[0].game_name.as_str()),
        (5, "G")
    );
    assert_eq!(
        seen.lock().unwrap()[0].target,
        "/streams/followed?user_id=7&first=100"
    );
    let err = helix.get_followed_streams("bad").await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (ErrorKind::Forwarded, "Missing scope: user:read:follows")
    );
}

#[tokio::test]
async fn list_errors_are_classified_like_cpp() {
    let (helix, _) = helix(Box::new(|req| {
        if req.target.starts_with("/chat/chatters") {
            error(401, "Missing scope: moderator:read:chatters")
        } else if req.target.starts_with("/moderation/moderators") {
            error(401, "Invalid OAuth token")
        } else {
            error(401, "The ID in broadcaster_id must match the user ID found in the request's OAuth token.")
        }
    }))
    .await;
    assert_eq!(
        helix.get_chatters("1", "2", 10).await.unwrap_err().kind,
        ErrorKind::UserMissingScope
    );
    assert_eq!(
        helix.get_moderators("1", 10).await.unwrap_err().kind,
        ErrorKind::UserNotAuthorized
    );
    assert_eq!(
        helix.get_channel_vips("1").await.unwrap_err().kind,
        ErrorKind::UserNotBroadcaster
    );
}

#[tokio::test]
async fn ban_and_timeout_send_the_cpp_payload() {
    let (helix, seen) = helix(Box::new(|req| {
        if req.body.contains("\"user_id\":\"banned\"") {
            error(
                400,
                "The user specified in the user_id field is already banned.",
            )
        } else if req.body.contains("\"user_id\":\"staff\"") {
            error(
                400,
                "The user specified in the user_id field may not be banned.",
            )
        } else if req.body.contains("\"user_id\":\"busy\"") {
            error(409, "conflict")
        } else if req.body.contains("\"user_id\":\"slow\"") {
            error(429, "slow down")
        } else {
            (200, r#"{"data":[]}"#.into())
        }
    }))
    .await;
    helix
        .ban_user("1", "2", "3", Some(600), "spam")
        .await
        .unwrap();
    let req = seen.lock().unwrap()[0].clone();
    assert_eq!(req.method, "POST");
    assert_eq!(
        req.target,
        "/moderation/bans?broadcaster_id=1&moderator_id=2"
    );
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"data": {"user_id": "3", "reason": "spam", "duration": 600}})
    );
    helix.ban_user("1", "2", "4", None, "").await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[1].body).unwrap();
    assert!(
        body["data"].get("duration").is_none(),
        "a ban has no duration"
    );

    let kind = |user: &'static str| {
        let helix = helix.clone();
        async move {
            helix
                .ban_user("1", "2", user, None, "")
                .await
                .unwrap_err()
                .kind
        }
    };
    assert_eq!(kind("banned").await, ErrorKind::TargetBanned);
    assert_eq!(kind("staff").await, ErrorKind::CannotBanUser);
    assert_eq!(kind("busy").await, ErrorKind::ConflictingOperation);
    assert_eq!(kind("slow").await, ErrorKind::Ratelimited);
}

#[tokio::test]
async fn unban_delete_and_automod() {
    let (helix, seen) = helix(Box::new(|req| {
        match (req.method.as_str(), req.target.split('?').next().unwrap()) {
            ("DELETE", "/moderation/bans") if req.target.contains("user_id=free") => error(
                400,
                "The user in the user_id query parameter is not banned.",
            ),
            ("DELETE", "/moderation/bans") => (204, String::new()),
            ("DELETE", "/moderation/chat") if req.target.contains("message_id=gone") => {
                error(404, "not found")
            }
            ("DELETE", "/moderation/chat") => (204, String::new()),
            ("POST", "/moderation/automod/message") if req.body.contains("done") => {
                error(400, "already processed")
            }
            ("POST", "/moderation/automod/message") => (204, String::new()),
            _ => error(500, "?"),
        }
    }))
    .await;
    helix.unban_user("1", "2", "3").await.unwrap();
    assert_eq!(
        seen.lock().unwrap()[0].target,
        "/moderation/bans?broadcaster_id=1&moderator_id=2&user_id=3"
    );
    assert_eq!(
        helix.unban_user("1", "2", "free").await.unwrap_err().kind,
        ErrorKind::TargetNotBanned
    );

    helix.delete_chat_messages("1", "2", None).await.unwrap();
    assert_eq!(
        seen.lock().unwrap()[2].target,
        "/moderation/chat?broadcaster_id=1&moderator_id=2",
        "no message id clears the chat"
    );
    assert_eq!(
        helix
            .delete_chat_messages("1", "2", Some("gone"))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::MessageUnavailable
    );

    helix
        .manage_automod_messages("2", "m1", "ALLOW")
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[4].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"user_id": "2", "msg_id": "m1", "action": "ALLOW"})
    );
    assert_eq!(
        helix
            .manage_automod_messages("2", "done", "DENY")
            .await
            .unwrap_err()
            .kind,
        ErrorKind::MessageAlreadyProcessed
    );
}

#[tokio::test]
async fn moderators_and_vips_are_classified_like_cpp() {
    let (helix, seen) = helix(Box::new(|req| {
        let id = req.target.split("user_id=").nth(1).unwrap_or("");
        match (req.method.as_str(), req.target.split('?').next().unwrap(), id) {
            ("POST", "/moderation/moderators", "mod") => error(400, "user is already a mod"),
            ("POST", "/moderation/moderators", "vip") => error(422, "user is a vip"),
            ("POST", "/moderation/moderators", "scope") => {
                error(401, "Missing scope: channel:manage:moderators")
            }
            ("DELETE", "/moderation/moderators", "x") => error(400, "user is not a mod"),
            ("POST", "/channels/vips", "x") => {
                error(401, "The ID in broadcaster_id must match the user ID found in the request's OAuth token.")
            }
            ("DELETE", "/channels/vips", "x") => error(422, "The user is not a VIP"),
            (_, _, "slow") => error(429, "slow down"),
            _ => (204, String::new()),
        }
    }))
    .await;
    helix.add_channel_moderator("1", "3").await.unwrap();
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].method, "POST");
        assert_eq!(
            seen[0].target,
            "/moderation/moderators?broadcaster_id=1&user_id=3"
        );
    }
    let kind = |r: Result<(), Error>| r.unwrap_err().kind;
    assert_eq!(
        kind(helix.add_channel_moderator("1", "mod").await),
        ErrorKind::TargetAlreadyModded
    );
    assert_eq!(
        kind(helix.add_channel_moderator("1", "vip").await),
        ErrorKind::TargetIsVIP
    );
    assert_eq!(
        kind(helix.add_channel_moderator("1", "scope").await),
        ErrorKind::UserMissingScope
    );
    assert_eq!(
        kind(helix.add_channel_moderator("1", "slow").await),
        ErrorKind::Ratelimited
    );
    helix.remove_channel_moderator("1", "3").await.unwrap();
    assert_eq!(
        kind(helix.remove_channel_moderator("1", "x").await),
        ErrorKind::TargetNotModded
    );
    helix.add_channel_vip("1", "3").await.unwrap();
    assert_eq!(
        seen.lock().unwrap().last().unwrap().target,
        "/channels/vips?broadcaster_id=1&user_id=3"
    );
    assert_eq!(
        kind(helix.add_channel_vip("1", "x").await),
        ErrorKind::UserNotAuthorized
    );
    helix.remove_channel_vip("1", "3").await.unwrap();
    assert_eq!(seen.lock().unwrap().last().unwrap().method, "DELETE");
    let err = helix.remove_channel_vip("1", "x").await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (ErrorKind::Forwarded, "The user is not a VIP")
    );
}

#[tokio::test]
async fn network_errors_are_unknown() {
    // Nothing listens on this port.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    drop(listener);
    let helix = Helix::with_base_url(chatterino_providers::http_client(), &url);
    let err = helix.get_user_by_id("1").await.unwrap_err();
    assert_eq!((err.kind, err.status), (ErrorKind::Unknown, None));
    assert!(!helix.has_credentials());
}

#[test]
fn case_insensitive_prefixes() {
    assert!(starts_with_ci("missing SCOPE: x", "Missing scope"));
    assert!(!starts_with_ci("Miss", "Missing scope"));
    assert!(!starts_with_ci("Missing scopé", "Missing scopex"));
}

#[tokio::test]
async fn cheermotes_read_dark_images_of_each_tier() {
    let (helix, seen) = helix(Box::new(|_| {
        (
            200,
            r##"{"data":[{"prefix":"Cheer","type":"global_first_party","tiers":[
                {"id":"100","color":"#979797","min_bits":100,"images":{
                    "dark":{"animated":{"1":"a1","2":"a2","4":"a4"},"static":{"1":"s1","2":"s2","4":"s4"}},
                    "light":{"animated":{"1":"x"},"static":{"1":"x"}}}},
                {"id":"1","min_bits":1}]}]}"##
                .into(),
        )
    }))
    .await;
    let sets = helix.get_cheermotes("42").await.unwrap();
    assert_eq!(
        seen.lock().unwrap()[0].target,
        "/bits/cheermotes?broadcaster_id=42"
    );
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].prefix, "Cheer");
    let tier = &sets[0].tiers[0];
    assert_eq!((tier.min_bits, tier.color.as_str()), (100, "#979797"));
    assert_eq!(tier.dark_animated.url_2x, "a2");
    assert_eq!(tier.dark_static.url_4x, "s4");
    // Missing fields stay empty.
    assert_eq!(sets[0].tiers[1].dark_static, CheermoteImage::default());
}

#[tokio::test]
async fn sends_a_whisper_and_maps_its_errors() {
    let (helix, seen) = helix(Box::new(|_| (204, String::new()))).await;
    helix.send_whisper("1", "2", "hi there").await.unwrap();
    let req = seen.lock().unwrap()[0].clone();
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/whispers?from_user_id=1&to_user_id=2");
    assert_eq!(req.body, r#"{"message":"hi there"}"#);

    for (status, message, kind) in [
        (
            400,
            "A user cannot whisper themself",
            ErrorKind::WhisperSelf,
        ),
        (400, "other", ErrorKind::Forwarded),
        (
            401,
            "Missing scope: user:manage:whispers",
            ErrorKind::UserMissingScope,
        ),
        (
            401,
            "The sender does not have a verified phone number.",
            ErrorKind::NoVerifiedPhone,
        ),
        (
            403,
            "The recipient's settings prevent this sender from whispering them.",
            ErrorKind::RecipientBlockedUser,
        ),
        (403, "nope", ErrorKind::UserNotAuthorized),
        (429, "slow down", ErrorKind::Ratelimited),
        (500, "boom", ErrorKind::Unknown),
    ] {
        let (helix, _) = helix_for_error(status, message).await;
        let err = helix.send_whisper("1", "2", "x").await.unwrap_err();
        assert_eq!(err.kind, kind, "{status} {message}");
    }
}

async fn helix_for_error(status: u16, message: &str) -> (Helix, Arc<Mutex<Vec<Seen>>>) {
    let message = message.to_owned();
    helix(Box::new(move |_| error(status, &message))).await
}

#[tokio::test]
async fn updates_the_chat_color() {
    let (helix, seen) = helix(Box::new(|_| (204, String::new()))).await;
    helix.update_user_chat_color("1", "hot_pink").await.unwrap();
    let req = seen.lock().unwrap()[0].clone();
    assert_eq!(req.method, "PUT");
    assert_eq!(req.target, "/chat/color");
    // Key order depends on serde_json's `preserve_order` feature.
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "user_id": "1", "color": "hot_pink" })
    );

    let (helix, _) = helix_for_error(400, "Invalid color: x").await;
    let err = helix.update_user_chat_color("1", "x").await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidColor);
    let (helix, _) = helix_for_error(401, "Missing scope: user:manage:chat_color").await;
    let err = helix.update_user_chat_color("1", "x").await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::UserMissingScope);
}

#[tokio::test]
async fn user_blocks_follow_pagination() {
    let (helix, seen) = helix(Box::new(|req| {
        let body = if req.target.contains("after=next") {
            r#"{"data":[{"user_id":"3","user_login":"c","display_name":"C"}],"pagination":{}}"#
        } else {
            r#"{"data":[{"user_id":"1","user_login":"a","display_name":"A"},{"user_id":"2","user_login":"b","display_name":"B"}],"pagination":{"cursor":"next"}}"#
        };
        (200, body.to_owned())
    }))
    .await;
    let blocks = helix.get_user_blocks("me").await.unwrap();
    let ids: Vec<_> = blocks.iter().map(|b| b.user_id.as_str()).collect();
    assert_eq!(ids, ["1", "2", "3"]);
    assert!(
        seen.lock().unwrap()[0]
            .target
            .starts_with("/users/blocks?broadcaster_id=me&first=100")
    );
}

#[tokio::test]
async fn warn_chat_settings_suspicious_and_shield() {
    let (helix, seen) = helix(Box::new(|req| {
        match (req.method.as_str(), req.target.split('?').next().unwrap()) {
            ("POST", "/moderation/warnings") if req.body.contains("\"mod\"") => error(
                400,
                "The user specified in the user_id field may not be warned.",
            ),
            ("POST", "/moderation/warnings") => (200, r#"{"data":[]}"#.to_owned()),
            ("PATCH", "/chat/settings") if req.body.contains("follower_mode_duration") => error(
                400,
                "The value in follower_mode_duration must be in the range 0 through 129600.",
            ),
            ("PATCH", "/chat/settings") => (200, r#"{"data":[{}]}"#.to_owned()),
            ("POST", "/moderation/suspicious_users") => error(400, "Bad user"),
            ("DELETE", "/moderation/suspicious_users") => (403, String::new()),
            ("PUT", "/moderation/shield_mode") if req.body.contains("true") => {
                (200, r#"{"data":[{"is_active":true}]}"#.to_owned())
            }
            ("PUT", "/moderation/shield_mode") => {
                error(403, "Requester does not have permissions to do that")
            }
            _ => error(500, "?"),
        }
    }))
    .await;

    helix.warn_user("1", "2", "3", "be nice").await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[0].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"data": {"reason": "be nice", "user_id": "3"}})
    );
    assert_eq!(
        helix
            .warn_user("1", "2", "mod", "x")
            .await
            .unwrap_err()
            .kind,
        ErrorKind::CannotWarnUser
    );

    helix.update_slow_mode("1", "2", Some(30)).await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[2].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"slow_mode": true, "slow_mode_wait_time": 30})
    );
    helix.update_slow_mode("1", "2", None).await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[3].body).unwrap();
    assert_eq!(body, serde_json::json!({"slow_mode": false}));
    assert_eq!(
        helix
            .update_follower_mode("1", "2", Some(999_999))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::OutOfRange
    );

    let err = helix
        .add_suspicious_user("1", "2", "3", true)
        .await
        .unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (ErrorKind::Forwarded, "Bad user")
    );
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[5].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"user_id": "3", "status": "RESTRICTED"})
    );
    let err = helix
        .remove_suspicious_user("1", "2", "3")
        .await
        .unwrap_err();
    assert_eq!(err.message, "403");

    assert!(helix.update_shield_mode("1", "2", true).await.unwrap());
    assert_eq!(
        helix
            .update_shield_mode("1", "2", false)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::MissingPermission
    );
}

#[tokio::test]
async fn channel_endpoints_send_the_cpp_requests() {
    let (helix, seen) = helix(Box::new(|req| {
        match (req.method.as_str(), req.target.split('?').next().unwrap()) {
            ("POST", "/chat/announcements") => (204, String::new()),
            ("POST", "/raids") if req.target.contains("to_broadcaster_id=1") => error(
                400,
                "The IDs in from_broadcaster_id and to_broadcaster_id cannot be the same.",
            ),
            ("POST", "/raids") => (200, r#"{"data":[]}"#.to_owned()),
            ("DELETE", "/raids") => error(404, "no raid"),
            ("POST", "/chat/shoutouts") => (500, String::new()),
            ("POST", "/channels/commercial") => (
                200,
                r#"{"data":[{"length":30,"message":"","retry_after":480}]}"#.to_owned(),
            ),
            ("POST", "/clips") if req.target.contains("title=") => {
                error(403, "Clipping is restricted for this channel")
            }
            ("POST", "/clips") => (
                202,
                r#"{"data":[{"id":"Slug","edit_url":"https://e"}]}"#.to_owned(),
            ),
            ("POST", "/streams/markers") => (
                200,
                r#"{"data":[{"id":"m","position_seconds":95,"description":"hi"}]}"#.to_owned(),
            ),
            ("PATCH", "/channels") => error(
                401,
                "The ID in broadcaster_id must match the user ID found in the request's OAuth token.",
            ),
            _ => error(500, "?"),
        }
    }))
    .await;

    helix
        .send_chat_announcement("1", "2", "hello", "blue")
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[0].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"message": "hello", "color": "blue"})
    );

    assert_eq!(
        helix.start_raid("1", "1").await.unwrap_err().kind,
        ErrorKind::CantRaidYourself
    );
    helix.start_raid("1", "5").await.unwrap();
    assert_eq!(
        helix.cancel_raid("1").await.unwrap_err().kind,
        ErrorKind::NoRaidPending
    );

    let err = helix.send_shoutout("1", "5", "2").await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (ErrorKind::Unknown, "Twitch internal server error")
    );

    let ad = helix.start_commercial("1", 30).await.unwrap();
    assert_eq!((ad.length, ad.retry_after), (30, 480));

    let clip = helix.create_clip("1", "", Some(30)).await.unwrap();
    assert_eq!(
        (clip.id.as_str(), clip.edit_url.as_str()),
        ("Slug", "https://e")
    );
    assert!(
        seen.lock().unwrap()[6]
            .target
            .ends_with("broadcaster_id=1&duration=30")
    );
    assert_eq!(
        helix.create_clip("1", "x", None).await.unwrap_err().kind,
        ErrorKind::ClipsDisabled
    );

    let marker = helix.create_stream_marker("1", "").await.unwrap();
    assert_eq!(marker.position_seconds, 95);
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[8].body).unwrap();
    assert_eq!(body, serde_json::json!({"user_id": "1"}));

    assert_eq!(
        helix
            .update_channel("1", "", "", "title")
            .await
            .unwrap_err()
            .kind,
        ErrorKind::UserNotAuthorized
    );
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[9].body).unwrap();
    assert_eq!(body, serde_json::json!({"title": "title"}));
    helix.update_channel("1", "", "", "").await.unwrap();
    assert_eq!(
        seen.lock().unwrap().len(),
        10,
        "nothing to change sends nothing"
    );
}

#[tokio::test]
async fn user_emotes_follow_pagination() {
    let (helix, seen) = helix(Box::new(|req| {
        let body = if req.target.contains("after=next") {
            r#"{"data":[{"id":"3","name":"c","emote_type":"globals","emote_set_id":"0","owner_id":"0"}],"pagination":{}}"#
        } else {
            r#"{"data":[{"id":"1","name":"a"},{"id":"2","name":"b"}],"pagination":{"cursor":"next"}}"#
        };
        (200, body.to_owned())
    }))
    .await;
    let emotes = helix.get_user_emotes("me").await.unwrap();
    let names: Vec<_> = emotes.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["a", "b", "c"]);
    assert_eq!(emotes[2].emote_type, "globals");
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].target, "/chat/emotes/user?user_id=me");
    assert_eq!(seen[1].target, "/chat/emotes/user?user_id=me&after=next");
}

#[tokio::test]
async fn polls_and_predictions_send_the_cpp_payloads() {
    let (helix, seen) = helix(Box::new(|req| {
        match (req.method.as_str(), req.target.split('?').next().unwrap()) {
            ("POST", "/polls") => (200, r#"{"data":[]}"#.to_owned()),
            ("GET", "/polls") => (
                200,
                r#"{"data":[{"id":"p","title":"T","status":"ACTIVE","choices":[{"id":"a","title":"A","votes":3}]}]}"#.to_owned(),
            ),
            ("PATCH", "/polls") => (200, r#"{"data":[]}"#.to_owned()),
            ("POST", "/predictions") => error(400, "Title too long"),
            ("PATCH", "/predictions") => (
                200,
                r#"{"data":[{"id":"x","title":"P","status":"RESOLVED","winning_outcome_id":"o1","outcomes":[{"id":"o1","title":"Yes","users":2,"channel_points":500}]}]}"#.to_owned(),
            ),
            _ => error(500, "?"),
        }
    }))
    .await;

    helix
        .create_poll("1", "T", &["A".to_owned(), "B".to_owned()], 60, 10)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[0].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "broadcaster_id": "1", "title": "T", "duration": 60,
            "choices": [{"title": "A"}, {"title": "B"}],
            "channel_points_voting_enabled": true, "channel_points_per_vote": 10,
        })
    );

    let polls = helix.get_polls("1", 1).await.unwrap();
    assert_eq!(polls[0].choices[0].votes, 3);
    assert_eq!(
        seen.lock().unwrap()[1].target,
        "/polls?broadcaster_id=1&first=1"
    );
    assert_eq!(
        helix.end_poll("1", "p", true).await.unwrap_err().message,
        "Not found",
        "an empty reply is an error, not a crash"
    );
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[2].body).unwrap();
    assert_eq!(body["status"], "ARCHIVED");

    let err = helix
        .create_prediction("1", "T", &["A".to_owned()], 30)
        .await
        .unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (ErrorKind::Forwarded, "Title too long")
    );

    let p = helix.end_prediction("1", "x", false, "o1").await.unwrap();
    assert_eq!(p.winning_outcome_id.as_deref(), Some("o1"));
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[4].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"broadcaster_id": "1", "id": "x", "status": "RESOLVED", "winning_outcome_id": "o1"})
    );
}

#[tokio::test]
async fn followed_channel_and_channel_emotes() {
    let (helix, seen) = helix(Box::new(|req| {
        let body = if req.target.starts_with("/channels/followed") {
            if req.target.contains("broadcaster_id=1") {
                r#"{"data":[{"broadcaster_id":"1","followed_at":"x"}],"pagination":{}}"#
            } else {
                r#"{"data":[],"pagination":{}}"#
            }
        } else {
            r#"{"data":[{"id":"9","name":"fFollow","emote_type":"follower"},{"id":"8","name":"fSub","emote_type":"subscriptions"}]}"#
        };
        (200, body.to_owned())
    }))
    .await;
    assert!(helix.get_followed_channel("me", "1").await.unwrap());
    assert!(!helix.get_followed_channel("me", "2").await.unwrap());
    let emotes = helix.get_channel_emotes("1").await.unwrap();
    assert_eq!(emotes[0].emote_type, "follower");
    assert_eq!(
        seen.lock().unwrap()[2].target,
        "/chat/emotes?broadcaster_id=1"
    );
}

#[tokio::test]
async fn pins_send_the_cpp_requests() {
    let (helix, seen) = helix(Box::new(|req| {
        match (req.method.as_str(), req.target.split('?').next().unwrap()) {
            ("POST", "/chat/messages") => (
                200,
                r#"{"data":[{"message_id":"m1","is_sent":true}]}"#.to_owned(),
            ),
            ("PUT", "/chat/pins") => error(409, "already"),
            ("PATCH", "/chat/pins") => (204, String::new()),
            ("GET", "/chat/pins") => (
                200,
                r#"{"data":[{"message_id":"m1","pinned_by_user_login":"mod","message":{"text":"hi"},"starts_at":"2026-01-01T00:00:00Z","ends_at":null}]}"#.to_owned(),
            ),
            ("DELETE", "/chat/pins") => (404, String::new()),
            _ => error(500, "?"),
        }
    }))
    .await;

    let sent = helix
        .send_chat_message("1", "2", "hello", true, None)
        .await
        .unwrap();
    assert!(sent.is_sent);
    assert_eq!(sent.id, "m1");
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[0].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"broadcaster_id": "1", "sender_id": "2", "message": "hello", "pin": true})
    );

    let err = helix
        .pin_chat_message("1", "2", "m1", Some(60), false)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::AlreadyPinned);
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[1].body).unwrap();
    assert_eq!(body["duration_seconds"], 60);
    helix
        .pin_chat_message("1", "2", "m1", None, true)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[2].body).unwrap();
    assert!(body.get("duration_seconds").is_none());

    let pin = helix
        .get_pinned_chat_message("1", "2")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((pin.message.text.as_str(), pin.ends_at), ("hi", None));
    assert_eq!(
        seen.lock().unwrap()[3].target,
        "/chat/pins?broadcaster_id=1&moderator_id=2"
    );

    let err = helix.unpin_chat_message("1", "2", "m1").await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (ErrorKind::MessageNotFound, "404")
    );
}
