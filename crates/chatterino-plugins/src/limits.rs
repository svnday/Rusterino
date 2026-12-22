//! What keeps a plugin from freezing, filling up or crashing the app.
//! Chatterino has none of this.
//!
//! - Time: every call into a plugin may take [`Limits::call`], with
//!   everything it causes in the app. Lua is asked every 100 instructions
//!   whether time is up, and so is every function of the API.
//! - Memory: [`Limits::memory`], counted by Lua's allocator.
//! - Depth: a plugin's command can run another plugin's command and so on,
//!   [`Limits::depth`] calls deep.
//! - A panic in one of our functions, called by a plugin, ends the plugin
//!   and not the app.
//!
//! A plugin that goes over is stopped: from then on every instruction and
//! every function of the API fails, so it can't hold on by catching the
//! error, and [`crate::Plugins`] unloads it.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use mlua::{HookTriggers, Lua, VmState};

use crate::state::{Plugin, plugin_of, without_traceback};

/// What one plugin may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub call: Duration,
    /// In bytes. Only what Lua itself allocates.
    pub memory: usize,
    pub depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            // Below the 5 seconds after which Windows says "Not responding".
            call: Duration::from_secs(3),
            memory: 256 << 20,
            // `Channel::MAX_RECURSION`: at 64 signals in each other C++
            // calls no more callbacks.
            depth: 63,
        }
    }
}

/// Why a plugin was stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Time,
    Memory,
    Panic,
}

impl Stop {
    fn reason(self) -> &'static str {
        match self {
            Stop::Time => "it took longer than 3 seconds",
            Stop::Memory => "it used more than 256 MB of memory",
            Stop::Panic => "of an internal error in Rusterino",
        }
    }

    /// For the settings page.
    pub fn row(self) -> String {
        format!("This plugin was stopped because {}.", self.reason())
    }

    /// For chat.
    pub fn notice(self, name: &str) -> String {
        format!(
            "The plugin {name} was stopped because {}. Settings > Plugins > Reload starts it again.",
            self.reason()
        )
    }
}

/// The calls into plugins that are under way, the innermost last.
#[derive(Default)]
pub(crate) struct Clock(RefCell<Vec<Entry>>);

struct Entry {
    started: Instant,
    until: Instant,
    /// By how much `until` was moved.
    moved: Duration,
}

impl Clock {
    pub fn depth(&self) -> usize {
        self.0.borrow().len()
    }

    /// Whether the innermost call has used up its time.
    pub fn is_up(&self) -> bool {
        let entries = self.0.borrow();
        entries
            .last()
            .is_some_and(|entry| Instant::now() >= entry.until)
    }

    pub fn start(&self, time: Duration) {
        let started = Instant::now();
        self.0.borrow_mut().push(Entry {
            started,
            until: started + time,
            moved: Duration::ZERO,
        });
    }

    /// Ends the innermost call. If its plugin was stopped in it, those
    /// around it get back the time it took, because they aren't to blame.
    pub fn end(&self, stopped: bool) {
        let mut entries = self.0.borrow_mut();
        let Some(ended) = entries.pop() else {
            return;
        };
        if stopped {
            // What a stopped call inside it took, they got back already.
            let took = ended.started.elapsed().saturating_sub(ended.moved);
            for entry in entries.iter_mut() {
                entry.until += took;
                entry.moved += took;
            }
        }
    }
}

/// How often Lua asks whether time is up. With any number Lua goes through
/// its trace function at every instruction, so a larger one saves nothing.
const EVERY: u32 = 100;

/// Makes the plugin's Lua state ask.
pub(crate) fn watch(lua: &Lua) -> mlua::Result<()> {
    set_hook(lua, EVERY)
}

fn set_hook(lua: &Lua, every: u32) -> mlua::Result<()> {
    let triggers = HookTriggers::new().every_nth_instruction(every);
    lua.set_global_hook(triggers, |lua, _| {
        match plugin_of(lua).and_then(|plugin| plugin.check()) {
            Ok(()) => Ok(VmState::Continue),
            Err(err) => {
                // At every instruction from now on, or a `pcall` in a loop
                // would get 100 of them each time.
                set_hook(lua, 1)?;
                Err(err)
            }
        }
    })
}

/// Counts the values our own long loops go through, which Lua's hook can't
/// see, and checks the time every 1,000 of them.
pub(crate) struct Steps<'a> {
    plugin: &'a Plugin,
    count: u32,
}

impl<'a> Steps<'a> {
    pub fn new(plugin: &'a Plugin) -> Self {
        Self { plugin, count: 0 }
    }

    pub fn step(&mut self) -> mlua::Result<()> {
        self.count += 1;
        if self.count.is_multiple_of(1000) {
            self.plugin.check()?;
        }
        Ok(())
    }
}

/// What Lua says when the allocator refuses.
pub(crate) const NO_MEMORY: &str = "not enough memory";

pub(crate) fn is_memory_error(err: &mlua::Error) -> bool {
    match err {
        mlua::Error::MemoryError(_) => true,
        // `coroutine.wrap` raises the bare text again.
        mlua::Error::RuntimeError(message) => without_traceback(message) == NO_MEMORY,
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => {
            is_memory_error(cause)
        }
        _ => false,
    }
}

thread_local! {
    /// Calls into plugins on this thread.
    static INSIDE: Cell<u32> = const { Cell::new(0) };
    static PANICKED: Cell<bool> = const { Cell::new(false) };
}

/// For the app's panic hook: whether this panic ends a plugin and not the
/// app, because it happened in a call from the plugin.
pub fn is_plugin_panic() -> bool {
    let inside = INSIDE.try_with(Cell::get).is_ok_and(|calls| calls > 0);
    if inside {
        // A `pcall` around it must not hide it from us.
        PANICKED.set(true);
    }
    inside
}

/// Held during a call into a plugin.
pub(crate) struct Inside(());

impl Inside {
    pub fn new() -> Self {
        INSIDE.set(INSIDE.get() + 1);
        Self(())
    }

    /// Whether something panicked since the last time this was asked.
    pub fn panicked(&self) -> bool {
        PANICKED.replace(false)
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        INSIDE.set(INSIDE.get() - 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_call_gives_the_time_back() {
        let clock = Clock::default();
        let until = |index: usize| clock.0.borrow()[index].until;
        clock.start(Duration::from_secs(3));
        clock.start(Duration::from_secs(3));
        let (outer, middle) = (until(0), until(1));
        clock.start(Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(20));
        clock.end(true);
        let given = until(0) - outer;
        assert!(given >= Duration::from_millis(20));
        assert_eq!(until(1) - middle, given);
        // The middle one is stopped too. What the inner one took isn't
        // given twice.
        std::thread::sleep(Duration::from_millis(5));
        clock.end(true);
        let total = until(0) - outer;
        assert!(total > given);
        assert!(total <= clock.0.borrow()[0].started.elapsed());
        clock.end(false);
        assert_eq!(clock.depth(), 0);
        assert!(!clock.is_up());
    }

    #[test]
    fn finds_memory_errors() {
        let memory = || mlua::Error::MemoryError(NO_MEMORY.to_owned());
        assert!(is_memory_error(&memory()));
        assert!(is_memory_error(&mlua::Error::CallbackError {
            traceback: String::new(),
            cause: memory().into(),
        }));
        assert!(is_memory_error(&mlua::Error::runtime(NO_MEMORY)));
        assert!(is_memory_error(&mlua::Error::runtime(
            "not enough memory\nstack traceback:\n\t[C]: in ?"
        )));
        assert!(!is_memory_error(&mlua::Error::runtime(
            "x: not enough memory"
        )));
    }

    #[test]
    fn the_texts_name_the_limits() {
        let limits = Limits::default();
        assert_eq!(limits.call, Duration::from_secs(3));
        assert_eq!(limits.memory, 256 * 1024 * 1024);
        assert_eq!(
            Stop::Time.row(),
            "This plugin was stopped because it took longer than 3 seconds."
        );
        assert_eq!(
            Stop::Memory.notice("My Plugin"),
            "The plugin My Plugin was stopped because it used more than 256 MB of memory. \
             Settings > Plugins > Reload starts it again."
        );
    }
}
