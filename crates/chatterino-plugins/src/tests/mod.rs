//! Plugins run from temporary Plugins directories, in an app made of a
//! [`ChatState`] and a [`CommandController`].

mod commands;
mod io;
mod lending;
mod limits;
mod loading;
mod modules;
mod sandbox;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use chatterino_core::ChatState;
use chatterino_core::commands::{CommandController, CommandEnv, Execution};
use mlua::{FromLuaMulti, Lua};

use crate::{Event, Limits, LogLevel, PluginEnv, PluginHost, PluginRow, Plugins, Reply};

/// A directory that is removed again.
pub(crate) struct TempDir(PathBuf);

pub(crate) fn temp_dir(name: &str) -> TempDir {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "chatterino-plugins-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    TempDir(dir)
}

impl std::ops::Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The renderer, as the plugins see it.
struct App {
    plugins: Rc<Plugins>,
    state: ChatState,
    commands: CommandController<()>,
    /// What went to chat, as `channel: text`.
    sent: Vec<String>,
    /// System messages, as `channel: text`.
    system: Vec<String>,
}

/// Sending this panics.
const PANIC: &str = "panic on purpose";

impl App {
    fn handle(&mut self, event: Event<'_>) -> Reply {
        let plugins = Rc::clone(&self.plugins);
        plugins.handle(self, adapt, event)
    }

    /// What typing `text` in `channel` does.
    fn run(&mut self, channel: &str, text: &str) {
        let env = CommandEnv::default();
        let text = match self.commands.exec_command(text, &env, false) {
            Execution::Send(text) => text,
            Execution::Builtin { .. } => "built-in".to_owned(),
            Execution::Plugin { words } => {
                let event = Event::Command {
                    words: &words,
                    channel,
                };
                self.handle(event).text
            }
        };
        if !text.is_empty() {
            self.sent.push(format!("{channel}: {text}"));
        }
    }
}

impl PluginHost for App {
    fn state(&self) -> &ChatState {
        &self.state
    }

    fn send_message(&mut self, channel: &str, text: &str, execute_commands: bool) {
        assert_ne!(text, PANIC);
        if execute_commands {
            self.run(channel, text);
        } else {
            self.sent.push(format!("{channel}: {text}"));
        }
    }

    fn add_system_message(&mut self, channel: Option<&str>, text: &str) {
        let channel = channel.unwrap_or("(selected)");
        self.system.push(format!("{channel}: {text}"));
    }

    fn register_command(&mut self, name: &str) -> bool {
        self.commands.register_plugin_command(name)
    }

    fn unregister_command(&mut self, name: &str) {
        self.commands.unregister_plugin_command(name);
    }
}

fn adapt(app: &mut App, f: &mut dyn FnMut(&mut dyn PluginHost)) {
    f(app);
}

struct Env {
    app: App,
    dir: TempDir,
    /// How often the app was asked to come back.
    wakes: Arc<AtomicUsize>,
}

/// Limits a test doesn't have to wait long for.
const TIGHT: Limits = Limits {
    call: Duration::from_millis(200),
    memory: 8 << 20,
    depth: 63,
};

impl Env {
    /// An app with the chat `mm2pl` and no plugins.
    fn new() -> Self {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            // As in the app.
            let default = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                if !crate::is_plugin_panic() {
                    default(info);
                }
            }));
        });
        let dir = temp_dir("app");
        std::fs::create_dir(dir.join("Plugins")).unwrap();
        let wakes = Arc::new(AtomicUsize::new(0));
        let mut state = ChatState::default();
        state.open("mm2pl");
        let mut commands = CommandController::default();
        commands.register("/ban", ());
        let env = Self {
            app: App {
                plugins: Plugins::new(plugin_env(&dir, &wakes)),
                state,
                commands,
                sent: Vec::new(),
                system: Vec::new(),
            },
            dir,
            wakes,
        };
        env.app.plugins.set_allow_load(false);
        env.app.plugins.ready();
        env
    }

    /// One plugin called `p`, enabled, without a load error.
    fn with(permissions: &[&str], init: &str) -> Self {
        let mut env = Self::new();
        env.write("p", permissions, init);
        env.enable(&["p"]);
        assert_eq!(env.row("p").error, None);
        assert!(env.row("p").loaded);
        env
    }

    /// The app was closed and starts again with the same files.
    fn restart(&mut self) {
        self.app.plugins = Plugins::new(plugin_env(&self.dir, &self.wakes));
        self.app.commands = CommandController::default();
        self.app.plugins.ready();
    }

    fn plugin_dir(&self, id: &str) -> PathBuf {
        self.dir.join("Plugins").join(id)
    }

    /// Writes a plugin with these permissions and this `init.lua`.
    fn write(&self, id: &str, permissions: &[&str], init: &str) {
        let permissions: Vec<_> = permissions
            .iter()
            .map(|p| serde_json::json!({ "type": p }))
            .collect();
        let info = serde_json::json!({
            "name": format!("Plugin {id}"),
            "description": "A test plugin",
            "authors": ["tests"],
            "license": "MIT",
            "version": "1.0.0",
            "permissions": permissions,
        });
        self.file(id, "info.json", info.to_string());
        self.file(id, "init.lua", init);
    }

    fn file(&self, id: &str, name: &str, contents: impl AsRef<[u8]>) {
        let path = self.plugin_dir(id).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn enable(&mut self, ids: &[&str]) {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        self.app.handle(Event::Configure {
            enabled: true,
            ids: &ids,
        });
    }

    fn row(&self, id: &str) -> PluginRow {
        let rows = self.app.plugins.rows();
        rows.into_iter().find(|row| row.id == id).unwrap()
    }

    /// Makes `id` run into its limits soon.
    fn tighten(&self, id: &str) {
        let mut limits = self.app.plugins.limits_of.borrow_mut();
        limits.insert(id.to_owned(), TIGHT);
    }

    /// What the plugin printed.
    fn prints(&self, id: &str) -> Vec<String> {
        let log = self.app.plugins.log(id);
        log.into_iter()
            .filter(|line| line.level == LogLevel::Info)
            .map(|line| line.text)
            .collect()
    }

    /// Runs `call` like a callback of the plugin.
    fn call<R>(&mut self, id: &str, call: impl FnOnce(&Lua) -> mlua::Result<R>) -> mlua::Result<R> {
        let plugins = Rc::clone(&self.app.plugins);
        let result = plugins.call_in(&mut self.app, adapt, id, call);
        result.expect("the plugin doesn't run")
    }

    /// `lua->script(code)` of the C++ tests: the chunk is named after its
    /// text, as there.
    fn script<R: FromLuaMulti>(&mut self, code: &str) -> mlua::Result<R> {
        self.call("p", |lua| lua.load(code).set_name(code).eval())
    }

    /// Runs one of Chatterino's own test scripts in `p`.
    fn chatterino_script(&mut self, name: &str, code: &str) {
        let result = self.call("p", |lua| {
            lua.load(code).set_name(format!("@{name}")).exec()
        });
        if let Err(err) = result {
            panic!("{name}: {err}");
        }
    }

    /// Ticks until `done`, as often as the app would.
    fn wait_until(&mut self, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !done(self) {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "waited too long: {:?} {:?}",
                self.app.plugins.rows(),
                self.app.system
            );
            match self.app.plugins.next_due() {
                Some(at) => std::thread::sleep(at.saturating_duration_since(Instant::now())),
                None => std::thread::sleep(Duration::from_millis(5)),
            }
            self.app.handle(Event::Tick);
        }
    }
}

fn plugin_env(dir: &Path, wakes: &Arc<AtomicUsize>) -> PluginEnv {
    let wakes = Arc::clone(wakes);
    PluginEnv {
        dir: dir.join("Plugins"),
        marker: dir.join("plugin-starting"),
        wake: Arc::new(move |_| {
            wakes.fetch_add(1, Ordering::SeqCst);
        }),
        limits: Limits::default(),
        safe_mode: false,
    }
}
