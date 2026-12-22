//! The plugins: finding, starting and ending them, and every way into them.
//!
//! Ported from `controllers/plugins/PluginController.cpp`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chatterino_core::completion::{CompletionRequest, PluginCompletions};
use mlua::{Function, Lua, MultiValue, Table, Value};

use crate::api::ChannelRef;
use crate::lend::{Adapt, Lend, Renderer};
use crate::limits::{Clock, Inside, Limits, Stop, is_memory_error};
use crate::meta::{self, FoundPlugin, PluginMeta};
use crate::sandbox;
use crate::state::{LogLine, Notes, Plugin, RuntimeError, error_text, human_error_text, type_name};

/// What the plugins need from the app for as long as it runs.
pub struct PluginEnv {
    /// `Paths::pluginsDirectory`.
    pub dir: PathBuf,
    /// The file that names the plugin being loaded ([`Marker`]).
    pub marker: PathBuf,
    /// Asks the app to call [`Plugins::handle`] with [`Event::Tick`]: after
    /// this long, or soon.
    pub wake: Arc<dyn Fn(Option<Duration>) + Send + Sync>,
    pub limits: Limits,
    /// `--safe-mode`: plugins are listed, but none runs.
    pub safe_mode: bool,
}

/// What happened in the app that concerns plugins.
#[derive(Debug)]
pub enum Event<'a> {
    /// The settings `/plugins/supportEnabled` and `/plugins/enabledPlugins`,
    /// at the start and whenever they changed.
    Configure { enabled: bool, ids: &'a [String] },
    /// `PluginController::reload`: start a plugin again, from its files as
    /// they are now.
    Reload(&'a str),
    /// Look for new and deleted plugins. Those that run aren't touched.
    Rescan,
    /// Run what is due ([`Plugins::next_due`]).
    Tick,
    /// A plugin command was typed in `channel`. The text to send there comes
    /// back in [`Reply::text`].
    Command {
        words: &'a [String],
        channel: &'a str,
    },
    /// Tab was pressed. Answered in [`Reply::completions`].
    Complete(&'a CompletionRequest),
}

/// What plugins answered.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    pub completions: PluginCompletions,
}

/// A plugin as the settings page shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginRow {
    /// The directory name.
    pub id: String,
    pub meta: PluginMeta,
    pub enabled: bool,
    /// Whether its Lua code runs.
    pub loaded: bool,
    /// `Plugin::error`: why `init.lua` failed.
    pub error: Option<String>,
    /// Why it isn't running although it is enabled.
    pub notice: Option<String>,
    /// The last thing that went wrong while it ran.
    pub runtime_error: Option<RuntimeError>,
    /// Sorted.
    pub commands: Vec<String>,
}

/// Work for between two calls into plugins.
enum Change {
    Configure,
    Reload(String),
    Rescan,
}

#[derive(Clone, Default)]
struct Wanted {
    enabled: bool,
    ids: Vec<String>,
}

/// `AnyPlugin`: a folder with a plugin, running or not.
struct Slot {
    meta: PluginMeta,
    dir: PathBuf,
    enabled: bool,
    running: Option<Rc<Plugin>>,
    /// Why `init.lua` failed. The plugin keeps running with what it had
    /// registered until then.
    error: Option<String>,
    /// Why it was stopped, and the commands it had. Their names stay
    /// taken, so that text typed after them isn't sent to chat.
    stopped: Option<(Stop, Vec<String>)>,
    /// The app went down while it was loading last time.
    skipped: bool,
    notes: Rc<Notes>,
}

impl Slot {
    fn commands(&self) -> Vec<String> {
        match (&self.running, &self.stopped) {
            (Some(plugin), _) => plugin.state.borrow().commands.keys().cloned().collect(),
            (None, Some((_, commands))) => commands.clone(),
            (None, None) => Vec::new(),
        }
    }
}

/// Something that waits for its time.
struct Due {
    instance: u64,
    plugin: String,
    kind: DueKind,
}

enum DueKind {
    /// `c2.later`, by its number in `PluginState::timers`.
    Timer(u64),
}

/// How long one [`Event::Tick`] goes on starting callbacks. What is left
/// waits for the next one, so that the app can draw in between.
const TICK: Duration = Duration::from_millis(10);

/// `PluginController`.
///
/// Lives on the UI thread. Everything behind it is reached through `&self`,
/// because a plugin's call leads back here through the app.
pub struct Plugins {
    env: PluginEnv,
    clock: Clock,
    marker: Marker,
    /// Whether the window is there. Until then nothing is loaded, so that a
    /// plugin that hangs doesn't keep it from appearing.
    ready: Cell<bool>,
    /// The app is about to end.
    paused: Cell<bool>,
    /// Whether an outer [`Self::handle`] is under way.
    busy: Cell<bool>,
    wanted: RefCell<Wanted>,
    changes: RefCell<VecDeque<Change>>,
    /// Whether the plugins were loaded (`Settings::pluginsEnabled`).
    open: Cell<bool>,
    /// `plugins_`, by id. Never borrowed during a call into a plugin.
    slots: RefCell<BTreeMap<String, Slot>>,
    /// Commands of plugins that ended while the app couldn't be told.
    leftover: RefCell<Vec<String>>,
    /// The chat the command that runs was typed in.
    channel: RefCell<Option<String>>,
    /// In the order of their time, and of being added.
    queue: RefCell<BTreeMap<(Instant, u64), Due>>,
    next_number: Cell<u64>,
    /// `load()` works in debug builds only, like C++.
    allow_load: Cell<bool>,
    #[cfg(test)]
    pub(crate) limits_of: RefCell<BTreeMap<String, Limits>>,
}

impl Plugins {
    pub fn new(env: PluginEnv) -> Rc<Self> {
        Rc::new(Self {
            marker: Marker::read(env.marker.clone()),
            env,
            clock: Clock::default(),
            ready: Cell::new(false),
            paused: Cell::new(false),
            busy: Cell::new(false),
            wanted: RefCell::default(),
            changes: RefCell::default(),
            open: Cell::new(false),
            slots: RefCell::default(),
            leftover: RefCell::default(),
            channel: RefCell::default(),
            queue: RefCell::default(),
            next_number: Cell::new(0),
            allow_load: Cell::new(cfg!(debug_assertions)),
            #[cfg(test)]
            limits_of: RefCell::default(),
        })
    }

    /// The window is there: plugins may load, at the next [`Self::handle`].
    pub fn ready(&self) {
        self.ready.set(true);
    }

    /// Ends every plugin, for good or until [`Self::resume`].
    pub fn stop(&self) {
        self.paused.set(true);
        self.open.set(false);
        self.queue.borrow_mut().clear();
        let slots = std::mem::take(&mut *self.slots.borrow_mut());
        let mut leftover = self.leftover.borrow_mut();
        leftover.extend(slots.values().flat_map(Slot::commands));
    }

    /// The app goes on after all: the enabled plugins load again at the next
    /// [`Self::handle`].
    pub fn resume(&self) {
        if self.paused.replace(false) {
            self.changes.borrow_mut().push_back(Change::Configure);
        }
    }

    /// When the next [`Event::Tick`] has something to do.
    pub fn next_due(&self) -> Option<Instant> {
        let queue = self.queue.borrow();
        queue.first_key_value().map(|((at, _), _)| *at)
    }

    /// `allPlugins`, for the settings page: sorted by id. None while plugins
    /// are disabled.
    pub fn rows(&self) -> Vec<PluginRow> {
        let slots = self.slots.borrow();
        slots
            .iter()
            .map(|(id, slot)| PluginRow {
                id: id.clone(),
                meta: slot.meta.clone(),
                enabled: slot.enabled,
                loaded: slot.running.is_some(),
                error: slot.error.clone(),
                notice: match slot.stopped {
                    Some((stop, _)) => Some(stop.row()),
                    None if slot.enabled && slot.skipped => Some(SKIPPED.to_owned()),
                    None => None,
                },
                runtime_error: slot.notes.error.borrow().clone(),
                commands: slot.commands(),
            })
            .collect()
    }

    /// What a plugin logged last, for the console. It is there after the
    /// plugin ended, too, but not after it was deleted.
    pub fn log(&self, id: &str) -> Vec<LogLine> {
        let slots = self.slots.borrow();
        let slot = slots.get(id);
        slot.map_or(Vec::new(), |slot| {
            slot.notes.log.borrow().iter().cloned().collect()
        })
    }

    /// The one way in. `adapt` makes the host plugins work with out of
    /// `host`, which is lent to them for as long as this runs.
    ///
    /// Plugins call the app and the app calls this again, so anything can
    /// have changed when it returns.
    pub fn handle<H: 'static>(
        self: &Rc<Self>,
        host: &mut H,
        adapt: Adapt<H>,
        event: Event<'_>,
    ) -> Reply {
        let mut renderer = Renderer {
            renderer: host,
            adapt,
        };
        self.handle_event(&mut renderer, event)
    }

    fn handle_event(self: &Rc<Self>, host: &mut dyn Lend, event: Event<'_>) -> Reply {
        struct Busy<'a>(&'a Cell<bool>);
        impl Drop for Busy<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let outermost = (!self.busy.replace(true)).then(|| Busy(&self.busy));

        let mut reply = Reply::default();
        let change = |change| self.changes.borrow_mut().push_back(change);
        match event {
            Event::Configure { enabled, ids } => {
                *self.wanted.borrow_mut() = Wanted {
                    enabled,
                    ids: ids.to_vec(),
                };
                change(Change::Configure);
            }
            Event::Reload(id) => change(Change::Reload(id.to_owned())),
            Event::Rescan => change(Change::Rescan),
            Event::Tick => self.tick(host),
            Event::Command { words, channel } => reply.text = self.command(host, words, channel),
            Event::Complete(request) => reply.completions = self.complete(host, request),
        }
        if outermost.is_some() {
            self.settle(host);
        }
        reply
    }

    /// Does what has to wait until no plugin runs.
    fn settle(self: &Rc<Self>, host: &mut dyn Lend) {
        loop {
            while let Some(notice) = self.sweep() {
                let (channel, text) = notice;
                host.host(&mut |host| host.add_system_message(channel.as_deref(), &text));
            }
            for name in std::mem::take(&mut *self.leftover.borrow_mut()) {
                host.host(&mut |host| host.unregister_command(&name));
            }
            if !self.ready.get() || self.paused.get() {
                return;
            }
            let change = self.changes.borrow_mut().pop_front();
            match change {
                Some(Change::Configure) => self.configure(host),
                Some(Change::Reload(id)) => self.reload(host, &id),
                Some(Change::Rescan) => self.rescan(host),
                None => return,
            }
        }
    }

    /// Unloads one plugin that was stopped, and gives what to say about it.
    fn sweep(&self) -> Option<(Option<String>, String)> {
        let mut slots = self.slots.borrow_mut();
        let (stop, slot) = slots.values_mut().find_map(|slot| {
            let stop = slot.running.as_ref()?.stopped.get()?;
            Some((stop, slot))
        })?;
        let commands = slot.commands();
        let plugin = slot.running.take()?;
        slot.stopped = Some((stop, commands));
        drop(slots);
        self.forget(plugin.instance);
        let channel = plugin.stopped_in.take().flatten();
        Some((channel, stop.notice(&one_line(&plugin.meta.name))))
    }

    /// Drops what waits for a plugin.
    fn forget(&self, instance: u64) {
        let mut queue = self.queue.borrow_mut();
        queue.retain(|_, due| due.instance != instance);
    }

    // -- Loading ----------------------------------------------------------

    fn configure(self: &Rc<Self>, host: &mut dyn Lend) {
        let wanted = self.wanted.borrow().clone();
        if !wanted.enabled {
            if self.open.replace(false) {
                for id in self.ids() {
                    self.unload(host, &id);
                }
                self.slots.borrow_mut().clear();
            }
            return;
        }
        if !self.open.replace(true) {
            tracing::debug!("Loading plugins in {}", self.env.dir.display());
            return self.rescan(host);
        }
        for id in self.ids() {
            let enable = wanted.ids.contains(&id);
            let changed = {
                let mut slots = self.slots.borrow_mut();
                let Some(slot) = slots.get_mut(&id) else {
                    continue;
                };
                std::mem::replace(&mut slot.enabled, enable) != enable
            };
            match (changed, enable) {
                // Like C++, with its files as they are now.
                (true, true) => self.reload(host, &id),
                (true, false) => {
                    self.unload(host, &id);
                    self.forgive(&id);
                }
                (false, _) => {}
            }
        }
    }

    fn ids(&self) -> Vec<String> {
        self.slots.borrow().keys().cloned().collect()
    }

    /// `loadPlugins`, for what isn't running yet.
    fn rescan(self: &Rc<Self>, host: &mut dyn Lend) {
        if !self.open.get() {
            return;
        }
        let found = meta::find_plugins(&self.env.dir);
        for id in self.ids() {
            if !found.iter().any(|plugin| plugin.id == id) {
                self.unload(host, &id);
                self.slots.borrow_mut().remove(&id);
            }
        }
        for FoundPlugin { id, dir, meta } in found {
            let start = {
                let mut slots = self.slots.borrow_mut();
                match slots.get_mut(&id) {
                    Some(slot) if slot.running.is_some() => false,
                    // Its info.json may have been repaired.
                    Some(slot) => {
                        let repaired = !slot.meta.is_valid() && meta.is_valid();
                        slot.meta = meta;
                        repaired
                    }
                    None => {
                        let slot = Slot {
                            enabled: self.wanted.borrow().ids.contains(&id),
                            skipped: self.marker.has(&id),
                            meta,
                            dir,
                            running: None,
                            error: None,
                            stopped: None,
                            notes: Rc::default(),
                        };
                        slots.insert(id.clone(), slot);
                        true
                    }
                }
            };
            if start {
                self.start(host, &id);
            }
        }
    }

    /// `PluginController::reload`.
    fn reload(self: &Rc<Self>, host: &mut dyn Lend, id: &str) {
        self.unload(host, id);
        self.forgive(id);
        let found = {
            let slots = self.slots.borrow();
            let Some(slot) = slots.get(id) else {
                return;
            };
            meta::read_dir(&slot.dir)
        };
        {
            let mut slots = self.slots.borrow_mut();
            match (found, slots.get_mut(id)) {
                (Some(found), Some(slot)) => slot.meta = found.meta,
                _ => {
                    slots.remove(id);
                    return;
                }
            }
        }
        self.start(host, id);
    }

    /// Lets a plugin load again that the app went down with.
    fn forgive(&self, id: &str) {
        self.marker.remove(id);
        if let Some(slot) = self.slots.borrow_mut().get_mut(id) {
            slot.skipped = false;
        }
    }

    /// Ends a plugin and forgets how it went.
    fn unload(&self, host: &mut dyn Lend, id: &str) {
        let (commands, plugin) = {
            let mut slots = self.slots.borrow_mut();
            let Some(slot) = slots.get_mut(id) else {
                return;
            };
            let commands = slot.commands();
            slot.error = None;
            slot.stopped = None;
            slot.notes.error.take();
            (commands, slot.running.take())
        };
        if let Some(plugin) = plugin {
            self.forget(plugin.instance);
        }
        for name in commands {
            host.host(&mut |host| host.unregister_command(&name));
        }
    }

    /// `PluginController::load`: runs `init.lua`, if the plugin is enabled.
    fn start(self: &Rc<Self>, host: &mut dyn Lend, id: &str) {
        let created = {
            let slots = self.slots.borrow();
            let Some(slot) = slots.get(id) else {
                return;
            };
            if !slot.meta.is_valid() {
                tracing::warn!("Plugin from {} is invalid because:", slot.dir.display());
                for why in &slot.meta.errors {
                    tracing::warn!("- {why}");
                }
                return;
            }
            let name = &slot.meta.name;
            if self.env.safe_mode {
                tracing::warn!("Skipping loading plugin {name} because safe mode is enabled.");
                return;
            }
            if !slot.enabled {
                tracing::debug!("Skipping loading {id} ({name}) because it is disabled");
                return;
            }
            if slot.skipped {
                tracing::warn!("Skipping loading {id} ({name}): {SKIPPED}");
                return;
            }
            self.create(id, slot)
        };
        let set = |error: Option<String>, running: Option<Rc<Plugin>>| {
            if let Some(error) = &error {
                tracing::warn!("Failed to load {id} plugin: {error}");
            }
            if let Some(slot) = self.slots.borrow_mut().get_mut(id) {
                slot.error = error;
                slot.running = running;
            }
        };
        let plugin = match created {
            Ok(plugin) => plugin,
            Err(error) => return set(Some(error), None),
        };
        // It is there while its file runs, which can already run commands.
        set(None, Some(Rc::clone(&plugin)));
        let init = plugin.load_dir.join("init.lua");
        tracing::debug!("Running lua file: {}", init.display());
        self.marker.add(id);
        let result = self.enter(&plugin, host, |lua| sandbox::run_file(lua, &init));
        self.marker.remove(id);
        match result {
            Some(Err(err)) if plugin.stopped.get().is_none() => {
                set(Some(human_error_text(&err)), Some(plugin));
            }
            Some(Ok(())) => tracing::info!("Loaded {id} plugin from {}", init.display()),
            _ => {}
        }
    }

    fn create(self: &Rc<Self>, id: &str, slot: &Slot) -> Result<Rc<Plugin>, String> {
        let load_dir = crate::paths::canonicalize(&slot.dir)
            .map_err(|err| format!("cannot open {}: {err}", slot.dir.display()))?;
        // `dataDirectory().mkpath(".")`
        let data = load_dir.join("data");
        if let Err(err) = std::fs::create_dir_all(&data) {
            tracing::warn!("Could not create {}: {err}", data.display());
        }
        let limits = self.limits(id);
        let create = || {
            let lua = sandbox::create(limits.memory)?;
            let plugin = Plugin::new(
                self.next_number(),
                id.to_owned(),
                slot.meta.clone(),
                load_dir,
                // As the paths it is compared with: links resolved, and
                // `Data` where Windows calls it that.
                crate::paths::canonicalize(&data).unwrap_or(data),
                self.allow_load.get(),
                Rc::downgrade(self),
                limits.call,
                Rc::clone(&slot.notes),
                lua,
            );
            sandbox::furnish(plugin.lua())?;
            Ok(plugin)
        };
        create().map_err(|err| human_error_text(&err))
    }

    fn limits(&self, id: &str) -> Limits {
        #[cfg(test)]
        if let Some(limits) = self.limits_of.borrow().get(id) {
            return *limits;
        }
        let _ = id;
        self.env.limits
    }

    fn next_number(&self) -> u64 {
        self.next_number.set(self.next_number.get() + 1);
        self.next_number.get()
    }

    // -- Calling ----------------------------------------------------------

    /// Runs `call` in `plugin`, with the app lent to it. `None` if it must
    /// not run: it was stopped, or too many calls are in each other.
    fn enter<R>(
        &self,
        plugin: &Rc<Plugin>,
        host: &mut dyn Lend,
        call: impl FnOnce(&Lua) -> mlua::Result<R>,
    ) -> Option<mlua::Result<R>> {
        if plugin.stopped.get().is_some() || self.clock.depth() >= self.env.limits.depth {
            return None;
        }
        let inside = Inside::new();
        self.clock.start(plugin.call_limit);

        let mut call = Some(call);
        let mut result = None;
        let caught = catch_unwind(AssertUnwindSafe(|| {
            host.lend(plugin, &mut |lua| {
                if let Some(call) = call.take() {
                    result = Some(call(lua)?);
                }
                Ok(())
            })
        }));
        let result = match caught {
            Ok(Ok(())) => result.ok_or_else(|| mlua::Error::runtime("internal error: not run")),
            Ok(Err(err)) => Err(err),
            Err(_) => {
                plugin.stop(Stop::Panic);
                Err(mlua::Error::runtime(Stop::Panic.row()))
            }
        };
        if inside.panicked() {
            plugin.stop(Stop::Panic);
        }
        if result.as_ref().is_err_and(is_memory_error) {
            plugin.stop(Stop::Memory);
        }
        let stopped = plugin.stopped.get().is_some();
        if stopped {
            let mut stopped_in = plugin.stopped_in.borrow_mut();
            stopped_in.get_or_insert_with(|| self.channel.borrow().clone());
        }
        self.clock.end(stopped);
        Some(result)
    }

    pub(crate) fn time_is_up(&self) -> bool {
        self.clock.is_up()
    }

    /// `tryExecPluginCommand`: the text to send to `channel`, usually empty.
    fn command(&self, host: &mut dyn Lend, words: &[String], channel: &str) -> String {
        enum Owner {
            Running(Rc<Plugin>, Function),
            Stopped(String),
        }
        let Some(name) = words.first() else {
            return String::new();
        };
        let owner = self.slots.borrow().values().find_map(|slot| {
            if let Some(plugin) = &slot.running {
                let handler = plugin.state.borrow().commands.get(name).cloned()?;
                return Some(match plugin.stopped.get() {
                    None => Owner::Running(Rc::clone(plugin), handler),
                    Some(stop) => Owner::Stopped(stop.notice(&one_line(&slot.meta.name))),
                });
            }
            let (stop, commands) = slot.stopped.as_ref()?;
            let notice = || Owner::Stopped(stop.notice(&one_line(&slot.meta.name)));
            commands.contains(name).then(notice)
        });
        let mut say =
            |text: &str| host.host(&mut |host| host.add_system_message(Some(channel), text));
        let (plugin, handler) = match owner {
            Some(Owner::Running(plugin, handler)) => (plugin, handler),
            Some(Owner::Stopped(notice)) => {
                say(&notice);
                return String::new();
            }
            None => {
                tracing::error!("No plugin owns the command {name}");
                return String::new();
            }
        };

        /// Puts the outer command's chat back.
        struct Restore<'a>(&'a RefCell<Option<String>>, Option<String>);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.replace(self.1.take());
            }
        }
        let outer = self.channel.replace(Some(channel.to_owned()));
        let restore = Restore(&self.channel, outer);
        let result = self.enter(&plugin, host, |lua| {
            let args = lua.create_table()?;
            args.set("words", words)?;
            args.set("channel", ChannelRef::open(lua, channel)?)?;
            optional_text(handler.call::<MultiValue>(args)?)
        });
        drop(restore);
        match result {
            Some(Ok(text)) => text.unwrap_or_default(),
            // One that was stopped has its own notice.
            Some(Err(err)) if plugin.stopped.get().is_none() => {
                let text = format!(
                    "Failed to evaluate command from plugin {}: {}",
                    one_line(&plugin.meta.name),
                    error_text(&err)
                );
                host.host(&mut |host| host.add_system_message(Some(channel), &text));
                plugin.note_error(text);
                String::new()
            }
            Some(Err(_)) | None => String::new(),
        }
    }

    /// `updateCustomCompletions`.
    fn complete(&self, host: &mut dyn Lend, request: &CompletionRequest) -> PluginCompletions {
        let plugins: Vec<Rc<Plugin>> = {
            let slots = self.slots.borrow();
            let fine = slots.values().filter(|slot| slot.error.is_none());
            fine.filter_map(|slot| slot.running.clone()).collect()
        };
        let mut results = PluginCompletions::default();
        for plugin in plugins {
            let callback = plugin.state.borrow().completion.clone();
            let Some(callback) = callback else {
                continue;
            };
            tracing::debug!("Processing custom completions from plugin {}", plugin.id);
            let result = self.enter(&plugin, host, |lua| {
                let event = lua.create_table()?;
                event.set("query", request.query.as_str())?;
                event.set("full_text_content", request.full_text.as_str())?;
                event.set("cursor_position", request.cursor)?;
                event.set("is_first_word", request.is_first_word)?;
                completion_list(&one_table(callback.call::<MultiValue>(event)?)?)
            });
            match result {
                Some(Ok(list)) if list.hide_others => return list,
                Some(Ok(list)) => results.values.extend(list.values),
                Some(Err(err)) => {
                    plugin.log_error("Got error while refreshing tab completion", &err);
                }
                None => {}
            }
        }
        results
    }

    // -- Waiting ----------------------------------------------------------

    pub(crate) fn wake(&self, after: Option<Duration>) {
        (self.env.wake)(after);
    }

    pub(crate) fn add_timer(&self, instance: u64, plugin: &str, at: Instant) -> u64 {
        let number = self.next_number();
        let due = Due {
            instance,
            plugin: plugin.to_owned(),
            kind: DueKind::Timer(number),
        };
        self.queue.borrow_mut().insert((at, number), due);
        number
    }

    fn tick(&self, host: &mut dyn Lend) {
        let started = Instant::now();
        loop {
            // What gets due meanwhile waits, or a timer that sets itself
            // again could go on forever.
            let due = {
                let mut queue = self.queue.borrow_mut();
                match queue.first_entry() {
                    Some(first) if first.key().0 <= started => first.remove(),
                    _ => return,
                }
            };
            self.run_due(host, &due);
            if started.elapsed() >= TICK {
                return;
            }
        }
    }

    fn run_due(&self, host: &mut dyn Lend, due: &Due) {
        let plugin = {
            let slots = self.slots.borrow();
            let running = slots.get(&due.plugin).and_then(|slot| slot.running.clone());
            running.filter(|plugin| plugin.instance == due.instance)
        };
        let Some(plugin) = plugin else {
            return;
        };
        match due.kind {
            DueKind::Timer(number) => {
                let callback = plugin.state.borrow_mut().timers.remove(&number);
                let Some(callback) = callback else {
                    return;
                };
                if let Some(Err(err)) = self.enter(&plugin, host, |_| callback.call::<()>(())) {
                    plugin.log_error("c2.later", &err);
                }
            }
        }
    }
}

#[cfg(test)]
impl Plugins {
    /// A running plugin.
    pub(crate) fn plugin(&self, id: &str) -> Option<Rc<Plugin>> {
        self.slots.borrow().get(id)?.running.clone()
    }

    pub(crate) fn set_allow_load(&self, allow: bool) {
        self.allow_load.set(allow);
    }

    /// Runs `call` in a plugin, as if it was a callback.
    pub(crate) fn call_in<H: 'static, R>(
        self: &Rc<Self>,
        host: &mut H,
        adapt: Adapt<H>,
        id: &str,
        call: impl FnOnce(&Lua) -> mlua::Result<R>,
    ) -> Option<mlua::Result<R>> {
        let plugin = self.plugin(id)?;
        let mut renderer = Renderer {
            renderer: host,
            adapt,
        };
        let result = self.enter(&plugin, &mut renderer, call);
        drop(plugin);
        self.handle(host, adapt, Event::Tick);
        result
    }
}

const SKIPPED: &str = "Not started, because Rusterino closed or stopped responding while \
    loading this plugin last time. Reload starts it again.";

/// A plugin's name for a line of chat.
fn one_line(name: &str) -> String {
    name.replace(['\r', '\n'], "")
}

/// `tryCall<T>`'s check for a single value.
fn one_value(values: MultiValue) -> mlua::Result<Option<Value>> {
    if values.len() > 1 {
        return Err(mlua::Error::runtime(format!(
            "Expected one value to be returned but {} values were returned",
            values.len()
        )));
    }
    Ok(values.into_iter().next())
}

fn wrong_type(expected: &str, value: Option<&Value>) -> mlua::Error {
    // The names of `sol::type`.
    let got = match value {
        None => "none",
        Some(Value::Nil) => "lua_nil",
        Some(Value::LightUserData(_)) => "lightuserdata",
        Some(value) => type_name(value),
    };
    mlua::Error::runtime(format!(
        "Expected {expected} to be returned but {got} was returned"
    ))
}

/// `tryCall<std::optional<QString>>`.
fn optional_text(values: MultiValue) -> mlua::Result<Option<String>> {
    match one_value(values)? {
        None | Some(Value::Nil) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.to_string_lossy())),
        other => Err(wrong_type("std::optional<QString>", other.as_ref())),
    }
}

/// `tryCall<sol::table>`.
fn one_table(values: MultiValue) -> mlua::Result<Table> {
    match one_value(values)? {
        Some(Value::Table(table)) => Ok(table),
        other => Err(wrong_type("sol::table", other.as_ref())),
    }
}

/// `CompletionList`.
fn completion_list(list: &Table) -> mlua::Result<PluginCompletions> {
    let hide_others = list.get::<Value>("hide_others")?;
    Ok(PluginCompletions {
        values: list
            .get::<Option<Vec<String>>>("values")?
            .unwrap_or_default(),
        hide_others: !matches!(hide_others, Value::Nil | Value::Boolean(false)),
    })
}

/// A file with the plugins the app was loading when it went down, one id a
/// line. A plugin that hangs or crashes the app while it loads would do so
/// again at every start.
struct Marker {
    path: PathBuf,
    ids: RefCell<BTreeSet<String>>,
}

impl Marker {
    fn read(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let ids = text.lines().filter(|line| !line.is_empty());
        Self {
            ids: RefCell::new(ids.map(str::to_owned).collect()),
            path,
        }
    }

    fn has(&self, id: &str) -> bool {
        self.ids.borrow().contains(id)
    }

    fn add(&self, id: &str) {
        if self.ids.borrow_mut().insert(id.to_owned()) {
            self.write();
        }
    }

    fn remove(&self, id: &str) {
        if self.ids.borrow_mut().remove(id) {
            self.write();
        }
    }

    fn write(&self) {
        let ids: Vec<String> = self.ids.borrow().iter().cloned().collect();
        let written = if ids.is_empty() {
            std::fs::remove_file(&self.path)
        } else {
            std::fs::write(&self.path, ids.join("\n") + "\n")
        };
        if let Err(err) = written {
            tracing::warn!("Could not write {}: {err}", self.path.display());
        }
    }
}
