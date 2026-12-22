//! Custom commands and command dispatch.
//!
//! Ported from `controllers/commands/Command.cpp`,
//! `controllers/commands/CommandController.cpp` and
//! `TwitchChannel.cpp` (`isUnknownCommand`).
//!
//! The controller only decides *what* runs. Built-in commands are registered
//! by the app as values of any `Copy` type (usually a function pointer), and
//! the app calls them, because they need the app's state.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::platform::split_key;

/// A user-defined command from the Commands settings page, stored in
/// `commands.json` like Chatterino does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub func: String,
    #[serde(rename = "showInMsgContextMenu", default)]
    pub show_in_msg_context_menu: bool,
}

impl Command {
    /// Builds a command from `"<name> <func>"` text, like `Command(QString)`.
    pub fn parse(text: &str) -> Self {
        match text.find(' ') {
            None => Self {
                name: text.to_owned(),
                ..Self::default()
            },
            Some(i) => Self {
                name: text[..i].trim().to_owned(),
                func: text[i + 1..].trim().to_owned(),
                show_in_msg_context_menu: false,
            },
        }
    }

    pub fn new(name: &str, func: &str) -> Self {
        Self {
            name: name.trim().to_owned(),
            func: func.trim().to_owned(),
            show_in_msg_context_menu: false,
        }
    }
}

/// The layout of Chatterino's `commands.json`: `{"commands": [...]}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CommandsFile {
    #[serde(default)]
    pub commands: Vec<Command>,
}

/// What a command's `{variables}` can refer to. Mirrors the lookups in
/// `COMMAND_VARS` in `CommandController.cpp`.
#[derive(Debug, Clone, Default)]
pub struct CommandEnv {
    /// The key ([`crate::platform`]) of the channel the command runs in
    /// (`{channel.name}`, `{channel}`).
    pub channel_name: String,
    /// The Twitch room ID (`{channel.id}`); `None` outside Twitch channels.
    pub channel_id: Option<String>,
    /// Stream game and title, only while the channel is live
    /// (`{stream.game}`, `{stream.title}`).
    pub stream_game: Option<String>,
    pub stream_title: Option<String>,
    /// The logged-in user (`{my.id}`, `{my.name}`). Empty when anonymous.
    pub my_id: String,
    pub my_name: String,
    /// The message a command was run on, e.g. from the message context menu
    /// (`{user.name}`, `{msg.id}`, `{msg.text}`).
    pub message: Option<MessageVars>,
}

#[derive(Debug, Clone, Default)]
pub struct MessageVars {
    pub login_name: String,
    pub id: String,
    pub text: String,
}

impl CommandEnv {
    /// `for_app` is whether the app's own commands get to read it: they have
    /// to know which site a channel is on, as someone else can have its name
    /// on Twitch. In chat it is only a name.
    fn variable(&self, name: &str, alt: &str, for_app: bool) -> Option<String> {
        let or_alt = |v: &str| {
            if v.is_empty() {
                alt.to_owned()
            } else {
                v.to_owned()
            }
        };
        let msg = |f: fn(&MessageVars) -> &str| match &self.message {
            Some(m) => or_alt(f(m)),
            None => alt.to_owned(),
        };
        Some(match name {
            // {channel} is deprecated in favor of {channel.name}.
            "channel.name" | "channel" if for_app => self.channel_name.clone(),
            "channel.name" | "channel" => split_key(&self.channel_name).1.to_owned(),
            "channel.id" => self.channel_id.clone().unwrap_or_else(|| alt.to_owned()),
            "stream.game" => self.stream_game.clone().unwrap_or_else(|| alt.to_owned()),
            "stream.title" => self.stream_title.clone().unwrap_or_else(|| alt.to_owned()),
            "my.id" => or_alt(&self.my_id),
            "my.name" => or_alt(&self.my_name),
            // {user}, {msg-id} and {message} are deprecated spellings.
            "user.name" | "user" => msg(|m| &m.login_name),
            "msg.id" | "msg-id" => msg(|m| &m.id),
            "msg.text" | "message" => msg(|m| &m.text),
            // Only meaningful in mod buttons; plain commands get the alt text.
            "input.text" | "element.copytext" => alt.to_owned(),
            _ => return None,
        })
    }
}

static PARSE_COMMAND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^{])(?:\{\{)*\{(\d+\+?|([a-zA-Z.-]+))(;(.+?))?\}").expect("valid regex")
});

/// Fills in a custom command's `{1}`, `{1+}`, `{name;alt}` placeholders,
/// exactly like `CommandController::execCustomCommand`: `{n}` is the n-th
/// word, `{n+}` that word and all after it, `{var}` a variable from `env`
/// or `context`, and `;alt` the text used when the value is missing.
/// Unknown variables are left as they are, and `{{` becomes `{`.
pub fn exec_custom_command(
    words: &[String],
    command: &Command,
    env: &CommandEnv,
    context: &HashMap<String, String>,
) -> String {
    let func = command.func.as_str();
    let for_app = is_command(func);
    let mut result = String::new();
    let mut last_capture_end = 0;
    let mut match_offset = 0;

    while let Some(caps) = PARSE_COMMAND.captures_at(func, match_offset) {
        let whole = caps.get(0).expect("group 0");
        // The C++ code copies up to and including the first matched
        // character (the one before the `{`, or the `{` itself at the start).
        let first_char_len = func[whole.start()..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
        result.push_str(&func[last_capture_end..whole.start() + first_char_len]);

        last_capture_end = whole.end();
        // The closing `}` may be the character before the next placeholder.
        match_offset = last_capture_end - 1;

        let placeholder = &caps[1];
        let alt = caps.get(4).map_or("", |m| m.as_str());
        let plus = placeholder.ends_with('+');
        let word_index = placeholder
            .replace('+', "")
            .parse::<usize>()
            .ok()
            .filter(|i| *i != 0);

        let Some(word_index) = word_index else {
            let var_name = caps.get(2).map_or("", |m| m.as_str());
            if let Some(value) = context.get(var_name) {
                result.push_str(if value.is_empty() { alt } else { value });
                continue;
            }
            if let Some(value) = env.variable(var_name, alt, for_app) {
                result.push_str(&value);
                continue;
            }
            result.push('{');
            result.push_str(placeholder);
            result.push_str(caps.get(3).map_or("", |m| m.as_str()));
            result.push('}');
            continue;
        };

        if words.len() <= word_index {
            result.push_str(alt);
        } else if plus {
            result.push_str(&words[word_index..].join(" "));
        } else {
            result.push_str(&words[word_index]);
        }
    }

    result.push_str(&func[last_capture_end..]);
    if let Some(rest) = result.strip_prefix('{') {
        result = rest.to_owned();
    }
    result.replace("{{", "{")
}

/// What [`CommandController::exec_command`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Execution<F> {
    /// Send this text as a chat message (it may be empty).
    Send(String),
    /// Run this built-in command with these words; the command returns the
    /// text to send, usually empty.
    Builtin { command: F, words: Vec<String> },
    /// Run the plugin command `words[0]`, which answers like a built-in.
    Plugin { words: Vec<String> },
}

/// Ported from `CommandController`: holds the user's custom commands and
/// the registered built-ins, and resolves what typed text should do.
#[derive(Debug, Clone)]
pub struct CommandController<F> {
    items: Vec<Command>,
    /// First command for each name; later duplicates are ignored.
    user_commands: HashMap<String, Command>,
    /// Most spaces in any custom command's name, for multi-word triggers.
    max_spaces: usize,
    builtins: HashMap<String, F>,
    /// Built-in names in registration order, for tab completion.
    builtin_names: Vec<String>,
    /// Commands of plugins (`pluginCommands_`), in registration order.
    plugin_commands: Vec<String>,
}

impl<F> Default for CommandController<F> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            user_commands: HashMap::new(),
            max_spaces: 0,
            builtins: HashMap::new(),
            builtin_names: Vec::new(),
            plugin_commands: Vec::new(),
        }
    }
}

impl<F: Copy> CommandController<F> {
    /// Registers a built-in command such as `/clearmessages`.
    ///
    /// # Panics
    /// If the name is already registered, like the C++ assert.
    pub fn register(&mut self, name: &str, command: F) {
        assert!(
            !self.builtins.contains_key(name),
            "command {name} registered twice"
        );
        self.builtins.insert(name.to_owned(), command);
        self.builtin_names.push(name.to_owned());
    }

    /// `registerPluginCommand`: `false` if a built-in or another plugin has
    /// the name. A custom command of the same name doesn't matter here, it
    /// is tried first when the command is used.
    pub fn register_plugin_command(&mut self, name: &str) -> bool {
        if self.builtins.contains_key(name) || self.is_plugin_command(name) {
            return false;
        }
        self.plugin_commands.push(name.to_owned());
        true
    }

    /// `unregisterPluginCommand`: `false` if no plugin has the name.
    pub fn unregister_plugin_command(&mut self, name: &str) -> bool {
        let before = self.plugin_commands.len();
        self.plugin_commands.retain(|command| command != name);
        self.plugin_commands.len() != before
    }

    /// `pluginCommands`, in registration order.
    pub fn plugin_commands(&self) -> &[String] {
        &self.plugin_commands
    }

    fn is_plugin_command(&self, name: &str) -> bool {
        self.plugin_commands.iter().any(|command| command == name)
    }

    /// Replaces the custom commands (from `commands.json` or the settings).
    pub fn set_custom_commands(&mut self, items: Vec<Command>) {
        self.user_commands.clear();
        for command in &items {
            self.user_commands
                .entry(command.name.clone())
                .or_insert_with(|| command.clone());
        }
        self.max_spaces = items
            .iter()
            .map(|c| c.name.matches(' ').count())
            .max()
            .unwrap_or(0);
        self.items = items;
    }

    pub fn custom_commands(&self) -> &[Command] {
        &self.items
    }

    /// Built-in command names, for completion
    /// (`getDefaultChatterinoCommandList`).
    pub fn builtin_names(&self) -> &[String] {
        &self.builtin_names
    }

    /// Ported from `CommandController::execCommand`. With `dry_run`, built-ins
    /// and plugin commands are not resolved and only the expanded text is returned; the input box
    /// uses that to count characters.
    ///
    /// `:smile:` short codes are replaced first, and again after a custom
    /// command expands.
    pub fn exec_command(&self, text: &str, env: &CommandEnv, dry_run: bool) -> Execution<F> {
        let mut text = crate::emoji::replace_short_codes(text);
        let mut words = split_words(&text);
        let Some(first) = words.first() else {
            return Execution::Send(text);
        };
        let mut command_name = first.clone();

        if let Some(command) = self.user_commands.get(&command_name) {
            text = crate::emoji::replace_short_codes(&exec_custom_command(
                &words,
                command,
                env,
                &HashMap::new(),
            ));
            words = split_words(&text);
            match words.first() {
                Some(first) => command_name = first.clone(),
                None => return Execution::Send(text),
            }
        }

        if !dry_run && let Some(command) = self.builtins.get(&command_name) {
            return Execution::Builtin {
                command: *command,
                words,
            };
        }
        if !dry_run && self.is_plugin_command(&command_name) {
            return Execution::Plugin { words };
        }

        let max_spaces = self.max_spaces.min(words.len() - 1);
        for word in words.iter().skip(1).take(max_spaces) {
            command_name.push(' ');
            command_name.push_str(word);
            if let Some(command) = self.user_commands.get(&command_name) {
                return Execution::Send(exec_custom_command(&words, command, env, &HashMap::new()));
            }
        }

        // In the whispers channel C++ answers "Use /w <username> <message>
        // to whisper" here; the app does that when it would send the text.
        Execution::Send(text)
    }

    /// Length of the command trigger at the start of `text`, or 0 if it
    /// doesn't start with a command (`commandTriggerLen`). The input box
    /// uses it to complete arguments rather than the command name.
    pub fn command_trigger_len(&self, text: &str) -> usize {
        let mut trigger_len = 0;
        let mut spaces = 0;
        let mut command_name = String::new();
        for word in text.split(' ') {
            if spaces > self.max_spaces {
                break;
            }
            command_name.push_str(word);
            trigger_len += word.chars().count();
            if self.builtins.contains_key(&command_name)
                || self.is_plugin_command(&command_name)
                || self.user_commands.contains_key(&command_name)
            {
                return trigger_len;
            }
            // Consecutive spaces are ignored.
            if !word.is_empty() {
                command_name.push(' ');
                spaces += 1;
            }
            trigger_len += 1;
        }
        0
    }
}

/// Whether `text` starts like a command: `/ban` or `.ban`, but not `...`.
fn is_command(text: &str) -> bool {
    let text = text.trim_start();
    let dotted = text.strip_prefix('.');
    text.starts_with('/') || dotted.is_some_and(|rest| rest.starts_with(char::is_alphabetic))
}

/// `QString::split(' ', Qt::SkipEmptyParts)`.
fn split_words(text: &str) -> Vec<String> {
    text.split(' ')
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether Twitch would reject `text` as an unknown command when sent over
/// Helix (`isUnknownCommand`): it starts with `/` or `.` followed by
/// something other than whitespace or `me`.
///
/// The C++ regex is `^(?:\.(?!\.|$)|\/)(?!me(?:\s|$)|\s)`, case-insensitive.
pub fn is_unknown_command(text: &str) -> bool {
    let rest = if let Some(rest) = text.strip_prefix('.') {
        if rest.is_empty() || rest.starts_with('.') {
            return false;
        }
        rest
    } else if let Some(rest) = text.strip_prefix('/') {
        rest
    } else {
        return false;
    };
    if rest.starts_with(char::is_whitespace) {
        return false;
    }
    let is_me = rest.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("me"))
        && rest[2..].chars().next().is_none_or(char::is_whitespace);
    !is_me
}

/// Removes a leading `@` and a trailing `,` from a user name
/// (`stripUserName`).
pub fn strip_user_name(name: &str) -> &str {
    let name = name.strip_prefix('@').unwrap_or(name);
    name.strip_suffix(',').unwrap_or(name)
}

/// Removes a leading `@` or `#` and a trailing `,` from a channel name
/// (`stripChannelName`).
pub fn strip_channel_name(name: &str) -> &str {
    let name = name.strip_prefix(['@', '#']).unwrap_or(name);
    name.strip_suffix(',').unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(w: &[&str]) -> Vec<String> {
        w.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn chats_of_other_sites_have_two_names() {
        let env = CommandEnv {
            channel_name: "kick:owner".to_owned(),
            ..CommandEnv::default()
        };
        let run =
            |func: &str| exec_custom_command(&[], &Command::new("/x", func), &env, &HashMap::new());
        // Everyone reads this.
        assert_eq!(run("Welcome to {channel.name}!"), "Welcome to owner!");
        assert_eq!(run("...hi {channel}"), "...hi owner");
        // This must not act on whoever is called that on Twitch.
        for ban in [
            "/ban --channel {channel.name} bob",
            ".ban --channel {channel} bob",
        ] {
            assert!(run(ban).ends_with("ban --channel kick:owner bob"), "{ban}");
        }
    }

    /// The cases from the C++ test `Commands.customCommands`.
    #[test]
    fn custom_command_placeholders() {
        let env = CommandEnv {
            channel_name: "forsen".to_owned(),
            ..CommandEnv::default()
        };
        let ctx = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<HashMap<_, _>>()
        };
        type Case<'a> = (&'a str, HashMap<String, String>, Vec<String>, &'a str);
        let cases: Vec<Case> = vec![
            (
                "simple custom command",
                ctx(&[]),
                words(&["/cmd", "ignored", "words"]),
                "simple custom command",
            ),
            (
                "channel name: {channel.name} {channel.name;xd}",
                ctx(&[]),
                words(&[]),
                "channel name: forsen forsen",
            ),
            ("msg id: {msg.id}", ctx(&[]), words(&[]), "msg id: "),
            (
                "msg id2: {msg.id;lol xd}",
                ctx(&[]),
                words(&[]),
                "msg id2: lol xd",
            ),
            (
                "context: {ctx;123} and {second-ctx;alt}",
                ctx(&[("ctx", "test"), ("second-ctx", "")]),
                words(&[]),
                "context: test and alt",
            ),
            (
                "fallback: {non-existing-var;alt} {0}",
                ctx(&[]),
                words(&["/cmd", "ignored"]),
                "fallback: {non-existing-var;alt} {0}",
            ),
            (
                "one {1} two {2}three {3}",
                ctx(&[]),
                words(&["/cmd", "a", "b"]),
                "one a two bthree ",
            ),
            (
                "{2+} xd {1+} {3} word {4+} 123",
                ctx(&[]),
                words(&["/cmd", "test1", "test2", "test3"]),
                "test2 test3 xd test1 test2 test3 test3 word  123",
            ),
            (
                "{2} literally {{1}",
                ctx(&[]),
                words(&["/cmd", "xd", "test"]),
                "test literally {1}",
            ),
            (
                "{1} and {2;two}",
                ctx(&[]),
                words(&["/cmd", "one"]),
                "one and two",
            ),
            (
                "{1+;test} {2;two} x{3+}y {4+;test 123}",
                ctx(&[]),
                words(&["/cmd", "a", "b"]),
                "a b b xy test 123",
            ),
        ];
        for (i, (func, context, words, expected)) in cases.into_iter().enumerate() {
            let got = exec_custom_command(&words, &Command::new("/cmd", func), &env, &context);
            assert_eq!(got, expected, "case {i}");
        }
    }

    #[test]
    fn placeholders_next_to_multibyte_text() {
        let got = exec_custom_command(
            &words(&["/hi", "forsen"]),
            &Command::new("/hi", "héllo{1} ü{1}"),
            &CommandEnv::default(),
            &HashMap::new(),
        );
        assert_eq!(got, "hélloforsen üforsen");
    }

    #[test]
    fn parses_command_text() {
        let c = Command::parse("/hello  Hello there {1} ");
        assert_eq!(c.name, "/hello");
        assert_eq!(c.func, "Hello there {1}");
        assert_eq!(Command::parse("/x").name, "/x");
    }

    #[test]
    fn reads_chatterino_commands_json() {
        let json = r#"{"commands":[{"name":"/hi","func":"hello {1}","showInMsgContextMenu":true},{"name":"b","func":"c"}]}"#;
        let file: CommandsFile = serde_json::from_str(json).unwrap();
        assert_eq!(file.commands.len(), 2);
        assert!(file.commands[0].show_in_msg_context_menu);
        assert!(!file.commands[1].show_in_msg_context_menu);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum B {
        Copy,
        Me,
    }

    fn controller() -> CommandController<B> {
        let mut c = CommandController::default();
        c.register("/copy", B::Copy);
        c.register("/me2", B::Me);
        c.set_custom_commands(vec![
            Command::new("/hi", "hello {1}"),
            Command::new("/hi", "shadowed"),
            Command::new("/c", "/copy {1+}"),
            Command::new("two words", "matched {2}"),
        ]);
        c
    }

    #[test]
    fn dispatches_commands() {
        let c = controller();
        let env = CommandEnv::default();
        assert_eq!(
            c.exec_command("/hi forsen", &env, false),
            Execution::Send("hello forsen".into())
        );
        assert_eq!(
            c.exec_command("/copy a  b", &env, false),
            Execution::Builtin {
                command: B::Copy,
                words: words(&["/copy", "a", "b"])
            }
        );
        // A custom command can expand to a built-in.
        assert_eq!(
            c.exec_command("/c x y", &env, false),
            Execution::Builtin {
                command: B::Copy,
                words: words(&["/copy", "x", "y"])
            }
        );
        // Dry runs never run built-ins.
        assert_eq!(
            c.exec_command("/c x y", &env, true),
            Execution::Send("/copy x y".into())
        );
        assert_eq!(
            c.exec_command("two words here", &env, false),
            Execution::Send("matched here".into())
        );
        assert_eq!(
            c.exec_command("plain text", &env, false),
            Execution::Send("plain text".into())
        );
        assert_eq!(
            c.exec_command("  ", &env, false),
            Execution::Send("  ".into())
        );
    }

    #[test]
    fn plugin_commands_take_free_names() {
        let mut c = controller();
        let env = CommandEnv::default();
        // Built-in names are taken, and so is a name once registered.
        assert!(!c.register_plugin_command("/copy"));
        assert!(c.register_plugin_command("/words"));
        assert!(!c.register_plugin_command("/words"));
        assert!(c.register_plugin_command("/a"));
        assert_eq!(c.plugin_commands(), ["/words", "/a"]);
        // They aren't listed with the built-ins.
        assert_eq!(c.builtin_names(), ["/copy", "/me2"]);
        assert_eq!(
            c.exec_command("/words a b", &env, false),
            Execution::Plugin {
                words: words(&["/words", "a", "b"])
            }
        );
        assert_eq!(
            c.exec_command("/words a b", &env, true),
            Execution::Send("/words a b".into())
        );
        assert_eq!(c.command_trigger_len("/words a"), 6);

        assert!(!c.unregister_plugin_command("/copy"));
        assert!(c.unregister_plugin_command("/words"));
        assert!(!c.unregister_plugin_command("/words"));
        assert_eq!(c.plugin_commands(), ["/a"]);
        assert_eq!(
            c.exec_command("/words a b", &env, false),
            Execution::Send("/words a b".into())
        );
        assert!(matches!(
            c.exec_command("/copy x", &env, false),
            Execution::Builtin { .. }
        ));
    }

    #[test]
    fn custom_commands_win_over_plugin_commands() {
        let mut c = controller();
        let env = CommandEnv::default();
        assert!(c.register_plugin_command("/both"));
        assert!(c.register_plugin_command("/target"));
        c.set_custom_commands(vec![
            Command::new("/both", "said {1}"),
            Command::new("/short", "/target {1}"),
        ]);
        // Changing the custom commands leaves the plugins' alone.
        assert_eq!(c.plugin_commands(), ["/both", "/target"]);
        assert_eq!(
            c.exec_command("/both x", &env, false),
            Execution::Send("said x".into())
        );
        // One can also stand for a plugin command.
        assert_eq!(
            c.exec_command("/short x", &env, false),
            Execution::Plugin {
                words: words(&["/target", "x"])
            }
        );
    }

    #[test]
    fn measures_command_triggers() {
        let c = controller();
        assert_eq!(c.command_trigger_len("/copy text"), 5);
        assert_eq!(c.command_trigger_len("two words x"), 9);
        assert_eq!(c.command_trigger_len("two  words x"), 10);
        assert_eq!(c.command_trigger_len("nothing here"), 0);
    }

    /// The cases from the C++ test `TwitchChannelDetail_isUnknownCommand`.
    #[test]
    fn detects_unknown_commands() {
        for good in [
            "/me hello",
            ".me hello",
            "/ hello",
            ". hello",
            "/ /hello",
            ". .hello",
            "/ .hello",
            ". /hello",
            ".",
            "/me",
            ".me",
            "..",
            "...",
            "....",
            "",
            "foo",
            "a",
            "!",
            ". .",
            ". ..",
            ".. ..",
            ".. .",
            "/ /",
            "/ .",
            ". /",
            ". ./",
            ".. /",
            ".. me",
            ". me",
        ] {
            assert!(!is_unknown_command(good), "{good:?}");
        }
        for bad in [
            "/badcommand",
            ".badcommand",
            "/badcommand hello",
            ".badcommand hello",
            "/@badcommand hello",
            ".@badcommand hello",
            "/bann username ban reason",
            "/bann username",
            "//",
            "./",
            "./me",
            "./w",
            "/.",
            "/.me",
            "/.w",
            "/,me",
        ] {
            assert!(is_unknown_command(bad), "{bad:?}");
        }
    }

    #[test]
    fn strips_names() {
        assert_eq!(strip_user_name("@forsen,"), "forsen");
        assert_eq!(strip_channel_name("#forsen"), "forsen");
        assert_eq!(strip_channel_name("@forsen"), "forsen");
    }
}
