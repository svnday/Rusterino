//! How cold messages are written: field by field, with varints and
//! length-prefixed strings.
//!
//! Senders, channel names and badge lists are interned again when a
//! message is read. Emotes, third-party badges and cheermote tiers are
//! shared records with images; a message refers to them by number in its
//! log's [`Tables`], which stay in memory.
//!
//! Reading never trusts the bytes: anything that doesn't parse is `None`.

use std::collections::HashMap;
use std::sync::Arc;

use chatterino_providers::Emote;
use chatterino_providers::badges::ExternalBadge;
use chatterino_twitch::{Badge, EmoteRange};
use chrono::{DateTime, Local};

use crate::cheers::{Cheer, CheerTier};
use crate::client_detection::Client;
use crate::highlights::{AnnouncementColor, MessageTraits, Rgba};
use crate::links::Link;
use crate::message::{Header, HeaderKind, Message, MessageKind};
use crate::threads::Reply;
use crate::words::{Button, Layers, Mention, TwitchGif, Word, WordAction};
use crate::{MessageId, Rgb, intern};

/// A shared record with a name to look it up by.
trait Named: PartialEq {
    fn key(&self) -> &str;
}

impl Named for Emote {
    fn key(&self) -> &str {
        &self.name
    }
}

impl Named for ExternalBadge {
    fn key(&self) -> &str {
        &self.id
    }
}

impl Named for CheerTier {
    fn key(&self) -> &str {
        &self.prefix
    }
}

/// Shared records by number. Equal records get one number, so reloading
/// a channel's emotes doesn't grow the table.
#[derive(Debug)]
struct ArcTable<T> {
    items: Vec<Arc<T>>,
    /// The address of each item (they are kept alive here, so an address
    /// names one item).
    by_address: HashMap<usize, u32>,
    by_key: HashMap<Box<str>, Vec<u32>>,
}

impl<T> Default for ArcTable<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            by_address: HashMap::new(),
            by_key: HashMap::new(),
        }
    }
}

impl<T: Named> ArcTable<T> {
    fn number(&mut self, item: &Arc<T>) -> u32 {
        let address = Arc::as_ptr(item) as usize;
        if let Some(&n) = self.by_address.get(&address) {
            return n;
        }
        if let Some(found) = self.by_key.get(item.key())
            && let Some(&n) = found.iter().find(|&&n| *self.items[n as usize] == **item)
        {
            return n;
        }
        let n = self.items.len() as u32;
        self.items.push(item.clone());
        self.by_address.insert(address, n);
        self.by_key.entry(item.key().into()).or_default().push(n);
        n
    }

    fn get(&self, n: u64) -> Option<Arc<T>> {
        self.items.get(usize::try_from(n).ok()?).cloned()
    }
}

/// The emotes, third-party badges and cheermote tiers a log's cold
/// messages use.
#[derive(Debug, Default)]
pub(super) struct Tables {
    emotes: ArcTable<Emote>,
    badges: ArcTable<ExternalBadge>,
    tiers: ArcTable<CheerTier>,
}

struct Writer<'a> {
    out: &'a mut Vec<u8>,
    tables: &'a mut Tables,
}

impl Writer<'_> {
    fn u(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.out.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.out.push(v as u8);
    }

    fn i(&mut self, v: i64) {
        self.u(((v << 1) ^ (v >> 63)) as u64);
    }

    fn s(&mut self, s: &str) {
        self.u(s.len() as u64);
        self.out.extend_from_slice(s.as_bytes());
    }

    /// `None`, or a string.
    fn opt_s(&mut self, s: Option<&str>) {
        match s {
            None => self.u(0),
            Some(s) => {
                self.u(s.len() as u64 + 1);
                self.out.extend_from_slice(s.as_bytes());
            }
        }
    }

    fn rgb(&mut self, c: Rgb) {
        self.out.extend_from_slice(&c);
    }

    fn opt_rgb(&mut self, c: Option<Rgb>) {
        match c {
            None => self.out.push(0),
            Some(c) => {
                self.out.push(1);
                self.rgb(c);
            }
        }
    }

    fn time(&mut self, t: &DateTime<Local>) {
        self.i(t.timestamp());
        self.u(u64::from(t.timestamp_subsec_nanos()));
    }

    fn badges(&mut self, badges: &[Badge]) {
        self.u(badges.len() as u64);
        for Badge { name, version } in badges {
            self.s(name);
            self.s(version);
        }
    }

    fn words(&mut self, words: &[Word]) {
        self.u(words.len() as u64);
        for w in words {
            self.word(w);
        }
    }

    fn word(&mut self, word: &Word) {
        match word {
            Word::Span { start, end } => {
                self.out.push(0);
                self.u(u64::from(*start));
                self.u(u64::from(*end));
            }
            Word::Text(t) => {
                self.out.push(1);
                self.s(t);
            }
            Word::Emote {
                emote,
                layers,
                trailing_space,
            } => {
                self.out.push(2);
                let n = self.tables.emotes.number(emote);
                self.u(u64::from(n));
                self.u(layers.len() as u64);
                for layer in layers {
                    let n = self.tables.emotes.number(layer);
                    self.u(u64::from(n));
                }
                self.out.push(u8::from(*trailing_space));
            }
            Word::Link(link) => {
                let Link {
                    prefix,
                    lowercase,
                    original,
                    url,
                    suffix,
                } = &**link;
                self.out.push(3);
                self.s(prefix);
                self.s(lowercase);
                self.s(original);
                self.s(url);
                self.s(suffix);
            }
            Word::LinkSpan { start, end } => {
                self.out.push(4);
                self.u(u64::from(*start));
                self.u(u64::from(*end));
            }
            Word::Mention(mention) => {
                let Mention {
                    text,
                    login,
                    user,
                    color,
                    text_fallback,
                    trailing_space,
                } = &**mention;
                self.out.push(5);
                self.s(text);
                self.s(login);
                self.opt_rgb(*color);
                self.out.push(
                    u8::from(*text_fallback)
                        | u8::from(*trailing_space) << 1
                        | u8::from(user.is_some()) << 2,
                );
                if let Some(user) = user {
                    self.s(user);
                }
            }
            Word::Button(button) => {
                let Button {
                    text,
                    color,
                    action,
                } = &**button;
                self.out.push(6);
                self.s(text);
                self.rgb(*color);
                let (tag, value) = match action {
                    WordAction::AutoModAllow(v) => (0, v),
                    WordAction::AutoModDeny(v) => (1, v),
                    WordAction::CopyToClipboard(v) => (2, v),
                    WordAction::Url(v) => (3, v),
                    WordAction::JumpToMessage(v) => (4, v),
                };
                self.out.push(tag);
                self.s(value);
            }
            Word::Cheer(cheer) => {
                let Cheer { tier, amount } = &**cheer;
                self.out.push(7);
                let n = self.tables.tiers.number(tier);
                self.u(u64::from(n));
                self.i(i64::from(*amount));
            }
            Word::LineBreak => self.out.push(8),
            Word::ChannelLink { start, end } => {
                self.out.push(9);
                self.u(u64::from(*start));
                self.u(u64::from(*end));
            }
            Word::ChannelName(name) => {
                self.out.push(10);
                self.s(name);
            }
            Word::Timestamp(t) => {
                self.out.push(11);
                self.time(t);
            }
            Word::Styled { start, end, style } => {
                self.out.push(12);
                self.u(u64::from(*start));
                self.u(u64::from(*end));
                self.out.push(*style);
            }
            Word::TwitchGif(gif) => {
                self.out.push(13);
                self.s(&gif.id);
                self.u(u64::from(gif.start));
                self.u(u64::from(gif.end));
            }
        }
    }
}

/// Bits of a written message's flags.
mod flag {
    pub const SYSTEM: u32 = 1 << 0;
    pub const ACTION: u32 = 1 << 1;
    pub const HIGHLIGHTED: u32 = 1 << 2;
    pub const SHOW_IN_MENTIONS: u32 = 1 << 3;
    pub const NO_NOTIFICATION: u32 = 1 << 4;
    pub const DISABLED: u32 = 1 << 5;
    pub const DELETED: u32 = 1 << 6;
    pub const DISCONNECTED_MARKER: u32 = 1 << 7;
    pub const SIMILAR: u32 = 1 << 8;
    pub const HISTORY: u32 = 1 << 9;
    pub const TIMEOUT: u32 = 1 << 10;
    pub const CLEAR_CHAT: u32 = 1 << 11;
    pub const MODERATION_ACTION: u32 = 1 << 12;
    pub const PUBSUB: u32 = 1 << 13;
    pub const UNTIMEOUT: u32 = 1 << 14;
    pub const HAS_REPLY: u32 = 1 << 15;
    pub const HAS_RARE: u32 = 1 << 16;
    pub const HAS_TRAITS: u32 = 1 << 17;
    pub const HAS_BADGE_INFO: u32 = 1 << 18;
    pub const HAS_EMOTES: u32 = 1 << 19;
    pub const HAS_CLIENT: u32 = 1 << 20;
}

/// Bits of written [`MessageTraits`].
mod trait_bit {
    pub const RECEIVED_WHISPER: u32 = 1 << 0;
    pub const SUBSCRIPTION: u32 = 1 << 1;
    pub const ANNOUNCEMENT: u32 = 1 << 2;
    pub const FIRST_MESSAGE: u32 = 1 << 3;
    pub const REDEEMED: u32 = 1 << 4;
    pub const AUTOMOD: u32 = 1 << 5;
    pub const LOW_TRUST: u32 = 1 << 6;
    pub const WATCH_STREAK: u32 = 1 << 7;
    pub const UNCATEGORIZED_NOTIFICATION: u32 = 1 << 8;
    pub const SUBSCRIBED_THREAD: u32 = 1 << 9;
    pub const RESTRICTED: u32 = 1 << 10;
    /// The announcement color, in the three bits from here up.
    pub const COLOR_SHIFT: u32 = 11;
    pub const COLOR_MASK: u32 = 0b111;
    pub const GIGANTIFIED_EMOTE: u32 = 1 << 16;
    pub const COLLAPSED: u32 = 1 << 17;
    pub const AUTOMOD_BLOCKED_TERM: u32 = 1 << 18;
}

fn bits(pairs: &[(bool, u32)]) -> u32 {
    pairs
        .iter()
        .filter(|(on, _)| *on)
        .fold(0, |all, (_, bit)| all | bit)
}

/// Appends `msg` to `out`.
///
/// Every struct is taken apart by field name, so a field added to a
/// message doesn't compile until it is written here (and read in
/// [`decode`]).
pub(super) fn encode(msg: &Message, out: &mut Vec<u8>, tables: &mut Tables) {
    let mut w = Writer { out, tables };
    let Message {
        kind,
        id,
        time,
        sender,
        name_color,
        badges,
        emotes,
        text,
        words,
        badge_info,
        seq,
        is_action,
        reply,
        highlighted,
        show_in_mentions,
        no_notification,
        channel,
        disabled,
        deleted,
        disconnected_marker,
        similar,
        history,
        timeout,
        clear_chat,
        moderation_action,
        pubsub,
        untimeout,
        author_color,
        rare,
        traits,
        client,
    } = msg;
    let has_rare = **rare != crate::Rare::default();
    let has_traits = *traits != MessageTraits::default();
    let flags = bits(&[
        (*kind == MessageKind::System, flag::SYSTEM),
        (*is_action, flag::ACTION),
        (*highlighted, flag::HIGHLIGHTED),
        (*show_in_mentions, flag::SHOW_IN_MENTIONS),
        (*no_notification, flag::NO_NOTIFICATION),
        (*disabled, flag::DISABLED),
        (*deleted, flag::DELETED),
        (*disconnected_marker, flag::DISCONNECTED_MARKER),
        (*similar, flag::SIMILAR),
        (*history, flag::HISTORY),
        (*timeout, flag::TIMEOUT),
        (*clear_chat, flag::CLEAR_CHAT),
        (*moderation_action, flag::MODERATION_ACTION),
        (*pubsub, flag::PUBSUB),
        (*untimeout, flag::UNTIMEOUT),
        (reply.is_some(), flag::HAS_REPLY),
        (has_rare, flag::HAS_RARE),
        (has_traits, flag::HAS_TRAITS),
        (!badge_info.is_empty(), flag::HAS_BADGE_INFO),
        (!emotes.is_empty(), flag::HAS_EMOTES),
        (*client != Client::Unknown, flag::HAS_CLIENT),
    ]);
    w.u(u64::from(flags));
    w.u(*seq);
    match id {
        None => w.out.push(0),
        Some(MessageId::Uuid(bytes)) => {
            w.out.push(1);
            w.out.extend_from_slice(bytes);
        }
        Some(MessageId::Other(text)) => {
            w.out.push(2);
            w.s(text);
        }
    }
    w.time(time);
    let crate::Sender {
        login,
        display_name,
        user_id,
    } = &**sender;
    w.opt_s(login.as_deref());
    w.s(display_name);
    w.opt_s(user_id.as_deref());
    w.rgb(*name_color);
    w.opt_rgb(*author_color);
    w.s(channel);
    w.badges(badges);
    if !badge_info.is_empty() {
        w.badges(badge_info);
    }
    if !emotes.is_empty() {
        w.u(emotes.len() as u64);
        for EmoteRange { id, start, end } in emotes {
            w.s(id);
            w.u(*start as u64);
            w.u(*end as u64);
        }
    }
    w.s(text);
    w.words(words);
    if let Some(reply) = reply {
        let Reply {
            thread,
            parent_id,
            name,
            login,
            color,
            text,
            is_action,
        } = &**reply;
        w.opt_s(thread.as_deref());
        w.s(parent_id);
        w.s(name);
        w.s(login);
        w.opt_rgb(*color);
        w.s(text);
        w.out.push(u8::from(*is_action));
    }
    if has_rare {
        let crate::Rare {
            external_badges,
            highlight_color,
            whisper_to,
            timeout_user,
            count,
            bits,
            reward_id,
            header,
        } = &**rare;
        w.u(external_badges.len() as u64);
        for badge in external_badges {
            let n = w.tables.badges.number(badge);
            w.u(u64::from(n));
        }
        match highlight_color {
            None => w.out.push(0),
            Some(Rgba { r, g, b, a }) => w.out.extend_from_slice(&[1, *r, *g, *b, *a]),
        }
        w.opt_s(whisper_to.as_deref());
        w.opt_s(timeout_user.as_deref());
        w.u(u64::from(*count));
        w.i(i64::from(*bits));
        w.opt_s(reward_id.as_deref());
        match header {
            None => w.out.push(0),
            Some(Header {
                kind,
                words,
                reward,
            }) => {
                w.out.push(match kind {
                    HeaderKind::Announcement => 1,
                    HeaderKind::Subscription => 2,
                    HeaderKind::WatchStreak => 3,
                    HeaderKind::AbnormalNonce => 4,
                    HeaderKind::ChannelPointReward => 5,
                });
                w.words(words);
                match reward {
                    None => w.out.push(0),
                    Some(reward) => {
                        let crate::channel_points::RewardInfo { id, title, cost } = &**reward;
                        w.out.push(1);
                        w.s(id);
                        w.s(title);
                        w.i(i64::from(*cost));
                    }
                }
            }
        }
    }
    if has_traits {
        let MessageTraits {
            received_whisper,
            subscription,
            announcement,
            announcement_color,
            first_message,
            redeemed,
            automod,
            low_trust,
            restricted,
            watch_streak,
            uncategorized_notification,
            subscribed_thread,
            gigantified_emote,
            collapsed,
            automod_blocked_term,
        } = *traits;
        let color = match announcement_color {
            AnnouncementColor::Primary => 0,
            AnnouncementColor::Blue => 1,
            AnnouncementColor::Green => 2,
            AnnouncementColor::Orange => 3,
            AnnouncementColor::Purple => 4,
        };
        let traits = bits(&[
            (received_whisper, trait_bit::RECEIVED_WHISPER),
            (subscription, trait_bit::SUBSCRIPTION),
            (announcement, trait_bit::ANNOUNCEMENT),
            (first_message, trait_bit::FIRST_MESSAGE),
            (redeemed, trait_bit::REDEEMED),
            (automod, trait_bit::AUTOMOD),
            (low_trust, trait_bit::LOW_TRUST),
            (watch_streak, trait_bit::WATCH_STREAK),
            (
                uncategorized_notification,
                trait_bit::UNCATEGORIZED_NOTIFICATION,
            ),
            (subscribed_thread, trait_bit::SUBSCRIBED_THREAD),
            (restricted, trait_bit::RESTRICTED),
            (gigantified_emote, trait_bit::GIGANTIFIED_EMOTE),
            (collapsed, trait_bit::COLLAPSED),
            (automod_blocked_term, trait_bit::AUTOMOD_BLOCKED_TERM),
        ]) | color << trait_bit::COLOR_SHIFT;
        w.u(u64::from(traits));
    }
    if *client != Client::Unknown {
        w.out.push(match client {
            Client::Unknown => 0,
            Client::Webchat => 1,
            Client::Android => 2,
            Client::Ios => 3,
            Client::MobileNew => 4,
            Client::Abnormal => 5,
        });
    }
}

pub(super) struct Reader<'a> {
    buf: &'a [u8],
    tables: &'a Tables,
    memo: &'a mut Memo,
}

/// Shared parts already read, by the bytes they were written as.
/// Messages repeat them (a chatter's name, a badge list), and finding
/// them again here is cheaper than interning. One memo serves a whole
/// pass over a log.
#[derive(Default)]
pub(super) struct Memo {
    badges: HashMap<Box<[u8]>, Arc<[Badge]>>,
    senders: HashMap<Box<[u8]>, Arc<crate::Sender>>,
    channel: Option<(Box<str>, Arc<str>)>,
    /// The local UTC offset of the last time read, and the quarter hour
    /// it was read for: asking for the offset is slow, and it only
    /// changes on quarter hours.
    offset: Option<(i64, chrono::FixedOffset)>,
}

impl<'a> Reader<'a> {
    pub(super) fn new(buf: &'a [u8], tables: &'a Tables, memo: &'a mut Memo) -> Self {
        Self { buf, tables, memo }
    }

    /// The bytes read since `before` (an earlier `self.buf`).
    fn since(&self, before: &'a [u8]) -> &'a [u8] {
        &before[..before.len() - self.buf.len()]
    }

    fn sender(&mut self) -> Option<Arc<crate::Sender>> {
        let before = self.buf;
        let login = self.opt_s()?;
        let display_name = self.s()?;
        let user_id = self.opt_s()?;
        let key = self.since(before);
        if let Some(found) = self.memo.senders.get(key) {
            return Some(found.clone());
        }
        let shared = intern::sender(login, display_name, user_id);
        self.memo.senders.insert(key.into(), shared.clone());
        Some(shared)
    }

    fn channel(&mut self) -> Option<Arc<str>> {
        let name = self.s()?;
        match &self.memo.channel {
            Some((last, shared)) if **last == *name => Some(shared.clone()),
            _ => {
                let shared = intern::str(name);
                self.memo.channel = Some((name.into(), shared.clone()));
                Some(shared)
            }
        }
    }
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (&b, rest) = self.buf.split_first()?;
        self.buf = rest;
        Some(b)
    }

    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.buf.len() {
            return None;
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Some(head)
    }

    fn u(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }

    fn u32(&mut self) -> Option<u32> {
        u32::try_from(self.u()?).ok()
    }

    fn i(&mut self) -> Option<i64> {
        let v = self.u()?;
        Some((v >> 1) as i64 ^ -((v & 1) as i64))
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.byte()? != 0)
    }

    /// A count of things that take at least a byte each: never more than
    /// what is left to read, so bad data can't ask for a huge allocation.
    fn count(&mut self) -> Option<usize> {
        let n = usize::try_from(self.u()?).ok()?;
        (n <= self.buf.len()).then_some(n)
    }

    fn s(&mut self) -> Option<&'a str> {
        let n = usize::try_from(self.u()?).ok()?;
        std::str::from_utf8(self.bytes(n)?).ok()
    }

    fn opt_s(&mut self) -> Option<Option<&'a str>> {
        let n = usize::try_from(self.u()?).ok()?;
        if n == 0 {
            return Some(None);
        }
        Some(Some(std::str::from_utf8(self.bytes(n - 1)?).ok()?))
    }

    fn rgb(&mut self) -> Option<Rgb> {
        self.bytes(3)?.try_into().ok()
    }

    fn opt_rgb(&mut self) -> Option<Option<Rgb>> {
        Some(if self.flag()? {
            Some(self.rgb()?)
        } else {
            None
        })
    }

    fn time(&mut self) -> Option<DateTime<Local>> {
        let secs = self.i()?;
        let nanos = self.u32()?;
        let utc = DateTime::from_timestamp(secs, nanos)
            .or_else(|| DateTime::from_timestamp(secs, nanos.min(999_999_999)))?;
        let quarter = secs.div_euclid(900);
        let offset = match self.memo.offset {
            Some((at, offset)) if at == quarter => offset,
            _ => {
                let offset = *utc.with_timezone(&Local).offset();
                self.memo.offset = Some((quarter, offset));
                offset
            }
        };
        Some(DateTime::from_naive_utc_and_offset(utc.naive_utc(), offset))
    }

    fn badges(&mut self) -> Option<Arc<[Badge]>> {
        let before = self.buf;
        let n = self.count()?;
        if n == 0 {
            return Some(intern::badges(&[]));
        }
        let start = self.buf;
        for _ in 0..n {
            self.s()?;
            self.s()?;
        }
        let key = self.since(before);
        if let Some(found) = self.memo.badges.get(key) {
            return Some(found.clone());
        }
        let after = std::mem::replace(&mut self.buf, start);
        let mut badges = Vec::with_capacity(n);
        for _ in 0..n {
            badges.push(Badge {
                name: self.s()?.to_owned(),
                version: self.s()?.to_owned(),
            });
        }
        self.buf = after;
        let shared = intern::badges(&badges);
        self.memo.badges.insert(key.into(), shared.clone());
        Some(shared)
    }

    fn words(&mut self) -> Option<Vec<Word>> {
        let n = self.count()?;
        let mut words = Vec::with_capacity(n);
        for _ in 0..n {
            words.push(self.word()?);
        }
        Some(words)
    }

    fn span(&mut self) -> Option<(u32, u32)> {
        Some((self.u32()?, self.u32()?))
    }

    fn word(&mut self) -> Option<Word> {
        Some(match self.byte()? {
            0 => {
                let (start, end) = self.span()?;
                Word::Span { start, end }
            }
            1 => Word::Text(self.s()?.into()),
            2 => {
                let emote = self.tables.emotes.get(self.u()?)?;
                let n = self.count()?;
                let mut layers = Vec::with_capacity(n);
                for _ in 0..n {
                    layers.push(self.tables.emotes.get(self.u()?)?);
                }
                Word::Emote {
                    emote,
                    layers: layers.into_iter().collect::<Layers>(),
                    trailing_space: self.flag()?,
                }
            }
            3 => Word::Link(Box::new(Link {
                prefix: self.s()?.to_owned(),
                lowercase: self.s()?.to_owned(),
                original: self.s()?.to_owned(),
                url: self.s()?.to_owned(),
                suffix: self.s()?.to_owned(),
            })),
            4 => {
                let (start, end) = self.span()?;
                Word::LinkSpan { start, end }
            }
            5 => {
                let text = self.s()?.to_owned();
                let login = self.s()?.to_owned();
                let color = self.opt_rgb()?;
                let bits = self.byte()?;
                let user = match bits & 4 {
                    0 => None,
                    _ => Some(self.s()?.to_owned()),
                };
                Word::Mention(Box::new(Mention {
                    text,
                    login,
                    user,
                    color,
                    text_fallback: bits & 1 != 0,
                    trailing_space: bits & 2 != 0,
                }))
            }
            6 => {
                let text = self.s()?.to_owned();
                let color = self.rgb()?;
                let tag = self.byte()?;
                let value = self.s()?.to_owned();
                Word::Button(Box::new(Button {
                    text,
                    color,
                    action: match tag {
                        0 => WordAction::AutoModAllow(value),
                        1 => WordAction::AutoModDeny(value),
                        2 => WordAction::CopyToClipboard(value),
                        3 => WordAction::Url(value),
                        4 => WordAction::JumpToMessage(value),
                        _ => return None,
                    },
                }))
            }
            7 => Word::Cheer(Box::new(Cheer {
                tier: self.tables.tiers.get(self.u()?)?,
                amount: i32::try_from(self.i()?).ok()?,
            })),
            8 => Word::LineBreak,
            9 => {
                let (start, end) = self.span()?;
                Word::ChannelLink { start, end }
            }
            10 => Word::ChannelName(self.s()?.into()),
            11 => Word::Timestamp(self.time()?),
            12 => {
                let (start, end) = self.span()?;
                Word::Styled {
                    start,
                    end,
                    style: self.byte()?,
                }
            }
            13 => {
                let id = self.s()?.into();
                let (start, end) = self.span()?;
                Word::TwitchGif(Box::new(TwitchGif { id, start, end }))
            }
            _ => return None,
        })
    }
}

/// Reads the next message [`encode`] wrote; `None` for bad data.
pub(super) fn decode(r: &mut Reader<'_>) -> Option<Message> {
    let flags = r.u32()?;
    let on = |bit: u32| flags & bit != 0;
    let seq = r.u()?;
    let id = match r.byte()? {
        0 => None,
        1 => Some(MessageId::Uuid(r.bytes(16)?.try_into().ok()?)),
        2 => Some(MessageId::Other(r.s()?.into())),
        _ => return None,
    };
    let time = r.time()?;
    let sender = r.sender()?;
    let name_color = r.rgb()?;
    let author_color = r.opt_rgb()?;
    let channel = r.channel()?;
    let badges = r.badges()?;
    let badge_info = if on(flag::HAS_BADGE_INFO) {
        r.badges()?
    } else {
        intern::badges(&[])
    };
    let mut emotes = Vec::new();
    if on(flag::HAS_EMOTES) {
        let n = r.count()?;
        emotes.reserve_exact(n);
        for _ in 0..n {
            emotes.push(EmoteRange {
                id: r.s()?.to_owned(),
                start: usize::try_from(r.u()?).ok()?,
                end: usize::try_from(r.u()?).ok()?,
            });
        }
    }
    let text: Box<str> = r.s()?.into();
    let words = r.words()?;
    let reply = if on(flag::HAS_REPLY) {
        Some(Box::new(Reply {
            thread: r.opt_s()?.map(str::to_owned),
            parent_id: r.s()?.to_owned(),
            name: r.s()?.to_owned(),
            login: r.s()?.to_owned(),
            color: r.opt_rgb()?,
            text: r.s()?.to_owned(),
            is_action: r.flag()?,
        }))
    } else {
        None
    };
    let mut msg = Message {
        kind: if on(flag::SYSTEM) {
            MessageKind::System
        } else {
            MessageKind::Chat
        },
        id,
        time,
        sender,
        name_color,
        badges,
        emotes: emotes.into(),
        text,
        words,
        badge_info,
        seq,
        is_action: on(flag::ACTION),
        reply,
        highlighted: on(flag::HIGHLIGHTED),
        show_in_mentions: on(flag::SHOW_IN_MENTIONS),
        no_notification: on(flag::NO_NOTIFICATION),
        channel,
        disabled: on(flag::DISABLED),
        deleted: on(flag::DELETED),
        disconnected_marker: on(flag::DISCONNECTED_MARKER),
        similar: on(flag::SIMILAR),
        history: on(flag::HISTORY),
        timeout: on(flag::TIMEOUT),
        clear_chat: on(flag::CLEAR_CHAT),
        moderation_action: on(flag::MODERATION_ACTION),
        pubsub: on(flag::PUBSUB),
        untimeout: on(flag::UNTIMEOUT),
        author_color,
        rare: crate::RareParts::default(),
        traits: MessageTraits::default(),
        client: Client::Unknown,
    };
    if on(flag::HAS_RARE) {
        let n = r.count()?;
        let mut external = Vec::with_capacity(n);
        for _ in 0..n {
            external.push(r.tables.badges.get(r.u()?)?);
        }
        let highlight_color = if r.flag()? {
            let c = r.bytes(4)?;
            Some(Rgba {
                r: c[0],
                g: c[1],
                b: c[2],
                a: c[3],
            })
        } else {
            None
        };
        let whisper_to = r.opt_s()?.map(Into::into);
        let timeout_user = r.opt_s()?.map(Into::into);
        let count = r.u32()?;
        let bits = i32::try_from(r.i()?).ok()?;
        let reward_id = r.opt_s()?.map(Into::into);
        let header = match r.byte()? {
            0 => None,
            kind => Some(Header {
                kind: match kind {
                    1 => HeaderKind::Announcement,
                    2 => HeaderKind::Subscription,
                    3 => HeaderKind::WatchStreak,
                    4 => HeaderKind::AbnormalNonce,
                    5 => HeaderKind::ChannelPointReward,
                    _ => return None,
                },
                words: r.words()?,
                reward: if r.flag()? {
                    Some(Box::new(crate::channel_points::RewardInfo {
                        id: r.s()?.to_owned(),
                        title: r.s()?.to_owned(),
                        cost: i32::try_from(r.i()?).ok()?,
                    }))
                } else {
                    None
                },
            }),
        };
        *msg.rare_mut() = crate::Rare {
            external_badges: external.into(),
            highlight_color,
            whisper_to,
            timeout_user,
            count,
            bits,
            reward_id,
            header,
        };
    }
    if on(flag::HAS_TRAITS) {
        let t = r.u32()?;
        let on = |bit: u32| t & bit != 0;
        msg.traits = MessageTraits {
            received_whisper: on(trait_bit::RECEIVED_WHISPER),
            subscription: on(trait_bit::SUBSCRIPTION),
            announcement: on(trait_bit::ANNOUNCEMENT),
            announcement_color: match (t >> trait_bit::COLOR_SHIFT) & trait_bit::COLOR_MASK {
                0 => AnnouncementColor::Primary,
                1 => AnnouncementColor::Blue,
                2 => AnnouncementColor::Green,
                3 => AnnouncementColor::Orange,
                4 => AnnouncementColor::Purple,
                _ => return None,
            },
            first_message: on(trait_bit::FIRST_MESSAGE),
            redeemed: on(trait_bit::REDEEMED),
            automod: on(trait_bit::AUTOMOD),
            low_trust: on(trait_bit::LOW_TRUST),
            restricted: on(trait_bit::RESTRICTED),
            watch_streak: on(trait_bit::WATCH_STREAK),
            uncategorized_notification: on(trait_bit::UNCATEGORIZED_NOTIFICATION),
            subscribed_thread: on(trait_bit::SUBSCRIBED_THREAD),
            gigantified_emote: on(trait_bit::GIGANTIFIED_EMOTE),
            collapsed: on(trait_bit::COLLAPSED),
            automod_blocked_term: on(trait_bit::AUTOMOD_BLOCKED_TERM),
        };
    }
    if on(flag::HAS_CLIENT) {
        msg.client = match r.byte()? {
            1 => Client::Webchat,
            2 => Client::Android,
            3 => Client::Ios,
            4 => Client::MobileNew,
            5 => Client::Abnormal,
            _ => return None,
        };
    }
    Some(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cold::tests::chat;
    use chatterino_providers::badges::BadgeSource;
    use chatterino_providers::{ImageSet, Provider};

    fn emote(name: &str) -> Arc<Emote> {
        Arc::new(Emote {
            name: name.to_owned(),
            id: format!("id-{name}"),
            provider: Provider::SevenTv,
            images: ImageSet::from_urls([Some(format!("https://x/{name}")), None, None], [28.0; 2]),
            zero_width: false,
            tooltip: format!("{name}\n7TV Emote"),
            home_page: None,
        })
    }

    /// A message with every kind of part set.
    fn full_message() -> Message {
        let mut m = chat(
            "forsen",
            "885196de-cb67-427a-baa8-82f9b0fcd05f",
            "hi Kappa x",
        );
        m.seq = crate::FIRST_SEQ + 77;
        m.name_color = [1, 2, 3];
        m.author_color = Some([4, 5, 6]);
        m.badges = intern::badges(&[Badge {
            name: "subscriber".into(),
            version: "12".into(),
        }]);
        m.badge_info = intern::badges(&[Badge {
            name: "subscriber".into(),
            version: "14".into(),
        }]);
        m.emotes = vec![EmoteRange {
            id: "25".into(),
            start: 3,
            end: 7,
        }]
        .into();
        let tier = Arc::new(CheerTier {
            prefix: "Cheer".into(),
            min_bits: 100,
            color: Some([9, 9, 9]),
            still: emote("still"),
            animated: emote("animated"),
        });
        m.words = vec![
            Word::Span { start: 0, end: 2 },
            Word::text("extra"),
            Word::Emote {
                emote: emote("Kappa"),
                layers: [emote("RainTime"), emote("Kappa")].into_iter().collect(),
                trailing_space: true,
            },
            Word::Link(Box::new(
                Link::from_word("(https://Example.com/a),").unwrap(),
            )),
            Word::LinkSpan { start: 1, end: 5 },
            Word::Mention(Box::new(Mention {
                text: "@Bob".into(),
                login: "bob".into(),
                user: Some("id:1".into()),
                color: Some([7, 8, 9]),
                text_fallback: true,
                trailing_space: false,
            })),
            Word::Button(Box::new(Button {
                text: "Allow".into(),
                color: [0, 255, 0],
                action: WordAction::AutoModAllow("msg".into()),
            })),
            Word::Cheer(Box::new(Cheer { tier, amount: 250 })),
            Word::LineBreak,
            Word::ChannelLink { start: 2, end: 6 },
            Word::ChannelName("#chan".into()),
            Word::Timestamp(m.time),
            Word::Styled {
                start: 3,
                end: 8,
                style: 0b101,
            },
        ];
        m.client = Client::Ios;
        m.is_action = true;
        m.highlighted = true;
        m.show_in_mentions = true;
        m.similar = true;
        m.history = true;
        m.pubsub = true;
        m.reply = Some(Box::new(Reply {
            thread: Some("root".into()),
            parent_id: "parent".into(),
            name: "Bob".into(),
            login: "bob".into(),
            color: Some([3, 2, 1]),
            text: "what".into(),
            is_action: true,
        }));
        *m.rare_mut() = crate::Rare {
            external_badges: vec![Arc::new(ExternalBadge {
                source: BadgeSource::SevenTv,
                name: "7tv:x".into(),
                id: "b1".into(),
                images: ImageSet::from_urls([None, None, None], [18.0; 2]),
                static_images: None,
                tooltip: "x".into(),
                background: Some([1, 2, 3, 4]),
            })]
            .into(),
            highlight_color: Some(Rgba {
                r: 1,
                g: 2,
                b: 3,
                a: 4,
            }),
            whisper_to: Some("me".into()),
            timeout_user: Some("bob".into()),
            count: 3,
            bits: 250,
            reward_id: Some("reward".into()),
            header: Some(Header {
                kind: HeaderKind::ChannelPointReward,
                words: vec![Word::text("Bob"), Word::text("redeemed")],
                reward: Some(Box::new(crate::channel_points::RewardInfo {
                    id: "reward".into(),
                    title: "Hydrate".into(),
                    cost: 500,
                })),
            }),
        };
        m.traits = MessageTraits {
            subscription: true,
            announcement: true,
            announcement_color: AnnouncementColor::Purple,
            first_message: true,
            subscribed_thread: true,
            ..MessageTraits::default()
        };
        m
    }

    fn round_trip(msg: &Message) -> Message {
        let mut tables = Tables::default();
        let mut bytes = Vec::new();
        encode(msg, &mut bytes, &mut tables);
        let mut memo = Memo::default();
        let mut reader = Reader::new(&bytes, &tables, &mut memo);
        let back = decode(&mut reader).expect("decodes");
        assert!(reader.buf.is_empty(), "everything written is read");
        back
    }

    #[test]
    fn messages_survive_a_round_trip() {
        let full = full_message();
        let back = round_trip(&full);
        assert_eq!(back, full);
        // Shared parts are shared again.
        assert!(Arc::ptr_eq(&back.sender, &full.sender));
        assert!(Arc::ptr_eq(&back.badges, &full.badges));
        assert!(Arc::ptr_eq(&back.channel, &full.channel));
        let (Word::Emote { emote: a, .. }, Word::Emote { emote: b, .. }) =
            (&back.words[2], &full.words[2])
        else {
            panic!("not an emote");
        };
        assert!(Arc::ptr_eq(a, b));

        let system = Message::system("Chat has been cleared by a moderator.");
        assert_eq!(round_trip(&system), system);
        let mut flags = chat("a", "m1", "x");
        flags.disabled = true;
        flags.deleted = true;
        flags.disconnected_marker = true;
        flags.timeout = true;
        flags.clear_chat = true;
        flags.moderation_action = true;
        flags.untimeout = true;
        flags.no_notification = true;
        flags.traits = MessageTraits {
            received_whisper: true,
            redeemed: true,
            automod: true,
            low_trust: true,
            restricted: true,
            watch_streak: true,
            uncategorized_notification: true,
            gigantified_emote: true,
            collapsed: true,
            automod_blocked_term: true,
            announcement_color: AnnouncementColor::Purple,
            ..MessageTraits::default()
        };
        flags.words.push(Word::TwitchGif(Box::new(TwitchGif {
            id: "gif1".into(),
            start: 0,
            end: 1,
        })));
        assert_eq!(round_trip(&flags), flags);
        for client in [
            Client::Unknown,
            Client::Webchat,
            Client::Android,
            Client::Ios,
            Client::MobileNew,
            Client::Abnormal,
        ] {
            let mut m = chat("a", "m1", "x");
            m.client = client;
            assert_eq!(round_trip(&m).client, client);
        }
    }

    #[test]
    fn bad_data_is_refused_not_trusted() {
        let mut tables = Tables::default();
        let mut bytes = Vec::new();
        encode(&full_message(), &mut bytes, &mut tables);
        // Every truncation fails cleanly.
        for len in 0..bytes.len() {
            let mut memo = Memo::default();
            let mut reader = Reader::new(&bytes[..len], &tables, &mut memo);
            assert!(decode(&mut reader).is_none(), "truncated at {len}");
        }
        // Flipped bytes never panic.
        for i in 0..bytes.len() {
            let mut bad = bytes.clone();
            bad[i] ^= 0xff;
            let mut memo = Memo::default();
            let mut reader = Reader::new(&bad, &tables, &mut memo);
            let _ = decode(&mut reader);
        }
    }

    #[test]
    fn equal_emotes_share_a_table_entry() {
        let mut table = ArcTable::default();
        let a = emote("Kappa");
        assert_eq!(table.number(&a), 0);
        assert_eq!(table.number(&a), 0);
        // The same emote loaded again.
        assert_eq!(table.number(&emote("Kappa")), 0);
        assert_eq!(table.number(&emote("Keepo")), 1);
        assert_eq!(table.items.len(), 2);
    }
}
