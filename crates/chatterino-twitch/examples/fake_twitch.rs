//! A tiny offline stand-in for Twitch chat, for developing the UI without a
//! network connection.
//!
//! ```sh
//! cargo run -p chatterino-twitch --example fake_twitch
//! # then, in another terminal:
//! CHATTERINO_IRC_URL=ws://127.0.0.1:6680 CHATTERINO_MIRROR=http://127.0.0.1:6681 \
//!     cargo run -p chatterino-app -- demo
//! ```
//!
//! With `CHATTERINO_MIRROR`, the app asks this server instead of the
//! BetterTTV, FFZ, 7TV and Twitch CDNs. It answers with a few made-up
//! emotes and draws their images (solid colors, some animated) on the fly.
//! It also serves Chatterino and FFZ badges, an FFZ room, and BTTV and 7TV
//! live update sockets that hand out badges (see `user_id`).
//!
//! It answers the login, and for every channel joined it plays a short loop
//! of sample messages, subs, timeouts and deletions. Like Twitch, a message
//! sent on one connection is delivered to every connection in that channel,
//! including the sender's other (read) connection, and the sender gets a
//! `USERSTATE` back.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

const USERS: [(&str, &str, &str); 6] = [
    ("Pajlada", "#1E90FF", "broadcaster/1,subscriber/12"),
    ("ModGuy", "#00FF7F", "moderator/1,subscriber/6"),
    ("VipFriend", "#FF69B4", "vip/1"),
    ("lurker42", "", ""),
    ("DarkBlueName", "#0000AA", "subscriber/3"),
    ("Chatter", "#DAA520", ""),
];

const LINES: [&str; 11] = [
    "links: (chatterino.com/Download), and https://www.twitch.tv/forsen",
    "hello chat, also see #forsen",
    "this is the **Rust rebuild** of *Chatterino*, ~~not C++~~ `cargo run`",
    "\u{1}ACTION waves\u{1}",
    "long message to check wrapping: Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua.",
    "Kappa Keepo",
    "unicode works too: 日本語 👋 émotes",
    "OkayChamp catJAM RainTime gg",
    "what game is this? wideSpeedLaugh3 ZreknarF OhMyDog",
    "Kappa123 is not an emote but Kappa is",
    "catJAM catJAM catJAM catJAM catJAM catJAM catJAM catJAM catJAM catJAM catJAM",
];

/// What a reply needs to know about its parent: login, display name,
/// text and the thread's root id.
struct Sent {
    login: String,
    display_name: String,
    text: String,
    thread: Option<String>,
}

/// Every chat message sent so far, by id, so replies can name their parent.
static SENT: LazyLock<Mutex<HashMap<String, Sent>>> = LazyLock::new(Default::default);

fn remember(id: &str, login: &str, display_name: &str, text: &str, thread: Option<String>) {
    SENT.lock().unwrap().insert(
        id.to_owned(),
        Sent {
            login: login.to_owned(),
            display_name: display_name.to_owned(),
            text: text.to_owned(),
            thread,
        },
    );
}

/// The `reply-parent-*` and `reply-thread-parent-*` tags for a reply to
/// `parent`, and the `@Name ` Twitch puts in front of the text.
fn reply_to(
    parent: &str,
    id: &str,
    login: &str,
    display_name: &str,
    text: &str,
) -> (String, String) {
    let sent = SENT.lock().unwrap();
    let Some(p) = sent.get(parent) else {
        return (String::new(), text.to_owned());
    };
    let thread = p.thread.clone().unwrap_or_else(|| parent.to_owned());
    let root_login = sent
        .get(&thread)
        .map_or(p.login.clone(), |r| r.login.clone());
    let escape = |t: &str| {
        t.replace('\\', "\\\\")
            .replace(' ', "\\s")
            .replace(';', "\\:")
    };
    let tags = format!(
        ";reply-parent-msg-id={parent};reply-parent-user-login={};reply-parent-display-name={};reply-parent-msg-body={};reply-thread-parent-msg-id={thread};reply-thread-parent-user-login={root_login}",
        p.login,
        p.display_name,
        escape(&p.text),
    );
    let text = format!("@{} {text}", p.display_name);
    drop(sent);
    remember(id, login, display_name, &text, Some(thread));
    (tags, text)
}

#[tokio::main]
async fn main() {
    tokio::spawn(mirror::serve());
    let listener = TcpListener::bind("127.0.0.1:6680")
        .await
        .expect("port 6680 in use");
    println!("fake Twitch chat on ws://127.0.0.1:6680");
    // (channel, line) for every chat message anyone sends.
    let (chat_tx, _) = broadcast::channel::<(String, String)>(256);
    loop {
        let (tcp, _) = listener.accept().await.unwrap();
        let chat_tx = chat_tx.clone();
        let mut chat_rx = chat_tx.subscribe();
        tokio::spawn(async move {
            let Ok(ws) = tokio_tungstenite::accept_async(tcp).await else {
                return;
            };
            let (mut tx, mut rx) = ws.split();
            let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            tokio::spawn(async move {
                while let Some(line) = out_rx.recv().await {
                    if tx.send(Message::text(format!("{line}\r\n"))).await.is_err() {
                        break;
                    }
                }
            });
            let mut nick = String::new();
            let mut joined = HashSet::new();
            loop {
                let text = tokio::select! {
                    frame = rx.next() => match frame {
                        Some(Ok(Message::Text(text))) => text,
                        _ => break,
                    },
                    chat = chat_rx.recv() => {
                        if let Ok((channel, line)) = chat
                            && joined.contains(&channel)
                        {
                            let _ = out_tx.send(line);
                        }
                        continue;
                    }
                };
                for line in text.lines() {
                    if let Some(n) = line.strip_prefix("NICK ") {
                        nick = n.to_owned();
                        let _ = out_tx.send(format!(":tmi.twitch.tv 001 {nick} :Welcome, GLHF!"));
                    } else if let Some(pong) = line.strip_prefix("PING ") {
                        let _ = out_tx.send(format!("PONG {pong}"));
                    } else if let Some(rest) = line.split_once("PRIVMSG #").map(|(_, r)| r) {
                        println!("received: {line}");
                        let (channel, text) = rest.split_once(' ').unwrap_or((rest, ""));
                        let text = text.strip_prefix(':').unwrap_or(text);
                        let id = format!("own{}", fastrand::u32(..));
                        let parent = line
                            .strip_prefix('@')
                            .and_then(|tags| tags.split(' ').next())
                            .and_then(|tags| {
                                tags.split(';')
                                    .find_map(|t| t.strip_prefix("reply-parent-msg-id="))
                            });
                        let (reply_tags, text) = match parent {
                            Some(parent) => reply_to(parent, &id, &nick, &nick, text),
                            None => {
                                remember(&id, &nick, &nick, text, None);
                                (String::new(), text.to_owned())
                            }
                        };
                        let badges = if channel == nick { "broadcaster/1" } else { "" };
                        let _ = out_tx.send(format!(
                            "@badges={badges};mod=0 :tmi.twitch.tv USERSTATE #{channel}"
                        ));
                        let _ = chat_tx.send((
                            channel.to_owned(),
                            format!(
                                "@badges={badges};color=#9ACD32;display-name={nick};id={id};tmi-sent-ts={}{reply_tags} :{nick}!{nick}@{nick}.tmi.twitch.tv PRIVMSG #{channel} :{text}",
                                now_ms()
                            ),
                        ));
                    } else if let Some(channel) = line.strip_prefix("JOIN #") {
                        joined.insert(channel.to_owned());
                        tokio::spawn(play(channel.to_owned(), nick.clone(), out_tx.clone()));
                    }
                }
            }
        });
    }
}

async fn play(channel: String, nick: String, out: tokio::sync::mpsc::UnboundedSender<String>) {
    let send = |line: String| out.send(line).is_ok();
    send(format!(
        "@room-id=1;slow=0;subs-only=0;emote-only=0 :tmi.twitch.tv ROOMSTATE #{channel}"
    ));
    for i in 0usize.. {
        let churn = std::env::var_os("FAKE_CHURN").is_some();
        // FAKE_MS=1 floods a channel (100K lines in under 2 minutes).
        let ms = std::env::var("FAKE_MS")
            .ok()
            .and_then(|ms| ms.parse().ok())
            .unwrap_or(if churn { 50 } else { 700 });
        tokio::time::sleep(Duration::from_millis(ms)).await;
        let (name, color, badges) = USERS[i % USERS.len()];
        let login = name.to_lowercase();
        let user_id = user_id(name);
        let glyphs;
        let text = if std::env::var_os("FAKE_GLYPHS").is_some() {
            // New characters all the time: CJK, Hangul and emoji.
            let pick = |base: u32, span: u32, k: u32| {
                char::from_u32(base + (i as u32 * 7 + k * 13) % span).unwrap_or('?')
            };
            glyphs = (0..6)
                .map(|k| match k % 3 {
                    0 => pick(0x4E00, 20000, k),
                    1 => pick(0xAC00, 11000, k),
                    _ => pick(0x1F300, 700, k),
                })
                .collect::<String>();
            glyphs.as_str()
        } else {
            LINES[i % LINES.len()]
        };
        let emotes = match text {
            "Kappa Keepo" => "25:0-4/1902:6-10",
            "Kappa123 is not an emote but Kappa is" => "25:0-4,29-33",
            _ => "",
        };
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(900_000);
        let churned;
        let emotes = if churn && emotes.is_empty() {
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let end = text.find(' ').unwrap_or(text.len()).saturating_sub(1);
            churned = format!("{id}:0-{end}");
            churned.as_str()
        } else {
            emotes
        };
        let ok = match i % 13 {
            // Highlights: a mention, a first message, an announcement and
            // a whisper (sent once, from the first channel joined).
            1 => send(format!(
                "@msg-id=announcement;msg-param-color=BLUE;system-msg=;display-name={name};login={login};color={color};badges={badges} :tmi.twitch.tv USERNOTICE #{channel} :Stream starts in 5 minutes!"
            )),
            3 => send(format!(
                "@id=m{i};user-id={user_id};display-name={name};color={color};badges={badges};tmi-sent-ts={} :{login}!{login}@{login}.tmi.twitch.tv PRIVMSG #{channel} :@{nick} are you here?",
                now_ms()
            )),
            7 => send(format!(
                "@id=m{i};first-msg=1;display-name=NewViewer;color=#FF7F50;tmi-sent-ts={} :newviewer!newviewer@newviewer.tmi.twitch.tv PRIVMSG #{channel} :hello everyone, first time here",
                now_ms()
            )),
            // A channel point redemption with text, before its reward is
            // known (PubSub sends it later).
            2 if i == 2 => send(format!(
                "@id=m{i};custom-reward-id=r-say;user-id=6;display-name=Chatter;color=#DAA520;tmi-sent-ts={} :chatter!chatter@chatter.tmi.twitch.tv PRIVMSG #{channel} :this is my redeemed message",
                now_ms()
            )),
            12 if i == 12 => send(format!(
                "@display-name={name};color={color};badges= :{login}!{login}@{login}.tmi.twitch.tv WHISPER {nick} :psst, check your whispers"
            )),
            5 => send(format!(
                "@msg-id=resub;system-msg={name}\\ssubscribed\\sat\\sTier\\s1.\\sThey've\\ssubscribed\\sfor\\s7\\smonths!;display-name={name};login={login};color={color};badges={badges} :tmi.twitch.tv USERNOTICE #{channel} :7 months already"
            )),
            9 => send(format!(
                "@ban-duration=600 :tmi.twitch.tv CLEARCHAT #{channel} :lurker42"
            )),
            10 => send(format!(
                "@login=x;target-msg-id=m{} :tmi.twitch.tv CLEARMSG #{channel} :deleted text",
                i - 2
            )),
            11 => send(format!(
                "@msg-id=slow_on :tmi.twitch.tv NOTICE #{channel} :This room is now in slow mode."
            )),
            // A reply, then a reply to that reply: a thread of two.
            6 | 8 => {
                let id = format!("m{i}");
                let (tags, text) = reply_to(&format!("m{}", i - 2), &id, &login, name, "agreed!");
                send(format!(
                    "@id={id};user-id={user_id};display-name={name};color={color};badges={badges};tmi-sent-ts={}{tags} :{login}!{login}@{login}.tmi.twitch.tv PRIVMSG #{channel} :{text}",
                    now_ms()
                ))
            }
            _ => {
                // A client-nonce from each kind of client, for Technorino's
                // client detection.
                let nonce = match i % 5 {
                    0 => "0123456789abcdef0123456789abcdef",
                    1 => "3f2a9c1e-7b4d-4e8f-9a1b-2c3d4e5f6a7b",
                    2 => "3F2A9C1E-7B4D-4E8F-9A1B-2C3D4E5F6A7B",
                    3 => "k3j9x0a2b",
                    _ => "totally-legit-nonce",
                };
                send(format!(
                    "@id=m{i};user-id={user_id};display-name={name};color={color};badges={badges};badge-info=subscriber/14;emotes={emotes};client-nonce={nonce};tmi-sent-ts={} :{login}!{login}@{login}.tmi.twitch.tv PRIVMSG #{channel} :{text}",
                    now_ms()
                ))
            }
        };
        // Chat messages that later ones can reply to.
        match i % 13 {
            7 => remember(
                &format!("m{i}"),
                "newviewer",
                "NewViewer",
                "hello everyone, first time here",
                None,
            ),
            3 => remember(
                &format!("m{i}"),
                &login,
                name,
                &format!("@{nick} are you here?"),
                None,
            ),
            0 | 2 | 4 => remember(&format!("m{i}"), &login, name, text, None),
            _ => {}
        }
        if !ok {
            return;
        }
    }
}

/// The fake user ID for one of `USERS`: Pajlada is the channel (1), the
/// others count up from 101. Third-party badges are handed out by ID:
/// Pajlada has a Chatterino and a 7TV badge, ModGuy an FFZ badge and the
/// channel's custom FFZ moderator badge, VipFriend a badge from the
/// channel's FFZ room, DarkBlueName a BTTV badge, Chatter a 7TV badge.
fn user_id(name: &str) -> String {
    match USERS.iter().position(|(n, ..)| *n == name) {
        Some(0) => "1".to_owned(),
        Some(i) => (100 + i).to_string(),
        None => String::new(),
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
}

/// A stand-in for the emote APIs and CDNs (see the module docs).
mod mirror {
    use std::io::Cursor;

    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, ImageFormat, Rgba, RgbaImage};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const FILES: &str = r#"[{"name":"1x.webp","width":$1,"height":28,"format":"WEBP"},{"name":"2x.webp","width":$2,"height":56,"format":"WEBP"},{"name":"4x.webp","width":$4,"height":112,"format":"WEBP"}]"#;

    fn seventv(id: &str, name: &str, flags: u32, width: u32) -> String {
        let files = FILES
            .replace("$1", &width.to_string())
            .replace("$2", &(width * 2).to_string())
            .replace("$4", &(width * 4).to_string());
        format!(
            r#"{{"id":"{id}","name":"{name}","flags":{flags},"data":{{"name":"{name}","flags":0,"listed":true,"owner":{{"display_name":"fake"}},"host":{{"url":"//cdn.7tv.app/emote/{id}","files":{files}}}}}}}"#
        )
    }

    /// Two hours and five minutes ago, as RFC 3339.
    fn started_at() -> String {
        rfc3339(-7_500)
    }

    /// `offset` seconds from now, as RFC 3339.
    fn rfc3339(offset: i64) -> String {
        let secs = (super::now_ms() / 1000) as i64 + offset;
        let (days, rem) = (secs / 86_400, secs % 86_400);
        // Civil date from days since the epoch (Howard Hinnant's algorithm).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
            rem / 3600,
            rem % 3600 / 60,
            rem % 60
        )
    }

    /// The body and content type for a mirrored URL path.
    fn respond(path: &str) -> Option<(Vec<u8>, &'static str)> {
        let json = |s: String| Some((s.into_bytes(), "application/json"));
        match path {
            "/api.betterttv.net/3/cached/emotes/global" => {
                json(r#"[{"id":"b1","code":"OhMyDog"}]"#.into())
            }
            "/api.betterttv.net/3/cached/users/twitch/1" => json(
                r#"{"channelEmotes":[],"sharedEmotes":[{"id":"catjam","code":"catJAM","user":{"displayName":"Someone"}}]}"#.into(),
            ),
            "/api.frankerfacez.com/v1/set/global" => json(
                r#"{"default_sets":[3],"sets":{"3":{"id":3,"emoticons":[{"id":9,"name":"ZreknarF","width":40,"height":30,"owner":{"display_name":"Dan"},"urls":{"1":"//cdn.frankerfacez.com/emote/9/1","2":"//cdn.frankerfacez.com/emote/9/2","4":"//cdn.frankerfacez.com/emote/9/4"}}]}}}"#.into(),
            ),
            // Third-party badges (see `user_id`).
            "/api.chatterino.com/badges" => json(
                r#"{"badges":[{"tooltip":"Chatterino Developer","image1":"https://fourtf.com/badges/dev-1x.png","image2":"https://fourtf.com/badges/dev-2x.png","image3":"https://fourtf.com/badges/dev-3x.png","users":["1"]}]}"#.into(),
            ),
            "/api.frankerfacez.com/v1/badges/ids" => json(
                r##"{"badges":[{"id":2,"name":"bot","title":"Bot","color":"#595959","urls":{"1":"//cdn.frankerfacez.com/badges/2/1","2":"//cdn.frankerfacez.com/badges/2/2","4":"//cdn.frankerfacez.com/badges/2/4"}},{"id":3,"name":"supporter","title":"FFZ Supporter","color":"#755000","urls":{"1":"//cdn.frankerfacez.com/badges/3/1","2":"//cdn.frankerfacez.com/badges/3/2","4":"//cdn.frankerfacez.com/badges/3/4"}}],"users":{"2":[101]}}"##.into(),
            ),
            "/api.frankerfacez.com/v1/room/id/1" => json(
                r#"{"room":{"mod_urls":{"1":"//cdn.frankerfacez.com/badges/room/mod/1","2":"//cdn.frankerfacez.com/badges/room/mod/2","4":"//cdn.frankerfacez.com/badges/room/mod/4"},"vip_badge":null,"user_badge_ids":{"3":[102]}},"sets":{}}"#.into(),
            ),
            "/7tv.io/v3/emote-sets/global" => json(format!(
                r#"{{"emotes":[{}]}}"#,
                seventv("raintime", "RainTime", 1, 28)
            )),
            "/7tv.io/v3/users/twitch/1" => json(format!(
                r#"{{"user":{{"id":"7tvuser","connections":[{{"platform":"TWITCH","id":"1"}}]}},"emote_set":{{"id":"set1","name":"Main","emotes":[{},{}]}}}}"#,
                seventv("okaychamp", "OkayChamp", 0, 28),
                seventv("wide", "wideSpeedLaugh3", 0, 84)
            )),
            // 7TV presences (`updateTwitchPresence`), logged for testing.
            p if p.starts_with("/7tv.io/v3/users/") && p.ends_with("/presences") => {
                println!("7TV presence: POST {p}");
                json("{}".into())
            }
            // Helix followed streams and channels, for the followed
            // channels window: pajlada is live, forsen and xqc aren't.
            p if p.starts_with("/api.twitch.tv/helix/streams/followed?") => json(format!(
                r#"{{"data":[{{"id":"s1","user_id":"1","user_login":"pajlada","user_name":"Pajlada","game_id":"509658","game_name":"Just Chatting","type":"live","title":"Rewriting Chatterino in Rust","viewer_count":1234,"started_at":"{}","language":"en","tags":[]}}],"pagination":{{}}}}"#,
                started_at()
            )),
            p if p.starts_with("/api.twitch.tv/helix/channels/followed?") => json(
                r#"{"total":3,"data":[{"broadcaster_id":"1","broadcaster_login":"pajlada","broadcaster_name":"Pajlada","followed_at":"2020-01-01T00:00:00Z"},{"broadcaster_id":"22","broadcaster_login":"forsen","broadcaster_name":"forsen","followed_at":"2021-01-01T00:00:00Z"},{"broadcaster_id":"23","broadcaster_login":"xqc","broadcaster_name":"xQc","followed_at":"2022-01-01T00:00:00Z"}],"pagination":{}}"#.into(),
            ),
            // Helix (`TwitchLiveController`): channel 1 is live.
            p if p.starts_with("/api.twitch.tv/helix/streams?") => json(if p.contains("user_id=1") {
                format!(
                    r#"{{"data":[{{"id":"s1","user_id":"1","user_login":"pajlada","user_name":"Pajlada","game_id":"509658","game_name":"Just Chatting","type":"live","title":"Rewriting Chatterino in Rust","viewer_count":1234,"started_at":"{}","language":"en","tags":[]}}]}}"#,
                    started_at()
                )
            } else {
                r#"{"data":[]}"#.into()
            }),
            // Helix users and followers, and IVR's sub age, for user cards.
            p if p.starts_with("/api.twitch.tv/helix/users?") => {
                let query = p.split_once('?').map_or("", |(_, q)| q);
                // One user per `id=` and `login=` parameter, like Helix.
                let users: Vec<String> = query
                    .split('&')
                    .filter_map(|kv| {
                        let (id, login) = if let Some(id) = kv.strip_prefix("id=") {
                            match id {
                                "1" => ("1".to_owned(), "pajlada".to_owned()),
                                id => (id.to_owned(), format!("user{id}")),
                            }
                        } else {
                            let login = kv.strip_prefix("login=")?.to_lowercase();
                            let id = if login == "pajlada" { "1" } else { "4242" };
                            (id.to_owned(), login)
                        };
                        let display = match login.as_str() {
                            "pajlada" => "Pajlada".to_owned(),
                            "chatter" => "チャッター".to_owned(),
                            l => l.to_owned(),
                        };
                        Some(format!(
                            r#"{{"id":"{id}","login":"{login}","display_name":"{display}","type":"","broadcaster_type":"","description":"","profile_image_url":"https://static-cdn.jtvnw.net/jtv_user_pictures/{login}-profile_image-300x300.png","offline_image_url":"","view_count":0,"created_at":"2015-05-02T17:47:43Z"}}"#
                        ))
                    })
                    .collect();
                json(format!(r#"{{"data":[{}]}}"#, users.join(",")))
            }
            p if p.starts_with("/api.twitch.tv/helix/channels/followers?") => json(if p.contains("user_id=") {
                r#"{"total":12345,"data":[{"user_id":"4242","user_login":"x","user_name":"x","followed_at":"2021-03-04T05:06:07Z"}],"pagination":{}}"#.into()
            } else {
                r#"{"total":1234567,"data":[],"pagination":{}}"#.into()
            }),
            // pronouns.alejo.io: chatter has set theirs, nobody else has (404).
            "/api.pronouns.alejo.io/v1/pronouns" => json(
                r#"{"hehim":{"name":"hehim","subject":"He","object":"Him","singular":false},"sheher":{"name":"sheher","subject":"She","object":"Her","singular":false},"theythem":{"name":"theythem","subject":"They","object":"Them","singular":false},"any":{"name":"any","subject":"Any","object":"Any","singular":true}}"#.into(),
            ),
            "/api.pronouns.alejo.io/v1/users/chatter" => json(
                r#"{"channel_id":"4242","channel_login":"chatter","pronoun_id":"sheher","alt_pronoun_id":"theythem"}"#.into(),
            ),
            // Technorino's IVR lookups: /mods, /vips, /founders and the
            // user card's roles line.
            p if p.starts_with("/api.ivr.fi/v2/twitch/modvip/") => json(
                r#"{"mods":[{"id":"2","login":"modguy","displayName":"ModGuy","grantedAt":"2020-01-01T00:00:00Z"}],"vips":[{"id":"3","login":"vipfriend","displayName":"VipFriend","grantedAt":"2020-01-01T00:00:00Z"},{"id":"6","login":"chatter","displayName":"Chatter","grantedAt":"2020-01-01T00:00:00Z"}]}"#.into(),
            ),
            p if p.starts_with("/api.ivr.fi/v2/twitch/founders/") => json(
                r#"{"founders":[{"id":"5","login":"darkbluename","displayName":"DarkBlueName","entitlementStart":"2020-01-01T00:00:00Z","isSubscribed":true}]}"#.into(),
            ),
            p if p.starts_with("/api.ivr.fi/v2/twitch/user?") => json(
                r#"[{"login":"x","verifiedBot":false,"roles":{"isAffiliate":false,"isPartner":true,"isStaff":null}}]"#.into(),
            ),
            p if p.starts_with("/api.ivr.fi/v2/twitch/subage/") => json(
                r#"{"statusHidden":false,"followedAt":null,"meta":{"type":"paid","tier":"1","endsAt":null,"renewsAt":null,"giftMeta":null},"cumulative":{"months":14,"start":null,"end":null},"streak":null}"#.into(),
            ),
            // Moderation (`/ban`, `/timeout`, `/mod`, `/vip` ...): banning
            // the broadcaster (user 1) fails like on Twitch, see `status`.
            p if p.starts_with("/api.twitch.tv/helix/moderation/bans?") && p.contains("user_id=1") => json(
                r#"{"error":"Bad Request","status":400,"message":"The user specified in the user_id field may not be banned."}"#.into(),
            ),
            p if p.starts_with("/api.twitch.tv/helix/moderation/")
                || p.starts_with("/api.twitch.tv/helix/channels/vips?") =>
            {
                json(r#"{"data":[]}"#.into())
            }
            // The pinned message (`getPinnedChatMessage`): ModGuy pinned
            // Chatter's message a minute ago, for five minutes.
            p if p.starts_with("/api.twitch.tv/helix/chat/pins?") => json(format!(
                r#"{{"data":[{{"sender_user_id":"6","sender_user_login":"chatter","sender_user_name":"チャッター","pinned_by_user_id":"2","pinned_by_user_login":"modguy","pinned_by_user_name":"ModGuy","message_id":"pin1","message":{{"text":"Welcome to the stream! Read the rules before chatting, and be nice to each other."}},"starts_at":"{}","ends_at":"{}"}}]}}"#,
                rfc3339(-60),
                rfc3339(240)
            )),
            p if p.starts_with("/api.twitch.tv/helix/channels?") => json(
                r#"{"data":[{"broadcaster_id":"1","broadcaster_login":"pajlada","broadcaster_name":"Pajlada","broadcaster_language":"en","game_id":"509658","game_name":"Just Chatting","title":"Rewriting Chatterino in Rust","delay":0}]}"#.into(),
            ),
            // recent-messages.robotty.de: a few older messages.
            p if p.starts_with("/recent-messages.robotty.de/api/v2/recent-messages/") => {
                let channel = p
                    .trim_start_matches("/recent-messages.robotty.de/api/v2/recent-messages/")
                    .split('?')
                    .next()
                    .unwrap_or_default();
                let ts = super::now_ms() - 3_600_000;
                let lines: Vec<String> = (0..3)
                    .map(|i| {
                        format!(
                            "@historical=1;rm-received-ts={};id=h{i};display-name=Chatter;color=#DAA520;tmi-sent-ts={} :chatter!chatter@chatter.tmi.twitch.tv PRIVMSG #{channel} :message from before you joined #{i}",
                            ts + i * 60_000,
                            ts + i * 60_000
                        )
                    })
                    .collect();
                json(serde_json::json!({ "messages": lines, "error": null }).to_string())
            }
            p if p.starts_with("/api.") || p.starts_with("/7tv.io/") || p.starts_with("/sockets.") || p.starts_with("/events.") => None,
            p => Some((draw(p), "image/png")),
        }
    }

    /// Draws a solid image whose color comes from the path. Its size follows
    /// the path: 2x and 4x images are bigger; "wide" emotes are 3:1; badges
    /// are 18 px; catJAM is an animated GIF.
    fn draw(path: &str) -> Vec<u8> {
        let hash = path
            .bytes()
            .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
        let scale = if path.contains("2x") || path.ends_with("/2") || path.ends_with("2.0") {
            2
        } else if path.contains("4x")
            || path.contains("3x")
            || path.ends_with("/4")
            || path.ends_with("/3")
            || path.ends_with("3.0")
        {
            4
        } else {
            1
        };
        let (w, h) = if std::env::var_os("FAKE_CHURN").is_some() && path.contains("/9") {
            (256, 256)
        } else if path.contains("/badges/") {
            (18, 18)
        } else if path.contains("/wide/") {
            (84, 28)
        } else if path.contains("/emote/9/") {
            (40, 30)
        } else {
            (28, 28)
        };
        let color = Rgba([
            (hash >> 16) as u8 | 0x40,
            (hash >> 8) as u8 | 0x40,
            hash as u8 | 0x40,
            255,
        ]);
        let image = RgbaImage::from_fn(w * scale, h * scale, |x, y| {
            let edge = x < scale || y < scale || x >= (w - 1) * scale || y >= (h - 1) * scale;
            if edge {
                Rgba([255, 255, 255, 255])
            } else {
                color
            }
        });
        let mut out = Vec::new();
        if path.contains("catjam") {
            let mut encoder = GifEncoder::new(&mut out);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for shade in [0u8, 128] {
                let mut frame = image.clone();
                for p in frame.pixels_mut() {
                    p.0[0] = p.0[0].wrapping_add(shade);
                }
                // FAKE_GIF_MS: faster frames, like real emotes.
                let ms = std::env::var("FAKE_GIF_MS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(300);
                let delay = Delay::from_numer_denom_ms(ms, 1);
                encoder
                    .encode_frame(Frame::from_parts(frame, 0, 0, delay))
                    .unwrap();
            }
        } else {
            image
                .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
                .unwrap();
        }
        out
    }

    /// A BTTV or 7TV live update connection that hands out badges: BTTV's
    /// Pro badge to DarkBlueName once a channel is joined, 7TV's badge to
    /// Pajlada and Chatter once a channel is subscribed to.
    async fn live_updates(
        ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        bttv: bool,
    ) {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let (mut tx, mut rx) = ws.split();
        if !bttv {
            let _ = tx
                .send(Message::text(
                    r#"{"op":1,"d":{"heartbeat_interval":20000}}"#,
                ))
                .await;
        }
        let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(20));
        let mut sent = false;
        loop {
            let text = tokio::select! {
                frame = rx.next() => match frame {
                    Some(Ok(Message::Text(text))) => text.to_string(),
                    Some(Ok(_)) => continue,
                    _ => return,
                },
                _ = heartbeat.tick() => {
                    if !bttv && tx.send(Message::text(r#"{"op":2,"d":{}}"#)).await.is_err() {
                        return;
                    }
                    continue;
                }
            };
            if sent {
                continue;
            }
            let replies: Vec<String> = if bttv && text.contains("join_channel") {
                vec![format!(
                    r#"{{"name":"lookup_user","data":{{"providerId":"{}","badge":{{"type":1,"url":"https://cdn.betterttv.net/badges/pro-4x.png","description":"BetterTTV Pro"}}}}}}"#,
                    super::user_id("DarkBlueName")
                )]
            } else if !bttv && text.contains("cosmetic.create") {
                let badge = r#"{"op":0,"d":{"type":"cosmetic.create","body":{"object":{"kind":"BADGE","data":{"id":"7tvbadge","name":"NNYS 2024","tooltip":"7TV NNYS 2024","host":{"url":"//cdn.7tv.app/badges/7tvbadge","files":[{"name":"1x.webp","static_name":"1x_static.webp","width":18,"height":18,"format":"WEBP"},{"name":"2x.webp","static_name":"2x_static.webp","width":36,"height":36,"format":"WEBP"},{"name":"4x.webp","static_name":"4x_static.webp","width":72,"height":72,"format":"WEBP"}]}}}}}}"#;
                // A rainbow paint with a shadow for Pajlada.
                let paint = r#"{"op":0,"d":{"type":"cosmetic.create","body":{"object":{"kind":"PAINT","data":{"id":"7tvpaint","name":"Rainbow","function":"LINEAR_GRADIENT","angle":90,"repeat":false,"stops":[{"at":0,"color":-16776961},{"at":0.5,"color":16711935},{"at":1,"color":65535}],"shadows":[{"x_offset":0,"y_offset":0,"radius":1,"color":-16776961}]}}}}}"#;
                // Narrow diagonal pink and blue stripes for Chatter: they
                // are thinner than a letter, which once came out garbled.
                let stripes = r#"{"op":0,"d":{"type":"cosmetic.create","body":{"object":{"kind":"PAINT","data":{"id":"7tvstripes","name":"Stripes","function":"LINEAR_GRADIENT","angle":45,"repeat":true,"stops":[{"at":0,"color":-9452801},{"at":0.06,"color":-9452801},{"at":0.06,"color":1690763007},{"at":0.12,"color":1690763007}],"shadows":[]}}}}}"#;
                // An animated image paint with a pink glow (like the real "Emiru"
                // paint) for VipFriend (the mirror draws
                // "catjam" as a two-frame GIF).
                let image = r#"{"op":0,"d":{"type":"cosmetic.create","body":{"object":{"kind":"PAINT","data":{"id":"7tvimage","name":"Blink","function":"URL","image_url":"https://cdn.7tv.app/paint/catjam/1x.gif","stops":[],"shadows":[{"x_offset":0,"y_offset":0,"radius":3,"color":-7290625}]}}}}}"#;
                let mut out = vec![
                    badge.to_owned(),
                    paint.to_owned(),
                    stripes.to_owned(),
                    image.to_owned(),
                ];
                for (id, name) in [
                    ("7tvpaint", "Pajlada"),
                    ("7tvstripes", "Chatter"),
                    ("7tvimage", "VipFriend"),
                ] {
                    out.push(format!(
                        r#"{{"op":0,"d":{{"type":"entitlement.create","body":{{"object":{{"kind":"PAINT","ref_id":"{}","user":{{"connections":[{{"platform":"TWITCH","id":"{}","username":"{}"}}]}}}}}}}}}}"#,
                        id,
                        super::user_id(name),
                        name.to_lowercase()
                    ));
                }
                for name in ["Pajlada", "Chatter"] {
                    out.push(format!(
                        r#"{{"op":0,"d":{{"type":"entitlement.create","body":{{"object":{{"kind":"BADGE","ref_id":"7tvbadge","user":{{"connections":[{{"platform":"TWITCH","id":"{}","username":"{}"}}]}}}}}}}}}}"#,
                        super::user_id(name),
                        name.to_lowercase()
                    ));
                }
                out
            } else {
                Vec::new()
            };
            for reply in replies {
                sent = true;
                if tx.send(Message::text(reply)).await.is_err() {
                    return;
                }
            }
        }
    }

    /// A running poll for `polls.<id>` and a locked prediction for
    /// `predictions-channel-v1.<id>`, sent right after the listen.
    fn fake_poll_or_prediction(topic: &str) -> Option<serde_json::Value> {
        if topic.starts_with("polls.") {
            return Some(serde_json::json!({"type": "POLL_UPDATE", "data": {"poll": {
                "poll_id": "poll1",
                "title": "Which emote is the best?",
                "status": "ACTIVE",
                "started_at": "2026-12-19T22:00:00Z",
                "duration_seconds": 300,
                "remaining_duration_milliseconds": 300_000,
                "choices": [
                    {"choice_id": "a", "title": "Kappa", "votes": {"total": 1234}},
                    {"choice_id": "b", "title": "PogChamp", "votes": {"total": 860}},
                    {"choice_id": "c", "title": "LUL", "votes": {"total": 312}},
                ],
                "votes": {"total": 2406},
            }}}));
        }
        if topic.starts_with("predictions-channel-v1.") {
            return Some(
                serde_json::json!({"type": "event-locked", "data": {"event": {
                    "id": "pred1",
                    "title": "Will we beat the boss this try?",
                    "status": "LOCKED",
                    "created_at": "2026-12-19T22:00:00Z",
                    "prediction_window_seconds": 120,
                    "outcomes": [
                        {"id": "yes", "title": "Yes", "color": "BLUE", "total_points": 152_300, "total_users": 210},
                        {"id": "no", "title": "No", "color": "PINK", "total_points": 98_100, "total_users": 175},
                    ],
                }}}),
            );
        }
        None
    }

    /// Twitch PubSub: answers `LISTEN`s and `PING`s. 20 s after the first
    /// `pinned-chat-updates-v1` listen it says the pin was removed; after
    /// the first `community-points-channel-v1` listen Pajlada redeems
    /// "Hydrate" (4 s) and the "Say something" reward of the message with
    /// `custom-reward-id=r-say` arrives (8 s).
    async fn pubsub(ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let (mut tx, mut rx) = ws.split();
        let unpin = tokio::time::sleep(std::time::Duration::from_secs(86_400));
        tokio::pin!(unpin);
        let mut topic = None::<String>;
        let points = tokio::time::sleep(std::time::Duration::from_secs(86_400));
        tokio::pin!(points);
        let mut points_topic = None::<(String, u8)>;
        loop {
            let text = tokio::select! {
                frame = rx.next() => match frame {
                    Some(Ok(Message::Text(text))) => text.to_string(),
                    Some(Ok(_)) => continue,
                    _ => return,
                },
                () = &mut points, if points_topic.as_ref().is_some_and(|(_, step)| *step < 2) => {
                    let Some((t, step)) = points_topic.as_mut() else { continue };
                    let channel_id = t.trim_start_matches("community-points-channel-v1.").to_owned();
                    let redemption = if *step == 0 {
                        serde_json::json!({
                            "channel_id": channel_id,
                            "user": {"id": "1", "login": "pajlada", "display_name": "Pajlada"},
                            "reward": {"id": "r-hydrate", "channel_id": channel_id, "title": "Hydrate", "cost": 500, "is_user_input_required": false, "image": null},
                        })
                    } else {
                        serde_json::json!({
                            "channel_id": channel_id,
                            "user": {"id": "6", "login": "chatter", "display_name": "Chatter"},
                            "reward": {"id": "r-say", "channel_id": channel_id, "title": "Say something", "cost": 100, "is_user_input_required": true, "image": null},
                        })
                    };
                    let inner = serde_json::json!({"type": "reward-redeemed", "data": {"redemption": redemption}});
                    let msg = serde_json::json!({
                        "type": "MESSAGE",
                        "data": {"topic": t.clone(), "message": inner.to_string()},
                    });
                    println!("PubSub: reward-redeemed {step}");
                    *step += 1;
                    points.as_mut().reset(tokio::time::Instant::now() + std::time::Duration::from_secs(4));
                    if tx.send(Message::text(msg.to_string())).await.is_err() {
                        return;
                    }
                    continue;
                }
                () = &mut unpin, if topic.is_some() => {
                    let inner = r#"{"type":"unpin-message","data":{"id":"pin1"}}"#;
                    let msg = serde_json::json!({
                        "type": "MESSAGE",
                        "data": {"topic": topic.take(), "message": inner},
                    });
                    println!("PubSub: unpin-message");
                    if tx.send(Message::text(msg.to_string())).await.is_err() {
                        return;
                    }
                    continue;
                }
            };
            let json: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
            let mut extra = None::<serde_json::Value>;
            let reply = match json["type"].as_str() {
                Some("PING") => serde_json::json!({"type": "PONG"}),
                Some(kind @ ("LISTEN" | "UNLISTEN")) => {
                    if kind == "LISTEN"
                        && let Some(t) = json["data"]["topics"][0].as_str()
                        && t.starts_with("community-points-channel-v1.")
                        && points_topic.is_none()
                    {
                        println!("PubSub: LISTEN {t}");
                        points_topic = Some((t.to_owned(), 0));
                        points
                            .as_mut()
                            .reset(tokio::time::Instant::now() + std::time::Duration::from_secs(4));
                    }
                    if kind == "LISTEN"
                        && let Some(t) = json["data"]["topics"][0].as_str()
                        && t.starts_with("pinned-chat-updates-v1.")
                        && topic.is_none()
                    {
                        println!("PubSub: LISTEN {t}");
                        topic = Some(t.to_owned());
                        unpin.as_mut().reset(
                            tokio::time::Instant::now() + std::time::Duration::from_secs(20),
                        );
                    }
                    if kind == "LISTEN"
                        && let Some(t) = json["data"]["topics"][0].as_str()
                        && let Some(inner) = fake_poll_or_prediction(t)
                    {
                        println!("PubSub: LISTEN {t}");
                        extra = Some(serde_json::json!({
                            "type": "MESSAGE",
                            "data": {"topic": t, "message": inner.to_string()},
                        }));
                    }
                    serde_json::json!({"type": "RESPONSE", "nonce": json["nonce"], "error": ""})
                }
                _ => continue,
            };
            if tx.send(Message::text(reply.to_string())).await.is_err() {
                return;
            }
            if let Some(extra) = extra.take()
                && tx.send(Message::text(extra.to_string())).await.is_err()
            {
                return;
            }
        }
    }

    pub async fn serve() {
        let listener = TcpListener::bind("127.0.0.1:6681")
            .await
            .expect("port 6681 in use");
        println!("fake emote servers on http://127.0.0.1:6681");
        loop {
            let Ok((mut tcp, _)) = listener.accept().await else {
                continue;
            };
            tokio::spawn(async move {
                let mut buf = vec![0; 8192];
                // BTTV's and 7TV's live updates are websockets.
                if let Ok(n) = tcp.peek(&mut buf).await {
                    let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                    if head.contains("upgrade: websocket") && head.contains("pubsub-edge.twitch.tv")
                    {
                        if let Ok(ws) = tokio_tungstenite::accept_async(tcp).await {
                            pubsub(ws).await;
                        }
                        return;
                    }
                    if head.contains("upgrade: websocket") {
                        let bttv = head.contains("sockets.betterttv.net");
                        if let Ok(ws) = tokio_tungstenite::accept_async(tcp).await {
                            live_updates(ws, bttv).await;
                        }
                        return;
                    }
                }
                let Ok(n) = tcp.read(&mut buf).await else {
                    return;
                };
                let request = String::from_utf8_lossy(&buf[..n]);
                let mut path = request.split(' ').nth(1).unwrap_or("/").to_owned();
                // Bans name their target in the JSON body.
                if request.contains(r#""user_id":"1""#) {
                    path.push_str("&user_id=1");
                }
                let response = match respond(&path) {
                    Some((body, kind)) => {
                        let status = if body.starts_with(br#"{"error":""#) {
                            "400 Bad Request"
                        } else {
                            "200 OK"
                        };
                        let mut r = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        r.extend(body);
                        r
                    }
                    None => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = tcp.write_all(&response).await;
            });
        }
    }
}
