//! "Copy message JSON": a message as pretty-printed JSON, for debugging.
//!
//! Ported from `Message::toJson`, `MessageElement::toJson` and its
//! subclasses (`src/messages/Message.cpp`, `src/messages/MessageElement.cpp`)
//! and `Emote::toJson` / `ImageSet::toJson`. The Rust message keeps words
//! instead of elements, so `elements` holds one entry per word, named after
//! the C++ element it stands for.

use chatterino_providers::{Emote, ImageSet};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::highlights::AnnouncementColor;
use crate::highlights::Rgba;
use crate::words::{Word, WordAction};
use crate::{Message, MessageKind, Rgb};

impl Message {
    /// `Message::toJson`. Keys come out sorted, as `QJsonObject` keeps them.
    pub fn to_json(&self) -> Value {
        let mut msg = Map::new();
        msg.insert("flags".into(), self.flag_names().join("|").into());
        msg.insert(
            "id".into(),
            self.id
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default()
                .into(),
        );
        msg.insert("searchText".into(), self.search_text().into());
        msg.insert("messageText".into(), (*self.text).into());
        msg.insert(
            "loginName".into(),
            self.sender.login.as_deref().unwrap_or_default().into(),
        );
        msg.insert("displayName".into(), (*self.sender.display_name).into());
        // The Rust message keeps one name; a localized one is the display name.
        let localized = match &self.sender.login {
            Some(login) if !self.sender.display_name.eq_ignore_ascii_case(login) => {
                &*self.sender.display_name
            }
            _ => "",
        };
        msg.insert("localizedName".into(), localized.into());
        msg.insert(
            "userID".into(),
            self.sender.user_id.as_deref().unwrap_or_default().into(),
        );
        msg.insert(
            "timeoutUser".into(),
            self.rare.timeout_user.as_deref().unwrap_or_default().into(),
        );
        msg.insert("channelName".into(), (*self.channel).into());
        let color = self.author_color.unwrap_or(self.name_color);
        msg.insert("usernameColor".into(), hex_argb_rgb(color).into());
        msg.insert("count".into(), self.rare.count.into());
        msg.insert(
            "timestamp".into(),
            self.time.format("%Y-%m-%dT%H:%M:%S").to_string().into(),
        );
        msg.insert("frozen".into(), false.into());
        msg.insert(
            "twitchBadges".into(),
            self.badges
                .iter()
                .map(|b| Value::from(b.name.clone()))
                .collect(),
        );
        msg.insert(
            "twitchBadgeInfos".into(),
            self.badge_info
                .iter()
                .map(|b| (b.name.clone(), Value::from(b.version.clone())))
                .collect::<Map<_, _>>()
                .into(),
        );
        msg.insert(
            "externalBadges".into(),
            Value::Array(
                self.external_badge_names()
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
        );
        if let Some(c) = self.rare.highlight_color.filter(|_| self.highlighted) {
            msg.insert("highlightColor".into(), hex_argb(c).into());
        }
        if let Some(reply) = &self.reply {
            msg.insert("replyParent".into(), reply.parent_id.clone().into());
        }
        if let Some(reward) = &self.rare.reward_id {
            msg.insert("reward".into(), json!({ "id": reward }));
        }
        if self.rare.bits > 0 {
            msg.insert("bits".into(), self.rare.bits.into());
        }
        if self.traits.announcement {
            let color = match self.traits.announcement_color {
                AnnouncementColor::Primary => "Primary",
                AnnouncementColor::Blue => "Blue",
                AnnouncementColor::Green => "Green",
                AnnouncementColor::Orange => "Orange",
                AnnouncementColor::Purple => "Purple",
            };
            msg.insert("announcementColor".into(), color.into());
        }
        msg.insert(
            "elements".into(),
            self.words
                .iter()
                .flat_map(|w| split_word(w, &self.text))
                .map(|w| word_json(&w, &self.text))
                .collect(),
        );
        let mut msg = Value::Object(msg);
        // Sorted even where serde_json keeps insertion order.
        msg.sort_all_objects();
        msg
    }

    /// `QJsonDocument::toJson(QJsonDocument::Indented)`: four spaces.
    pub fn to_json_string(&self) -> String {
        let mut out = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        let mut ser = serde_json::Serializer::with_formatter(&mut out, formatter);
        // Serializing a `Value` into memory can't fail.
        let _ = self.to_json().serialize(&mut ser);
        let mut text = String::from_utf8(out).unwrap_or_default();
        text.push('\n');
        text
    }

    /// The `MessageFlag` names this message has, in enum order.
    fn flag_names(&self) -> Vec<&'static str> {
        let t = &self.traits;
        [
            (self.kind == MessageKind::System, "System"),
            (self.timeout, "Timeout"),
            (self.highlighted, "Highlighted"),
            (self.disabled, "Disabled"),
            (self.disconnected_marker, "DisconnectedMessage"),
            (self.untimeout, "Untimeout"),
            (self.pubsub, "PubSub"),
            (t.subscription, "Subscription"),
            (t.automod, "AutoMod"),
            (self.history, "RecentMessage"),
            (
                t.received_whisper || self.rare.whisper_to.is_some(),
                "Whisper",
            ),
            (t.redeemed, "RedeemedChannelPointReward"),
            (self.show_in_mentions, "ShowInMentions"),
            (t.first_message, "FirstMessage"),
            (self.reply.is_some(), "ReplyMessage"),
            (t.subscribed_thread, "SubscribedThread"),
            (self.rare.bits > 0, "CheerMessage"),
            (self.clear_chat, "ClearChat"),
            (self.moderation_action, "ModerationAction"),
            (t.announcement, "Announcement"),
            (t.low_trust, "LowTrustUsers"),
            (t.watch_streak, "WatchStreak"),
        ]
        .into_iter()
        .filter_map(|(set, name)| set.then_some(name))
        .collect()
    }

    /// `Message::searchText`: `login display: text` for chat messages.
    fn search_text(&self) -> String {
        match (&self.kind, &self.sender.login) {
            (MessageKind::Chat, Some(login)) => {
                format!("{login} {}: {}", self.sender.display_name, self.text)
            }
            _ => self.text.to_string(),
        }
    }
}

/// A word as Chatterino keeps it: one element per plain word, links
/// parsed.
fn split_word(word: &Word, text: &str) -> Vec<Word> {
    match word {
        Word::Span { .. } | Word::Styled { .. } => word.plain_words(text).map(Word::text).collect(),
        Word::LinkSpan { .. } => word
            .link(text)
            .map(|l| Word::Link(Box::new(l.into_owned())))
            .into_iter()
            .collect(),
        w => vec![w.clone()],
    }
}

/// `MessageElement::toJson` for each kind of word.
fn word_json(word: &Word, text: &str) -> Value {
    let mut out = Map::new();
    let (kind, trailing, link) = match word {
        Word::Text(_) | Word::Span { .. } | Word::Styled { .. } | Word::LinkSpan { .. } => {
            out.insert(
                "words".into(),
                json!([word.plain(text).unwrap_or_default()]),
            );
            ("TextElement", true, None)
        }
        Word::Emote {
            emote,
            layers,
            trailing_space,
        } => {
            if layers.is_empty() {
                out.insert("emote".into(), emote_json(emote));
                ("EmoteElement", *trailing_space, None)
            } else {
                let emotes = std::iter::once(emote)
                    .chain(layers)
                    .map(|e| json!({ "emote": emote_json(e) }))
                    .collect();
                out.insert("emotes".into(), Value::Array(emotes));
                ("LayeredEmoteElement", *trailing_space, None)
            }
        }
        Word::TwitchGif(gif) => {
            let text = text.get(gif.start as usize..gif.end as usize);
            let text = text.unwrap_or_default();
            out.insert("words".into(), json!([text]));
            (
                "TwitchGifElement",
                true,
                Some(("Url", crate::words::twitch_gif_link(&gif.id))),
            )
        }
        // The image; the amount after it is a `TextElement` of its own.
        Word::Cheer(cheer) => {
            out.insert("emote".into(), emote_json(&cheer.tier.animated));
            ("EmoteElement", true, None)
        }
        Word::Link(link) => {
            out.insert("link".into(), link.original.clone().into());
            out.insert("lowercase".into(), json!([link.lowercase]));
            out.insert("original".into(), json!([link.original]));
            out.insert(
                "words".into(),
                json!([format!("{}{}{}", link.prefix, link.lowercase, link.suffix)]),
            );
            ("LinkElement", true, Some(("Url", link.url.clone())))
        }
        Word::Mention(m) => {
            out.insert("words".into(), json!([m.text]));
            out.insert("userLoginName".into(), m.login.clone().into());
            if let Some(c) = m.color {
                out.insert("userColor".into(), hex_argb_rgb(c).into());
            }
            (
                "MentionElement",
                m.trailing_space,
                Some(("UserInfo", m.card_user().to_owned())),
            )
        }
        Word::Button(b) => {
            out.insert("words".into(), json!([b.text]));
            let link = match &b.action {
                WordAction::AutoModAllow(id) => ("AutoModAllow", id.clone()),
                WordAction::AutoModDeny(id) => ("AutoModDeny", id.clone()),
                WordAction::CopyToClipboard(text) => ("CopyToClipboard", text.clone()),
                WordAction::Url(url) => ("Url", url.clone()),
                WordAction::JumpToMessage(id) => ("JumpToMessage", id.clone()),
            };
            ("TextElement", true, Some(link))
        }
        Word::ChannelLink { .. } => {
            let (text, name) = word.channel_link(text).unwrap_or_default();
            out.insert("words".into(), json!([text]));
            ("TextElement", true, Some(("JumpToOrCreateChannel", name)))
        }
        Word::LineBreak => ("LinebreakElement", false, None),
        Word::ChannelName(name) => {
            out.insert("words".into(), json!([format!("#{name}")]));
            (
                "TextElement",
                true,
                Some(("JumpToChannel", name.to_string())),
            )
        }
        Word::Timestamp(time) => {
            out.insert("time".into(), time.format("%H:%M:%S").to_string().into());
            ("TimestampElement", true, None)
        }
    };
    out.insert("type".into(), kind.into());
    out.insert("trailingSpace".into(), trailing.into());
    let (link_type, value) = link.unwrap_or(("None", String::new()));
    out.insert("link".into(), json!({ "type": link_type, "value": value }));
    Value::Object(out)
}

/// `Emote::toJson`.
fn emote_json(emote: &Emote) -> Value {
    let mut out = Map::new();
    out.insert("name".into(), emote.name.clone().into());
    out.insert("images".into(), images_json(&emote.images));
    out.insert("tooltip".into(), emote.tooltip.clone().into());
    if let Some(page) = &emote.home_page {
        out.insert("homePage".into(), page.clone().into());
    }
    if emote.zero_width {
        out.insert("zeroWidth".into(), true.into());
    }
    if !emote.id.is_empty() {
        out.insert("id".into(), emote.id.clone().into());
    }
    Value::Object(out)
}

/// `ImageSet::toJson`: `1x`, `2x` and `3x` URLs, where present.
fn images_json(images: &ImageSet) -> Value {
    let mut out = Map::new();
    for (key, image) in ["1x", "2x", "3x"].into_iter().zip(&images.images) {
        if let Some(image) = image {
            out.insert(key.into(), image.url.clone().into());
        }
    }
    Value::Object(out)
}

/// `QColor::name(QColor::HexArgb)` of an opaque color.
fn hex_argb_rgb([r, g, b]: Rgb) -> String {
    hex_argb(Rgba::new(r, g, b, 255))
}

fn hex_argb(Rgba { r, g, b, a }: Rgba) -> String {
    format!("#{a:02x}{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_json_has_the_cpp_keys() {
        let mut msg = Message::system("hello there");
        msg.id = Some("abc".into());
        msg.channel = "forsen".into();
        let json = msg.to_json();
        assert_eq!(json["id"], "abc");
        assert_eq!(json["flags"], "System");
        assert_eq!(json["messageText"], "hello there");
        assert_eq!(json["channelName"], "forsen");
        assert_eq!(json["elements"][0]["type"], "TextElement");
        assert_eq!(json["elements"][0]["words"][0], "hello");
        assert_eq!(json["elements"][0]["link"]["type"], "None");
        let text = msg.to_json_string();
        assert!(text.starts_with("{\n    \"channelName\""), "{text}");
    }
}
