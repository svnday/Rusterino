//! A running plugin: its Lua state and what the API functions need to know
//! about it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use mlua::{AnyUserData, Function, Lua};

use crate::lend::Lent;
use crate::limits::Stop;
use crate::meta::{Permission, PluginMeta};
use crate::runtime::Plugins;

/// `lua::api::LogLevel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    Info,
    Warning,
    Critical,
}

impl LogLevel {
    pub(crate) const ALL: [(&'static str, LogLevel); 4] = [
        ("Debug", LogLevel::Debug),
        ("Info", LogLevel::Info),
        ("Warning", LogLevel::Warning),
        ("Critical", LogLevel::Critical),
    ];
}

/// A line a plugin logged with `print` or `c2.log` (`Plugin::onLog`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub level: LogLevel,
    pub text: String,
}

/// The last thing that went wrong in one of a plugin's callbacks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeError {
    pub time: DateTime<Local>,
    pub text: String,
}

/// How many log lines are kept per plugin, and how much of each. They
/// aren't in the memory Lua counts.
const LOG_LINES: usize = 1000;
const LOG_LINE_BYTES: usize = 16 << 10;

/// How many callbacks of `c2.later` can wait. They aren't in the memory Lua
/// counts either.
const MAX_TIMERS: usize = 10_000;

/// What a plugin leaves behind for its author. It outlives the Lua state.
#[derive(Default)]
pub(crate) struct Notes {
    pub log: RefCell<VecDeque<LogLine>>,
    pub error: RefCell<Option<RuntimeError>>,
}

impl Notes {
    fn log(&self, level: LogLevel, text: &str) {
        let mut log = self.log.borrow_mut();
        if log.len() >= LOG_LINES {
            log.pop_front();
        }
        let text = cut(text, LOG_LINE_BYTES).to_owned();
        log.push_back(LogLine { level, text });
    }
}

/// `text`, or as much of it as fits into `bytes`.
fn cut(text: &str, bytes: usize) -> &str {
    let mut end = text.len().min(bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// What Lua code registered and set.
#[derive(Default)]
pub(crate) struct PluginState {
    /// `Plugin::ownedCommands`.
    pub commands: BTreeMap<String, Function>,
    /// `Plugin::callbacks[CompletionRequested]`.
    pub completion: Option<Function>,
    /// The callbacks of `c2.later`, by the number the queue knows them by.
    pub timers: HashMap<u64, Function>,
    /// `io.input()` and `io.output()`: nothing until a plugin sets them,
    /// never the app's own.
    pub io_input: Option<AnyUserData>,
    pub io_output: Option<AnyUserData>,
    /// Every open file holds one more of these, to count them.
    pub files: Rc<()>,
}

/// `Plugin`. Code outside Lua holds one only for the length of a call.
/// Anything that waits for something names it by [`Self::instance`], which
/// no other plugin and no later start of this one has.
pub(crate) struct Plugin {
    pub instance: u64,
    /// The directory name.
    pub id: String,
    pub meta: PluginMeta,
    /// `Plugin::loadDirectory`, canonical.
    pub load_dir: PathBuf,
    /// `Plugin::dataDirectory`: `data` in the load directory, canonical.
    pub data_dir: PathBuf,
    /// Whether `load()` works.
    pub allow_load: bool,
    pub runtime: Weak<Plugins>,
    /// The time it gets per call.
    pub call_limit: Duration,
    /// The app, during a call.
    pub lent: RefCell<Option<Rc<Lent>>>,
    pub stopped: Cell<Option<Stop>>,
    /// The chat whose command it was stopped in, for the notice.
    pub stopped_in: RefCell<Option<Option<String>>>,
    pub notes: Rc<Notes>,
    pub state: RefCell<PluginState>,
    // Last, so that everything above that belongs to it goes first.
    lua: Lua,
}

impl Plugin {
    #[expect(clippy::too_many_arguments, reason = "called once")]
    pub fn new(
        instance: u64,
        id: String,
        meta: PluginMeta,
        load_dir: PathBuf,
        data_dir: PathBuf,
        allow_load: bool,
        runtime: Weak<Plugins>,
        call_limit: Duration,
        notes: Rc<Notes>,
        lua: Lua,
    ) -> Rc<Self> {
        let plugin = Rc::new(Self {
            instance,
            id,
            meta,
            load_dir,
            data_dir,
            allow_load,
            runtime,
            call_limit,
            lent: RefCell::default(),
            stopped: Cell::new(None),
            stopped_in: RefCell::default(),
            notes,
            state: RefCell::default(),
            lua,
        });
        // Weak, or neither would ever go.
        plugin.lua.set_app_data(Rc::downgrade(&plugin));
        plugin
    }

    pub fn lua(&self) -> &Lua {
        &self.lua
    }

    /// Marks the plugin as stopped. The first reason counts.
    pub fn stop(&self, stop: Stop) {
        if self.stopped.get().is_none() {
            tracing::warn!("[{}:{}] {}", self.id, self.meta.name, stop.row());
            self.stopped.set(Some(stop));
        }
    }

    /// Fails once the plugin's time is up or it was stopped. Everything Lua
    /// can call goes through here first.
    pub fn check(&self) -> mlua::Result<()> {
        if self.stopped.get().is_none() && self.runtime.upgrade().is_some_and(|r| r.time_is_up()) {
            self.stop(Stop::Time);
        }
        match self.stopped.get() {
            None => Ok(()),
            Some(stop) => Err(mlua::Error::runtime(stop.row())),
        }
    }

    pub fn has_permission(&self, permission: Permission) -> bool {
        self.meta.permissions.contains(&permission)
    }

    /// `Plugin::log`.
    pub fn log(&self, level: LogLevel, text: &str) {
        let (id, name) = (&self.id, &self.meta.name);
        match level {
            LogLevel::Debug => tracing::debug!("[{id}:{name}] {text}"),
            LogLevel::Info => tracing::info!("[{id}:{name}] {text}"),
            LogLevel::Warning => tracing::warn!("[{id}:{name}] {text}"),
            LogLevel::Critical => tracing::error!("[{id}:{name}] {text}"),
        }
        self.notes.log(level, text);
    }

    /// `logError`: a callback failed.
    pub fn log_error(&self, context: &str, err: &mlua::Error) {
        // One that was stopped has its own notice.
        if self.stopped.get().is_some() {
            return;
        }
        let text = format!("{context} - {}", error_text(err));
        self.log(LogLevel::Warning, &text);
        self.note_error(text);
    }

    pub fn note_error(&self, text: String) {
        *self.notes.error.borrow_mut() = Some(RuntimeError {
            time: Local::now(),
            text,
        });
    }

    /// Calls `callback` after `delay`.
    pub fn later(&self, callback: Function, delay: Duration) -> mlua::Result<()> {
        if self.state.borrow().timers.len() >= MAX_TIMERS {
            return Err(mlua::Error::runtime(
                "c2.later: too many callbacks are waiting",
            ));
        }
        let Some(runtime) = self.runtime.upgrade() else {
            return Ok(());
        };
        // Further away than a clock can say is never.
        let Some(at) = Instant::now().checked_add(delay) else {
            return Ok(());
        };
        let timer = runtime.add_timer(self.instance, &self.id, at);
        self.state.borrow_mut().timers.insert(timer, callback);
        runtime.wake(Some(delay));
        Ok(())
    }
}

/// The plugin a Lua state belongs to (`getPluginByStatePtr`).
pub(crate) fn plugin_of(lua: &Lua) -> mlua::Result<Rc<Plugin>> {
    lua.app_data_ref::<Weak<Plugin>>()
        .and_then(|plugin| plugin.upgrade())
        .ok_or_else(|| mlua::Error::runtime("internal error: no plugin"))
}

/// mlua appends the traceback to errors raised in Lua.
pub(crate) fn without_traceback(message: &str) -> &str {
    match message.rfind("\nstack traceback:\n") {
        Some(at) => &message[..at],
        None => message,
    }
}

/// The name our own Lua code runs under. Nothing of it should show.
pub(crate) const OUR_CHUNK: &str = "(chatterino)";

/// A message without the position in our own Lua code.
pub(crate) fn without_position(message: &str) -> &str {
    message
        .strip_prefix(OUR_CHUNK)
        .and_then(|rest| rest.strip_prefix(':'))
        .and_then(|rest| rest.split_once(": "))
        .filter(|(line, _)| line.bytes().all(|b| b.is_ascii_digit()))
        .map_or(message, |(_, message)| message)
}

/// An error as its message, the way a C++ exception reaches Lua: without
/// mlua's "runtime error:" prefix and traceback.
pub(crate) fn error_text(err: &mlua::Error) -> String {
    match err {
        mlua::Error::CallbackError { cause, .. } => error_text(cause),
        mlua::Error::RuntimeError(message) => {
            without_position(without_traceback(message)).to_owned()
        }
        mlua::Error::SyntaxError { message, .. } | mlua::Error::MemoryError(message) => {
            message.clone()
        }
        mlua::Error::WithContext { context, cause } => {
            format!("{context}: {}", error_text(cause))
        }
        other => other.to_string(),
    }
}

/// `lua::humanErrorText`: why `init.lua` failed.
pub(crate) fn human_error_text(err: &mlua::Error) -> String {
    let mut root = err;
    while let mlua::Error::CallbackError { cause, .. } = root {
        root = cause;
    }
    let kind = match root {
        mlua::Error::SyntaxError { .. } => "(syntax error)",
        mlua::Error::MemoryError(_) => "(memory error)",
        _ => "(runtime error)",
    };
    format!("{kind} {}", error_text(root))
}

/// `lua::toString`: `tostring()`, for log lines.
pub(crate) fn display(lua: &Lua, value: &mlua::Value) -> mlua::Result<String> {
    match value {
        mlua::Value::String(s) => Ok(s.to_string_lossy()),
        // Lua's own number formatting (`100.0`, `1e+20`).
        number @ (mlua::Value::Integer(_) | mlua::Value::Number(_)) => Ok(lua
            .coerce_string(number.clone())?
            .map(|s| s.to_string_lossy())
            .unwrap_or_default()),
        other => other.to_string(),
    }
}

/// `lua_typename`: integers and floats are both "number".
pub(crate) fn type_name(value: &mlua::Value) -> &'static str {
    match value {
        mlua::Value::Integer(_) | mlua::Value::Number(_) => "number",
        mlua::Value::LightUserData(_) => "userdata",
        other => other.type_name(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_cut_between_characters() {
        assert_eq!(cut("abc", 5), "abc");
        assert_eq!(cut("abc", 2), "ab");
        assert_eq!(cut("aäb", 2), "a");
        let notes = Notes::default();
        for _ in 0..LOG_LINES + 1 {
            notes.log(LogLevel::Info, &"ä".repeat(LOG_LINE_BYTES));
        }
        let log = notes.log.borrow();
        assert_eq!(log.len(), LOG_LINES);
        assert_eq!(log[0].text.len(), LOG_LINE_BYTES);
    }

    #[test]
    fn hides_our_own_code() {
        for (message, shown) in [
            ("(chatterino):12: bad argument", "bad argument"),
            ("init.lua:1: no", "init.lua:1: no"),
            ("(chatterino):x: no", "(chatterino):x: no"),
        ] {
            assert_eq!(without_position(message), shown);
        }
    }
}
