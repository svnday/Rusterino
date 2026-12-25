//! Custom commands and moderation buttons. Both are command text, and
//! Moltorino has commands of its own and understands some differently.

use std::sync::LazyLock;

use chatterino_core::commands::Command;
use chatterino_settings::keys;
use regex::Regex;
use serde_json::{Value, json};

use super::quoted;
use super::source::{Entry, Source, as_list};
use super::themes::MOLTORINO_THEME;

/// Built-in commands only Moltorino has. Twitch doesn't know them either, so
/// here they would end up in chat as text.
const ONLY_IN_MOLTORINO: &[&str] = &[
    "/blockterm",
    "/bot",
    "/chatwarnings",
    "/crossban",
    "/crossunban",
    "/editor",
    "/gif",
    "/gigantify",
    "/leadmod",
    "/modlogs",
    "/namehistory",
    "/nuke",
    "/pyramid",
    "/raidsend",
    "/redeem",
    "/rewardrequests",
    "/saytranslate",
    "/selfbot",
    "/spam",
    "/tl",
    "/translate",
    "/translateto",
    "/unbanrequests",
    "/unblockterm",
    "/uneditor",
    "/unleadmod",
    "/vanity",
];

/// Built-in commands Chatterino has too and that aren't here either, like
/// those that start with `/debug-`.
const NOT_HERE: [&str; 4] = [
    "/c2-set-logging-rules",
    "/c2-theme-autoreload",
    "/test-chatters",
    "/unstable-set-user-color",
];

/// Moltorino's second names for commands.
const RENAMED: [(&str, &str); 3] = [
    ("/hideuser", "/hide"),
    ("/unhideuser", "/unhide"),
    ("/raidcancel", "/unraid"),
];

/// Moltorino's longest pin that isn't forever, in seconds.
const LONGEST_PIN: u64 = 30 * 60;

/// Where a command's text is run from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    /// Typed in chat, or a hotkey.
    Typed,
    /// A button on a message.
    Button,
}

/// Turns command text into what does the same here.
pub(super) struct Converter {
    /// The commands are meant for Moltorino. In another Chatterino their
    /// text means what it does here.
    moltorino: bool,
    /// How long Moltorino pins when that isn't said; `None` is forever.
    pin_time: Option<u64>,
    /// The names of the user's own commands that come over.
    custom: Vec<String>,
    /// The names of those that don't. Here such a name would be sent to the
    /// chat as text.
    missing: Vec<String>,
}

/// Whether `text` runs one of the commands `names`, which can have spaces.
fn runs(names: &[String], text: &str) -> bool {
    names.iter().any(|name| {
        let rest = text.strip_prefix(name.as_str());
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

/// A message's ID at the start of what comes after `/pin`.
static MESSAGE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\{msg[.-]id\}").expect("valid regex"));

/// Whether something in `source` only makes sense in Moltorino: its choice
/// of a theme, or a command it alone has. Its own settings can be missing.
/// This only says how the commands are meant: another Chatterino may have
/// used the same folder, so the rest doesn't go by it.
fn has_moltorino_commands(source: &Source) -> bool {
    let file = source.file(crate::commands::FILE_NAME);
    let custom = || as_list(file.get("commands")).iter().map(Entry);
    let names: Vec<String> = custom()
        .map(|command| command.text("name").trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect();
    let buttons = source.list(keys::MODERATION_ACTIONS).iter().map(Entry);
    let mut texts = custom()
        .map(|command| command.text("func").trim())
        .chain(buttons.map(|button| button.text("pattern").trim()));
    source.text(MOLTORINO_THEME).is_some()
        || texts.any(|text| {
            let (command, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
            let only_there = ONLY_IN_MOLTORINO.contains(&command)
                || RENAMED.iter().any(|(old, _)| *old == command)
                || command == "/pin" && MESSAGE_ID.is_match(rest.trim());
            only_there && !runs(&names, text)
        })
}

/// Whether `text` has a placeholder that only Moltorino fills in. Here it
/// would be sent to the chat as it is.
fn has_unknown(text: &str) -> bool {
    static UNKNOWN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\{(user\.(display_name|id|last_message\.(id|text))|time)(;[^}]*)?\}")
            .expect("valid regex")
    });
    UNKNOWN.is_match(text)
}

impl Converter {
    pub fn new(source: &Source) -> Self {
        let mut converter = Self {
            moltorino: source.is_moltorino() || has_moltorino_commands(source),
            pin_time: source
                .get("/moltorino/pinnedMessages/defaultDuration")
                .and_then(Value::as_u64)
                .filter(|secs| (1..=LONGEST_PIN).contains(secs)),
            custom: Vec::new(),
            missing: Vec::new(),
        };
        let (commands, _) = converter.commands(source);
        converter.custom = commands.into_iter().map(|command| command.name).collect();
        let file = source.file(crate::commands::FILE_NAME);
        let names = as_list(file.get("commands")).iter();
        let names = names.map(|command| Entry(command).text("name").trim());
        converter.missing = names
            .filter(|name| !name.is_empty() && !converter.custom.iter().any(|c| c == name))
            .map(str::to_owned)
            .collect();
        converter
    }

    /// The text for a hotkey that runs a command.
    pub fn typed(&self, text: &str) -> Option<String> {
        self.used(text, Use::Typed)
    }

    fn button(&self, text: &str) -> Option<String> {
        self.used(text, Use::Button)
    }

    fn used(&self, text: &str, used: Use) -> Option<String> {
        let text = text.trim();
        let first = text.split_whitespace().next()?;
        // `/pin` on a button is Moltorino's own in any case.
        if self.moltorino && used == Use::Button && first == "/pin" {
            return self.convert(text, used);
        }
        if runs(&self.missing, text) || has_unknown(text) {
            return None;
        }
        if runs(&self.custom, text) {
            return Some(text.to_owned());
        }
        self.convert(text, used)
    }

    /// `None` for a text that does something else here, or nothing.
    fn convert(&self, text: &str, used: Use) -> Option<String> {
        if has_unknown(text) {
            return None;
        }
        let text = text.trim();
        let (command, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        let unknown = ONLY_IN_MOLTORINO.contains(&command) || NOT_HERE.contains(&command);
        if unknown || command.starts_with("/debug-") {
            return None;
        }
        if let Some((_, name)) = RENAMED.iter().find(|(old, _)| *old == command) {
            return Some(format!("{name} {rest}").trim_end().to_owned());
        }
        let here = match command {
            "/pin" => self.pin(rest, used),
            // Opens a dialog in Moltorino.
            "/poll" | "/prediction" if rest.is_empty() => None,
            "/completeprediction" if !rest.is_empty() && !rest.starts_with('-') => {
                if rest.bytes().all(|b| b.is_ascii_digit()) {
                    Some(format!("{command} --index {rest}"))
                } else {
                    // A number or a name; which one, only the user knows.
                    (!rest.contains(['{', '"'])).then(|| format!("{command} --choice \"{rest}\""))
                }
            }
            _ => Some(text.to_owned()),
        };
        here.or_else(|| (!self.moltorino).then(|| text.to_owned()))
    }

    /// `/pin`, which takes a message's ID in Moltorino. Here that text would
    /// be sent to the chat and pinned.
    fn pin(&self, rest: &str, used: Use) -> Option<String> {
        if rest.starts_with('-') {
            return Some(format!("/pin {rest}"));
        }
        let time = match MESSAGE_ID.find(rest) {
            Some(id) => rest[id.end()..].trim(),
            // On a button it's about the button's message.
            None if used == Use::Button && (self.moltorino || !rest.is_empty()) => rest,
            // Shows the pinned message here, and how to use it there.
            None if rest.is_empty() => return Some("/pin".to_owned()),
            None => return None,
        };
        let time = if time.is_empty() {
            self.pin_time.map(|secs| secs.to_string())
        } else {
            Some(pin_time(time)?)
        };
        let time = time.map(|time| format!(" --duration {time}"));
        Some(format!("/pin --id {{msg.id}}{}", time.unwrap_or_default()))
    }

    /// The custom commands, and those that can't come over.
    pub fn commands(&self, source: &Source) -> (Vec<Command>, Vec<String>) {
        let (mut commands, mut left_out) = (Vec::<Command>::new(), Vec::new());
        let file = source.file(crate::commands::FILE_NAME);
        for value in as_list(file.get("commands")) {
            let entry = Entry(value);
            let name = entry.text("name").trim();
            let func = entry.text("func");
            if name.is_empty() || func.is_empty() || commands.iter().any(|c| c.name == name) {
                continue;
            }
            match self.convert(func, Use::Typed) {
                Some(func) => commands.push(Command {
                    show_in_msg_context_menu: entry.flag("showInMsgContextMenu").unwrap_or(false),
                    ..Command::new(name, &func)
                }),
                None => left_out.push(format!("the command {}", quoted(name))),
            }
        }
        (commands, left_out)
    }

    /// The moderation buttons, and those that can't come over.
    pub fn buttons(&self, source: &Source) -> (Vec<Value>, Vec<String>) {
        let (mut buttons, mut left_out) = (Vec::new(), Vec::new());
        for value in source.list(keys::MODERATION_ACTIONS) {
            let entry = Entry(value);
            let pattern = entry.text("pattern").trim();
            if pattern.is_empty() {
                continue;
            }
            match self.button(pattern) {
                Some(pattern) => {
                    buttons.push(json!({ "pattern": pattern, "icon": entry.text("icon") }));
                }
                None => left_out.push(format!("the moderation button {}", quoted(pattern))),
            }
        }
        (buttons, left_out)
    }
}

/// How long to pin, as Rusterino's `--duration` takes it. `None` when the
/// text isn't a time.
fn pin_time(text: &str) -> Option<String> {
    let text = text.to_lowercase();
    if matches!(text.as_str(), "indefinite" | "forever" | "permanent") {
        return Some("until-end".to_owned());
    }
    let unit = text.trim_start_matches(|c: char| c.is_ascii_digit());
    let amount = &text[..text.len() - unit.len()];
    if amount.is_empty() {
        return None;
    }
    let unit = match unit.trim() {
        "" | "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        _ => return None,
    };
    let secs = amount.parse().unwrap_or(u64::MAX).saturating_mul(unit);
    Some(if (1..=LONGEST_PIN).contains(&secs) {
        secs.to_string()
    } else {
        "until-end".to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converter() -> Converter {
        Converter {
            moltorino: true,
            pin_time: None,
            custom: vec!["/mine".to_owned(), "/pin".to_owned(), "so true".to_owned()],
            missing: vec!["go".to_owned(), "/ban2".to_owned()],
        }
    }

    #[test]
    fn pins_the_message_instead_of_its_id() {
        let c = converter();
        for (button, here) in [
            ("/pin", Some("/pin --id {msg.id}")),
            ("/pin {msg.id}", Some("/pin --id {msg.id}")),
            ("/pin {msg-id}", Some("/pin --id {msg.id}")),
            ("/pin 10m", Some("/pin --id {msg.id} --duration 600")),
            (
                "/pin {msg.id} 1 hour",
                Some("/pin --id {msg.id} --duration until-end"),
            ),
            (
                "/pin forever",
                Some("/pin --id {msg.id} --duration until-end"),
            ),
            ("/pin --id {msg.id}", Some("/pin --id {msg.id}")),
            ("/pin @{user.name}", None),
            ("/pin be nice", None),
        ] {
            assert_eq!(c.button(button).as_deref(), here, "{button}");
        }
        assert_eq!(
            c.convert("/pin {msg.id} 30", Use::Typed).as_deref(),
            Some("/pin --id {msg.id} --duration 30")
        );
        assert_eq!(c.convert("/pin", Use::Typed).as_deref(), Some("/pin"));
        assert_eq!(c.convert("/pin {1+}", Use::Typed), None);
        let c = Converter {
            pin_time: Some(300),
            ..converter()
        };
        assert_eq!(
            c.button("/pin").as_deref(),
            Some("/pin --id {msg.id} --duration 300")
        );
    }

    #[test]
    fn other_commands() {
        let c = converter();
        for (text, here) in [
            ("/ban {user.name}", Some("/ban {user.name}")),
            ("hello {1+}  there", Some("hello {1+}  there")),
            ("/raidcancel", Some("/unraid")),
            ("/hideuser {user.name}", Some("/hide {user.name}")),
            (
                "/completeprediction 2",
                Some("/completeprediction --index 2"),
            ),
            (
                "/completeprediction so true",
                Some("/completeprediction --choice \"so true\""),
            ),
            ("/completeprediction {1}", None),
            ("/poll", None),
            ("/nuke {msg.text} 10m", None),
            ("/ban id:{user.id}", None),
            ("/me {time;now}", None),
            ("/mine {msg.id}", Some("/mine {msg.id}")),
            ("/mine {user.id}", None),
            ("/mine {user.display_name}", None),
            ("so true {user.name}", Some("so true {user.name}")),
            // A command that doesn't come over.
            ("go {user.name}", None),
            ("go", None),
            ("/ban2", None),
            ("good one", Some("good one")),
        ] {
            assert_eq!(c.button(text).as_deref(), here, "{text}");
        }
    }

    #[test]
    fn the_ones_left_out_are_not_here() {
        let mut commands = crate::commands::Commands::default();
        crate::commands::register_builtins(&mut commands);
        for name in ONLY_IN_MOLTORINO.iter().chain(&NOT_HERE) {
            assert!(
                !commands.builtin_names().iter().any(|n| n == name),
                "{name}"
            );
        }
        for (old, new) in RENAMED {
            let has = |name: &str| commands.builtin_names().iter().any(|n| n == name);
            assert!(!has(old) && has(new), "{old}");
        }
    }
}
