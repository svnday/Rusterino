//! Message text. Kick writes its own emotes inline as `[emote:<id>:<name>]`,
//! and they may touch the text around them.

/// A piece of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment<'a> {
    Text(&'a str),
    Emote { id: u64, name: &'a str },
}

const OPEN: &str = "[emote:";

/// Splits message text into emotes and the text between them. Anything
/// that only looks like an emote stays text.
pub fn segments(content: &str) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    // Where the text not yet pushed starts, and where to look next.
    let (mut text, mut at) = (0, 0);
    while let Some(found) = content[at..].find(OPEN) {
        let start = at + found;
        match emote_at(&content[start..]) {
            Some((id, name, len)) => {
                if text < start {
                    out.push(Segment::Text(&content[text..start]));
                }
                out.push(Segment::Emote { id, name });
                text = start + len;
                at = text;
            }
            None => at = start + OPEN.len(),
        }
    }
    if text < content.len() {
        out.push(Segment::Text(&content[text..]));
    }
    out
}

/// The emote `text` starts with, and its length.
fn emote_at(text: &str) -> Option<(u64, &str, usize)> {
    let inner = text.strip_prefix(OPEN)?;
    let end = inner.find(']')?;
    let (id, name) = inner[..end].split_once(':')?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if name.contains(|c: char| c == '[' || c.is_whitespace()) {
        return None;
    }
    Some((id.parse().ok()?, name, OPEN.len() + end + 1))
}

/// The text with emotes as their names, for copying, searching and
/// notifications. An emote is always a word of its own, so that it doesn't
/// hide the word it touches from highlights and ignores.
pub fn plain_text(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut after_emote = false;
    for segment in segments(content) {
        let (text, is_emote) = match segment {
            Segment::Text(text) => (text, false),
            Segment::Emote { name, .. } => (name, true),
        };
        let apart = out.ends_with(char::is_whitespace) || text.starts_with(char::is_whitespace);
        if (is_emote || after_emote) && !out.is_empty() && !apart {
            out.push(' ');
        }
        out.push_str(text);
        after_emote = is_emote;
    }
    out
}

/// How to write an emote in a message to send. Kick refuses the message
/// if `name` isn't the emote's exact name.
pub fn emote_code(id: u64, name: &str) -> String {
    format!("{OPEN}{id}:{name}]")
}

/// An emote's image. Kick only has one size.
pub fn emote_url(id: u64) -> String {
    format!("https://files.kick.com/emotes/{id}/fullsize")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_emotes_from_text() {
        assert_eq!(segments(""), []);
        assert_eq!(segments("hi there"), [Segment::Text("hi there")]);
        assert_eq!(
            segments("a[emote:37226:KEKW][emote:1:x] ü"),
            [
                Segment::Text("a"),
                Segment::Emote {
                    id: 37226,
                    name: "KEKW"
                },
                Segment::Emote { id: 1, name: "x" },
                Segment::Text(" ü"),
            ]
        );
    }

    #[test]
    fn lookalikes_stay_text() {
        for text in [
            "[emote:",
            "[emote:12",
            "[emote:12]",
            "[emote::name]",
            "[emote:+1:name]",
            "[emote:12:two words]",
            "[emote:99999999999999999999999:big]",
        ] {
            assert_eq!(segments(text), [Segment::Text(text)], "{text}");
        }
        // A broken one right before a real one.
        assert_eq!(
            segments("[emote:[emote:5:ok]"),
            [
                Segment::Text("[emote:"),
                Segment::Emote { id: 5, name: "ok" }
            ]
        );
    }

    #[test]
    fn plain_text_uses_names() {
        assert_eq!(plain_text("gg [emote:37226:KEKW] !"), "gg KEKW !");
        assert_eq!(
            plain_text("xqc[emote:1:KEKW][emote:1:KEKW]look"),
            "xqc KEKW KEKW look"
        );
        assert_eq!(plain_text(&emote_code(5, "ok")), "ok");
    }
}
