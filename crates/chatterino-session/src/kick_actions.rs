//! Sends messages and does mod actions on Kick in the background. What
//! worked shows up in the chat, which tells everyone.

use std::pin::Pin;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chatterino_kick::{Site, SiteError, UserId};
use chatterino_kick_api::{Broadcaster, Error, KickApi, MessageId, Target, TimeoutLength};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::timeout_at;

use crate::Repaint;

/// How long finding out who has a name may take, and waiting for what was
/// asked for before. Whoever is meant may be someone else's business by
/// then.
const PATIENCE: Duration = Duration::from_secs(10);

/// Whom a mod action is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Whom {
    /// `None` for a typed name nobody here is known by: Kick is asked.
    pub id: Option<UserId>,
    /// The ID again when nothing by them is here to say it.
    pub name: String,
}

impl Whom {
    fn has_name(&self) -> bool {
        self.id.is_none_or(|id| self.name != id.to_string())
    }

    /// Whether they could be the same person, going by what is known.
    fn may_be(&self, other: &Self) -> bool {
        match (self.id, other.id) {
            (Some(id), Some(other)) => id == other,
            _ if self.has_name() && other.has_name() => plain(&self.name) == plain(&other.name),
            _ => true,
        }
    }
}

/// Something to do in a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    TimeOut(Whom, TimeoutLength, String),
    Ban(Whom, String),
    Unban(Whom),
    Delete(MessageId),
}

/// The chat it is done in, and who can't be timed out or banned there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    /// The chat's name in the app.
    pub key: String,
    /// Whose chat it is.
    pub owner: UserId,
    pub me: UserId,
}

impl Place {
    /// Why `id` can't be timed out or banned here.
    pub fn refusal(&self, id: UserId) -> Option<&'static str> {
        if id == self.me {
            Some("That's you, so nothing was done.")
        } else if id == self.owner {
            Some("The streamer can't be timed out or banned.")
        } else {
            None
        }
    }
}

/// Why something wasn't done.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Why {
    Kick(Error),
    Other(String),
}

impl From<Error> for Why {
    fn from(error: Error) -> Self {
        Self::Kick(error)
    }
}

/// How something went.
pub(crate) struct Outcome {
    /// The chat it was asked for in.
    pub key: String,
    pub api: KickApi,
    pub text: String,
    pub worked: bool,
    /// What the API said was wrong, if it was asked.
    pub error: Option<Error>,
}

/// Something asked for about someone.
struct Turn {
    /// Whose chat it is.
    owner: UserId,
    whom: Whom,
    /// Closes once the API has it, or it failed.
    waiting: watch::Receiver<()>,
}

pub(crate) struct KickActions {
    runtime: Handle,
    repaint: Repaint,
    /// What the API doesn't have yet. A ban and an unban have to arrive in
    /// the order they were asked for, also when Kick has to be asked first
    /// who that is; the API keeps those it has in order.
    turns: Vec<Turn>,
    /// How many requests aren't over.
    running: usize,
    done: (Sender<Outcome>, Receiver<Outcome>),
}

impl KickActions {
    pub fn new(runtime: Handle, repaint: Repaint) -> Self {
        Self {
            runtime,
            repaint,
            turns: Vec::new(),
            running: 0,
            done: channel(),
        }
    }

    /// Sends a message, after those sent before it.
    pub fn send(&mut self, api: &KickApi, place: &Place, text: &str, reply_to: Option<&MessageId>) {
        let sent = api.send(Broadcaster(place.owner), text, reply_to);
        let what = ["send message", "Your message was sent."].map(str::to_owned);
        self.spawn(api, place, what, async move {
            sent.await?;
            Ok(())
        });
    }

    /// Does what was asked for. Check with [`Place::refusal`] first when it
    /// is known who that is.
    pub fn moderate(&mut self, api: &KickApi, site: &Site, place: &Place, ask: Ask) {
        let (whom, [verb, done]) = match &ask {
            Ask::Delete(id) => {
                let (to, id) = (api.clone(), id.clone());
                let what = ["delete message", "The message was deleted."].map(str::to_owned);
                self.spawn(api, place, what, async move {
                    to.delete_message(&id).await?;
                    Ok(())
                });
                return;
            }
            Ask::TimeOut(whom, ..) => (whom.clone(), ["time out", "timed out"]),
            Ask::Ban(whom, _) => (whom.clone(), ["ban", "banned"]),
            Ask::Unban(whom) => (whom.clone(), ["unban", "unbanned"]),
        };
        let deadline = tokio::time::Instant::now() + PATIENCE;
        self.turns.retain(|turn| turn.waiting.has_changed().is_ok());
        let before = |turn: &&Turn| turn.owner == place.owner && turn.whom.may_be(&whom);
        let before: Vec<_> = (self.turns.iter().filter(before))
            .map(|turn| turn.waiting.clone())
            .collect();
        let (has_it, waiting) = watch::channel(());
        self.turns.push(Turn {
            owner: place.owner,
            whom: whom.clone(),
            waiting,
        });
        let name = &whom.name;
        let what = [format!("{verb} {name}"), format!("{name} was {done}.")];
        let (to, site, at) = (api.clone(), site.clone(), place.clone());
        self.spawn(api, place, what, async move {
            let id = async {
                for mut turn in before {
                    // The error says that it is closed.
                    while turn.changed().await.is_ok() {}
                }
                match whom.id {
                    Some(id) => Ok(id),
                    None => find(&site, &whom.name).await,
                }
            };
            let id = match timeout_at(deadline, id).await {
                // Looks again, as the computer may have slept until just now,
                // which counts on Windows.
                Ok(Ok(id)) if tokio::time::Instant::now() < deadline => id,
                Ok(Err(why)) => return Err(why),
                _ => return Err(Why::Kick(Error::TooLate)),
            };
            if !matches!(ask, Ask::Unban(_))
                && let Some(why) = at.refusal(id)
            {
                return Err(Why::Other(why.to_owned()));
            }
            let (channel, target) = (Broadcaster(at.owner), Target(id));
            let done: Pin<Box<dyn Future<Output = _> + Send>> = match &ask {
                Ask::TimeOut(_, length, reason) => {
                    Box::pin(to.timeout(channel, target, *length, reason))
                }
                Ask::Ban(_, reason) => Box::pin(to.ban(channel, target, reason)),
                Ask::Unban(_) => Box::pin(to.unban(channel, target)),
                Ask::Delete(_) => return Ok(()),
            };
            drop(has_it);
            Ok(done.await?)
        });
    }

    /// How what is over since the last call went. Call once per frame.
    pub fn poll(&mut self) -> Vec<Outcome> {
        let done: Vec<_> = self.done.1.try_iter().collect();
        self.running = self.running.saturating_sub(done.len());
        done
    }

    /// Call when the app closes: gives what is under way a moment to finish.
    pub fn shutdown(&mut self) {
        const LONGEST: Duration = Duration::from_secs(3);
        let give_up = Instant::now() + LONGEST;
        while self.running > 0 {
            let left = give_up.saturating_duration_since(Instant::now());
            if self.done.1.recv_timeout(left).is_err() {
                return;
            }
            self.running -= 1;
        }
    }

    /// `what` is what the line about a failure says it failed to do, and the
    /// one about a success.
    fn spawn(
        &mut self,
        api: &KickApi,
        place: &Place,
        [what, worked]: [String; 2],
        action: impl Future<Output = Result<(), Why>> + Send + 'static,
    ) {
        self.running += 1;
        let (done, repaint) = (self.done.0.clone(), self.repaint.clone());
        let (key, api) = (place.key.clone(), api.clone());
        self.runtime.spawn(async move {
            let why = action.await.err();
            let (text, error) = match &why {
                None => (worked, None),
                Some(Why::Kick(error)) => (format!("Failed to {what}: {error}"), Some(error)),
                Some(Why::Other(why)) => (format!("Failed to {what}: {why}"), None),
            };
            if why.is_some() {
                tracing::warn!(key, "{text}");
            }
            let _ = done.send(Outcome {
                text,
                key,
                api,
                worked: why.is_none(),
                error: error.cloned(),
            });
            repaint.request_repaint();
        });
    }
}

/// `name` as it is compared: a link can have `-` for a `_` in the name.
fn plain(name: &str) -> String {
    name.to_lowercase().replace('-', "_")
}

/// Who has `name` on Kick. Channels are found by the name in their link, so
/// this checks that whoever is found is called that too.
async fn find(site: &Site, name: &str) -> Result<UserId, Why> {
    let nobody = || Why::Other("Nobody on Kick has that name.".to_owned());
    match site.channel(name).await {
        Ok(channel) if plain(&channel.name) == plain(name) => Ok(channel.user_id),
        Ok(_) | Err(SiteError::NotFound) => Err(nobody()),
        Err(err) => Err(Why::Other(format!(
            "Couldn't look up who that is. {err}. Click the name on one of their messages and \
             use their user card instead."
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use chatterino_kick_api::{Login, SignInServer, Tokens};
    use chatterino_signin::Secret;

    use super::*;

    const OWNER: UserId = UserId(1);
    const ME: UserId = UserId(2);
    const BOB: UserId = UserId(5);

    /// Answers `METHOD path`.
    type Answer = fn(&str) -> (u16, String);

    struct Test {
        runtime: tokio::runtime::Runtime,
        api: KickApi,
        site: Site,
        /// What Kick was asked to do, once it is done.
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl Test {
        fn new(answer: Answer) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let log = requests.clone();
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let log = log.clone();
                    std::thread::spawn(move || {
                        let mut data = Vec::new();
                        let mut chunk = [0; 4096];
                        let (line, body) = loop {
                            let n = stream.read(&mut chunk).unwrap();
                            data.extend_from_slice(&chunk[..n]);
                            let text = String::from_utf8_lossy(&data).into_owned();
                            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                                continue;
                            };
                            let length = (head.to_lowercase())
                                .split_once("content-length: ")
                                .map_or(0, |(_, rest)| {
                                    rest.lines().next().unwrap().parse().unwrap()
                                });
                            if n == 0 || body.len() >= length {
                                let line = head.lines().next().unwrap();
                                let line = line.trim_end_matches(" HTTP/1.1").to_owned();
                                break (line, body.to_owned());
                            }
                        };
                        let (status, answer) = answer(&line);
                        if !line.starts_with("GET ") {
                            log.lock().unwrap().push(format!("{line} {body}"));
                        }
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\
                             Connection: close\r\n\r\n{answer}",
                            answer.len()
                        );
                    });
                }
            });
            let tokens = Tokens {
                access: Secret::new("a"),
                refresh: Secret::new("r"),
                expires_at: u64::MAX / 2,
                scopes: Vec::new(),
            };
            let login = Login::new(SignInServer::with_base_url(&base), tokens);
            Self {
                runtime: tokio::runtime::Runtime::new().unwrap(),
                api: KickApi::with_base_url(login, &base),
                site: Site::with_mirror(chatterino_providers::http_client(), &base),
                requests,
            }
        }

        fn actions(&self) -> KickActions {
            KickActions::new(self.runtime.handle().clone(), Repaint::none())
        }

        /// Does all of this at once, and returns what failed and what Kick
        /// was asked to do.
        fn run(&self, asks: impl IntoIterator<Item = Ask>) -> (Vec<String>, Vec<String>) {
            let mut actions = self.actions();
            for ask in asks {
                actions.moderate(&self.api, &self.site, &place(), ask);
            }
            let give_up = Instant::now() + Duration::from_secs(10);
            let mut failures = Vec::new();
            loop {
                let done = actions.poll().into_iter().filter(|done| !done.worked);
                failures.extend(done.map(|failure| failure.text));
                if actions.running == 0 {
                    break;
                }
                assert!(Instant::now() < give_up);
                std::thread::sleep(Duration::from_millis(5));
            }
            (failures, self.requests.lock().unwrap().clone())
        }
    }

    fn place() -> Place {
        Place {
            key: "kick:owner".to_owned(),
            owner: OWNER,
            me: ME,
        }
    }

    fn whom(id: Option<UserId>, name: &str) -> Whom {
        Whom {
            id,
            name: name.to_owned(),
        }
    }

    fn ban(name: &str) -> Ask {
        Ask::Ban(whom(None, name), "spam".to_owned())
    }

    /// Kick with some people on it.
    fn kick(line: &str) -> (u16, String) {
        let person = |id: u64, slug: &str, name: &str| {
            let user = format!(r#"{{"username":"{name}"}}"#);
            let body = format!(
                r#"{{"id":9,"user_id":{id},"slug":"{slug}","chatroom":{{"id":9}},"user":{user}}}"#
            );
            (200, body)
        };
        match line.strip_prefix("GET /kick.com/api/v2/channels/") {
            Some("bob") => {
                // Long enough for what is asked for later to overtake it.
                std::thread::sleep(Duration::from_millis(100));
                person(5, "bob", "Bob")
            }
            Some("al-x") => person(6, "al-x", "Al_X"),
            // Has another name than in the link.
            Some("old") => person(7, "old", "New"),
            Some("owner") => person(1, "owner", "Owner"),
            Some("me") => person(2, "me", "Me"),
            Some(_) => (404, String::new()),
            None => (200, r#"{"data":{},"message":"OK"}"#.to_owned()),
        }
    }

    const BANS: &str = "POST /public/v1/moderation/bans";
    const UNBANS: &str = "DELETE /public/v1/moderation/bans";

    #[track_caller]
    fn assert_about(request: &str, start: &str, user: u64) {
        let body = request.strip_prefix(start).unwrap_or_else(|| {
            panic!("{request}");
        });
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["broadcaster_user_id"], 1);
        assert_eq!(body["user_id"], user);
    }

    #[test]
    fn typed_names_are_looked_up() {
        let test = Test::new(kick);
        let (failures, requests) = test.run([ban("al_x")]);
        assert_eq!(failures, [""; 0]);
        assert_eq!(requests.len(), 1);
        assert_about(&requests[0], BANS, 6);
    }

    #[test]
    fn nobody_else_is_banned() {
        let test = Test::new(kick);
        for (name, why) in [
            ("nobody", "Nobody on Kick has that name."),
            ("old", "Nobody on Kick has that name."),
            ("owner", "The streamer can't be timed out or banned."),
            ("me", "That's you, so nothing was done."),
        ] {
            let (failures, requests) = test.run([ban(name)]);
            assert_eq!(failures, [format!("Failed to ban {name}: {why}")]);
            assert_eq!(requests, [""; 0]);
        }
    }

    #[test]
    fn what_is_asked_for_later_happens_later() {
        let test = Test::new(kick);
        let length = TimeoutLength::from_secs(60).unwrap();
        let (failures, requests) = test.run([
            Ask::TimeOut(whom(None, "bob"), length, String::new()),
            Ask::Unban(whom(Some(BOB), "Bob")),
            ban("BOB"),
        ]);
        assert_eq!(failures, [""; 0]);
        assert_eq!(requests.len(), 3);
        assert_about(&requests[0], BANS, 5);
        assert!(requests[0].contains(r#""duration":1"#), "{}", requests[0]);
        assert_about(&requests[1], UNBANS, 5);
        assert_about(&requests[2], BANS, 5);
    }

    #[test]
    fn who_is_meant_can_be_said_in_other_words() {
        let test = Test::new(kick);
        // What the user card says about someone who hasn't written here.
        let by_id = || whom(Some(BOB), "5");
        let (failures, requests) = test.run([
            ban("bob"),
            Ask::Unban(by_id()),
            Ask::Ban(by_id(), String::new()),
            // The name in the link, and then a click on a message.
            ban("al-x"),
            Ask::Unban(whom(Some(UserId(6)), "Al_X")),
        ]);
        assert_eq!(failures, [""; 0]);
        let about = |user: u64| -> Vec<&str> {
            let user = format!(r#""user_id":{user}"#);
            let about = requests.iter().filter(|r| r.contains(&user));
            about.map(|r| r.split(' ').next().unwrap()).collect()
        };
        assert_eq!(about(5), ["POST", "DELETE", "POST"], "{requests:?}");
        assert_eq!(about(6), ["POST", "DELETE"], "{requests:?}");
    }

    #[test]
    fn a_slow_look_up_holds_up_nobody_else() {
        let test = Test::new(kick);
        let al = whom(Some(UserId(6)), "Al_X");
        let (failures, requests) = test.run([ban("bob"), Ask::Ban(al, String::new())]);
        assert_eq!(failures, [""; 0]);
        assert_about(&requests[0], BANS, 6);
        assert_about(&requests[1], BANS, 5);
    }

    #[test]
    fn says_what_failed_and_goes_on() {
        let test = Test::new(|line| match line.split(' ').next() {
            Some("POST") => (403, r#"{"message":"Forbidden"}"#.to_owned()),
            Some("DELETE") => (200, String::new()),
            _ => (500, String::new()),
        });
        let bob = whom(Some(BOB), "Bob");
        let (failures, requests) =
            test.run([Ask::Ban(bob.clone(), String::new()), Ask::Unban(bob)]);
        assert_eq!(
            failures,
            ["Failed to ban Bob: Kick doesn't let you do that in this chat: Forbidden"]
        );
        assert_eq!(requests.len(), 2);
        let (failures, _) = test.run([ban("al")]);
        assert!(
            failures[0].starts_with("Failed to ban al: Couldn't look up who that is. Kick "),
            "{failures:?}"
        );
    }

    #[test]
    fn closing_the_app_waits_for_what_is_under_way() {
        let test = Test::new(kick);
        let mut actions = test.actions();
        actions.moderate(&test.api, &test.site, &place(), ban("bob"));
        actions.shutdown();
        assert_eq!(test.requests.lock().unwrap().len(), 1);
    }
}
