//! Starting, ending and reloading.

use super::*;

fn ids(env: &Env) -> Vec<(String, bool, bool)> {
    let rows = env.app.plugins.rows();
    rows.into_iter()
        .map(|row| (row.id, row.enabled, row.loaded))
        .collect()
}

#[test]
fn only_enabled_valid_plugins_run() {
    let mut env = Env::new();
    env.write("on", &[], "print('hello', 1, nil, true)");
    env.write("off", &[], "print('never')");
    env.write("broken", &[], "print('never')");
    env.file("broken", "info.json", r#"{"name": 1}"#);

    // Plugins as a whole are off: nothing is even listed.
    env.app.handle(Event::Configure {
        enabled: false,
        ids: &["on".to_owned()],
    });
    assert!(env.app.plugins.rows().is_empty());

    env.enable(&["on", "broken"]);
    assert_eq!(
        ids(&env),
        [
            ("broken".to_owned(), true, false),
            ("off".to_owned(), false, false),
            ("on".to_owned(), true, true)
        ]
    );
    assert!(!env.row("broken").meta.is_valid());
    assert_eq!(env.prints("on"), ["hello 1 nil true"]);
    // The data directory is made when a plugin runs.
    assert!(env.plugin_dir("on").join("data").is_dir());
    assert!(!env.plugin_dir("off").join("data").exists());
    assert!(!env.plugin_dir("broken").join("data").exists());

    env.app.handle(Event::Configure {
        enabled: false,
        ids: &["on".to_owned()],
    });
    assert!(env.app.plugins.rows().is_empty());
}

#[test]
fn nothing_loads_before_the_window_is_there() {
    let mut env = Env::new();
    env.write("p", &[], "print('loaded')");
    env.app.plugins = Plugins::new(plugin_env(&env.dir, &env.wakes));
    env.enable(&["p"]);
    env.app.handle(Event::Tick);
    assert!(env.app.plugins.rows().is_empty());
    env.app.plugins.ready();
    env.app.handle(Event::Tick);
    assert_eq!(env.prints("p"), ["loaded"]);
}

#[test]
fn load_errors_are_kept() {
    let mut env = Env::new();
    env.write("runtime", &[], "print('before')\nerror('boom')");
    env.write("syntax", &[], "this is not lua");
    env.write("ours", &[], "c2.later(print, 0)");
    env.write("table", &[], "error({})");
    env.write("fine", &[], "");
    env.enable(&["runtime", "syntax", "ours", "table", "fine"]);
    let error = env.row("runtime").error.unwrap();
    assert!(error.starts_with("(runtime error) "), "{error}");
    assert!(error.ends_with("init.lua:2: boom"), "{error}");
    let error = env.row("syntax").error.unwrap();
    assert!(error.starts_with("(syntax error) "), "{error}");
    assert!(error.contains("init.lua:1: "), "{error}");
    assert_eq!(
        env.row("ours").error.unwrap(),
        "(runtime error) c2.later time must be strictly greater than zero."
    );
    let error = env.row("table").error.unwrap();
    assert!(error.starts_with("(runtime error) table: "), "{error}");
    assert_eq!(env.row("fine").error, None);
    // What ran before the error stays.
    assert_eq!(env.prints("runtime"), ["before"]);
    // The app didn't go down, so all of them are tried again.
    assert!(!env.dir.join("plugin-starting").exists());
}

#[test]
fn reload_reads_the_plugin_again() {
    let mut env = Env::with(&[], "c2.register_command('/one', function() end)");
    assert_eq!(env.app.commands.plugin_commands(), ["/one"]);
    env.write("p", &[], "c2.register_command('/two', function() end)");
    env.app.handle(Event::Reload("p"));
    assert_eq!(env.row("p").commands, ["/two"]);
    assert_eq!(env.app.commands.plugin_commands(), ["/two"]);
    env.app.handle(Event::Reload("nope"));

    // A broken one can be repaired.
    env.write("p", &[], "error('x')");
    env.app.handle(Event::Reload("p"));
    assert!(env.row("p").error.is_some());
    env.write("p", &[], "print('works')");
    env.app.handle(Event::Reload("p"));
    assert_eq!(env.row("p").error, None);
    env.file("p", "info.json", "{}");
    env.app.handle(Event::Reload("p"));
    assert!(!env.row("p").meta.is_valid() && !env.row("p").loaded);
    env.write("p", &[], "print('works')");
    env.app.handle(Event::Reload("p"));
    assert!(env.row("p").loaded);

    // A disabled one stays off.
    env.enable(&[]);
    env.app.handle(Event::Reload("p"));
    assert!(!env.row("p").loaded);
    assert!(env.app.commands.plugin_commands().is_empty());

    // One that is gone goes from the list.
    std::fs::remove_dir_all(env.plugin_dir("p")).unwrap();
    env.app.handle(Event::Reload("p"));
    assert!(env.app.plugins.rows().is_empty());
}

#[test]
fn nothing_of_a_reloaded_plugin_is_left() {
    let mut env = Env::with(
        &[],
        r#"
        local all = { c2, c2.Channel.by_name("mm2pl") }
        all[3] = all
        c2.register_command("/x", function() return all end)
        c2.register_callback(0, function() return all end)
        c2.later(function() print(all) end, 1000)
        "#,
    );
    let before = Rc::downgrade(&env.app.plugins.plugin("p").unwrap());
    assert!(before.upgrade().is_some());
    env.app.run("mm2pl", "/x");
    env.app.handle(Event::Reload("p"));
    assert!(before.upgrade().is_none());
    let again = Rc::downgrade(&env.app.plugins.plugin("p").unwrap());
    env.app.plugins.stop();
    assert!(again.upgrade().is_none());
    assert!(env.app.plugins.rows().is_empty());
    // Its commands go when the app can be told.
    env.app.handle(Event::Tick);
    assert!(env.app.commands.plugin_commands().is_empty());
    assert!(env.app.plugins.rows().is_empty());
    // The app stays open after all.
    env.app.plugins.resume();
    env.app.handle(Event::Tick);
    assert!(env.row("p").loaded);
    assert_eq!(env.app.commands.plugin_commands(), ["/x"]);
}

/// The app reloads a plugin while its command runs.
#[test]
fn a_plugin_can_be_reloaded_from_its_own_command() {
    let mut env = Env::with(
        &[],
        r#"
        print("start")
        c2.register_command("/reload", function(ctx)
            ctx.channel:send_message("RELOAD")
            print("still running")
            return "done"
        end)
        "#,
    );
    let plugins = Rc::clone(&env.app.plugins);
    let words = ["/reload".to_owned()];
    let event = Event::Command {
        words: &words,
        channel: "mm2pl",
    };
    /// What the settings page does, from inside of a call.
    struct Reloads<'a>(&'a mut App);
    impl PluginHost for Reloads<'_> {
        fn state(&self) -> &ChatState {
            &self.0.state
        }
        fn send_message(&mut self, channel: &str, text: &str, _: bool) {
            if text == "RELOAD" {
                self.0.handle(Event::Reload("p"));
                self.0.handle(Event::Configure {
                    enabled: true,
                    ids: &["p".to_owned()],
                });
                self.0.handle(Event::Rescan);
            }
            self.0.sent.push(format!("{channel}: {text}"));
        }
        fn add_system_message(&mut self, channel: Option<&str>, text: &str) {
            self.0.add_system_message(channel, text);
        }
        fn register_command(&mut self, name: &str) -> bool {
            self.0.register_command(name)
        }
        fn unregister_command(&mut self, name: &str) {
            self.0.unregister_command(name);
        }
    }
    let reply = plugins.handle(&mut env.app, |app, f| f(&mut Reloads(app)), event);
    assert_eq!(reply.text, "done");
    // It ran to its end, and then started again.
    assert_eq!(env.prints("p"), ["start", "still running", "start"]);
    assert_eq!(env.app.commands.plugin_commands(), ["/reload"]);
}

#[test]
fn rescan_leaves_running_plugins_alone() {
    let mut env = Env::with(&[], "print('start')");
    env.write("gone", &[], "c2.register_command('/gone', print)");
    env.app.handle(Event::Rescan);
    env.enable(&["p", "gone"]);
    assert_eq!(env.app.commands.plugin_commands(), ["/gone"]);

    env.write("new", &[], "print('never')");
    std::fs::remove_dir_all(env.plugin_dir("gone")).unwrap();
    env.app.handle(Event::Rescan);
    assert_eq!(
        ids(&env),
        [
            ("new".to_owned(), false, false),
            ("p".to_owned(), true, true)
        ]
    );
    assert!(env.app.commands.plugin_commands().is_empty());
    assert_eq!(env.prints("p"), ["start"]);

    // One that can't be read isn't listed, one that is invalid is. Repaired
    // it starts, because it is enabled.
    env.file("new", "info.json", "{");
    env.enable(&["p", "new"]);
    assert_eq!(ids(&env).len(), 1);
    env.file("new", "info.json", "{}");
    env.app.handle(Event::Rescan);
    assert!(!env.row("new").meta.is_valid() && !env.row("new").loaded);
    env.write("new", &[], "print('repaired')");
    env.app.handle(Event::Rescan);
    assert_eq!(env.prints("new"), ["repaired"]);
}

#[test]
fn command_names_are_free_again_after_a_plugin() {
    let mut env = Env::new();
    let script = r#"
        print(c2.register_command("/shared", function() return NAME end))
        print(c2.register_command("/ban", function() end))
    "#;
    env.write("a", &[], &format!("NAME = 'a'\n{script}"));
    env.write("b", &[], &format!("NAME = 'b'\n{script}"));
    env.enable(&["a", "b"]);
    assert_eq!(env.prints("a"), ["true", "false"]);
    assert_eq!(env.prints("b"), ["false", "false"]);
    env.app.run("mm2pl", "/shared");
    env.enable(&["b"]);
    env.app.handle(Event::Reload("b"));
    assert_eq!(env.prints("b")[2..], ["true", "false"]);
    env.app.run("mm2pl", "/shared");
    assert_eq!(env.app.sent, ["mm2pl: a", "mm2pl: b"]);
}

#[test]
fn a_plugin_the_app_went_down_with_is_skipped_once() {
    let mut env = Env::new();
    env.write("bad", &[], "print('loaded')");
    env.write("fine", &[], "print('loaded')");
    let marker = env.dir.join("plugin-starting");
    std::fs::write(&marker, "bad\n").unwrap();
    env.restart();
    env.enable(&["bad", "fine"]);
    assert!(!env.row("bad").loaded && env.row("fine").loaded);
    let notice = env.row("bad").notice.unwrap();
    assert!(notice.starts_with("Not started, because Rusterino closed or stopped responding"));
    // Also the next time, until someone does something about it.
    env.restart();
    env.enable(&["bad", "fine"]);
    assert!(!env.row("bad").loaded);
    env.app.handle(Event::Reload("bad"));
    assert!(env.row("bad").loaded);
    assert_eq!(env.row("bad").notice, None);
    assert!(!marker.exists());

    // Off and on again is as good.
    std::fs::write(&marker, "bad\n").unwrap();
    env.restart();
    env.enable(&["bad"]);
    assert!(!env.row("bad").loaded);
    env.enable(&[]);
    assert_eq!(env.row("bad").notice, None);
    env.enable(&["bad"]);
    assert!(env.row("bad").loaded);
}

/// The file says which plugin is being loaded, while it is.
#[test]
fn the_marker_names_the_plugin_that_loads() {
    let mut env = Env::new();
    env.write(
        "p",
        &[],
        "c2.Channel.by_name('mm2pl'):send_message('MARKER')",
    );
    struct Reads<'a>(&'a mut App, PathBuf);
    impl PluginHost for Reads<'_> {
        fn state(&self) -> &ChatState {
            &self.0.state
        }
        fn send_message(&mut self, _: &str, _: &str, _: bool) {
            self.0.sent.push(std::fs::read_to_string(&self.1).unwrap());
        }
        fn add_system_message(&mut self, _: Option<&str>, _: &str) {}
        fn register_command(&mut self, _: &str) -> bool {
            true
        }
        fn unregister_command(&mut self, _: &str) {}
    }
    let marker = env.dir.join("plugin-starting");
    env.app.sent.push(marker.to_string_lossy().into_owned());
    let plugins = Rc::clone(&env.app.plugins);
    let event = Event::Configure {
        enabled: true,
        ids: &["p".to_owned()],
    };
    plugins.handle(
        &mut env.app,
        |app, f| {
            let marker = PathBuf::from(&app.sent[0]);
            f(&mut Reads(app, marker));
        },
        event,
    );
    assert_eq!(env.app.sent[1], "p\n");
    assert!(!marker.exists());
}

#[test]
fn safe_mode_lists_plugins_without_running_them() {
    let mut env = Env::new();
    env.write("p", &[], "print('never')");
    env.app.plugins = Plugins::new(PluginEnv {
        safe_mode: true,
        ..plugin_env(&env.dir, &env.wakes)
    });
    env.app.plugins.ready();
    env.enable(&["p"]);
    env.app.handle(Event::Reload("p"));
    assert_eq!(ids(&env), [("p".to_owned(), true, false)]);
    assert!(env.prints("p").is_empty());
}

#[test]
fn windows_files_and_shebangs_load() {
    let mut env = Env::new();
    env.write("bom", &[], "\u{feff}print('bom')\r\nprint(2)\r\n");
    env.write("hash", &[], "#!/usr/bin/lua\nerror('line 2')");
    env.write("Zoë's Plugin", &[], "print('name')");
    env.write("binary", &[], "");
    env.file("binary", "init.lua", b"\x1bLua\x54\x00");
    env.enable(&["bom", "hash", "Zoë's Plugin", "binary"]);
    assert_eq!(env.prints("bom"), ["bom", "2"]);
    assert!(env.row("hash").error.unwrap().ends_with(":2: line 2"));
    assert_eq!(env.prints("Zoë's Plugin"), ["name"]);
    let error = env.row("binary").error.unwrap();
    assert!(error.contains("attempt to load a binary chunk"), "{error}");
}
