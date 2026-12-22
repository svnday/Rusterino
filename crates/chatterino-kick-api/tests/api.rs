//! Sign-in and mod actions against a stand-in for Kick and the sign-in
//! server.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use chatterino_kick::UserId;
use chatterino_kick_api::{
    AuthError, Broadcaster, Error, KickApi, Login, MessageId, SignInServer, SignOutError, Target,
    TimeoutLength, Tokens,
};
use chatterino_signin::{Secret, SecretStore, StoreError};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct Seen {
    /// Method and path with query, e.g. `POST /api/kick/token`.
    what: String,
    authorization: String,
    body: String,
}

impl Seen {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_default()
    }
}

/// Status, extra headers and body; status 0 hangs up without an answer,
/// and a body with [`CUT`] breaks off there.
type Answer = (u16, &'static str, String);

const CUT: &str = "(cut)";

struct Kick {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Kick {
    async fn start(answer: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, answer) = (seen.clone(), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (log, answer) = (log.clone(), answer.clone());
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let (head, body) = loop {
                        let mut chunk = [0; 4096];
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        request.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&request).into_owned();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else {
                            continue;
                        };
                        let wanted = header(head, "content-length").parse().unwrap_or(0);
                        if body.len() >= wanted {
                            break (head.to_owned(), body.to_owned());
                        }
                    };
                    let first = head.lines().next().unwrap();
                    let seen = Seen {
                        what: first.trim_end_matches(" HTTP/1.1").to_owned(),
                        authorization: header(&head, "authorization").to_owned(),
                        body,
                    };
                    let (status, headers, body) = answer(&seen);
                    log.lock().unwrap().push(seen);
                    if status == 0 {
                        return;
                    }
                    // Slow enough for others to queue up.
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let length = body.len();
                    let body = body.split(CUT).next().unwrap();
                    let response = format!(
                        "HTTP/1.1 {status} X\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        Self { url, seen }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn whats(&self) -> Vec<String> {
        self.seen().into_iter().map(|s| s.what).collect()
    }
}

fn header<'a>(head: &'a str, name: &str) -> &'a str {
    head.lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map_or("", |(_, v)| v.trim())
}

fn ok(body: Value) -> Answer {
    (200, "", body.to_string())
}

fn tokens(access: &str, refresh: &str, lifetime: i64) -> Tokens {
    let now = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs();
    Tokens {
        access: Secret::new(access),
        refresh: Secret::new(refresh),
        expires_at: now.saturating_add_signed(lifetime),
        scopes: vec!["chat:write".into()],
    }
}

/// Where `signed_in` keeps the login.
const ENTRY: &str = "token 7";

/// Signed in with `tokens`, which are kept in the store.
async fn signed_in(kick: &Kick, tokens: Tokens) -> (KickApi, SecretStore) {
    let store = SecretStore::in_memory();
    (sign_in(kick, tokens, &store).await, store)
}

async fn sign_in(kick: &Kick, tokens: Tokens, store: &SecretStore) -> KickApi {
    let login = Login::new(SignInServer::with_base_url(&kick.url), tokens);
    login.keep_in(store.clone(), ENTRY).await.unwrap();
    KickApi::with_base_url(login, &kick.url)
}

/// The app starting with what is in the store.
async fn copy_of_the_app(kick: &Kick, store: &SecretStore) -> KickApi {
    let server = SignInServer::with_base_url(&kick.url);
    let login = Login::restore(server, store.clone(), ENTRY).await;
    KickApi::with_base_url(login.unwrap().unwrap(), &kick.url)
}

fn kept(store: &SecretStore) -> Option<String> {
    let kept = store.load::<Value>(ENTRY).unwrap()?;
    Some(kept["tokens"]["refresh"].as_str().unwrap().to_owned())
}

fn channel(id: u64) -> Broadcaster {
    Broadcaster(UserId(id))
}

fn person(id: u64) -> Target {
    Target(UserId(id))
}

async fn until(done: impl Fn() -> bool) {
    while !done() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// Answers `/api/kick/token` with `access-2` and `refresh-2`, and the API only
/// to `access-2`.
fn after_renewal(seen: &Seen) -> Answer {
    if seen.what == "POST /api/kick/token" {
        return ok(
            json!({"access_token": "access-2", "refresh_token": "refresh-2", "expires_in": 7200}),
        );
    }
    if seen.authorization != "Bearer access-2" {
        return (401, "", json!({"message": "Unauthorized"}).to_string());
    }
    ok(json!({"data": {}}))
}

const ID: &str = "01a29bb1-03a0-7762-b2b3-cb688ed20bd4";

#[tokio::test]
async fn signs_in() {
    let kick = Kick::start(|_| {
        ok(json!({"access_token": "a", "refresh_token": "r",
                  "expires_in": 7200, "scope": "user:read chat:write"}))
    })
    .await;
    let server = SignInServer::with_base_url(&kick.url);
    let code = Secret::new("the code");
    let got = server.exchange(&code, "verifier").await.unwrap();
    assert_eq!((got.access.expose(), got.refresh.expose()), ("a", "r"));
    assert!(got.allows("chat:write"));
    let seen = &kick.seen()[0];
    assert_eq!(seen.what, "POST /api/kick/token");
    assert_eq!(
        seen.json(),
        json!({"code": "the code", "code_verifier": "verifier"})
    );
}

#[tokio::test]
async fn sign_in_failures() {
    let server = |what: &str| AuthError::Server(what.to_owned());
    let cases = [
        (401, r#"{"error":"expired","kick":400}"#, AuthError::Expired),
        (
            502,
            r#"{"error":"refused","kick":403}"#,
            AuthError::Refused(403),
        ),
        (
            429,
            r#"{"error":"slow_down","kick":429}"#,
            AuthError::RateLimited(Some(Duration::from_secs(7))),
        ),
        // From Vercel, before it gets to the server.
        (
            429,
            "Too Many Requests",
            AuthError::RateLimited(Some(Duration::from_secs(7))),
        ),
        (504, r#"{"error":"no_answer"}"#, AuthError::NoAnswer),
        (502, r#"{"error":"bad_answer"}"#, AuthError::BadAnswer),
        (200, "<html>", AuthError::BadAnswer),
        (200, "{}", AuthError::BadAnswer),
        (
            503,
            r#"{"error":"not_configured"}"#,
            server("not configured"),
        ),
        (502, r#"{"error":"bad_app","kick":401}"#, server("bad app")),
        // From something in between, not to be taken for an expired login.
        (401, "<html>Log in to Vercel</html>", server("401")),
        (404, "DEPLOYMENT_NOT_FOUND", server("404")),
        (
            500,
            r#"{"error":{"message":"<a href='x'>"}}"#,
            server("500"),
        ),
        (500, r#"{"error":"<a href='x'>"}"#, server("500")),
        // Going along would hand the login to another address.
        (307, "", server("307")),
    ];
    for (status, body, expected) in cases {
        let kick = Kick::start(move |_| {
            let headers = "Location: /elsewhere\r\nRetry-After: 7\r\n";
            (status, headers, body.into())
        })
        .await;
        let server = SignInServer::with_base_url(&kick.url);
        let err = server.refresh(&Secret::new("hush")).await.unwrap_err();
        assert_eq!(err, expected, "{status} {body}");
        assert!(!format!("{err} {err:?}").contains("hush"));
        assert_eq!(kick.whats(), ["POST /api/kick/token"]);
    }
}

#[tokio::test]
async fn a_login_outlives_a_broken_server() {
    let broken = Arc::new(Mutex::new(true));
    let kick = Kick::start({
        let broken = broken.clone();
        move |seen| {
            if seen.what == "POST /api/kick/token" && *broken.lock().unwrap() {
                return (503, "", r#"{"error":"not_configured"}"#.into());
            }
            after_renewal(seen)
        }
    })
    .await;
    let (api, _) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    assert_eq!(
        api.unban(channel(676), person(1)).await,
        Err(Error::Auth(AuthError::Server("not configured".into())))
    );
    *broken.lock().unwrap() = false;
    assert_eq!(api.unban(channel(676), person(1)).await, Ok(()));
}

#[tokio::test]
async fn mod_actions_name_the_right_channel_and_person() {
    let kick = Kick::start(|seen| match seen.what.as_str() {
        "DELETE /public/v1/chat/01a29bb1-03a0-7762-b2b3-cb688ed20bd4" => (204, "", String::new()),
        "POST /public/v1/chat" => ok(json!({"data": {"is_sent": true, "message_id": "new"}})),
        _ => ok(json!({"data": {}})),
    })
    .await;
    let (api, _) = signed_in(&kick, tokens("access", "refresh", 3600)).await;
    let (channel, person) = (channel(676), person(42));
    api.ban(channel, person, "").await.unwrap();
    let ten = TimeoutLength::from_secs(600).unwrap();
    api.timeout(channel, person, ten, &"x".repeat(150))
        .await
        .unwrap();
    api.unban(channel, person).await.unwrap();
    let id = MessageId::new(ID).unwrap();
    api.delete_message(&id).await.unwrap();
    let sent = api.send(channel, "hi", Some(&id)).await.unwrap();
    assert_eq!(sent.as_deref(), Some("new"));

    let seen = kick.seen();
    assert!(seen.iter().all(|s| s.authorization == "Bearer access"));
    assert_eq!(seen[0].what, "POST /public/v1/moderation/bans");
    assert_eq!(
        seen[0].json(),
        json!({"broadcaster_user_id": 676, "user_id": 42})
    );
    assert_eq!(
        seen[1].json(),
        json!({"broadcaster_user_id": 676, "user_id": 42, "duration": 10, "reason": "x".repeat(100)})
    );
    assert_eq!(seen[2].what, "DELETE /public/v1/moderation/bans");
    assert_eq!(
        seen[2].json(),
        json!({"broadcaster_user_id": 676, "user_id": 42})
    );
    assert_eq!(seen[3].body, "");
    assert_eq!(
        seen[4].json(),
        json!({"broadcaster_user_id": 676, "content": "hi", "type": "user", "reply_to_message_id": ID})
    );
}

#[tokio::test]
async fn unknown_people_are_never_acted_on() {
    let kick = Kick::start(|_| ok(json!({"data": {}}))).await;
    let (api, _) = signed_in(&kick, tokens("access", "refresh", 3600)).await;
    for (channel, person) in [(channel(0), person(42)), (channel(676), person(0))] {
        assert!(matches!(
            api.ban(channel, person, "").await,
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            api.unban(channel, person).await,
            Err(Error::Invalid(_))
        ));
    }
    assert!(matches!(
        api.send(channel(676), " ", None).await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(kick.whats(), Vec::<String>::new());
}

#[tokio::test]
async fn failures() {
    let cases = [
        (
            400,
            "",
            r#"{"message":"bad reason"}"#,
            Error::Rejected("bad reason".into()),
        ),
        (
            403,
            "",
            r#"{"message":"Forbidden"}"#,
            Error::Forbidden("Forbidden".into()),
        ),
        (404, "", "", Error::NotFound(String::new())),
        (
            429,
            "Retry-After: 7\r\n",
            "",
            Error::RateLimited(Some(Duration::from_secs(7))),
        ),
        (500, "", "", Error::Server(500)),
        // The status is enough to know that it didn't work.
        (403, "", CUT, Error::Forbidden(String::new())),
    ];
    for (status, headers, body, expected) in cases {
        let kick = Kick::start(move |_| (status, headers, body.into())).await;
        let (api, _) = signed_in(&kick, tokens("access", "refresh", 3600)).await;
        assert_eq!(api.ban(channel(1), person(2), "").await, Err(expected));
        // It may have worked, so it isn't tried again.
        assert_eq!(kick.whats().len(), 1);
    }

    for (status, body) in [(0, ""), (200, CUT)] {
        let kick = Kick::start(move |_| (status, "", body.into())).await;
        let (api, _) = signed_in(&kick, tokens("access", "refresh", 3600)).await;
        let result = api.ban(channel(1), person(2), "").await;
        assert!(matches!(result, Err(Error::NoAnswer(_))), "{result:?}");
        assert_eq!(kick.whats().len(), 1);
        // A question changes nothing, whatever happened to it.
        let result = api.me().await;
        assert!(matches!(result, Err(Error::Unreachable(_))), "{result:?}");
    }
    let kick = Kick::start(|_| (503, "", String::new())).await;
    let (api, _) = signed_in(&kick, tokens("access", "refresh", 3600)).await;
    assert_eq!(api.me().await, Err(Error::Down(503)));
}

#[tokio::test]
async fn answers_that_make_no_sense() {
    let cases = [
        (r#"{"data":{"is_sent":false}}"#, Error::NotSent),
        (r#"{"data":{}}"#, Error::Unclear),
        (r#"{"data":{"is_sent":"yes"}}"#, Error::Unclear),
        ("[]", Error::Unclear),
        ("7", Error::Unclear),
        ("", Error::Unclear),
        ("<html>Just a moment...</html>", Error::Unclear),
    ];
    for (body, expected) in cases {
        let kick = Kick::start(move |_| (200, "", body.into())).await;
        let (api, _) = signed_in(&kick, tokens("access", "refresh", 3600)).await;
        let sent = api.send(channel(1), "hi", None).await;
        assert_eq!(sent, Err(expected), "{body}");
        let banned = api.ban(channel(1), person(2), "").await;
        let expected = if body.starts_with('{') {
            Ok(())
        } else {
            Err(Error::Unclear)
        };
        assert_eq!(banned, expected, "{body}");
        // Not that everyone is offline.
        let live = api.live(&[channel(1)]).await;
        assert_eq!(live, Err(Error::BadAnswer), "{body}");
        assert_eq!(api.me().await, Err(Error::BadAnswer), "{body}");
    }
}

#[tokio::test]
async fn an_old_login_is_renewed_once_for_everyone() {
    let kick = Kick::start(after_renewal).await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 10)).await;
    let actions = (1..=5).map(|id| {
        let api = api.clone();
        tokio::spawn(async move { api.unban(channel(676), person(id)).await })
    });
    for action in actions.collect::<Vec<_>>() {
        assert_eq!(action.await.unwrap(), Ok(()));
    }
    let renewals: Vec<_> = kick
        .seen()
        .into_iter()
        .filter(|s| s.what == "POST /api/kick/token")
        .collect();
    assert_eq!(renewals.len(), 1);
    assert_eq!(renewals[0].json(), json!({"refresh_token": "refresh-1"}));
    assert_eq!(kept(&store).as_deref(), Some("refresh-2"));
    assert!(api.login().allows("chat:write"), "as before");
}

#[tokio::test]
async fn a_login_is_renewed_before_it_runs_out() {
    let kick = Kick::start(|seen| match seen.what.as_str() {
        "POST /api/kick/token" => after_renewal(seen),
        _ => ok(json!({"data": {}})),
    })
    .await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 120)).await;
    // Without waiting for it.
    api.unban(channel(676), person(1)).await.unwrap();
    let first = kick.seen();
    let unban = first.iter().find(|s| s.what.starts_with("DELETE")).unwrap();
    assert_eq!(unban.authorization, "Bearer access-1");
    api.login().settle().await;
    assert_eq!(kept(&store).as_deref(), Some("refresh-2"));
    api.unban(channel(676), person(1)).await.unwrap();
    assert_eq!(kick.seen().last().unwrap().authorization, "Bearer access-2");
}

#[tokio::test]
async fn a_failed_renewal_is_everyones() {
    let kick = Kick::start(|_| (504, "", r#"{"error":"no_answer"}"#.into())).await;
    let (api, _) = signed_in(&kick, tokens("access-1", "refresh-1", 10)).await;
    let actions = (1..=5).map(|id| {
        let api = api.clone();
        tokio::spawn(async move { api.unban(channel(676), person(id)).await })
    });
    for action in actions.collect::<Vec<_>>() {
        assert_eq!(action.await.unwrap(), Err(AuthError::NoAnswer.into()));
    }
    assert_eq!(kick.whats(), ["POST /api/kick/token"]);
}

#[tokio::test]
async fn a_refused_login_is_renewed_and_tried_once_more() {
    // It should have been good for another hour.
    let kick = Kick::start(after_renewal).await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 3600)).await;
    api.ban(channel(676), person(1), "").await.unwrap();
    assert_eq!(
        kick.whats(),
        [
            "POST /public/v1/moderation/bans",
            "POST /api/kick/token",
            "POST /public/v1/moderation/bans"
        ]
    );
    assert_eq!(kept(&store).as_deref(), Some("refresh-2"));

    // Refused again: give up.
    let kick = Kick::start(|seen| match after_renewal(seen) {
        (200, _, body) if seen.what == "POST /api/kick/token" => (200, "", body),
        _ => (401, "", r#"{"message":"missing scope"}"#.into()),
    })
    .await;
    let (api, _) = signed_in(&kick, tokens("access-1", "refresh-1", 3600)).await;
    assert_eq!(
        api.ban(channel(676), person(1), "").await,
        Err(Error::Unauthorized("missing scope".into()))
    );
    assert_eq!(kick.whats().len(), 3);
    // The next one doesn't renew a login that is a second old.
    assert!(api.unban(channel(676), person(1)).await.is_err());
    assert_eq!(kick.whats().len(), 4);
}

#[tokio::test]
async fn new_tokens_survive_a_cancelled_request() {
    let kick = Kick::start(after_renewal).await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    let action = tokio::spawn({
        let api = api.clone();
        async move { api.unban(channel(676), person(1)).await }
    });
    until(|| !kick.whats().is_empty()).await;
    action.abort();
    api.login().settle().await;
    assert_eq!(kept(&store).as_deref(), Some("refresh-2"));
    assert_eq!(api.unban(channel(676), person(2)).await, Ok(()));
    let what = ["POST /api/kick/token", "DELETE /public/v1/moderation/bans"];
    assert_eq!(kick.whats(), what);
}

#[tokio::test]
async fn an_expired_login_stays_expired() {
    let kick = Kick::start(|_| (401, "", r#"{"error":"expired"}"#.into())).await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    for _ in 0..2 {
        assert_eq!(api.me().await, Err(AuthError::Expired.into()));
    }
    // Kick is asked once, and there is nothing to end.
    api.login().sign_out().await.unwrap();
    assert_eq!(kick.whats(), ["POST /api/kick/token"]);
    assert_eq!(kept(&store), None);
}

#[tokio::test]
async fn a_new_login_is_kept_when_asked_to() {
    let kick = Kick::start(after_renewal).await;
    let server = SignInServer::with_base_url(&kick.url);
    let store = SecretStore::in_memory();
    let restored = Login::restore(server.clone(), store.clone(), ENTRY).await;
    assert!(restored.unwrap().is_none());

    let login = Login::new(server.clone(), tokens("access-2", "refresh-1", 3600));
    let api = KickApi::with_base_url(login.clone(), &kick.url);
    api.unban(channel(676), person(1)).await.unwrap();
    assert_eq!(kept(&store), None);
    login.keep_in(store.clone(), ENTRY).await.unwrap();
    assert_eq!(kept(&store).as_deref(), Some("refresh-1"));

    // One that can't be kept still works, and is saved when it can be.
    let long = "x".repeat(3000);
    let login = Login::new(server, tokens("access-1", &long, 0));
    let unsaved = login.keep_in(store.clone(), "token 8").await;
    assert_eq!(unsaved, Err(StoreError::TooLong));
    let api = KickApi::with_base_url(login, &kick.url);
    api.unban(channel(676), person(1)).await.unwrap();
    let saved: Value = store.load("token 8").unwrap().unwrap();
    assert_eq!(saved["tokens"]["refresh"], "refresh-2");
}

#[tokio::test]
async fn two_copies_of_the_app_share_a_login() {
    // Kick takes each refresh token once.
    let used = Arc::new(Mutex::new(false));
    let kick = Kick::start({
        let used = used.clone();
        move |seen| match seen.what.as_str() {
            "POST /api/kick/token" if std::mem::replace(&mut *used.lock().unwrap(), true) => {
                (401, "", r#"{"error":"expired"}"#.into())
            }
            "POST /api/kick/revoke" => ok(json!({})),
            _ => after_renewal(seen),
        }
    })
    .await;
    let (one, store) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    let two = copy_of_the_app(&kick, &store).await;
    one.unban(channel(676), person(1)).await.unwrap();
    two.unban(channel(676), person(2)).await.unwrap();
    let renewals = kick.whats();
    let renewals = renewals.iter().filter(|w| w.ends_with("/token"));
    assert_eq!(renewals.count(), 1);

    // Signed out in one, which the other finds out the next time it looks.
    one.login().sign_out().await.unwrap();
    assert_eq!(kept(&store), None);
    let revoke = kick.seen().pop().unwrap();
    assert_eq!(revoke.json(), json!({"refresh_token": "refresh-2"}));
}

/// `answer`, and an end to every login.
fn or_revoke(seen: &Seen, answer: fn(&Seen) -> Answer) -> Answer {
    match seen.what.as_str() {
        "POST /api/kick/revoke" => ok(json!({})),
        _ => answer(seen),
    }
}

fn revoked(kick: &Kick) -> Vec<Value> {
    let revokes = kick.seen().into_iter();
    let revokes = revokes.filter(|s| s.what.ends_with("/revoke"));
    revokes.map(|s| s.json()["refresh_token"].clone()).collect()
}

#[tokio::test]
async fn signed_out_in_another_copy_during_a_renewal() {
    let kick = Kick::start(|seen| or_revoke(seen, after_renewal)).await;
    let (one, store) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    let two = copy_of_the_app(&kick, &store).await;
    let action = tokio::spawn({
        let one = one.clone();
        async move { one.unban(channel(676), person(1)).await }
    });
    until(|| !kick.whats().is_empty()).await;
    two.login().sign_out().await.unwrap();
    assert_eq!(kept(&store), None);
    // The first copy finds out before it saves the new login, and ends it.
    assert_eq!(action.await.unwrap(), Err(Error::SignedOut));
    one.login().settle().await;
    let mut revoked = revoked(&kick);
    revoked.sort_by_key(Value::to_string);
    assert_eq!(revoked, ["refresh-1", "refresh-2"]);
    assert_eq!(kept(&store), None);
}

#[tokio::test]
async fn signing_out_forgets_the_login_at_once() {
    let kick = Kick::start(|seen| or_revoke(seen, after_renewal)).await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    // Another copy is stuck with it, and the app may be closed any moment.
    let stuck = store.try_lock(ENTRY).unwrap();
    let action = tokio::spawn(api.unban(channel(676), person(1)));
    tokio::task::yield_now().await;
    let ending = tokio::spawn(api.login().sign_out());
    let forgotten = until(|| kept(&store).is_none());
    let in_time = tokio::time::timeout(Duration::from_secs(2), forgotten).await;
    assert_eq!(in_time, Ok(()));
    assert!(!ending.is_finished());
    drop(stuck);
    assert_eq!(ending.await.unwrap(), Ok(()));
    assert_eq!(action.await.unwrap(), Err(Error::SignedOut));
    assert_eq!(revoked(&kick), ["refresh-1"]);
}

#[tokio::test]
async fn an_older_login_of_the_user_ends_too() {
    let kick = Kick::start(|seen| or_revoke(seen, after_renewal)).await;
    let (_, store) = signed_in(&kick, tokens("access-1", "refresh-1", 3600)).await;
    // The new one can't be saved over it.
    let server = SignInServer::with_base_url(&kick.url);
    let long = "x".repeat(3000);
    let login = Login::new(server, tokens("access-2", &long, 3600));
    let unsaved = login.keep_in(store.clone(), ENTRY).await;
    assert_eq!(unsaved, Err(StoreError::TooLong));
    assert_eq!(kept(&store).as_deref(), Some("refresh-1"));
    login.sign_out().await.unwrap();
    assert_eq!(kept(&store), None);
    assert_eq!(revoked(&kick), ["refresh-1", long.as_str()]);
    // One that is saved after that is none of this login's business.
    sign_in(&kick, tokens("access-9", "refresh-9", 3600), &store).await;
    login.sign_out().await.unwrap();
    assert_eq!(kept(&store).as_deref(), Some("refresh-9"));
    assert_eq!(revoked(&kick).len(), 2);
}

#[tokio::test]
async fn a_newer_login_of_the_user_stays() {
    let kick = Kick::start(|seen| or_revoke(seen, after_renewal)).await;
    let store = SecretStore::in_memory();
    let server = SignInServer::with_base_url(&kick.url);
    let long = "x".repeat(3000);
    let login = Login::new(server, tokens("access-1", &long, 3600));
    let unsaved = login.keep_in(store.clone(), ENTRY).await;
    assert_eq!(unsaved, Err(StoreError::TooLong));
    // It is signed out, but nothing comes of that until the next one is in.
    drop(login.sign_out());
    tokio::time::sleep(Duration::from_millis(5)).await;
    let new = sign_in(&kick, tokens("access-9", "refresh-9", 3600), &store).await;
    login.settle().await;
    assert_eq!(revoked(&kick), [long.as_str()]);
    assert_eq!(kept(&store).as_deref(), Some("refresh-9"));
    login.sign_out().await.unwrap();
    assert_eq!(kept(&store).as_deref(), Some("refresh-9"));
    new.login().sign_out().await.unwrap();
    assert_eq!(kept(&store), None);
}

#[tokio::test]
async fn a_renewal_never_brings_back_a_login() {
    // Another copy that doesn't wait: it signs out, or someone else in, while
    // Kick is answering.
    let store = SecretStore::in_memory();
    let kick = Kick::start({
        let store = store.clone();
        move |seen| {
            if seen.what == "POST /api/kick/token" {
                store.forget(ENTRY).unwrap();
            }
            or_revoke(seen, after_renewal)
        }
    })
    .await;
    let api = sign_in(&kick, tokens("access-1", "refresh-1", 0), &store).await;
    let result = api.unban(channel(676), person(1)).await;
    assert_eq!(result, Err(Error::SignedOut));
    api.login().settle().await;
    assert_eq!(kept(&store), None);
    assert_eq!(revoked(&kick), ["refresh-2"]);

    let elsewhere = SecretStore::in_memory();
    sign_in(&kick, tokens("access-9", "refresh-9", 3600), &elsewhere).await;
    let new = elsewhere.load::<Value>(ENTRY).unwrap().unwrap();
    let store = SecretStore::in_memory();
    let kick = Kick::start({
        let store = store.clone();
        move |seen| {
            if seen.what == "POST /api/kick/token" {
                store.save(ENTRY, &new).unwrap();
                return after_renewal(seen);
            }
            ok(json!({"data": {}}))
        }
    })
    .await;
    let api = sign_in(&kick, tokens("access-1", "refresh-1", 0), &store).await;
    api.unban(channel(676), person(1)).await.unwrap();
    assert_eq!(kept(&store).as_deref(), Some("refresh-9"));
    assert_eq!(kick.seen().last().unwrap().authorization, "Bearer access-9");
}

#[tokio::test]
async fn closing_the_app_finishes_signing_out() {
    let kick = Kick::start(|seen| or_revoke(seen, after_renewal)).await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    let action = tokio::spawn({
        let api = api.clone();
        async move { api.unban(channel(676), person(1)).await }
    });
    until(|| !kick.whats().is_empty()).await;
    // Nobody ever waits for this one.
    drop(api.login().sign_out());
    api.login().settle().await;
    assert_eq!(kept(&store), None);
    assert_eq!(revoked(&kick), ["refresh-2"]);
    assert_eq!(action.await.unwrap(), Err(Error::SignedOut));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unban_never_overtakes_the_ban() {
    let kick = Kick::start(after_renewal).await;
    let (api, _) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    let actions = (1..=40).flat_map(|id| {
        // The calls count, not which task happens to run first.
        let ban = api.ban(channel(676), person(id), "");
        let unban = api.unban(channel(676), person(id));
        let unban = tokio::spawn(unban);
        [tokio::spawn(ban), unban]
    });
    for action in actions.collect::<Vec<_>>() {
        assert_eq!(action.await.unwrap(), Ok(()));
    }
    let seen = kick.seen();
    for id in 1..=40 {
        let order = seen.iter().filter(|s| s.json()["user_id"] == id);
        let order: Vec<_> = order.map(|s| s.what.split(' ').next().unwrap()).collect();
        assert_eq!(order, ["POST", "DELETE"], "{id}");
    }
}

#[tokio::test]
async fn nothing_is_done_late() {
    let kick = Kick::start(after_renewal).await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    // Another copy is stuck with the login.
    let stuck = store.try_lock(ENTRY).unwrap();
    tokio::time::pause();
    let result = api.ban(channel(676), person(1), "").await;
    assert_eq!(result, Err(Error::TooLate));
    tokio::time::resume();
    drop(stuck);
    api.login().settle().await;
    // The login is renewed for the next one, but nobody is banned any more.
    assert_eq!(kick.whats(), ["POST /api/kick/token"]);
    api.unban(channel(676), person(1)).await.unwrap();
}

#[tokio::test]
async fn signing_out() {
    let kick = Kick::start(|seen| match seen.what.as_str() {
        "POST /api/kick/revoke" => ok(json!({})),
        _ => after_renewal(seen),
    })
    .await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 0)).await;
    // While a renewal is under way: the new login is the one to end.
    let action = tokio::spawn({
        let api = api.clone();
        async move { api.unban(channel(676), person(1)).await }
    });
    until(|| !kick.whats().is_empty()).await;
    let ending = api.login().sign_out();
    // From this moment on, not only once it is done.
    assert_eq!(api.me().await, Err(Error::SignedOut));
    ending.await.unwrap();
    assert_eq!(action.await.unwrap(), Err(Error::SignedOut));
    assert_eq!(
        kick.whats(),
        ["POST /api/kick/token", "POST /api/kick/revoke"]
    );
    let revoke = kick.seen().pop().unwrap();
    assert_eq!(revoke.json(), json!({"refresh_token": "refresh-2"}));
    assert_eq!(kept(&store), None);
    // Again: there is nothing left to do.
    api.login().sign_out().await.unwrap();
    assert_eq!(kick.whats().len(), 2);
}

#[tokio::test]
async fn ending_a_login_can_be_tried_again() {
    let broken = Arc::new(Mutex::new(true));
    let kick = Kick::start({
        let broken = broken.clone();
        move |_| match *broken.lock().unwrap() {
            true => (504, "", r#"{"error":"no_answer"}"#.into()),
            false => ok(json!({})),
        }
    })
    .await;
    let (api, store) = signed_in(&kick, tokens("access-1", "refresh-1", 3600)).await;
    let ended = api.login().sign_out().await;
    assert_eq!(ended, Err(SignOutError::Kick(AuthError::NoAnswer)));
    assert_eq!(kept(&store), None);
    assert_eq!(api.me().await, Err(Error::SignedOut));
    // Someone signed in again since: that login stays.
    sign_in(&kick, tokens("access-9", "refresh-9", 3600), &store).await;
    *broken.lock().unwrap() = false;
    api.login().sign_out().await.unwrap();
    let revoke = kick.seen().pop().unwrap();
    assert_eq!(revoke.json(), json!({"refresh_token": "refresh-1"}));
    assert_eq!(kept(&store).as_deref(), Some("refresh-9"));
}

#[tokio::test]
async fn who_am_i_and_who_is_live() {
    let kick = Kick::start(|seen| match seen.what.as_str() {
        "GET /public/v1/users" => ok(json!({"data": [
            {"user_id": 7, "name": "Me", "email": "me@example.com", "profile_picture": "https://files.kick.com/me.webp"}
        ]})),
        "GET /public/v1/channels?broadcaster_user_id=676&broadcaster_user_id=2" => ok(json!({"data": [
            {"broadcaster_user_id": 676, "slug": "xqc", "stream_title": "LIVE", "category": {"name": "Just Chatting"},
             "stream": {"is_live": true, "viewer_count": 12, "start_time": "2026-12-22T00:05:21Z"}},
            {"broadcaster_user_id": 2, "slug": "b", "stream": {"is_live": false, "start_time": "0001-01-01T00:00:00Z"}}
        ]})),
        other => panic!("{other}"),
    })
    .await;
    let (api, _) = signed_in(&kick, tokens("access", "refresh", 3600)).await;
    let me = api.me().await.unwrap();
    assert_eq!((me.user_id, me.name.as_str()), (UserId(7), "Me"));
    // The email address isn't kept.
    assert!(!format!("{me:?}").contains('@'));
    let live = api.live(&[channel(676), channel(2)]).await.unwrap();
    assert!(live[0].is_live && !live[1].is_live);
    assert_eq!(
        (live[0].viewers, live[0].category.as_str()),
        (12, "Just Chatting")
    );
    assert_eq!(live[1].started_at, None);
}
