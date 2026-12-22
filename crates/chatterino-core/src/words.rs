//! Splitting message text into words and emotes.
//!
//! Ported from `MessageBuilder::addWords`, `tokenizeWords`,
//! `MessageBuilder::tryAppendEmote` and `parseEmote` in
//! `src/messages/MessageBuilder.cpp`.

use std::sync::Arc;

use chatterino_providers::{Emote, EmoteMap};
use chatterino_twitch::EmoteRange;

use crate::links::Link;

/// One piece of a message's text.
///
/// Kept small (24 bytes): plain text is a range of the message's text,
/// and rare, bigger pieces are boxed.
#[derive(Debug, Clone, PartialEq)]
pub enum Word {
    /// Plain text from the message's own text (`start..end`, in bytes):
    /// one or more words separated by single spaces, each followed by a
    /// space. See [`Word::plain`] and [`Word::plain_words`].
    Span { start: u32, end: u32 },
    /// Plain text not in the message's text, followed by a space.
    Text(Box<str>),
    Emote {
        emote: Arc<Emote>,
        /// Zero-width emotes drawn on top, in order (`LayeredEmoteElement`).
        layers: Layers,
        /// Twitch emotes can touch the next word, e.g. `Kappa123`.
        trailing_space: bool,
    },
    /// A link, with any punctuation around it in the same word
    /// (`LinkElement` between two `TextElement`s).
    Link(Box<Link>),
    /// A [`Word::Link`] read from the message's own text
    /// (`start..end`); see [`Word::link`].
    LinkSpan { start: u32, end: u32 },
    /// A username (`MentionElement`).
    Mention(Box<Mention>),
    /// A bold, colored text button, e.g. AutoMod's "Allow" and "Deny".
    Button(Box<Button>),
    /// A cheermote (`Cheer100`) in a message with bits.
    Cheer(Box<crate::cheers::Cheer>),
    /// `LinebreakElement`.
    LineBreak,
    /// `#name` in a message's own text (`start..end`, including the `#`),
    /// linked to that channel (Technorino's `channelLinks`,
    /// `Link::JumpToOrCreateChannel`). See [`Word::channel_link`].
    ChannelLink { start: u32, end: u32 },
    /// `#channel` (`MessageElementFlag::ChannelName`), shown only where
    /// messages from several channels meet, like `/automod`.
    ChannelName(Box<str>),
    /// A `TimestampElement` inside the message.
    Timestamp(chrono::DateTime<chrono::Local>),
    /// Plain words in Technorino's markdown styles ([`crate::markdown`]),
    /// markers left out: a range of the message text.
    Styled { start: u32, end: u32, style: u8 },
    /// A Twitch GIF power-up (`TwitchGifElement`).
    TwitchGif(Box<TwitchGif>),
}

/// A Twitch GIF power-up in a message: its GIPHY id, and its text in the
/// message (`start..end`), shown as a link when GIFs are turned off.
#[derive(Debug, Clone, PartialEq)]
pub struct TwitchGif {
    pub id: Box<str>,
    pub start: u32,
    pub end: u32,
}

/// `addTwitchGif`: where a Twitch GIF links to.
pub fn twitch_gif_link(id: &str) -> String {
    format!("https://i.giphy.com/{id}.webp")
}

/// `addTwitchGif`: the GIF's images, 100x100 at 1x and 200x200 at 2x.
pub fn twitch_gif_images(id: &str) -> chatterino_providers::ImageSet {
    chatterino_providers::ImageSet::from_urls(
        [
            Some(format!("https://media4.giphy.com/media/{id}/100.webp")),
            Some(format!("https://media4.giphy.com/media/{id}/200.webp")),
            None,
        ],
        [100.0, 100.0],
    )
}

impl Word {
    /// Plain text owned by the word.
    pub fn text(text: impl Into<Box<str>>) -> Self {
        Word::Text(text.into())
    }

    /// The text of a plain text word, from its message's `text`. A
    /// [`Word::Span`] can hold several words.
    pub fn plain<'a>(&'a self, text: &'a str) -> Option<&'a str> {
        match self {
            Word::Span { start, end } | Word::Styled { start, end, .. } => {
                text.get(*start as usize..*end as usize)
            }
            Word::Text(t) => Some(t),
            _ => None,
        }
    }

    /// The text (`#name`) and lowercase channel name of a
    /// [`Word::ChannelLink`].
    pub fn channel_link<'a>(&self, text: &'a str) -> Option<(&'a str, String)> {
        match self {
            Word::ChannelLink { start, end } => {
                let word = text.get(*start as usize..*end as usize)?;
                Some((word, word.get(1..)?.to_lowercase()))
            }
            _ => None,
        }
    }

    /// The single words of a plain text word.
    pub fn plain_words<'a>(&'a self, text: &'a str) -> impl Iterator<Item = &'a str> {
        let span = matches!(self, Word::Span { .. } | Word::Styled { .. });
        let plain = self.plain(text).unwrap_or_default();
        let (one, many) = if span {
            (None, Some(plain.split(' ')))
        } else {
            (Some(plain), None)
        };
        one.into_iter()
            .chain(many.into_iter().flatten())
            .filter(|w| !w.is_empty())
    }

    /// The link of a [`Word::Link`] or [`Word::LinkSpan`].
    pub fn link<'a>(&'a self, text: &str) -> Option<std::borrow::Cow<'a, Link>> {
        match self {
            Word::Link(link) => Some(std::borrow::Cow::Borrowed(link)),
            Word::LinkSpan { start, end } => text
                .get(*start as usize..*end as usize)
                .and_then(Link::from_word)
                .map(std::borrow::Cow::Owned),
            _ => None,
        }
    }
}

/// A username in a message (`MentionElement`): drawn in the user's color
/// when `colorUsernames` is on and known, bold when `boldUsernames` is on;
/// clicking opens the user's card.
#[derive(Debug, Clone, PartialEq)]
pub struct Mention {
    pub text: String,
    pub login: String,
    /// Whose card a click opens where the login doesn't say it for sure
    /// (`id:<user id>`, as [`crate::Message::card_user`]).
    pub user: Option<String>,
    pub color: Option<crate::Rgb>,
    /// Without a user color: the message text color instead of the
    /// system color.
    pub text_fallback: bool,
    pub trailing_space: bool,
}

impl Mention {
    /// Whose user card a click opens.
    pub fn card_user(&self) -> &str {
        self.user.as_deref().unwrap_or(&self.login)
    }

    /// What mentioning them writes. Logins are Twitch's: other sites have
    /// only the one name.
    pub fn name_to_mention(&self) -> &str {
        match self.user {
            Some(_) => &self.text,
            None => &self.login,
        }
    }
}

/// A bold, colored text button.
#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub text: String,
    pub color: crate::Rgb,
    pub action: WordAction,
}

/// The zero-width emotes on top of an emote; usually none, which takes
/// no memory beyond one pointer (a `Vec` alone would take three).
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(clippy::box_collection)]
pub struct Layers(Option<Box<Vec<Arc<Emote>>>>);

impl Layers {
    pub fn push(&mut self, emote: Arc<Emote>) {
        self.0.get_or_insert_default().push(emote);
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Arc<Emote>> {
        self.0.as_deref().map_or([].iter(), |v| v.iter())
    }

    pub fn is_empty(&self) -> bool {
        self.0.as_ref().is_none_or(|v| v.is_empty())
    }

    pub fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |v| v.len())
    }
}

impl<'a> IntoIterator for &'a Layers {
    type Item = &'a Arc<Emote>;
    type IntoIter = std::slice::Iter<'a, Arc<Emote>>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl FromIterator<Arc<Emote>> for Layers {
    fn from_iter<I: IntoIterator<Item = Arc<Emote>>>(iter: I) -> Self {
        let v: Vec<_> = iter.into_iter().collect();
        Layers((!v.is_empty()).then(|| Box::new(v)))
    }
}

/// What a [`Word::Button`] does (`Link::AutoModAllow` and friends).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WordAction {
    AutoModAllow(String),
    AutoModDeny(String),
    /// `Link::CopyToClipboard`: drawn as a link; copies the value.
    CopyToClipboard(String),
    /// `Link::Url` on plain text: drawn as a link; opens the URL.
    Url(String),
    /// `Link::JumpToMessage`: drawn as regular text; scrolls to the
    /// message with this id.
    JumpToMessage(String),
}

/// `TextElement(text)->setLink({Link::JumpToMessage, id})`: one word per
/// word of `text` (so it wraps), each scrolling to the message `id`.
pub fn jump_to_message_words(text: &str, id: &str) -> Vec<Word> {
    text.split(' ')
        .filter(|w| !w.is_empty())
        .map(|w| {
            Word::Button(Box::new(Button {
                text: w.to_owned(),
                // Renderers draw it in the regular text color; gray
                // for any that draw a button's own color.
                color: crate::color::DEFAULT_NAME_COLOR,
                action: WordAction::JumpToMessage(id.to_owned()),
            }))
        })
        .collect()
}

/// FrankerFaceZ, BetterTTV and 7TV emotes of one scope (a channel, or
/// global). Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct EmoteSets {
    pub ffz: Arc<EmoteMap>,
    pub bttv: Arc<EmoteMap>,
    pub seventv: Arc<EmoteMap>,
}

impl EmoteSets {
    /// FFZ, then BTTV, then 7TV, as in `parseEmote`.
    pub fn get(&self, name: &str) -> Option<&Arc<Emote>> {
        self.ffz
            .get(name)
            .or_else(|| self.bttv.get(name))
            .or_else(|| self.seventv.get(name))
    }
}

/// Where a message's words look for third-party emotes (`parseEmote`).
struct Scope<'a> {
    cheers: Option<crate::cheers::CheerRun<'a>>,
    personal: &'a [Arc<EmoteMap>],
    channel: &'a EmoteSets,
    global: &'a EmoteSets,
}

/// Channel emotes win over global ones (`parseEmote`).
pub fn find_emote<'a>(
    name: &str,
    channel: &'a EmoteSets,
    global: &'a EmoteSets,
) -> Option<&'a Arc<Emote>> {
    channel.get(name).or_else(|| global.get(name))
}

/// What turns `@name` (and, with `find_all`, plain `name`) in a message
/// into a [`Mention`] (`MessageBuilder::addWordFromUserMessage`).
#[derive(Clone, Copy)]
pub struct MentionCtx<'a> {
    /// Name colors by lowercase login (`ChannelChatters::getUserColor`).
    pub colors: &'a std::collections::HashMap<String, crate::Rgb>,
    /// Recent chatters, for `find_all`.
    pub chatters: &'a crate::completion::ChatterSet,
    /// `findAllUsernames`: also match names without an `@`.
    pub find_all: bool,
    /// `channelLinks` (Technorino): `#name` becomes a channel link.
    pub channel_links: bool,
    /// `markdownParsing` (Technorino): bold, italic, strikethrough, code.
    pub markdown: bool,
}

/// `Channel::isValidChannelName`: `^[0-9a-z][0-9a-z_]{0,24}$`, any case.
pub fn is_valid_channel_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.len() <= 25
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A [`Word::ChannelLink`] for `word` (a slice of `base`), if it is
/// `#` followed by a valid channel name (`addWordFromUserMessage`).
fn channel_link_word(base: &str, word: &str) -> Option<Word> {
    let name = word.strip_prefix('#')?;
    if !is_valid_channel_name(name) {
        return None;
    }
    match span(base, word)? {
        Word::Span { start, end } => Some(Word::ChannelLink { start, end }),
        _ => None,
    }
}

/// The `(\w+)[.,!?;:]*?$` of `mentionRegex`: the name and what follows it.
fn split_mention(word: &str) -> Option<(&str, &str)> {
    let name = word.trim_end_matches(['.', ',', '!', '?', ';', ':']);
    let valid = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    valid.then(|| word.split_at(name.len()))
}

/// A mention word followed by its trailing punctuation, if `word` is one.
fn mention_words(base: &str, word: &str, ctx: &MentionCtx<'_>, out: &mut Vec<Word>) -> bool {
    let (prefix, rest) = match word.strip_prefix('@') {
        Some(rest) => ("@", rest),
        None if ctx.find_all => ("", word),
        None => return false,
    };
    let Some((name, remainder)) = split_mention(rest) else {
        return false;
    };
    if prefix.is_empty() && !ctx.chatters.contains(name) {
        return false;
    }
    let login = name.to_lowercase();
    out.push(Word::Mention(Box::new(Mention {
        text: format!("{prefix}{name}"),
        color: ctx.colors.get(&login).copied(),
        login,
        user: None,
        text_fallback: true,
        trailing_space: remainder.is_empty(),
    })));
    if !remainder.is_empty() {
        out.push(span_or_link(base, remainder));
    }
    true
}

/// Splits `text` into words, replacing Twitch emotes (by position, from the
/// `emotes` tag) and third-party emotes (by name).
pub fn split(
    text: &str,
    twitch_emotes: &[EmoteRange],
    channel: &EmoteSets,
    global: &EmoteSets,
) -> Vec<Word> {
    split_with(text, twitch_emotes, &[], channel, global, None, None)
}

/// [`split`], also finding the sender's 7TV personal emotes (which win
/// over every other third-party emote) and user mentions.
pub fn split_with(
    text: &str,
    twitch_emotes: &[EmoteRange],
    personal: &[Arc<EmoteMap>],
    channel: &EmoteSets,
    global: &EmoteSets,
    mentions: Option<&MentionCtx<'_>>,
    cheers: Option<&crate::cheers::CheerCtx<'_>>,
) -> Vec<Word> {
    let scope = Scope {
        cheers: cheers.map(crate::cheers::CheerRun::new),
        personal,
        channel,
        global,
    };
    let mut words: Vec<Word> = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let byte_at = |i: usize| chars.get(i).map_or(text.len(), |(b, _)| *b);

    // Ranges must be in order, inside the text, and not overlap.
    let mut specials = Vec::new();
    let mut next_free = 0;
    for range in twitch_emotes {
        if range.start >= next_free && range.end < chars.len() {
            specials.push(range);
            next_free = range.end + 1;
        }
    }
    // Technorino's `[text](url)` links, where no Twitch emote is.
    let markdown = mentions.is_some_and(|m| m.markdown);
    let md_links = if markdown && text.contains("](") {
        crate::markdown::links(text)
            .into_iter()
            .filter(|l| !specials.iter().any(|r| r.start < l.end && l.start <= r.end))
            .collect()
    } else {
        Vec::new()
    };
    let mut md_links = md_links.into_iter().peekable();
    let mut specials = specials.into_iter().peekable();

    let mut word_begin: Option<usize> = None;
    let push_text = |words: &mut Vec<Word>, from: usize, to: usize| {
        add_text_with_emoji(
            words,
            text,
            &text[byte_at(from)..byte_at(to)],
            &scope,
            mentions,
        );
    };
    let mut current = 0;
    while current < chars.len() {
        let special = specials.next_if(|r| r.start == current);
        let md_link = md_links.next_if(|l| l.start == current);
        let is_space = chars[current].1 == ' ';
        if (special.is_some() || md_link.is_some() || is_space)
            && let Some(begin) = word_begin.take()
        {
            push_text(&mut words, begin, current);
        }
        if let Some(range) = special
            && let Some(id) = range.gif_id()
        {
            // `addTwitchGif`.
            words.push(Word::TwitchGif(Box::new(TwitchGif {
                id: id.into(),
                start: byte_at(range.start) as u32,
                end: byte_at(range.end + 1) as u32,
            })));
            current = range.end + 1;
            continue;
        }
        if let Some(range) = special {
            let name = &text[byte_at(range.start)..byte_at(range.end + 1)];
            current = range.end + 1;
            // A link right after the emote still gets a space before it.
            let trailing_space = current == chars.len()
                || chars[current].1 == ' '
                || md_links.peek().is_some_and(|l| l.start == current);
            words.push(Word::Emote {
                emote: crate::intern::own_emote(&range.id, name),
                layers: Layers::default(),
                trailing_space,
            });
            continue;
        }
        if let Some(link) = md_link {
            // `addLink(link, linkStr, textStr)`: the text, linked to the
            // URL; one word each so it can wrap.
            let count = link.text.split_whitespace().count();
            for (i, word) in link.text.split_whitespace().enumerate() {
                let suffix = if i + 1 == count {
                    link.suffix.clone()
                } else {
                    String::new()
                };
                words.push(Word::Link(Box::new(Link {
                    prefix: String::new(),
                    lowercase: word.to_owned(),
                    original: word.to_owned(),
                    url: link.url.clone(),
                    suffix,
                })));
            }
            current = link.end;
            continue;
        }
        if !is_space && word_begin.is_none() {
            word_begin = Some(current);
        }
        current += 1;
    }
    if let Some(begin) = word_begin {
        push_text(&mut words, begin, chars.len());
    }
    if markdown {
        words = crate::markdown::apply(text, words);
    }
    merge_spans(text, words)
}

/// Joins plain words separated by one space into one [`Word::Span`], so a
/// message of plain words takes a few entries instead of one per word.
pub(crate) fn merge_spans(text: &str, words: Vec<Word>) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::with_capacity(words.len());
    for word in words {
        if let (
            Some(Word::Span { end, .. }),
            Word::Span {
                start,
                end: next_end,
            },
        ) = (out.last_mut(), &word)
            && *start == *end + 1
            && text.as_bytes().get(*end as usize) == Some(&b' ')
        {
            *end = *next_end;
            continue;
        }
        // Styled words with the same style join the same way.
        if let (
            Some(Word::Styled { end, style, .. }),
            Word::Styled {
                start,
                end: next_end,
                style: next_style,
            },
        ) = (out.last_mut(), &word)
            && style == next_style
            && *start == *end + 1
            && text.as_bytes().get(*end as usize) == Some(&b' ')
        {
            *end = *next_end;
            continue;
        }
        out.push(word);
    }
    out
}

/// `tokenizeWordsWithEmoji`: emojis in a word become emote words, the text
/// between them goes through [`add_text_or_emote`].
fn add_text_with_emoji(
    words: &mut Vec<Word>,
    base: &str,
    word: &str,
    scope: &Scope<'_>,
    mentions: Option<&MentionCtx<'_>>,
) {
    let emojis = crate::emoji::emojis();
    // Most words can't hold an emoji and stay whole.
    if !word.is_empty() && !emojis.may_contain_emoji(word) {
        add_text_or_emote(words, base, word, scope, mentions);
        return;
    }
    for piece in emojis.parse(word) {
        match piece {
            crate::emoji::Piece::Text(text) => {
                add_text_or_emote(words, base, text, scope, mentions)
            }
            crate::emoji::Piece::Emoji(emote) => words.push(Word::Emote {
                emote,
                layers: Layers::default(),
                trailing_space: true,
            }),
        }
    }
}

/// `MessageBuilder::addTextOrEmote`: a cheermote, a third-party emote if the word names one, else a link, else text. A
/// zero-width emote right after another emote is layered on top of it.
fn add_text_or_emote(
    words: &mut Vec<Word>,
    base: &str,
    word: &str,
    scope: &Scope<'_>,
    mentions: Option<&MentionCtx<'_>>,
) {
    if let Some(cheer) = scope.cheers.as_ref().and_then(|run| run.word(word)) {
        words.extend(cheer.map(|cheer| Word::Cheer(Box::new(cheer))));
        return;
    }
    let found = crate::personal_emotes::find(scope.personal, word)
        .or_else(|| find_emote(word, scope.channel, scope.global));
    let Some(emote) = found else {
        // Links win over mentions, then channel links, as in
        // `addWordFromUserMessage`.
        let word_is_link = crate::links::parse(word).is_some();
        if !word_is_link
            && mentions.is_some_and(|ctx| ctx.channel_links)
            && let Some(link) = channel_link_word(base, word)
        {
            words.push(link);
            return;
        }
        if word_is_link || !mentions.is_some_and(|ctx| mention_words(base, word, ctx, words)) {
            words.push(span_or_link(base, word));
        }
        return;
    };
    if emote.zero_width
        && let Some(Word::Emote { layers, .. }) = words.last_mut()
    {
        layers.push(emote.clone());
        return;
    }
    words.push(Word::Emote {
        emote: emote.clone(),
        layers: Layers::default(),
        trailing_space: true,
    });
}

/// A link if the word has one, else text.
pub fn text_or_link(word: &str) -> Word {
    match Link::from_word(word) {
        Some(link) => Word::Link(Box::new(link)),
        None => Word::text(word),
    }
}

/// A link if `word` (a slice of `base`) has one, else a span of `base`.
pub fn span_or_link(base: &str, word: &str) -> Word {
    match span(base, word) {
        // A span only needs to know whether there's a link; the link
        // itself is built when it's used.
        Some(Word::Span { start, end }) if crate::links::parse(word).is_some() => {
            Word::LinkSpan { start, end }
        }
        Some(span) => span,
        None => match Link::from_word(word) {
            Some(link) => Word::Link(Box::new(link)),
            None => Word::text(word),
        },
    }
}

/// `part` as a [`Word::Span`] of `base`, if it is a slice of it.
pub(crate) fn span_of(base: &str, part: &str) -> Option<Word> {
    span(base, part)
}

fn span(base: &str, part: &str) -> Option<Word> {
    let start = (part.as_ptr() as usize).checked_sub(base.as_ptr() as usize)?;
    let end = start + part.len();
    (end <= base.len()).then_some(Word::Span {
        start: u32::try_from(start).ok()?,
        end: u32::try_from(end).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_providers::{ImageSet, Provider};

    fn emote(provider: Provider, name: &str, zero_width: bool) -> Arc<Emote> {
        Arc::new(Emote {
            name: name.into(),
            id: name.into(),
            provider,
            images: ImageSet::from_urls([None, None, None], [28.0, 28.0]),
            zero_width,
            tooltip: String::new(),
            home_page: None,
        })
    }

    fn sets(provider: Provider, names: &[(&str, bool)]) -> Arc<EmoteMap> {
        Arc::new(
            names
                .iter()
                .map(|(n, z)| ((*n).to_owned(), emote(provider, n, *z)))
                .collect(),
        )
    }

    /// [`super::split`] with spans turned into owned text, for describing.
    fn split(
        text: &str,
        ranges: &[EmoteRange],
        channel: &EmoteSets,
        global: &EmoteSets,
    ) -> Vec<Word> {
        super::split(text, ranges, channel, global)
            .into_iter()
            .flat_map(|w| match w {
                Word::Span { .. } => w.plain_words(text).map(Word::text).collect(),
                Word::LinkSpan { .. } => {
                    vec![Word::Link(Box::new(w.link(text).unwrap().into_owned()))]
                }
                w => vec![w],
            })
            .collect()
    }

    fn describe(words: &[Word]) -> Vec<String> {
        words
            .iter()
            .map(|w| match w {
                Word::Text(t) => t.to_string(),
                Word::Emote {
                    emote,
                    layers,
                    trailing_space,
                } => {
                    let mut s = format!("<{}:{:?}", emote.name, emote.provider);
                    for l in layers {
                        s += &format!("+{}", l.name);
                    }
                    if !trailing_space {
                        s += " nospace";
                    }
                    s + ">"
                }
                Word::Link(l) => format!("[{}|{}|{}]", l.prefix, l.url, l.suffix),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn splits_twitch_emotes_by_position() {
        let none = EmoteSets::default();
        let ranges = EmoteRange::parse_list("25:0-4,12-16/1902:6-10");
        let words = split("Kappa Keepo Kappa  hi", &ranges, &none, &none);
        assert_eq!(
            describe(&words),
            ["<Kappa:Twitch>", "<Keepo:Twitch>", "<Kappa:Twitch>", "hi"]
        );
        // Positions count characters, not bytes.
        let ranges = EmoteRange::parse_list("25:3-7");
        let words = split("日本 Kappa123", &ranges, &none, &none);
        assert_eq!(describe(&words), ["日本", "<Kappa:Twitch nospace>", "123"]);
    }

    #[test]
    fn twitch_gifs_become_their_own_words() {
        let none = EmoteSets::default();
        let ranges = EmoteRange::parse_with_gifs(
            "25:6-10",
            "0-4|g1D|https://media.giphy.com/x.gif,bad,12-14|g2|",
        );
        let text = "Hello Kappa lol";
        let words = split(text, &ranges, &none, &none);
        let gif = Word::TwitchGif(Box::new(TwitchGif {
            id: "g1D".into(),
            start: 0,
            end: 5,
        }));
        assert_eq!(words[0], gif);
        assert!(matches!(&words[1], Word::Emote { .. }), "{words:?}");
        // The entry without a URL stays text.
        assert_eq!(words[2].plain(text), Some("lol"));
        assert_eq!(words.len(), 3);
    }

    #[test]
    fn a_word_stays_small() {
        assert!(size_of::<Word>() <= 24, "{} bytes", size_of::<Word>());
    }

    #[test]
    fn stores_plain_words_and_links_as_ranges() {
        let none = EmoteSets::default();
        let text = "a bb  ccc forsen.tv dd ee";
        let words = super::split(text, &[], &none, &none);
        assert_eq!(
            words,
            [
                Word::Span { start: 0, end: 4 },
                Word::Span { start: 6, end: 9 },
                Word::LinkSpan { start: 10, end: 19 },
                Word::Span { start: 20, end: 25 },
            ]
        );
        let plain: Vec<_> = words.iter().flat_map(|w| w.plain_words(text)).collect();
        assert_eq!(plain, ["a", "bb", "ccc", "dd", "ee"]);
        assert_eq!(words[2].link(text).unwrap().url, "http://forsen.tv");
    }

    #[test]
    fn splits_emojis_out_of_words() {
        let none = EmoteSets::default();
        let words = split("hi😀there", &[], &none, &none);
        assert_eq!(describe(&words), ["hi", "<😀:Emoji>", "there"]);
    }

    #[test]
    fn ignores_bad_ranges() {
        let none = EmoteSets::default();
        let ranges = EmoteRange::parse_list("25:0-4,2-6,10-40");
        let words = split("Kappa Kappa", &ranges, &none, &none);
        assert_eq!(describe(&words), ["<Kappa:Twitch>", "Kappa"]);
    }

    #[test]
    fn finds_channel_emotes_before_global_ones() {
        let channel = EmoteSets {
            bttv: sets(Provider::Bttv, &[("OkayChamp", false)]),
            seventv: sets(Provider::SevenTv, &[("catJAM", false)]),
            ..EmoteSets::default()
        };
        let mut global = EmoteSets {
            seventv: sets(
                Provider::SevenTv,
                &[("OkayChamp", false), ("RainTime", true)],
            ),
            ..EmoteSets::default()
        };
        global.ffz = sets(Provider::Ffz, &[("catJAM", false)]);
        let words = split(
            "OkayChamp catJAM RainTime RainTime hi RainTime",
            &[],
            &channel,
            &global,
        );
        let d = describe(&words);
        // Channel BTTV beats global 7TV.
        assert_eq!(d[0], "<OkayChamp:Bttv>");
        // catJAM: channel 7TV beats global FFZ.
        assert_eq!(d[1], "<catJAM:SevenTv+RainTime+RainTime>");
        assert_eq!(d[2], "hi");
        // A zero-width emote with nothing to sit on stands alone.
        assert_eq!(d[3], "<RainTime:SevenTv>");
    }

    #[test]
    fn finds_links_after_emotes() {
        let none = EmoteSets::default();
        let channel = EmoteSets {
            bttv: sets(Provider::Bttv, &[("chatterino.com", false)]),
            ..EmoteSets::default()
        };
        let words = split(
            "see (forsen.tv/x), chatterino.com nope.",
            &[],
            &channel,
            &none,
        );
        assert_eq!(
            describe(&words),
            [
                "see",
                "[(|http://forsen.tv/x|),]",
                "<chatterino.com:Bttv>",
                "nope."
            ]
        );
    }

    #[test]
    fn channel_links_need_the_setting_and_a_valid_name() {
        let sets = EmoteSets::default();
        let colors = std::collections::HashMap::new();
        let chatters = crate::completion::ChatterSet::default();
        let text = "go #xQc #a_b, # #_x #ab-c #forsen.tv done";
        let links = |channel_links| {
            let ctx = MentionCtx {
                colors: &colors,
                chatters: &chatters,
                find_all: true,
                channel_links,
                markdown: false,
            };
            split_with(text, &[], &[], &sets, &sets, Some(&ctx), None)
                .iter()
                .filter_map(|w| w.channel_link(text))
                .collect::<Vec<_>>()
        };
        assert!(links(false).is_empty());
        // `#a_b,` keeps its comma, so it is not a valid name; a link wins.
        assert_eq!(links(true), [("#xQc", "xqc".to_owned())]);
        assert!(is_valid_channel_name("a_b"));
        assert!(!is_valid_channel_name("_ab"));
        assert!(!is_valid_channel_name(&"a".repeat(26)));
    }

    #[test]
    fn markdown_links_show_their_text() {
        let sets = EmoteSets::default();
        let colors = std::collections::HashMap::new();
        let chatters = crate::completion::ChatterSet::default();
        let text = "see [the docs](https://Example.com/a) and [x](not a link) [y](z.com)";
        let words = |markdown| {
            let ctx = MentionCtx {
                colors: &colors,
                chatters: &chatters,
                find_all: false,
                channel_links: false,
                markdown,
            };
            split_with(text, &[], &[], &sets, &sets, Some(&ctx), None)
        };
        let links: Vec<(String, String)> = words(true)
            .iter()
            .filter_map(|w| match w {
                Word::Link(l) => Some((l.original.clone(), l.url.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            links,
            [
                ("the".to_owned(), "https://Example.com/a".to_owned()),
                ("docs".to_owned(), "https://Example.com/a".to_owned()),
                ("y".to_owned(), "http://z.com".to_owned()),
            ]
        );
        let plain: Vec<String> = words(true)
            .iter()
            .flat_map(|w| w.plain_words(text))
            .map(str::to_owned)
            .collect();
        assert_eq!(plain, ["see", "and", "[x](not", "a", "link)"]);
        // Off: no link text, and the URL inside is not a separate link.
        assert!(
            words(false)
                .iter()
                .all(|w| !matches!(w, Word::Link(l) if l.original == "docs"))
        );
    }

    #[test]
    fn markdown_links_skip_twitch_emotes() {
        let sets = EmoteSets::default();
        let colors = std::collections::HashMap::new();
        let chatters = crate::completion::ChatterSet::default();
        let ctx = MentionCtx {
            colors: &colors,
            chatters: &chatters,
            find_all: false,
            channel_links: false,
            markdown: true,
        };
        let text = "[Kappa](a.com)";
        let emote = EmoteRange {
            id: "25".into(),
            start: 1,
            end: 5,
        };
        let words = split_with(text, &[emote], &[], &sets, &sets, Some(&ctx), None);
        assert!(words.iter().any(|w| matches!(w, Word::Emote { .. })));
    }

    #[test]
    fn mentions_use_the_user_color() {
        use std::collections::HashMap;
        let none = Arc::new(EmoteMap::new());
        let sets = EmoteSets {
            ffz: none.clone(),
            bttv: none.clone(),
            seventv: none,
        };
        let colors = HashMap::from([("bob".to_owned(), [1, 2, 3])]);
        let mut chatters = crate::completion::ChatterSet::default();
        chatters.add_recent_chatter("Alice");
        let ctx = |find_all| MentionCtx {
            markdown: false,
            colors: &colors,
            chatters: &chatters,
            find_all,
            channel_links: false,
        };
        let words = split_with(
            "hi @Bob, @nobody! x",
            &[],
            &[],
            &sets,
            &sets,
            Some(&ctx(false)),
            None,
        );
        let mentions: Vec<_> = words
            .iter()
            .filter_map(|w| match w {
                Word::Mention(m) => {
                    Some((m.text.as_str(), m.login.as_str(), m.color, m.trailing_space))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            mentions,
            [
                ("@Bob", "bob", Some([1, 2, 3]), false),
                ("@nobody", "nobody", None, false)
            ]
        );
        // Without `findAllUsernames`, plain names stay text.
        let words = split_with("alice, hi", &[], &[], &sets, &sets, Some(&ctx(false)), None);
        assert!(words.iter().all(|w| !matches!(w, Word::Mention(_))));
        let words = split_with("alice, bob", &[], &[], &sets, &sets, Some(&ctx(true)), None);
        let found: Vec<_> = words
            .iter()
            .filter_map(|w| match w {
                Word::Mention(m) => Some(m.login.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(found, ["alice"]);
        // Links stay links, a lone "@" stays text.
        let words = split_with("@ @@x", &[], &[], &sets, &sets, Some(&ctx(false)), None);
        assert!(words.iter().all(|w| !matches!(w, Word::Mention(_))));
    }

    #[test]
    fn cheermotes_replace_words_while_bits_last() {
        use crate::cheers::{CheerCtx, from_helix};
        use chatterino_helix::{CheermoteImage, CheermoteSet, CheermoteTier};
        let cheers = from_helix(&[CheermoteSet {
            prefix: "Cheer".into(),
            kind: String::new(),
            tiers: vec![CheermoteTier {
                id: "1".into(),
                color: "#979797".into(),
                min_bits: 1,
                dark_animated: CheermoteImage::default(),
                dark_static: CheermoteImage::default(),
            }],
        }]);
        let sets = EmoteSets::default();
        let ctx = |bits, stack| CheerCtx {
            sets: &cheers,
            bits,
            stack,
        };
        let split =
            |text, c: Option<&CheerCtx<'_>>| split_with(text, &[], &[], &sets, &sets, None, c);
        let amounts = |words: &[Word]| -> Vec<i32> {
            words
                .iter()
                .filter_map(|w| match w {
                    Word::Cheer(c) => Some(c.amount),
                    _ => None,
                })
                .collect()
        };
        let text = "hi Cheer5 cheer3 Cheer9";
        assert_eq!(amounts(&split(text, Some(&ctx(10, false)))), [5, 3, 1]);
        // (Cheer9 with 2 bits left is cut by 2 until it fits: 9, 7, 5, 3, 1.)
        // Cheers without bits, or after they ran out, stay text.
        assert!(amounts(&split(text, None)).is_empty());
        let words = split(text, Some(&ctx(8, false)));
        assert_eq!(amounts(&words), [5, 3]);
        assert_eq!(words.len(), 4);
        // Stacked: one image with the total, later cheers vanish.
        let words = split(text, Some(&ctx(17, true)));
        assert_eq!(amounts(&words), [17]);
        assert_eq!(words.len(), 2);
    }
}
