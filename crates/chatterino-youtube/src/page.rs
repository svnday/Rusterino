//! What YouTube's HTML pages say: whether a channel is live, and what the
//! chat popup needs to load messages.
//!
//! Both kinds of page carry their data as JSON inside `<script>` tags.

use serde_json::Value;

use crate::parser::{Continuation, Kind, find_continuation};
use crate::source::{is_channel_id, is_video_id, percent_decode};

/// Whether there is a chat to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Live,
    /// Scheduled. Its chat is already open.
    Upcoming,
    Offline,
}

/// A stream, or the channel that isn't streaming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    pub status: Status,
    /// `None` for a channel that isn't live.
    pub video_id: Option<String>,
    /// `UC…`, the streamer's channel.
    pub channel_id: Option<String>,
    /// The streamer's handle, without the `@`.
    pub handle: Option<String>,
    /// The name the streamer shows; empty when the page didn't say.
    pub channel_name: String,
    /// The stream's title; empty when there is no stream.
    pub title: String,
}

/// The JSON value that follows the first of `markers` in `html`.
fn json_after(html: &str, markers: &[&str]) -> Option<Value> {
    markers.iter().find_map(|marker| {
        html.match_indices(marker).find_map(|(at, _)| {
            let rest = html[at + marker.len()..].trim_start();
            let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
            first_json_object(rest)
        })
    })
}

/// The JSON object `text` starts with, whatever comes after it.
fn first_json_object(text: &str) -> Option<Value> {
    if !text.starts_with('{') {
        return None;
    }
    serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .next()?
        .ok()
}

fn initial_data(html: &str) -> Option<Value> {
    json_after(
        html,
        &[
            "var ytInitialData",
            "window[\"ytInitialData\"]",
            "window['ytInitialData']",
            "ytInitialData",
        ],
    )
}

fn str_at<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn bool_at(value: &Value, pointer: &str) -> Option<bool> {
    value.pointer(pointer).and_then(Value::as_bool)
}

/// The handle in `http://www.youtube.com/@handle` or `/@handle`.
fn handle_in(url: &str) -> Option<String> {
    let (_, handle) = url.split_once("/@")?;
    let handle = handle.split(['/', '?']).next()?;
    (!handle.is_empty()).then(|| percent_decode(handle))
}

/// Reads a watch page, or the page of a channel (which is what a
/// channel's `/live` shows while it isn't live). `None` when it is
/// neither.
pub fn parse_stream_page(html: &str) -> Option<Stream> {
    let player = json_after(
        html,
        &["var ytInitialPlayerResponse", "ytInitialPlayerResponse"],
    )
    .unwrap_or_default();
    let data = initial_data(html).unwrap_or_default();

    let chat = data.pointer("/contents/twoColumnWatchNextResults/conversationBar/liveChatRenderer");
    let watch_id = str_at(&player, "/videoDetails/videoId")
        .or_else(|| str_at(&data, "/currentVideoEndpoint/watchEndpoint/videoId"))
        .filter(|id| is_video_id(id));
    let Some(video_id) = watch_id else {
        let meta = data.pointer("/metadata/channelMetadataRenderer")?;
        return Some(Stream {
            status: Status::Offline,
            video_id: None,
            channel_id: str_at(meta, "/externalId")
                .filter(|id| is_channel_id(id))
                .map(str::to_owned),
            handle: str_at(meta, "/vanityChannelUrl").and_then(handle_in),
            channel_name: str_at(meta, "/title").unwrap_or_default().to_owned(),
            title: String::new(),
        });
    };

    let format = player
        .pointer("/microformat/playerMicroformatRenderer")
        .unwrap_or(&Value::Null);
    let below = BelowVideo::read(&data);
    let chat_open = chat.is_some_and(|c| bool_at(c, "/isReplay") != Some(true));
    let live = bool_at(format, "/liveBroadcastDetails/isLiveNow")
        .or_else(|| bool_at(&player, "/videoDetails/isLive"))
        .or(below.live);
    let upcoming = bool_at(&player, "/videoDetails/isUpcoming").unwrap_or(below.scheduled);
    let status = match live {
        _ if upcoming => Status::Upcoming,
        Some(true) => Status::Live,
        None if chat_open => Status::Live,
        _ => Status::Offline,
    };
    Some(Stream {
        status,
        video_id: Some(video_id.to_owned()),
        channel_id: str_at(&player, "/videoDetails/channelId")
            .or_else(|| str_at(format, "/externalChannelId"))
            .or(below.channel_id)
            .filter(|id| is_channel_id(id))
            .map(str::to_owned),
        handle: str_at(format, "/ownerProfileUrl")
            .and_then(handle_in)
            .or_else(|| below.channel_url.and_then(handle_in)),
        channel_name: str_at(&player, "/videoDetails/author")
            .or_else(|| str_at(format, "/ownerChannelName"))
            .map(str::to_owned)
            .unwrap_or(below.channel_name),
        title: str_at(&player, "/videoDetails/title")
            .map(str::to_owned)
            .unwrap_or(below.title),
    })
}

/// What the page shows under the video. YouTube leaves everything about
/// the stream out of the player's data when it suspects a bot ("Sign in
/// to confirm you're not a bot"), but still says it here.
#[derive(Debug, Default)]
struct BelowVideo<'a> {
    title: String,
    /// People are watching it now, or waiting for it to start.
    live: Option<bool>,
    scheduled: bool,
    channel_name: String,
    channel_id: Option<&'a str>,
    /// `/@handle`, or `/channel/UC…`.
    channel_url: Option<&'a str>,
}

impl<'a> BelowVideo<'a> {
    fn read(data: &'a Value) -> Self {
        let parts = data
            .pointer("/contents/twoColumnWatchNextResults/results/results/contents")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let part = |name| parts.iter().find_map(|p| p.get(name));
        let mut below = Self::default();
        if let Some(video) = part("videoPrimaryInfoRenderer") {
            below.title = video.get("title").map(text).unwrap_or_default();
            below.live = video
                .pointer("/viewCount/videoViewCountRenderer")
                .map(|views| bool_at(views, "/isLive") == Some(true));
            // "Scheduled for Dec 24, 2026"; every request asks for English.
            below.scheduled = video.get("dateText").map(text).is_some_and(|date| {
                date.starts_with("Scheduled ") || date.starts_with("Premieres ")
            });
        }
        if let Some(owner) = part("videoSecondaryInfoRenderer")
            .and_then(|about| about.pointer("/owner/videoOwnerRenderer"))
        {
            below.channel_name = owner.get("title").map(text).unwrap_or_default();
            below.channel_id = str_at(owner, "/navigationEndpoint/browseEndpoint/browseId");
            below.channel_url =
                str_at(owner, "/navigationEndpoint/browseEndpoint/canonicalBaseUrl");
        }
        below
    }
}

/// The text of `{"simpleText": …}` or `{"runs": [{"text": …}]}`.
fn text(value: &Value) -> String {
    if let Some(simple) = str_at(value, "/simpleText") {
        return simple.to_owned();
    }
    let runs = value.get("runs").and_then(Value::as_array);
    runs.into_iter()
        .flatten()
        .filter_map(|run| str_at(run, "/text"))
        .collect()
}

/// Whether a watch page is for a video that doesn't exist (any more).
pub fn is_missing_video(html: &str) -> bool {
    json_after(
        html,
        &["var ytInitialPlayerResponse", "ytInitialPlayerResponse"],
    )
    .is_some_and(|p| str_at(&p, "/playabilityStatus/status") == Some("ERROR"))
}

/// What the chat popup's page says about loading messages.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatPage {
    /// The website's own key; the same for everybody.
    pub api_key: Option<String>,
    /// Sent along with every request, as the website does.
    pub context: Value,
    pub client_name: String,
    pub client_version: String,
    pub visitor: Option<String>,
    pub continuation: Continuation,
}

/// Why a chat popup's page can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatPageError {
    /// The page is there, but without a chat: turned off, or over.
    NoChat,
    /// The page isn't what we know.
    Unexpected,
}

pub fn parse_chat_page(html: &str) -> Result<ChatPage, ChatPageError> {
    let mut config = serde_json::Map::new();
    for (at, marker) in html.match_indices("ytcfg.set(") {
        if let Some(Value::Object(part)) = first_json_object(html[at + marker.len()..].trim_start())
        {
            config.extend(part);
        }
    }
    let config = Value::Object(config);
    let context = config
        .get("INNERTUBE_CONTEXT")
        .filter(|c| c.is_object())
        .ok_or(ChatPageError::Unexpected)?
        .clone();
    let data = initial_data(html).ok_or(ChatPageError::Unexpected)?;
    let chat = data
        .pointer("/contents/liveChatRenderer")
        .ok_or(ChatPageError::NoChat)?;

    // The menu's second entry is "Live chat" (everything); the first is
    // "Top chat", which leaves messages out.
    let menu = chat
        .pointer(
            "/header/liveChatHeaderRenderer/viewSelector/sortFilterSubMenuRenderer/subMenuItems",
        )
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let continuation = menu
        .get(1)
        .into_iter()
        .chain(menu)
        .filter_map(|item| item.get("continuation"))
        .find_map(Continuation::parse)
        .or_else(|| find_continuation(chat.get("continuations")?))
        // A finished stream's chat plays back along with the video.
        .filter(|c| c.kind != Kind::Replay)
        .ok_or(ChatPageError::NoChat)?;

    let client_name = match config.get("INNERTUBE_CONTEXT_CLIENT_NAME") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => "1".to_owned(),
    };
    let client_version = str_at(&config, "/INNERTUBE_CLIENT_VERSION")
        .or_else(|| str_at(&config, "/INNERTUBE_CONTEXT_CLIENT_VERSION"))
        .or_else(|| str_at(&context, "/client/clientVersion"))
        .ok_or(ChatPageError::Unexpected)?
        .to_owned();
    Ok(ChatPage {
        api_key: str_at(&config, "/INNERTUBE_API_KEY").map(str::to_owned),
        visitor: str_at(&config, "/VISITOR_DATA")
            .or_else(|| str_at(&context, "/client/visitorData"))
            .map(str::to_owned),
        context,
        client_name,
        client_version,
        continuation,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CHANNEL: &str = "UCuAXFkgsw1L7xaCfnd5JJOw";

    fn page(player: &Value, data: &Value) -> String {
        format!(
            "<html><script>var ytInitialPlayerResponse = {player};var meta = 1;</script>\
             <script nonce=\"x\">var ytInitialData = {data};</script></html>"
        )
    }

    fn watch(details: Value, live_now: Option<bool>) -> Value {
        let mut player = json!({
            "videoDetails": {"videoId": "jfKfPfyJRdk", "title": "a {title}; \"x\"",
                "channelId": CHANNEL, "author": "Early Bird"},
            "microformat": {"playerMicroformatRenderer": {
                "ownerProfileUrl": "http://www.youtube.com/@EarlyBird"}}
        });
        for (k, v) in details.as_object().unwrap() {
            player["videoDetails"][k] = v.clone();
        }
        if let Some(live) = live_now {
            player["microformat"]["playerMicroformatRenderer"]["liveBroadcastDetails"] =
                json!({"isLiveNow": live});
        }
        player
    }

    #[test]
    fn a_live_stream() {
        let html = page(&watch(json!({"isLive": true}), Some(true)), &json!({}));
        assert_eq!(
            parse_stream_page(&html).unwrap(),
            Stream {
                status: Status::Live,
                video_id: Some("jfKfPfyJRdk".into()),
                channel_id: Some(CHANNEL.into()),
                handle: Some("EarlyBird".into()),
                channel_name: "Early Bird".into(),
                title: "a {title}; \"x\"".into(),
            }
        );
    }

    #[test]
    fn streams_that_are_not_live() {
        let status = |player: Value| {
            parse_stream_page(&page(&player, &json!({})))
                .unwrap()
                .status
        };
        assert_eq!(status(watch(json!({}), Some(false))), Status::Offline);
        assert_eq!(status(watch(json!({}), None)), Status::Offline);
        assert_eq!(
            status(watch(json!({"isUpcoming": true}), Some(false))),
            Status::Upcoming
        );
    }

    #[test]
    fn the_chat_tells_when_the_player_does_not() {
        let data = |chat: Value| {
            json!({
                "currentVideoEndpoint": {"watchEndpoint": {"videoId": "jfKfPfyJRdk"}},
                "contents": {"twoColumnWatchNextResults": {"conversationBar": chat}}
            })
        };
        let player = json!({"playabilityStatus": {"status": "LOGIN_REQUIRED"}});
        let status = |chat| {
            parse_stream_page(&page(&player, &data(chat)))
                .unwrap()
                .status
        };
        assert_eq!(status(json!({"liveChatRenderer": {}})), Status::Live);
        assert_eq!(
            status(json!({"liveChatRenderer": {"isReplay": true}})),
            Status::Offline
        );
        assert_eq!(status(json!({})), Status::Offline);
    }

    /// As of 2026-12-22, from pages YouTube sent a server.
    #[test]
    fn a_page_for_suspected_bots() {
        let page_with = |date: &str, chat: Value| {
            let player = json!({"playabilityStatus": {"status": "LOGIN_REQUIRED"}});
            let data = json!({
                "currentVideoEndpoint": {"watchEndpoint": {"videoId": "jfKfPfyJRdk"}},
                "contents": {"twoColumnWatchNextResults": {
                    "results": {"results": {"contents": [
                        {"videoPrimaryInfoRenderer": {
                            "title": {"runs": [{"text": "lofi "}, {"text": "radio"}]},
                            "viewCount": {"videoViewCountRenderer": {"isLive": true}},
                            "dateText": {"simpleText": date}}},
                        {"videoSecondaryInfoRenderer": {"owner": {"videoOwnerRenderer": {
                            "title": {"runs": [{"text": "Early Bird"}]},
                            "navigationEndpoint": {"browseEndpoint": {
                                "browseId": CHANNEL, "canonicalBaseUrl": "/@EarlyBird"}}}}}}
                    ]}},
                    "conversationBar": chat}}
            });
            parse_stream_page(&page(&player, &data)).unwrap()
        };
        // Its chat is turned off, but it is live.
        let stream = page_with(
            "Started streaming on Nov 3, 2026",
            json!({"conversationBarRenderer": {}}),
        );
        assert_eq!(
            stream,
            Stream {
                status: Status::Live,
                video_id: Some("jfKfPfyJRdk".into()),
                channel_id: Some(CHANNEL.into()),
                handle: Some("EarlyBird".into()),
                channel_name: "Early Bird".into(),
                title: "lofi radio".into(),
            }
        );
        for date in ["Scheduled for Dec 24, 2026", "Premieres Dec 24, 2026"] {
            let stream = page_with(date, json!({"liveChatRenderer": {}}));
            assert_eq!(stream.status, Status::Upcoming, "{date}");
        }
    }

    #[test]
    fn a_channel_that_is_not_live() {
        let data = json!({"metadata": {"channelMetadataRenderer": {
            "title": "Early Bird", "externalId": CHANNEL,
            "vanityChannelUrl": "http://www.youtube.com/@EarlyBird"}}});
        let html = format!("<script>window[\"ytInitialData\"] = {data};</script>");
        let stream = parse_stream_page(&html).unwrap();
        assert_eq!(stream.status, Status::Offline);
        assert_eq!(stream.video_id, None);
        assert_eq!(stream.channel_id.as_deref(), Some(CHANNEL));
        assert_eq!(stream.handle.as_deref(), Some("EarlyBird"));
    }

    #[test]
    fn other_pages() {
        assert_eq!(parse_stream_page("<html>consent</html>"), None);
        assert_eq!(parse_stream_page("var ytInitialData = {broken"), None);
        let gone = page(
            &json!({"playabilityStatus": {"status": "ERROR"}}),
            &json!({}),
        );
        assert_eq!(parse_stream_page(&gone), None);
        assert!(is_missing_video(&gone));
        assert!(!is_missing_video("<html></html>"));
    }

    fn chat_page(chat: &Value) -> String {
        format!(
            "<script>ytcfg.set('X', 1); ytcfg.set({});ytcfg.set({});</script>\
             <script>window['ytInitialData'] = {};</script>",
            json!({"INNERTUBE_API_KEY": "key", "INNERTUBE_CONTEXT_CLIENT_NAME": 1}),
            json!({"INNERTUBE_CONTEXT": {"client": {"clientVersion": "2.1", "visitorData": "v"}}}),
            json!({"contents": chat}),
        )
    }

    fn reload(id: &str) -> Value {
        json!({"reloadContinuationData": {"continuation": id, "clickTrackingParams": "t"}})
    }

    #[test]
    fn the_chat_popup() {
        let html = chat_page(&json!({"liveChatRenderer": {
            "continuations": [reload("current")],
            "header": {"liveChatHeaderRenderer": {"viewSelector": {"sortFilterSubMenuRenderer": {
                "subMenuItems": [{"continuation": reload("top")}, {"continuation": reload("all")}]
            }}}}
        }}));
        let page = parse_chat_page(&html).unwrap();
        assert_eq!(page.api_key.as_deref(), Some("key"));
        assert_eq!(page.client_name, "1");
        assert_eq!(page.client_version, "2.1");
        assert_eq!(page.visitor.as_deref(), Some("v"));
        assert_eq!(page.continuation.token, "all", "not just the top messages");

        let html = chat_page(&json!({"liveChatRenderer": {"continuations": [reload("current")]}}));
        assert_eq!(
            parse_chat_page(&html).unwrap().continuation.token,
            "current"
        );
    }

    #[test]
    fn popups_without_a_chat() {
        let html = chat_page(&json!({"messageRenderer": {"text": "Chat is disabled"}}));
        assert_eq!(parse_chat_page(&html), Err(ChatPageError::NoChat));
        let html = chat_page(&json!({"liveChatRenderer": {"continuations": [
            {"liveChatReplayContinuationData": {"continuation": "r"}}]}}));
        assert_eq!(parse_chat_page(&html), Err(ChatPageError::NoChat));
        assert_eq!(parse_chat_page("<html>"), Err(ChatPageError::Unexpected));
    }
}
