//! Converts Chatty highlight rules (`regi:`, `w:`, `config:any`, ...) into
//! regular expressions Rusterino can use as message highlights.
//!
//! Ported from Moltorino's `ChattyHighlightImport.cpp`. Rules that limit a
//! match to channels (`chan:`) are reported as skipped: highlights here have
//! no channel scope.

use std::collections::HashSet;

use fancy_regex::{Regex, escape};

/// Largest import, in bytes.
pub const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;
const MAX_RULES: usize = 10_000;
const MAX_ISSUES: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub line: usize,
    pub reason: String,
    pub source: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ImportResult {
    pub regexes: Vec<String>,
    pub issues: Vec<Issue>,
    pub exact: usize,
    pub adjusted: usize,
    pub duplicates: usize,
    pub invalid: usize,
    pub unsupported: usize,
}

#[derive(Clone, Copy)]
enum Kind {
    Regex,
    RegexInsensitive,
    RegexWords,
    RegexWordsInsensitive,
    RegexMessage,
    RegexMessageInsensitive,
    LiteralWords,
    LiteralWordsSensitive,
    Literal,
    LiteralSensitive,
    LiteralStart,
    LiteralStartWord,
}

/// Longest prefix first, each also with a `msg` prefix.
const PREFIXES: &[(&str, Kind)] = &[
    ("regmi:", Kind::RegexMessageInsensitive),
    ("regwi:", Kind::RegexWordsInsensitive),
    ("startw:", Kind::LiteralStartWord),
    ("regm:", Kind::RegexMessage),
    ("regw:", Kind::RegexWords),
    ("regi:", Kind::RegexInsensitive),
    ("wcs:", Kind::LiteralWordsSensitive),
    ("start:", Kind::LiteralStart),
    ("text:", Kind::Literal),
    ("re*:", Kind::Regex),
    ("reg:", Kind::Regex),
    ("re:", Kind::RegexMessage),
    ("cs:", Kind::LiteralSensitive),
    ("w:", Kind::LiteralWords),
];

fn find_prefix(line: &str) -> Option<(Kind, &str)> {
    let mut best: Option<(usize, Kind, &str)> = None;
    for (p, kind) in PREFIXES {
        for skip in [0, 3] {
            let rest = if skip == 0 {
                line.strip_prefix(p)
            } else {
                line.strip_prefix("msg").and_then(|l| l.strip_prefix(p))
            };
            if let Some(rest) = rest {
                let len = p.len() + skip;
                if best.is_none_or(|(l, ..)| len > l) {
                    best = Some((len, *kind, rest));
                }
            }
        }
    }
    best.map(|(_, k, rest)| (k, rest))
}

/// The first whitespace-separated token, honouring quotes and `\` escapes,
/// and what follows it.
fn take_token(input: &str) -> (String, &str) {
    let mut token = String::new();
    let (mut quoted, mut escaped) = (false, false);
    let mut end = input.len();
    for (i, c) in input.char_indices() {
        if escaped {
            token.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if !quoted && c.is_whitespace() {
            end = i;
            break;
        } else {
            token.push(c);
        }
    }
    (token, input[end..].trim_start())
}

fn convert(kind: Kind, payload: &str) -> String {
    let lit = escape(payload);
    match kind {
        Kind::Regex => payload.to_owned(),
        Kind::RegexInsensitive => format!("(?i:{payload})"),
        Kind::RegexWords => format!("\\b(?:{payload})\\b"),
        Kind::RegexWordsInsensitive => format!("(?i:\\b(?:{payload})\\b)"),
        Kind::RegexMessage => format!("^(?:{payload})$"),
        Kind::RegexMessageInsensitive => format!("(?i:^(?:{payload})$)"),
        Kind::LiteralWords => format!("(?i:\\b(?:{lit})\\b)"),
        Kind::LiteralWordsSensitive => format!("\\b(?:{lit})\\b"),
        Kind::LiteralSensitive => lit.into_owned(),
        Kind::LiteralStart => format!("(?i:^(?:{lit}))"),
        Kind::LiteralStartWord => format!("(?i:^(?:{lit})\\b)"),
        Kind::Literal => format!("(?i:{lit})"),
    }
}

/// Java regex features whose meaning differs here.
fn java_issue(pattern: &str) -> Option<&'static str> {
    if pattern.contains("&&") && pattern.contains('[') {
        return Some("Java character class intersections are not portable");
    }
    if pattern.contains("\\p{java") || pattern.contains("\\p{Is") || pattern.contains("\\p{In") {
        return Some("this Java Unicode property name is not portable");
    }
    if pattern.contains("\\b{g}") {
        return Some("Java grapheme boundary syntax is not supported");
    }
    None
}

const UNSUPPORTED_PREFIXES: &[&str] = &[
    "cat",
    "user",
    "reuser",
    "status",
    "msgs",
    "mreq",
    "mlimit",
    "mtime",
    "mtype",
    "mystatus",
    "chanCat",
    "chanCat2",
    "color",
    "bgcolor",
    "replacement",
    "if",
    "blacklist",
    "preset",
    "to",
    "n",
    "ncat",
    "tag",
    "badge",
    "cc",
    "cc2",
];

fn unsupported_prefix(token: &str) -> Option<&str> {
    let name = token.split(':').next()?;
    let name = name.trim_start_matches(['!', '+']);
    UNSUPPORTED_PREFIXES.contains(&name).then_some(name)
}

/// Whether `text` looks like Chatty highlight rules.
pub fn looks_like_chatty(text: &str) -> bool {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .any(|l| {
            find_prefix(l).is_some()
                || ["config:", "chan:", "!chan:", "+reg"]
                    .iter()
                    .any(|p| l.starts_with(p))
        })
}

/// Converts `text`, one rule per line.
pub fn import(text: &str) -> ImportResult {
    let mut result = ImportResult::default();
    let issue = |r: &mut ImportResult, line: usize, reason: String, source: &str, invalid| {
        if invalid {
            r.invalid += 1;
        } else {
            r.unsupported += 1;
        }
        if r.issues.len() < MAX_ISSUES {
            r.issues.push(Issue {
                line,
                reason,
                source: source.chars().take(240).collect(),
            });
        }
    };
    if text.len() > MAX_SOURCE_BYTES {
        issue(
            &mut result,
            0,
            "This text is too large to import.".into(),
            "",
            false,
        );
        return result;
    }
    let mut seen = HashSet::new();
    let mut analyzed = 0;
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let original = raw.trim().trim_start_matches('\u{feff}').trim();
        if original.is_empty() {
            continue;
        }
        if analyzed >= MAX_RULES {
            result = ImportResult::default();
            issue(
                &mut result,
                line_no,
                format!("Import up to {MAX_RULES} rules at a time."),
                "",
                false,
            );
            return result;
        }
        analyzed += 1;

        let mut line = original;
        let mut adjusted = false;
        let mut has_channels = false;
        let mut problem: Option<String> = None;
        let mut converted: Option<(Kind, String)> = None;
        while !line.is_empty() {
            if let Some((kind, payload)) = find_prefix(line) {
                converted = Some((kind, payload.to_owned()));
                break;
            }
            if line.starts_with(['+', '!']) {
                problem = Some("additional or negative match conditions".into());
                break;
            }
            let (token, rest) = take_token(line);
            if let Some(values) = token.strip_prefix("config:") {
                for value in values.split(',').filter(|v| !v.is_empty()) {
                    match value {
                        "!s" => {}
                        "any" => adjusted = true,
                        "s" => problem = Some("Chatty substitute processing is enabled".into()),
                        other => problem = Some(format!("unsupported config option: {other}")),
                    }
                    if problem.is_some() {
                        break;
                    }
                }
                if problem.is_some() {
                    break;
                }
                line = rest;
                continue;
            }
            if token.starts_with("chan:") {
                has_channels = true;
                problem = Some("channel-limited rules are not supported".into());
                break;
            }
            if token.contains(':')
                && let Some(name) = unsupported_prefix(&token)
            {
                problem = Some(format!("unsupported Chatty prefix: {name}"));
                break;
            }
            converted = Some((Kind::Literal, line.to_owned()));
            break;
        }
        let _ = has_channels;
        let Some((kind, payload)) = converted.filter(|(_, p)| !p.is_empty()) else {
            let reason = problem.unwrap_or_else(|| "missing message match".into());
            issue(&mut result, line_no, reason, original, false);
            continue;
        };
        let regex = convert(kind, &payload);
        if let Some(why) = java_issue(&regex) {
            issue(&mut result, line_no, why.into(), original, false);
            continue;
        }
        if let Err(e) = Regex::new(&regex) {
            issue(
                &mut result,
                line_no,
                format!("invalid converted regex: {e}"),
                original,
                true,
            );
            continue;
        }
        if !seen.insert(regex.clone()) {
            result.duplicates += 1;
            continue;
        }
        result.regexes.push(regex);
        if adjusted {
            result.adjusted += 1;
        } else {
            result.exact += 1;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_common_rules() {
        let r =
            import("regi:foo\\s+bar\nw:hello.world\nconfig:any,!s regw:test\n\nregi:foo\\s+bar\n");
        assert_eq!(
            r.regexes,
            vec![
                "(?i:foo\\s+bar)".to_owned(),
                "(?i:\\b(?:hello\\.world)\\b)".to_owned(),
                "\\b(?:test)\\b".to_owned(),
            ]
        );
        assert_eq!((r.exact, r.adjusted, r.duplicates), (2, 1, 1));
    }

    #[test]
    fn skips_unsupported_and_invalid() {
        let r = import("chan:somechannel regi:x\ncolor:red foo\nreg:(unclosed\nplain text\n");
        assert_eq!(r.unsupported, 2);
        assert_eq!(r.invalid, 1);
        assert_eq!(r.regexes, vec!["(?i:plain text)".to_owned()]);
        assert!(r.issues.iter().any(|i| i.line == 1));
    }

    #[test]
    fn detects_chatty_syntax() {
        assert!(looks_like_chatty("config:any regi:x"));
        assert!(!looks_like_chatty("just some words"));
    }
}
