//! What `get_live_chat` answers: messages, deletions and where to ask next.

use std::time::Duration;

use serde_json::Value;

use crate::types::{self, Action, Author, Emoji, MemberBadge, Message, Run};

/// More than a busy chat sends in one answer.
const MAX_ACTIONS: usize = 5000;
const MAX_RUNS: usize = 512;
const MAX_CHARS: usize = 16_000;
/// How deep actions may nest in each other.
const MAX_DEPTH: usize = 4;

/// What to send to get the messages after these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Continuation {
    pub token: String,
    pub click_tracking: Option<String>,
    /// How long the website waits before asking.
    pub timeout: Option<Duration>,
    pub(crate) kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Live,
    /// A finished stream's chat.
    Replay,
}

impl Continuation {
    pub(crate) fn parse(value: &Value) -> Option<Self> {
        let (kind, data) = [
            "timedContinuationData",
            "invalidationContinuationData",
            "reloadContinuationData",
            "liveChatReplayContinuationData",
        ]
        .into_iter()
        .find_map(|name| Some((name, value.get(name)?)))?;
        let token = data
            .get("continuation")?
            .as_str()
            .filter(|t| !t.is_empty())?;
        Some(Self {
            token: token.to_owned(),
            click_tracking: ["clickTrackingParams", "trackingParams"]
                .into_iter()
                .find_map(|k| data.get(k)?.as_str())
                .map(str::to_owned),
            timeout: data
                .get("timeoutMs")
                .and_then(Value::as_u64)
                .map(Duration::from_millis),
            kind: if kind == "liveChatReplayContinuationData" {
                Kind::Replay
            } else {
                Kind::Live
            },
        })
    }
}

pub(crate) fn find_continuation(list: &Value) -> Option<Continuation> {
    list.as_array()?.iter().find_map(Continuation::parse)
}

/// One answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Batch {
    pub actions: Vec<Action>,
    /// `None` when the chat is over.
    pub next: Option<Continuation>,
}

/// Reads an answer of `get_live_chat`. What we don't know in it is skipped.
pub fn parse_response(response: &Value) -> Batch {
    let Some(chat) = response.pointer("/continuationContents/liveChatContinuation") else {
        return Batch::default();
    };
    let mut actions = Vec::new();
    for action in array(chat, "actions") {
        parse_action(action, 0, &mut actions);
    }
    Batch {
        actions,
        next: chat
            .get("continuations")
            .and_then(find_continuation)
            .filter(|c| c.kind == Kind::Live),
    }
}

fn parse_action(action: &Value, depth: usize, out: &mut Vec<Action>) {
    if out.len() >= MAX_ACTIONS || depth > MAX_DEPTH {
        return;
    }
    if let Some(replay) = action.get("replayChatItemAction") {
        for action in array(replay, "actions") {
            parse_action(action, depth + 1, out);
        }
    } else if let Some(message) = action
        .pointer("/addChatItemAction/item")
        .and_then(parse_item)
    {
        out.push(Action::Add(Box::new(message)));
    } else if let Some(replace) = action.get("replaceChatItemAction") {
        if let (Some(id), Some(message)) = (
            string(replace, "targetItemId"),
            replace.get("replacementItem").and_then(parse_item),
        ) {
            out.push(Action::Replace {
                id,
                message: Box::new(message),
            });
        }
    } else if let Some(id) = ["markChatItemAsDeletedAction", "removeChatItemAction"]
        .into_iter()
        .find_map(|name| string(action.get(name)?, "targetItemId"))
    {
        out.push(Action::Delete { id });
    } else if let Some(channel_id) = [
        "markChatItemsByAuthorAsDeletedAction",
        "removeChatItemByAuthorAction",
    ]
    .into_iter()
    .find_map(|name| string(action.get(name)?, "externalChannelId"))
    {
        out.push(Action::DeleteAuthor { channel_id });
    }
}

fn parse_item(item: &Value) -> Option<Message> {
    let (name, renderer) = item.as_object()?.iter().next()?;
    let mut message = Message {
        id: string(renderer, "id")?,
        timestamp_usec: renderer
            .get("timestampUsec")
            .and_then(|t| t.as_str()?.parse().ok()),
        author: parse_author(renderer),
        body: renderer.get("message").map(parse_runs).unwrap_or_default(),
        kind: types::Kind::Chat,
    };
    let amount = || {
        renderer
            .get("purchaseAmountText")
            .map(plain_text)
            .unwrap_or_default()
    };
    message.kind = match name.as_str() {
        "liveChatTextMessageRenderer" => types::Kind::Chat,
        "liveChatPaidMessageRenderer" => types::Kind::SuperChat { amount: amount() },
        "liveChatPaidStickerRenderer" => types::Kind::SuperSticker {
            amount: amount(),
            label: renderer
                .pointer("/sticker/accessibility/accessibilityData/label")
                .and_then(Value::as_str)
                .map(clip)
                .unwrap_or_default(),
        },
        "liveChatMembershipItemRenderer" => {
            // "Member for 6 months" and the level, or "Welcome to …".
            let parts: Vec<String> = ["headerPrimaryText", "headerSubtext"]
                .into_iter()
                .filter_map(|k| Some(plain_text(renderer.get(k)?)))
                .filter(|t| !t.is_empty())
                .collect();
            types::Kind::Membership {
                text: parts.join(" · "),
            }
        }
        "liveChatSponsorshipsGiftPurchaseAnnouncementRenderer" => {
            let header = renderer.pointer("/header/liveChatSponsorshipsHeaderRenderer")?;
            // The name and badges are the header's, the ID the outer one's.
            message.author = Author {
                channel_id: message.author.channel_id,
                ..parse_author(header)
            };
            types::Kind::GiftPurchase {
                text: header
                    .get("primaryText")
                    .map(plain_text)
                    .unwrap_or_default(),
            }
        }
        "liveChatSponsorshipsGiftRedemptionAnnouncementRenderer" => types::Kind::GiftReceived,
        "giftMessageViewModel" => {
            message.author.name = renderer
                .pointer("/authorName/content")
                .and_then(Value::as_str)
                .map(author_name)
                .unwrap_or_default();
            message.body = renderer
                .pointer("/text/content")
                .and_then(Value::as_str)
                .map(|t| vec![Run::Text(clip(t))])
                .unwrap_or_default();
            types::Kind::Gift
        }
        // Rules, polls, placeholders for held messages and the like.
        _ => return None,
    };
    Some(message)
}

fn parse_author(renderer: &Value) -> Author {
    let mut author = Author {
        channel_id: string(renderer, "authorExternalChannelId").unwrap_or_default(),
        name: renderer
            .get("authorName")
            .map(|n| author_name(&plain_text(n)))
            .unwrap_or_default(),
        avatar: renderer.get("authorPhoto").and_then(largest_image),
        ..Author::default()
    };
    for badge in array(renderer, "authorBadges") {
        let Some(badge) = badge.get("liveChatAuthorBadgeRenderer") else {
            continue;
        };
        match badge.pointer("/icon/iconType").and_then(Value::as_str) {
            Some("OWNER") => author.owner = true,
            Some("MODERATOR") => author.moderator = true,
            Some("VERIFIED") => author.verified = true,
            _ => {
                if let Some(image) = badge.get("customThumbnail").and_then(largest_image) {
                    author.member = Some(MemberBadge {
                        tooltip: badge
                            .get("tooltip")
                            .and_then(Value::as_str)
                            .map_or_else(|| "Member".to_owned(), clip),
                        image,
                    });
                }
            }
        }
    }
    author
}

fn author_name(name: &str) -> String {
    let name = name.trim();
    clip(name.strip_prefix('@').unwrap_or(name))
}

/// `{"simpleText": …}` or `{"runs": […]}` as plain text.
fn plain_text(value: &Value) -> String {
    match value.get("simpleText").and_then(Value::as_str) {
        Some(text) => clip(text),
        None => parse_runs(value).iter().map(Run::text).collect(),
    }
}

fn parse_runs(value: &Value) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut left = MAX_CHARS;
    if let Some(text) = value.get("simpleText").and_then(Value::as_str) {
        return vec![Run::Text(clip(text))];
    }
    for run in array(value, "runs").iter().take(MAX_RUNS) {
        let parsed = if let Some(text) = run.get("text").and_then(Value::as_str) {
            Run::Text(link_target(run, text).unwrap_or_else(|| text.to_owned()))
        } else if let Some(emoji) = run.get("emoji").and_then(parse_emoji) {
            Run::Emoji(emoji)
        } else {
            continue;
        };
        let chars = parsed.text().chars().count();
        if chars > left {
            break;
        }
        left -= chars;
        match (out.last_mut(), parsed) {
            (Some(Run::Text(last)), Run::Text(text)) => last.push_str(&text),
            (_, parsed) => out.push(parsed),
        }
    }
    out
}

/// The whole address of a link, which YouTube shows cut short ("…") and
/// sends through its own redirect page.
fn link_target(run: &Value, text: &str) -> Option<String> {
    if !text.starts_with("http") && !text.ends_with("...") && !text.ends_with('…') {
        return None;
    }
    let url = run
        .pointer("/navigationEndpoint/urlEndpoint/url")
        .or_else(|| run.pointer("/navigationEndpoint/commandMetadata/webCommandMetadata/url"))?
        .as_str()?;
    let url = match url.strip_prefix('/') {
        Some(path) => format!("https://www.youtube.com/{path}"),
        None => url.to_owned(),
    };
    let target = match url.split_once("youtube.com/redirect?") {
        Some((_, query)) => crate::source::percent_decode(
            query.split('&').find_map(|pair| pair.strip_prefix("q="))?,
        ),
        None => url,
    };
    // Only the same address in full: nobody gets to show one link and
    // open another.
    let shown = text.trim_end_matches('…').trim_end_matches("...");
    let bare = |s: &str| {
        let s = s
            .strip_prefix("https://")
            .or_else(|| s.strip_prefix("http://"))
            .unwrap_or(s);
        s.strip_prefix("www.").unwrap_or(s).to_owned()
    };
    let safe = (target.starts_with("https://") || target.starts_with("http://"))
        && !target.contains(char::is_whitespace);
    (safe && bare(&target).starts_with(&bare(shown))).then_some(target)
}

fn parse_emoji(emoji: &Value) -> Option<Emoji> {
    let id = string(emoji, "emojiId").unwrap_or_default();
    let custom = emoji
        .get("isCustomEmoji")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let label = || {
        emoji
            .pointer("/image/accessibility/accessibilityData/label")
            .and_then(Value::as_str)
            .map(clip)
    };
    let text = if custom {
        array(emoji, "shortcuts")
            .first()
            .and_then(Value::as_str)
            .map(clip)
            .or_else(label)
    } else {
        // The ID of a Unicode emoji is the emoji.
        Some(clip(&id)).filter(|id| !id.is_empty()).or_else(label)
    }?;
    Some(Emoji {
        text,
        custom,
        image: emoji.get("image").and_then(largest_image),
    })
}

/// The biggest of an image's sizes, if it is on one of Google's image
/// servers: what a stranger's message makes us load stays there.
fn largest_image(image: &Value) -> Option<String> {
    array(image, "thumbnails")
        .iter()
        .max_by_key(|t| t.get("width").and_then(Value::as_u64).unwrap_or(0))
        .and_then(|t| t.get("url")?.as_str())
        .map(|url| match url.strip_prefix("//") {
            Some(rest) => format!("https://{rest}"),
            None => url.to_owned(),
        })
        .filter(|url| is_google_image(url))
}

fn is_google_image(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    // No `user@host` or port: the whole of it is the host's name.
    [".ggpht.com", ".googleusercontent.com"]
        .iter()
        .any(|domain| host.ends_with(domain))
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn clip(text: &str) -> String {
    text.chars().take(MAX_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn response(actions: Value) -> Value {
        json!({"continuationContents": {"liveChatContinuation": {
            "continuations": [{"invalidationContinuationData": {
                "timeoutMs": 5000, "continuation": "next", "clickTrackingParams": "ct"}}],
            "actions": actions
        }}})
    }

    fn only(item: Value) -> Option<Message> {
        let batch = parse_response(&response(json!([{"addChatItemAction": {"item": item}}])));
        match batch.actions.into_iter().next()? {
            Action::Add(message) => Some(*message),
            other => panic!("{other:?}"),
        }
    }

    fn text_item() -> Value {
        json!({"liveChatTextMessageRenderer": {
            "id": "m1",
            "timestampUsec": "1797900000123456",
            "authorName": {"simpleText": "@Chatter"},
            "authorExternalChannelId": "UCx",
            "authorPhoto": {"thumbnails": [
                {"url": "https://yt4.ggpht.com/a=s32", "width": 32},
                {"url": "https://yt4.ggpht.com/a=s64", "width": 64}]},
            "authorBadges": [
                {"liveChatAuthorBadgeRenderer": {"icon": {"iconType": "MODERATOR"}, "tooltip": "Moderator"}},
                {"liveChatAuthorBadgeRenderer": {"tooltip": "Member (6 months)",
                    "customThumbnail": {"thumbnails": [{"url": "https://yt3.ggpht.com/b=s16"}]}}}],
            "message": {"runs": [
                {"text": "hi "}, {"text": "all "},
                {"emoji": {"emojiId": "UCx/1", "isCustomEmoji": true, "shortcuts": [":wave:", ":w:"],
                    "image": {"thumbnails": [{"url": "https://yt3.ggpht.com/e=w24", "width": 24}]}}},
                {"emoji": {"emojiId": "😂", "shortcuts": [":joy:"],
                    "image": {"thumbnails": [{"url": "https://www.youtube.com/s/x.svg"}]}}}]}
        }})
    }

    #[test]
    fn a_message() {
        let message = only(text_item()).unwrap();
        assert_eq!(message.id, "m1");
        assert_eq!(message.timestamp_usec, Some(1_797_900_000_123_456));
        assert_eq!(message.kind, types::Kind::Chat);
        assert_eq!(message.text(), "hi all :wave:😂");
        assert_eq!(message.body.len(), 3, "text pieces are joined");
        let Run::Emoji(wave) = &message.body[1] else {
            panic!()
        };
        assert!(wave.custom);
        assert_eq!(wave.image.as_deref(), Some("https://yt3.ggpht.com/e=w24"));
        let author = &message.author;
        assert_eq!(
            (author.name.as_str(), author.channel_id.as_str()),
            ("Chatter", "UCx")
        );
        assert!(author.moderator && !author.owner && !author.verified);
        assert_eq!(
            author.avatar.as_deref(),
            Some("https://yt4.ggpht.com/a=s64")
        );
        assert_eq!(author.member.as_ref().unwrap().tooltip, "Member (6 months)");
    }

    #[test]
    fn where_to_ask_next() {
        let next = parse_response(&response(json!([]))).next.unwrap();
        assert_eq!(next.token, "next");
        assert_eq!(next.click_tracking.as_deref(), Some("ct"));
        assert_eq!(next.timeout, Some(Duration::from_secs(5)));
        // The chat is over.
        assert_eq!(parse_response(&json!({"responseContext": {}})).next, None);
        let ended =
            json!({"continuationContents": {"liveChatContinuation": {"continuations": []}}});
        assert_eq!(parse_response(&ended).next, None);
        let replay = json!({"continuationContents": {"liveChatContinuation": {"continuations": [
            {"liveChatReplayContinuationData": {"continuation": "r"}}]}}});
        assert_eq!(parse_response(&replay).next, None);
    }

    #[test]
    fn deletions_and_changes() {
        let batch = parse_response(&response(json!([
            {"markChatItemAsDeletedAction": {"targetItemId": "a", "deletedStateMessage": {}}},
            {"removeChatItemAction": {"targetItemId": "b"}},
            {"markChatItemsByAuthorAsDeletedAction": {"externalChannelId": "UCbad"}},
            {"removeChatItemByAuthorAction": {"externalChannelId": "UCbad2"}},
            {"replaceChatItemAction": {"targetItemId": "c", "replacementItem": text_item()}},
            {"replaceChatItemAction": {"targetItemId": "d", "replacementItem":
                {"liveChatPlaceholderItemRenderer": {"id": "d"}}}},
            {"clickTrackingParams": "x", "addLiveChatTickerItemAction": {"item": {}}},
            {"replayChatItemAction": {"actions": [{"removeChatItemAction": {"targetItemId": "e"}}]}}
        ])));
        let ids: Vec<String> = batch
            .actions
            .iter()
            .map(|a| match a {
                Action::Add(m) => format!("add {}", m.id),
                Action::Replace { id, message } => format!("replace {id} {}", message.id),
                Action::Delete { id } => format!("delete {id}"),
                Action::DeleteAuthor { channel_id } => format!("author {channel_id}"),
            })
            .collect();
        assert_eq!(
            ids,
            [
                "delete a",
                "delete b",
                "author UCbad",
                "author UCbad2",
                "replace c m1",
                "delete e"
            ]
        );
    }

    #[test]
    fn paid_messages_and_memberships() {
        let paid = only(json!({"liveChatPaidMessageRenderer": {
            "id": "p", "authorName": {"simpleText": "@A"},
            "purchaseAmountText": {"simpleText": "$5.00"}, "message": {"runs": [{"text": "gg"}]}}}))
        .unwrap();
        assert_eq!(
            paid.kind,
            types::Kind::SuperChat {
                amount: "$5.00".into()
            }
        );
        assert_eq!(paid.text(), "gg");

        let sticker = only(json!({"liveChatPaidStickerRenderer": {
            "id": "s", "purchaseAmountText": {"simpleText": "€2"},
            "sticker": {"accessibility": {"accessibilityData": {"label": "A cat"}}}}}))
        .unwrap();
        assert_eq!(
            sticker.kind,
            types::Kind::SuperSticker {
                amount: "€2".into(),
                label: "A cat".into()
            }
        );

        let member = only(json!({"liveChatMembershipItemRenderer": {
            "id": "k", "headerPrimaryText": {"runs": [{"text": "Member for "}, {"text": "6 months"}]},
            "headerSubtext": {"simpleText": "Gold"}}}))
        .unwrap();
        assert_eq!(
            member.kind,
            types::Kind::Membership {
                text: "Member for 6 months · Gold".into()
            }
        );

        let gift = only(json!({"liveChatSponsorshipsGiftPurchaseAnnouncementRenderer": {
            "id": "g", "authorExternalChannelId": "UCg",
            "header": {"liveChatSponsorshipsHeaderRenderer": {
                "authorName": {"simpleText": "@Giver"},
                "primaryText": {"runs": [{"text": "Gifted "}, {"text": "5"}, {"text": " memberships"}]}}}}}))
        .unwrap();
        assert_eq!(gift.author.channel_id, "UCg");
        assert_eq!(gift.author.name, "Giver");
        assert_eq!(
            gift.kind,
            types::Kind::GiftPurchase {
                text: "Gifted 5 memberships".into()
            }
        );

        let jewels = only(json!({"giftMessageViewModel": {
            "id": "j", "authorName": {"content": "@J"}, "text": {"content": "sent a rose"}}}))
        .unwrap();
        assert_eq!(
            (jewels.author.name.as_str(), jewels.text()),
            ("J", "sent a rose".into())
        );
    }

    #[test]
    fn what_we_do_not_know_is_skipped() {
        assert_eq!(
            only(json!({"liveChatViewerEngagementMessageRenderer": {"id": "v"}})),
            None
        );
        assert_eq!(
            only(json!({"liveChatTextMessageRenderer": {"message": {}}})),
            None
        );
        assert_eq!(only(json!({})), None);
        assert_eq!(parse_response(&json!([1, "x", null])), Batch::default());
        assert_eq!(
            parse_response(&response(json!({"not": "a list"}))).actions,
            []
        );
    }

    #[test]
    fn images_only_from_google() {
        let image = |url: &str| largest_image(&json!({"thumbnails": [{"url": url}]}));
        assert!(image("https://yt3.ggpht.com/x").is_some());
        assert_eq!(
            image("//lh3.googleusercontent.com/x").as_deref(),
            Some("https://lh3.googleusercontent.com/x")
        );
        for url in [
            "http://yt3.ggpht.com/x",
            "https://example.com/x",
            "https://evilggpht.com/x",
            "https://example.com?.ggpht.com",
            "https://a@example.com:1.ggpht.com/x",
            "https://example.com\\.ggpht.com/",
        ] {
            assert_eq!(image(url), None, "{url}");
        }
    }

    #[test]
    fn links_are_shown_in_full() {
        let run = |text: &str, url: &str| {
            let runs = json!({"runs": [{"text": text,
                "navigationEndpoint": {"urlEndpoint": {"url": url}}}]});
            parse_runs(&runs)[0].text().to_owned()
        };
        let redirect = "https://www.youtube.com/redirect?event=live_chat&q=https%3A%2F%2Fexample.com%2Flong%2Fpath";
        assert_eq!(
            run("https://example.com/lo...", redirect),
            "https://example.com/long/path"
        );
        assert_eq!(
            run("https://www.youtube.com/watc...", "/watch?v=x"),
            "https://www.youtube.com/watch?v=x"
        );
        // Not when the text says another address.
        assert_eq!(
            run("https://good.com/...", redirect),
            "https://good.com/..."
        );
        assert_eq!(run("click me", redirect), "click me");
        assert_eq!(run("https://x...", "javascript:alert(1)"), "https://x...");
    }

    #[test]
    fn a_huge_message_is_cut() {
        let runs = json!({"runs": vec![json!({"text": "x".repeat(1000)}); 600]});
        let text: String = parse_runs(&runs).iter().map(Run::text).collect();
        assert_eq!(text.len(), MAX_CHARS);
    }
}
