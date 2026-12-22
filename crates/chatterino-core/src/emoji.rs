//! Emojis: `emoji.json`, parsing emojis out of text, and `:short_code:`
//! replacement.
//!
//! Ported from `providers/emoji/Emojis.cpp`, with the chatterino7 short
//! code regex (`(?<!\w):(?:[-+\w]+):(?!\w)`), which leaves `a:b:c` and
//! 7TV emote names containing colons alone.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};

use chatterino_providers::{Emote, Image, ImageSet, Provider};
use fancy_regex::Regex;
use serde::Deserialize;

/// The emoji image sets (`EmojiStyle`). The discriminants index
/// [`EmojiData::emotes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Twitter = 0,
    Facebook = 1,
    Apple = 2,
    Google = 3,
}

impl Style {
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Twitter, Self::Facebook, Self::Apple, Self::Google]
            .into_iter()
            .find(|s| name.eq_ignore_ascii_case(s.dir()))
    }

    /// The folder on the image host.
    fn dir(self) -> &'static str {
        match self {
            Self::Twitter => "twitter",
            Self::Facebook => "facebook",
            Self::Apple => "apple",
            Self::Google => "google",
        }
    }
}

static STYLE: AtomicU8 = AtomicU8::new(Style::Twitter as u8);

/// The style new messages use (the `emojiSet` setting).
pub fn style() -> Style {
    match STYLE.load(Ordering::Relaxed) {
        1 => Style::Facebook,
        2 => Style::Apple,
        3 => Style::Google,
        _ => Style::Twitter,
    }
}

pub fn set_style(style: Style) {
    STYLE.store(style as u8, Ordering::Relaxed);
}

/// One emoji (`EmojiData`).
#[derive(Debug)]
pub struct EmojiData {
    /// The emoji itself, e.g. "😀".
    pub value: String,
    /// The same without the variation selector, if it differs.
    pub non_qualified: Option<String>,
    /// E.g. `1f600`, the image file name.
    pub unified_code: String,
    /// E.g. `grinning`.
    pub short_codes: Vec<String>,
    pub category: String,
    /// Which styles have an image, by [`Style`].
    capabilities: [bool; 4],
    /// The emote for each style, made on first use.
    emotes: [OnceLock<Arc<Emote>>; 4],
}

impl EmojiData {
    /// The emote drawn for this emoji in `style`. Styles without an image
    /// for it use Twitter's.
    pub fn emote(&self, style: Style) -> Arc<Emote> {
        let style = if self.capabilities[style as usize] {
            style
        } else {
            Style::Twitter
        };
        self.emotes[style as usize]
            .get_or_init(|| {
                let url = format!(
                    "https://pajbot.com/static/emoji-v2/img/{}/64/{}.png",
                    style.dir(),
                    self.unified_code.to_lowercase()
                );
                Arc::new(Emote {
                    name: self.value.clone(),
                    id: self.unified_code.clone(),
                    provider: Provider::Emoji,
                    images: ImageSet {
                        images: [Some(Image { url, scale: 0.35 }), None, None],
                        size: [64.0 * 0.35, 64.0 * 0.35],
                        fit: false,
                    },
                    zero_width: false,
                    tooltip: format!(":{}:\nEmoji", self.short_codes[0]),
                    home_page: None,
                })
            })
            .clone()
    }
}

/// A piece of text from [`Emojis::parse`].
#[derive(Debug, Clone, PartialEq)]
pub enum Piece<'a> {
    Text(&'a str),
    Emoji(Arc<Emote>),
}

#[derive(Deserialize)]
struct Raw {
    unified: String,
    #[serde(default)]
    non_qualified: Option<String>,
    #[serde(default)]
    short_names: Vec<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    has_img_apple: bool,
    #[serde(default)]
    has_img_google: bool,
    #[serde(default)]
    has_img_twitter: bool,
    #[serde(default)]
    has_img_facebook: bool,
    #[serde(default)]
    skin_variations: BTreeMap<String, Raw>,
}

/// All emojis, with the lookups parsing needs.
pub struct Emojis {
    emojis: Vec<EmojiData>,
    /// First character -> emojis starting with it, longest first.
    first_char: HashMap<char, Vec<usize>>,
    /// The ASCII characters in `first_char` (keycaps start with `#`, `*`
    /// or a digit), one bit each: most chat is ASCII that starts no emoji,
    /// and this answers that without hashing.
    ascii_first: u128,
    short_code_map: HashMap<String, usize>,
    /// Categories in name order, "Component" last (the picker's order).
    categories: Vec<(String, Vec<usize>)>,
}

fn from_codes(code: &str) -> Option<String> {
    code.split('-')
        .map(|c| u32::from_str_radix(c, 16).ok().and_then(char::from_u32))
        .collect()
}

/// `getToneNames`: "1F3FB-1F3FC" -> "tone1-tone2".
fn tone_names(tones: &str) -> String {
    tones
        .split('-')
        .filter_map(|t| match t.to_uppercase().as_str() {
            "1F3FB" => Some("tone1"),
            "1F3FC" => Some("tone2"),
            "1F3FD" => Some("tone3"),
            "1F3FE" => Some("tone4"),
            "1F3FF" => Some("tone5"),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("-")
}

impl Emojis {
    fn parse_json(json: &str) -> Result<Self, serde_json::Error> {
        let raw: Vec<Raw> = serde_json::from_str(json)?;
        let mut out = Self {
            emojis: Vec::new(),
            first_char: HashMap::new(),
            ascii_first: 0,
            short_code_map: HashMap::new(),
            categories: Vec::new(),
        };
        for r in &raw {
            out.add(
                r,
                r.short_names.clone(),
                r.category.clone().unwrap_or_default(),
            );
            let base = r.short_names.first().cloned().unwrap_or_default();
            let category = r.category.clone().unwrap_or_default();
            for (tones, variation) in &r.skin_variations {
                let code = format!("{base}_{}", tone_names(tones));
                out.add(variation, vec![code], category.clone());
            }
        }
        for list in out.first_char.values_mut() {
            let emojis = &out.emojis;
            list.sort_by_key(|i| std::cmp::Reverse(emojis[*i].value.chars().count()));
        }
        let mut categories: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, e) in out.emojis.iter().enumerate() {
            categories.entry(e.category.clone()).or_default().push(i);
        }
        let component = categories.remove("Component");
        out.categories = categories.into_iter().collect();
        if let Some(c) = component {
            out.categories.push(("Component".to_owned(), c));
        }
        Ok(out)
    }

    fn add(&mut self, r: &Raw, short_codes: Vec<String>, category: String) {
        let Some(value) = from_codes(&r.unified) else {
            tracing::warn!(codes = ?short_codes, "Failed to parse emoji");
            return;
        };
        if short_codes.is_empty() {
            return;
        }
        let non_qualified = r.non_qualified.as_deref().and_then(from_codes);
        let index = self.emojis.len();
        for code in &short_codes {
            self.short_code_map.insert(code.clone(), index);
        }
        if let Some(first) = value.chars().next() {
            self.first_char.entry(first).or_default().push(index);
            if first.is_ascii() {
                self.ascii_first |= 1 << (first as u32);
            }
        }
        self.emojis.push(EmojiData {
            value,
            non_qualified,
            unified_code: r.unified.clone(),
            short_codes,
            category,
            capabilities: [
                r.has_img_twitter,
                r.has_img_facebook,
                r.has_img_apple,
                r.has_img_google,
            ],
            emotes: Default::default(),
        });
    }

    pub fn emojis(&self) -> &[EmojiData] {
        &self.emojis
    }

    /// The emojis of each category, "Component" last.
    pub fn categories(&self) -> impl Iterator<Item = (&str, impl Iterator<Item = &EmojiData>)> {
        self.categories
            .iter()
            .map(|(name, ids)| (name.as_str(), ids.iter().map(|i| &self.emojis[*i])))
    }

    pub fn by_short_code(&self, code: &str) -> Option<&EmojiData> {
        self.short_code_map.get(code).map(|i| &self.emojis[*i])
    }

    /// The emojis that start with `c`, longest first.
    fn starting_with(&self, c: char) -> Option<&[usize]> {
        if c.is_ascii() && self.ascii_first & (1 << (c as u32)) == 0 {
            return None;
        }
        self.first_char.get(&c).map(Vec::as_slice)
    }

    /// Whether a character of `text` starts some emoji. When none does,
    /// [`Self::parse`] gives the text back whole, so callers can skip it.
    pub fn may_contain_emoji(&self, text: &str) -> bool {
        text.bytes()
            .any(|b| !b.is_ascii() || self.ascii_first & (1 << b) != 0)
    }

    /// `Emojis::parse`: splits `text` into plain text and emojis.
    pub fn parse<'a>(&self, text: &'a str) -> Vec<Piece<'a>> {
        let style = style();
        let mut out = Vec::new();
        // Byte offsets: where the text after the last emoji starts, and
        // where we are.
        let mut last_end = 0;
        let mut i = 0;
        while let Some(&first) = text.as_bytes().get(i) {
            // Most of chat: an ASCII character that starts no emoji.
            if first.is_ascii() && self.ascii_first & (1 << first) == 0 {
                i += 1;
                continue;
            }
            let rest = &text[i..];
            let Some(c) = rest.chars().next() else {
                break;
            };
            let found = self.starting_with(c).and_then(|candidates| {
                candidates.iter().find_map(|&index| {
                    let e = &self.emojis[index];
                    [Some(e.value.as_str()), e.non_qualified.as_deref()]
                        .into_iter()
                        .flatten()
                        .find(|s| !s.is_empty() && rest.starts_with(s))
                        .map(|s| (index, s.len()))
                })
            });
            let Some((index, len)) = found else {
                i += c.len_utf8();
                continue;
            };
            if i > last_end {
                out.push(Piece::Text(&text[last_end..i]));
            }
            out.push(Piece::Emoji(self.emojis[index].emote(style)));
            i += len;
            last_end = i;
        }
        if last_end < text.len() {
            out.push(Piece::Text(&text[last_end..]));
        }
        out
    }

    /// `Emojis::replaceShortCodes`: `:smile:` becomes the emoji.
    pub fn replace_short_codes(&self, text: &str) -> String {
        static SHORT_CODE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?<!\w):(?:[-+\w]+):(?!\w)").expect("valid regex"));
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for m in SHORT_CODE.find_iter(text).flatten() {
            let name = text[m.start() + 1..m.end() - 1].to_lowercase();
            if let Some(emoji) = self.short_code_map.get(&name) {
                out.push_str(&text[last..m.start()]);
                out.push_str(&self.emojis[*emoji].value);
                last = m.end();
            }
        }
        out.push_str(&text[last..]);
        out
    }
}

/// The emojis, loaded from `resources/emoji.json` on first use.
pub fn emojis() -> &'static Emojis {
    static EMOJIS: OnceLock<Emojis> = OnceLock::new();
    EMOJIS.get_or_init(|| {
        Emojis::parse_json(include_str!("../../../resources/emoji.json")).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "Failed to load emoji.json");
            Emojis {
                emojis: Vec::new(),
                first_char: HashMap::new(),
                ascii_first: 0,
                short_code_map: HashMap::new(),
                categories: Vec::new(),
            }
        })
    })
}

/// [`Emojis::replace_short_codes`] on the shared emojis.
pub fn replace_short_codes(text: &str) -> String {
    emojis().replace_short_codes(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(pieces: &[Piece]) -> Vec<String> {
        pieces
            .iter()
            .map(|p| match p {
                Piece::Text(t) => format!("t:{t}"),
                Piece::Emoji(e) => format!("e:{}", e.tooltip.lines().next().unwrap_or("")),
            })
            .collect()
    }

    #[test]
    fn loads_emojis() {
        let e = emojis();
        assert!(e.emojis().len() > 3000);
        assert_eq!(
            e.by_short_code("grinning").map(|e| e.value.as_str()),
            Some("😀")
        );
        let tone = e.by_short_code("+1_tone2").expect("skin variation");
        assert_eq!(tone.value, "👍🏼");
        assert_eq!(tone.category, e.by_short_code("+1").unwrap().category);
        assert_eq!(e.categories().last().map(|c| c.0), Some("Component"));
    }

    /// The parser as first ported, by character index: the reference the
    /// byte-offset one must agree with.
    fn parse_by_chars<'a>(e: &Emojis, text: &'a str) -> Vec<Piece<'a>> {
        let style = style();
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let mut out = Vec::new();
        let mut last_end = 0;
        let byte = |i: usize| chars.get(i).map_or(text.len(), |(b, _)| *b);
        let matches_at = |i: usize, s: &str| {
            let mut it = s.chars();
            let mut j = i;
            loop {
                match (it.next(), chars.get(j)) {
                    (None, _) => return Some(j - i),
                    (Some(a), Some((_, b))) if a == *b => j += 1,
                    _ => return None,
                }
            }
        };
        let mut i = 0;
        while i < chars.len() {
            let Some(candidates) = e.first_char.get(&chars[i].1) else {
                i += 1;
                continue;
            };
            let found = candidates.iter().find_map(|&c| {
                let d = &e.emojis[c];
                matches_at(i, &d.value)
                    .or_else(|| d.non_qualified.as_deref().and_then(|n| matches_at(i, n)))
                    .map(|len| (c, len))
            });
            let Some((index, len)) = found else {
                i += 1;
                continue;
            };
            if i > last_end {
                out.push(Piece::Text(&text[byte(last_end)..byte(i)]));
            }
            out.push(Piece::Emoji(e.emojis[index].emote(style)));
            i += len;
            last_end = i;
        }
        if last_end < chars.len() {
            out.push(Piece::Text(&text[byte(last_end)..]));
        }
        out
    }

    #[test]
    fn parsing_matches_the_reference() {
        let e = emojis();
        let mut texts: Vec<String> = [
            "",
            "hi",
            "user123",
            "#1 *2* 0️⃣ 9",
            "#️⃣x*️⃣",
            "привет мир",
            "日本語😀テキスト",
            "a👍🏼b👍c",
            "©️ and © ™",
            "\u{fe0f}\u{200d}",
            "👨‍👩‍👧‍👦👨‍👩‍👧",
            "🇩🇪🇫🇷🇩",
        ]
        .map(str::to_owned)
        .into();
        // Every emoji, alone, glued to text, and cut short.
        for d in e.emojis() {
            for value in [Some(&d.value), d.non_qualified.as_ref()]
                .into_iter()
                .flatten()
            {
                texts.push(value.clone());
                texts.push(format!("x{value}7{value}{value}#"));
                let mut cut: String = value.chars().collect();
                cut.pop();
                texts.push(format!("{cut}z"));
            }
        }
        for text in &texts {
            let pieces = e.parse(text);
            assert_eq!(pieces, parse_by_chars(e, text), "{text:?}");
            if !e.may_contain_emoji(text) && !text.is_empty() {
                assert_eq!(pieces, [Piece::Text(text)], "{text:?}");
            }
        }
        assert!(!e.may_contain_emoji("plain words, (punctuation)! ~ @x"));
        assert!(e.may_contain_emoji("route 66"));
        assert!(e.may_contain_emoji("😀"));
    }

    #[test]
    fn parses_emojis_out_of_text() {
        let e = emojis();
        assert_eq!(describe(&e.parse("hi")), ["t:hi"]);
        assert_eq!(
            describe(&e.parse("a😀b😀")),
            ["t:a", "e::grinning:", "t:b", "e::grinning:"]
        );
        // Skin tones: the longest emoji wins.
        assert_eq!(describe(&e.parse("👍🏼")), ["e::+1_tone2:"]);
        // Non-qualified forms (no variation selector) match too.
        assert_eq!(describe(&e.parse("\u{2764}")).len(), 1);
        assert!(matches!(e.parse("\u{2764}")[0], Piece::Emoji(_)));
        // Plain digits aren't emojis, keycaps are.
        assert_eq!(describe(&e.parse("12")), ["t:12"]);
        assert_eq!(describe(&e.parse("1\u{fe0f}\u{20e3}")), ["e::one:"]);
    }

    #[test]
    fn replaces_short_codes() {
        let e = emojis();
        assert_eq!(e.replace_short_codes("hi :grinning: x"), "hi 😀 x");
        assert_eq!(e.replace_short_codes(":GRINNING:"), "😀");
        assert_eq!(e.replace_short_codes(":+1_tone2:"), "👍🏼");
        // Unknown codes stay.
        assert_eq!(e.replace_short_codes(":nope: :grinning:"), ":nope: 😀");
        // chatterino7: not inside words, so `a:grinning:b` and emote names
        // like `foo:grinning:` are left alone.
        assert_eq!(e.replace_short_codes("a:grinning:b"), "a:grinning:b");
        assert_eq!(e.replace_short_codes("foo:grinning:"), "foo:grinning:");
        assert_eq!(e.replace_short_codes(":grinning:x"), ":grinning:x");
    }

    #[test]
    fn styles_fall_back_to_twitter() {
        let e = emojis();
        let hash = e.by_short_code("hash").unwrap(); // no Facebook image
        let url = |s| hash.emote(s).images.images[0].as_ref().unwrap().url.clone();
        assert!(url(Style::Apple).contains("/apple/64/0023-fe0f-20e3.png"));
        assert!(url(Style::Facebook).contains("/twitter/64/"));
        assert_eq!(Style::from_name("google"), Some(Style::Google));
    }
}
