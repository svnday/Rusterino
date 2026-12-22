//! Lua plugins in the running app: what they work with, and when they run.
//!
//! The plugins themselves are in the `chatterino-plugins` crate. A renderer
//! has them run by calling [`pump`] where it would call [`Session::pump`],
//! and [`run`] for everything else ([`CommandHost::plugins`]).

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use chatterino_core::ChatState;
use chatterino_core::completion::{self, CompletionRequest, PluginCompletions, TabCompletion};
use chatterino_core::paths::Paths;
use chatterino_plugins::{Account, PluginEnv, PluginHost};
use chatterino_settings::keys;

pub use chatterino_plugins::{Event, LogLevel, LogLine, PluginRow, Plugins, Reply};

use crate::commands::{CommandHost, run_for_plugin};
use crate::{Pumped, Repaint, Session, accounts, settings_dir};

/// The argument that starts the app without running any plugin.
pub const SAFE_MODE_ARG: &str = "--safe-mode";

static SAFE_MODE: AtomicBool = AtomicBool::new(false);

/// `Args::safeMode`: plugins are listed, but none runs, and the settings
/// button always shows.
pub fn safe_mode() -> bool {
    SAFE_MODE.load(Ordering::Relaxed)
}

/// Call before the session starts.
pub fn set_safe_mode(on: bool) {
    SAFE_MODE.store(on, Ordering::Relaxed);
}

/// What the app gives itself when it starts again on its own, other than for
/// an update: that ends safe mode on purpose.
pub fn restart_args() -> impl Iterator<Item = &'static str> {
    safe_mode().then_some(SAFE_MODE_ARG).into_iter()
}

pub(crate) fn env(repaint: &Repaint) -> PluginEnv {
    let paths = Paths::new(None).ok();
    let repaint = repaint.clone();
    PluginEnv {
        dir: paths.map(|p| p.plugins).unwrap_or_default(),
        marker: settings_dir().unwrap_or_default().join("plugin-starting"),
        wake: Arc::new(move |after| match after {
            None => repaint.request_repaint(),
            Some(after) => repaint.request_repaint_after(after),
        }),
        limits: chatterino_plugins::Limits::default(),
        safe_mode: safe_mode(),
    }
}

/// The app as plugins work with it, in either renderer.
struct App<'a>(&'a mut dyn CommandHost);

fn adapt<H: CommandHost>(host: &mut H, f: &mut dyn FnMut(&mut dyn PluginHost)) {
    f(&mut App(host));
}

impl PluginHost for App<'_> {
    fn state(&self) -> &ChatState {
        &self.0.session().state
    }

    fn account(&self) -> Option<Account> {
        self.0.session().account.as_ref().map(|account| Account {
            login: account.login.clone(),
            id: account.user_id.clone(),
        })
    }

    fn has_account(&self, login: &str) -> bool {
        let saved = accounts::list(&self.0.session().settings);
        saved.iter().any(|account| account.login == login)
    }

    fn send_message(&mut self, channel: &str, text: &str, execute_commands: bool) {
        if execute_commands {
            run_for_plugin(self.0, channel, text);
        } else {
            self.0.send_reply(channel, text, None);
        }
    }

    fn add_system_message(&mut self, channel: Option<&str>, text: &str) {
        let selected = || {
            let first = || self.0.session().state.channels.first();
            (self.0.selected_chat()).or_else(|| first().map(|channel| channel.name.clone()))
        };
        if let Some(channel) = channel.map(str::to_owned).or_else(selected) {
            self.0.add_system_message(&channel, text);
        }
    }

    fn register_command(&mut self, name: &str) -> bool {
        self.0.commands_mut().register_plugin_command(name)
    }

    fn unregister_command(&mut self, name: &str) {
        self.0.commands_mut().unregister_plugin_command(name);
    }
}

/// [`CommandHost::plugins`], in every renderer.
pub fn run<H: CommandHost + 'static>(host: &mut H, event: Event<'_>) -> Reply {
    let plugins = Rc::clone(&host.session().plugins);
    plugins.handle(host, adapt::<H>, event)
}

/// [`Session::pump`], and then what plugins have waiting. Call once per
/// frame, before drawing.
pub fn pump<H: CommandHost + 'static>(host: &mut H) -> Pumped {
    let pumped = host.session_mut().pump();

    let session = host.session_mut();
    let generation = Some(session.settings.generation());
    if std::mem::replace(&mut session.applied_plugin_settings, generation) != generation {
        let enabled = session.settings.get(&keys::PLUGINS_ENABLED);
        let ids = session.settings.get(&keys::ENABLED_PLUGINS);
        run(host, Event::Configure { enabled, ids: &ids });
    }
    run(host, Event::Tick);

    // On every call: a renderer forgets when it was to wake once anything
    // else woke it.
    let session = host.session();
    if let Some(due) = session.plugins.next_due() {
        let wait = due.saturating_duration_since(Instant::now());
        session.repaint.request_repaint_after(wait);
    }
    pumped
}

/// Asks the plugins what Tab completes in `text`, if this press starts a
/// completion ([`completion::completion_request`]). Both are for
/// [`completion::press_tab`].
pub fn complete(
    host: &mut dyn CommandHost,
    text: &str,
    cursor: usize,
    tab: Option<&TabCompletion>,
    ignored_prefix: &str,
) -> (Option<CompletionRequest>, PluginCompletions) {
    let request = completion::completion_request(text, cursor, tab, ignored_prefix);
    let plugins = match &request {
        Some(request) => host.plugins(Event::Complete(request)).completions,
        None => PluginCompletions::default(),
    };
    (request, plugins)
}
