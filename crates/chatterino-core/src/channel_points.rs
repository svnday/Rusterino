//! Channel point rewards and their redemptions.
//!
//! Ported from `providers/twitch/ChannelPointReward.cpp`,
//! `MessageBuilder::appendChannelPointRewardMessage` /
//! `makeChannelPointRewardMessage` and `TwitchChannel::addChannelPointReward`
//! / `addQueuedRedemption`. Rewards come from PubSub's
//! `community-points-channel-v1`; a chat message that redeemed one names it
//! in its `custom-reward-id` tag and waits for it when it isn't known yet.

use std::sync::Arc;

use chatterino_providers::{Emote, ImageSet, Provider};
use chatterino_twitch::ChatMessage;
use serde_json::Value;

use crate::message::{Header, HeaderKind, Message, MessageKind};
use crate::words::{Mention, Word};
use crate::{Channel, HighlightAlert, Highlighter, intern};

/// Redemptions waiting for their reward, per channel. Qt Chatterino keeps
/// them all; this keeps the newest.
const MAX_WAITING: usize = 200;

/// `ChannelPointReward`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelPointReward {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    pub cost: i32,
    /// 1x, 2x and 4x image URLs.
    pub image: [String; 3],
    pub is_user_input_required: bool,
    pub is_bits: bool,
    /// Only for celebrations.
    pub emote_id: String,
    pub emote_name: String,
    pub user_id: String,
    pub user_login: String,
    pub user_display_name: String,
}

/// `twitchChannelPointRewardUrl`.
fn default_image(file: &str) -> String {
    format!("https://static-cdn.jtvnw.net/custom-reward-images/default-{file}")
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn int_of(v: &Value, key: &str) -> i32 {
    v.get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or_default()
}

impl ChannelPointReward {
    /// `ChannelPointReward(const QJsonObject &redemption)`.
    pub fn from_redemption(redemption: &Value) -> Self {
        let reward = redemption.get("reward").cloned().unwrap_or(Value::Null);
        let mut this = Self {
            id: str_of(&reward, "id"),
            channel_id: str_of(&reward, "channel_id"),
            title: str_of(&reward, "title"),
            cost: int_of(&reward, "cost"),
            image: Default::default(),
            is_user_input_required: reward
                .get("is_user_input_required")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            is_bits: str_of(&reward, "pricing_type") == "BITS",
            emote_id: String::new(),
            emote_name: String::new(),
            user_id: String::new(),
            user_login: String::new(),
            user_display_name: String::new(),
        };
        // accommodate idiosyncrasies of automatic reward redemptions
        match str_of(&reward, "reward_type").as_str() {
            "SEND_ANIMATED_MESSAGE" => {
                this.id = "animated-message".into();
                this.is_user_input_required = true;
                this.title = "Message Effects".into();
            }
            "SEND_GIGANTIFIED_EMOTE" => {
                this.id = "gigantified-emote-message".into();
                this.is_user_input_required = true;
                this.title = "Gigantify an Emote".into();
            }
            "CELEBRATION" => {
                this.id = "CELEBRATION".into();
                this.title = "On-Screen Celebration".into();
                let emote = redemption
                    .pointer("/redemption_metadata/celebration_emote_metadata/emote")
                    .cloned()
                    .unwrap_or(Value::Null);
                this.emote_id = str_of(&emote, "id");
                this.emote_name = str_of(&emote, "token");
            }
            _ => {}
        }
        // use bits cost when channel points were not used, and work
        // around Twitch's bits_cost always being 0
        if this.cost == 0 {
            this.cost = int_of(&reward, "bits_cost");
        }
        if this.cost == 0 {
            this.cost = int_of(&reward, "default_bits_cost");
        }
        // Rewards with user input get the user from their chat message.
        if !this.is_user_input_required {
            let user = redemption.get("user").cloned().unwrap_or(Value::Null);
            this.user_id = str_of(&user, "id");
            this.user_login = str_of(&user, "login");
            this.user_display_name = str_of(&user, "display_name");
        }
        // automatic reward redemptions have specialized default images
        let mut image = reward.get("image").filter(|v| !v.is_null());
        if image.is_none() && this.is_bits {
            image = reward.get("default_image").filter(|v| !v.is_null());
        }
        this.image = match image.filter(|v| v.is_object()) {
            Some(image) => [
                str_of(image, "url_1x"),
                str_of(image, "url_2x"),
                str_of(image, "url_4x"),
            ],
            None => [
                default_image("1.png"),
                default_image("2.png"),
                default_image("4.png"),
            ],
        };
        this
    }

    /// The reward's image as an emote-like word (`ScalingImageElement`),
    /// 28x28 at 1x.
    fn image_word(&self) -> Word {
        let urls = self.image.clone().map(|u| (!u.is_empty()).then_some(u));
        Word::Emote {
            emote: Arc::new(Emote {
                name: self.title.clone(),
                id: self.id.clone(),
                provider: Provider::Twitch,
                images: ImageSet::from_urls(urls, [28.0, 28.0]),
                zero_width: false,
                tooltip: String::new(),
                home_page: None,
            }),
            layers: Default::default(),
            trailing_space: true,
        }
    }

    /// `appendChannelPointRewardMessage`'s elements: `[user] Redeemed
    /// <title> <image> <cost> [bits]`, and the message text it gives
    /// (`messageText`).
    pub fn header(&self) -> (Header, String) {
        let mut words = Vec::new();
        let mut text = Vec::new();
        let redeemed = if self.is_user_input_required {
            "Redeemed"
        } else {
            words.push(Word::Mention(Box::new(Mention {
                text: self.user_login.clone(),
                login: self.user_login.clone(),
                user: None,
                color: None,
                text_fallback: true,
                trailing_space: true,
            })));
            text.push(self.user_login.clone());
            "redeemed"
        };
        words.push(Word::text(redeemed));
        if self.id == "CELEBRATION" && !self.emote_id.is_empty() {
            words.push(Word::Emote {
                emote: intern::own_emote(&self.emote_id, &self.emote_name),
                layers: Default::default(),
                trailing_space: true,
            });
        }
        // One word per title word, so it wraps like Qt's text elements.
        words.extend(
            self.title
                .split(' ')
                .filter(|w| !w.is_empty())
                .map(Word::text),
        );
        words.push(self.image_word());
        words.push(Word::text(self.cost.to_string()));
        if self.is_bits {
            words.push(Word::text("bits"));
        }
        text.extend([
            redeemed.to_owned(),
            self.title.clone(),
            self.cost.to_string(),
        ]);
        (
            Header {
                kind: HeaderKind::ChannelPointReward,
                words,
                reward: Some(Box::new(RewardInfo {
                    id: self.id.clone(),
                    title: self.title.clone(),
                    cost: self.cost,
                })),
            },
            text.join(" "),
        )
    }
}

/// What filters read of a message's reward (`reward.*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewardInfo {
    pub id: String,
    pub title: String,
    pub cost: i32,
}

/// The reward a chat message redeemed: its `custom-reward-id`, or the bits
/// power-ups' `msg-id` (`animated-message`, `gigantified-emote-message`).
pub fn chat_reward_id(m: &ChatMessage) -> Option<&str> {
    m.custom_reward_id.as_deref().or(match m.msg_id.as_deref() {
        Some(id @ ("animated-message" | "gigantified-emote-message")) => Some(id),
        _ => None,
    })
}

/// A redemption shown before its reward was known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QueuedRedemption {
    pub reward_id: String,
    pub message_id: String,
}

impl Channel {
    /// Puts the known reward's header on a chat message that redeemed it
    /// (`MessageBuilder::build`'s "If it is a reward it has to be appended
    /// first").
    pub(crate) fn add_reward_header(&self, msg: &mut Message) {
        let Some(reward) = msg
            .rare
            .reward_id
            .as_deref()
            .and_then(|id| self.channel_point_rewards.get(id))
        else {
            return;
        };
        let mut header = reward.header().0;
        // Technorino's abnormal nonce line stays, after the reward.
        if let Some(old) = msg.rare.header.clone()
            && old.kind == HeaderKind::AbnormalNonce
        {
            header.words.push(Word::LineBreak);
            header.words.extend(old.words);
        }
        msg.set_header(Some(header));
    }

    /// `addQueuedRedemption`: `msg` waits for its reward.
    pub(crate) fn queue_redemption(&mut self, msg: &Message) {
        let (Some(reward_id), Some(message_id)) = (&msg.rare.reward_id, &msg.id) else {
            return;
        };
        if self.channel_point_rewards.contains_key(&**reward_id) {
            return;
        }
        if self.waiting_redemptions.len() >= MAX_WAITING {
            self.waiting_redemptions.remove(0);
        }
        self.waiting_redemptions.push(QueuedRedemption {
            reward_id: reward_id.to_string(),
            message_id: message_id.to_string(),
        });
    }

    /// `TwitchChannel::addChannelPointReward`: a redemption from PubSub.
    /// Rewards without user input become their own line; the others are
    /// remembered and put on the chat messages that waited for them.
    pub fn add_channel_point_reward(
        &mut self,
        reward: ChannelPointReward,
        highlighter: &Highlighter<'_>,
        alerts: &mut Vec<HighlightAlert>,
    ) {
        if !reward.is_user_input_required {
            // isIgnoredMessage on the redeeming user.
            if highlighter
                .ignores
                .is_ignored(&crate::ignores::IgnoreParams {
                    message: "",
                    user_id: &reward.user_id,
                    user_login: "",
                    is_mod: self.is_mod,
                    is_broadcaster: self.is_broadcaster(),
                })
            {
                return;
            }
            let msg = redemption_message(
                &reward,
                &self.name,
                highlighter,
                self.live.status.live,
                alerts,
            );
            self.push(msg);
            return;
        }
        if self.channel_point_rewards.contains_key(&reward.id) {
            return;
        }
        let id = reward.id.clone();
        self.channel_point_rewards.insert(id.clone(), reward);
        let waiting = std::mem::take(&mut self.waiting_redemptions);
        for queued in waiting {
            if queued.reward_id != id {
                self.waiting_redemptions.push(queued);
                continue;
            }
            let Some(index) = self
                .messages
                .iter()
                .rposition(|m| m.has_id(&queued.message_id))
            else {
                // message gone
                continue;
            };
            let mut msg = (*self.messages[index]).clone();
            self.add_reward_header(&mut msg);
            // Built again in C++: filter highlights see `reward.*` now.
            let (text, traits) = (msg.text.clone(), msg.traits);
            highlighter.apply(
                &mut msg,
                &text,
                traits,
                self.live.status.live,
                &mut Vec::new(),
            );
            self.replace_at(index, msg);
        }
    }
}

/// `makeChannelPointRewardMessage`: a line of its own for a reward
/// without user input, with the redeemed-points highlight checks.
fn redemption_message(
    reward: &ChannelPointReward,
    channel: &str,
    highlighter: &Highlighter<'_>,
    live: bool,
    alerts: &mut Vec<HighlightAlert>,
) -> Message {
    let (header, text) = reward.header();
    let mut msg = Message::system(&text);
    msg.kind = MessageKind::System;
    msg.words = Vec::new();
    msg.channel = intern::str(channel);
    msg.no_notification = false;
    if !reward.user_login.is_empty() {
        msg.sender = intern::sender(
            Some(&reward.user_login),
            &reward.user_display_name,
            (!reward.user_id.is_empty()).then_some(reward.user_id.as_str()),
        );
    }
    msg.rare_mut().reward_id = Some(reward.id.as_str().into());
    msg.set_header(Some(header));
    let traits = crate::highlights::MessageTraits {
        redeemed: true,
        ..Default::default()
    };
    highlighter.apply(&mut msg, "", traits, live, alerts);
    msg
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn redemption(reward: Value) -> Value {
        json!({
            "user": {"id": "11", "login": "pajlada", "display_name": "Pajlada"},
            "reward": reward,
        })
    }

    #[test]
    fn parses_like_cpp() {
        let r = ChannelPointReward::from_redemption(&redemption(json!({
            "id": "r1", "channel_id": "1", "title": "Hydrate", "cost": 500,
            "is_user_input_required": false,
            "image": {"url_1x": "a", "url_2x": "b", "url_4x": "c"},
        })));
        assert_eq!(r.id, "r1");
        assert_eq!(r.cost, 500);
        assert_eq!(r.image, ["a", "b", "c"].map(String::from));
        assert_eq!(r.user_login, "pajlada");
        assert!(!r.is_bits);

        // Input rewards take their user from the chat message.
        let r = ChannelPointReward::from_redemption(&redemption(json!({
            "id": "r2", "title": "Say", "cost": 10, "is_user_input_required": true,
            "image": null,
        })));
        assert!(r.user_login.is_empty());
        assert_eq!(
            r.image[0],
            "https://static-cdn.jtvnw.net/custom-reward-images/default-1.png"
        );

        // Bits power-ups.
        let r = ChannelPointReward::from_redemption(&redemption(json!({
            "reward_type": "SEND_ANIMATED_MESSAGE", "pricing_type": "BITS",
            "cost": 0, "bits_cost": 0, "default_bits_cost": 30,
            "default_image": {"url_1x": "d1", "url_2x": "d2", "url_4x": "d4"},
        })));
        assert_eq!(r.id, "animated-message");
        assert_eq!(r.title, "Message Effects");
        assert!(r.is_user_input_required && r.is_bits);
        assert_eq!(r.cost, 30);
        assert_eq!(r.image[0], "d1");

        let r = ChannelPointReward::from_redemption(&json!({
            "user": {"login": "x"},
            "reward": {"reward_type": "CELEBRATION", "cost": 100},
            "redemption_metadata": {"celebration_emote_metadata": {"emote": {"id": "25", "token": "Kappa"}}},
        }));
        assert_eq!(r.id, "CELEBRATION");
        assert_eq!(r.title, "On-Screen Celebration");
        assert_eq!(
            (r.emote_id.as_str(), r.emote_name.as_str()),
            ("25", "Kappa")
        );
    }

    #[test]
    fn waiting_messages_get_their_reward() {
        let controller = crate::highlights::HighlightController::default();
        let ignores = crate::ignores::IgnoreSettings::default();
        let highlighter = Highlighter {
            controller: &controller,
            ignores: &ignores,
            login: None,
            moderation: Default::default(),
            replies: Default::default(),
            similarity: Default::default(),
            open_room_ids: &[],
        };
        let mut channel = Channel::new("forsen");
        let mut msg = Message::system("my redeemed text");
        msg.kind = MessageKind::Chat;
        msg.id = Some("m1".into());
        msg.rare_mut().reward_id = Some("r-say".into());
        channel.add_reward_header(&mut msg);
        assert!(msg.rare.header.is_none());
        channel.queue_redemption(&msg);
        channel.push(msg);
        let seq = channel.messages[0].seq;

        let input = ChannelPointReward::from_redemption(&json!({
            "reward": {"id": "r-say", "title": "Say something", "cost": 100, "is_user_input_required": true},
        }));
        channel.add_channel_point_reward(input.clone(), &highlighter, &mut Vec::new());
        let msg = &channel.messages[0];
        assert_ne!(msg.seq, seq, "replaced, so views lay it out again");
        let header = msg.rare.header.as_ref().expect("reward header");
        assert_eq!(header.kind, HeaderKind::ChannelPointReward);
        assert_eq!(header.reward.as_ref().unwrap().title, "Say something");
        assert!(channel.waiting_redemptions.is_empty());
        // Known now: nothing new is added for it.
        channel.add_channel_point_reward(input, &highlighter, &mut Vec::new());
        assert_eq!(channel.messages.len(), 1);

        // Without user input: a line of its own.
        let hydrate = ChannelPointReward::from_redemption(&redemption(json!({
            "id": "r1", "title": "Hydrate", "cost": 500,
        })));
        channel.add_channel_point_reward(hydrate, &highlighter, &mut Vec::new());
        let line = channel.messages.back().unwrap();
        assert!(line.is_redemption_line());
        assert_eq!(&*line.text, "pajlada redeemed Hydrate 500");
        assert!(line.traits.redeemed);
    }

    #[test]
    fn headers_like_cpp() {
        let r = ChannelPointReward::from_redemption(&redemption(json!({
            "id": "r1", "title": "Hydrate", "cost": 500,
        })));
        let (header, text) = r.header();
        assert_eq!(text, "pajlada redeemed Hydrate 500");
        assert!(matches!(header.words[0], Word::Mention(_)));
        assert_eq!(header.words.len(), 5);
        assert_eq!(header.reward.as_ref().unwrap().cost, 500);

        let mut input = r.clone();
        input.is_user_input_required = true;
        input.is_bits = true;
        let (header, text) = input.header();
        assert_eq!(text, "Redeemed Hydrate 500");
        assert_eq!(header.words.last(), Some(&Word::text("bits")));
    }
}
