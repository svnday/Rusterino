//! No plugin freezes, fills up or crashes the app, or gets another one
//! stopped.

use super::*;

const TOO_LONG: &str = "This plugin was stopped because it took longer than 3 seconds.";
const TOO_BIG: &str = "This plugin was stopped because it used more than 256 MB of memory.";
const PANICKED: &str = "This plugin was stopped because of an internal error in Rusterino.";

/// `id` with the limits of a test, and `healthy` with the usual ones.
fn two(id: &str, init: &str) -> Env {
    let mut env = Env::new();
    env.tighten(id);
    env.write(id, &["FilesystemRead", "FilesystemWrite"], init);
    env.write(
        "healthy",
        &[],
        "c2.register_command('/fine', function(ctx) return 'fine' end)",
    );
    env.enable(&[id, "healthy"]);
    env
}

/// Runs `text`, and checks that it came back and only stopped `id`.
fn stops(env: &mut Env, id: &str, text: &str, why: &str) {
    let started = Instant::now();
    env.app.run("mm2pl", text);
    assert!(started.elapsed() < Duration::from_secs(10), "{text}");
    is_stopped(env, id, why);
}

fn is_stopped(env: &mut Env, id: &str, why: &str) {
    let row = env.row(id);
    assert_eq!(row.notice.as_deref(), Some(why), "{:?}", env.app.system);
    assert!(!row.loaded);
    let sent = env.app.sent.len();
    env.app.run("mm2pl", "/fine");
    assert_eq!(env.app.sent[sent..], ["mm2pl: fine"]);
    assert_eq!(env.row("healthy").notice, None);
}

#[test]
fn endless_code_is_stopped() {
    let forever = "while true do end";
    for (what, code) in [
        ("a loop", forever.to_owned()),
        (
            "caught",
            format!("while true do pcall(function() {forever} end) end"),
        ),
        (
            "caught by nested calls",
            format!("local function f() pcall(f) {forever} end while true do pcall(f) end"),
        ),
        (
            "an error handler",
            format!("while true do xpcall(error, function() {forever} end) end"),
        ),
        (
            "an error handler for the end",
            format!("xpcall(function() {forever} end, function() {forever} end)"),
        ),
        (
            "a coroutine",
            format!("coroutine.wrap(function() {forever} end)()"),
        ),
        (
            "coroutines caught",
            format!(
                "while true do coroutine.resume(coroutine.create(function() {forever} end)) end"
            ),
        ),
        (
            "many coroutines",
            "while true do coroutine.wrap(function() end)() end".to_owned(),
        ),
        (
            "coroutines in coroutines",
            "local function f() while true do coroutine.wrap(f)() end end
             while true do pcall(f) end"
                .to_owned(),
        ),
        (
            "tostring",
            format!("print(setmetatable({{}}, {{ __tostring = function() {forever} end }}))"),
        ),
        (
            "sorting",
            "local t = {} for i = 1, 1e5 do t[i] = i % 1000 end
             while true do table.sort(t, function(a, b) return a > b end) end"
                .to_owned(),
        ),
        (
            "gsub",
            "local s = ('x'):rep(1000) while true do s:gsub('.', function() end) end".to_owned(),
        ),
        (
            "to-be-closed variables",
            format!(
                "for i = 1, 100 do
                    local x <close> = setmetatable({{}}, {{ __close = function() {forever} end }})
                 end"
            ),
        ),
        // An endless one there is one of the two things nothing stops. The
        // other is a slow pattern (`docs/plugins.md`).
        (
            "a variable closed by the end",
            format!(
                "local function close() ctx.channel:add_system_message('x') error('y') end
                 local x <close> = setmetatable({{}}, {{ __close = close }})
                 local y <close> = x {forever}"
            ),
        ),
        (
            "the app",
            "while true do ctx.channel:add_system_message('x') end".to_owned(),
        ),
        (
            "the app, caught",
            "while true do pcall(ctx.channel.add_system_message, ctx.channel, 'x') end".to_owned(),
        ),
        (
            "files",
            "while true do pcall(function()
                local f = io.open('x', 'w') f:write('x') f:close()
             end) end"
                .to_owned(),
        ),
    ] {
        eprintln!("{what}");
        let init = format!("c2.register_command('/bad', function(ctx) {code} end)");
        let mut env = two("bad", &init);
        assert_eq!(env.row("bad").error, None);
        stops(&mut env, "bad", "/bad", TOO_LONG);
        let notice = env.app.system.last().unwrap();
        assert_eq!(
            notice,
            "mm2pl: The plugin Plugin bad was stopped because it took longer than 3 seconds. \
             Settings > Plugins > Reload starts it again."
        );
    }
}

#[test]
fn a_stopped_plugins_command_stays_taken() {
    let mut env = two(
        "bad",
        "c2.register_command('/note', function(ctx) while ctx.words[2] == 'x' do end end)",
    );
    stops(&mut env, "bad", "/note x", TOO_LONG);
    let (sent, notices) = (env.app.sent.len(), env.app.system.len());
    // Nothing private goes to chat, and it says why nothing happened.
    env.app.run("mm2pl", "/note my password");
    assert_eq!(env.app.sent.len(), sent);
    assert_eq!(env.app.system.len(), notices + 1);
    assert_eq!(env.app.system[notices], env.app.system[notices - 1]);
    // Another plugin can't have the name either.
    env.write("other", &[], "print(c2.register_command('/note', print))");
    env.app.handle(Event::Rescan);
    env.enable(&["bad", "healthy", "other"]);
    assert_eq!(env.prints("other"), ["false"]);

    env.app.handle(Event::Reload("bad"));
    assert_eq!(env.row("bad").notice, None);
    assert!(env.row("bad").loaded);
    env.app.run("mm2pl", "/note y");
    assert_eq!(env.app.system.len(), notices + 1);

    stops(&mut env, "bad", "/note x", TOO_LONG);
    env.enable(&["healthy"]);
    env.app.run("mm2pl", "/note public");
    assert_eq!(env.app.sent.last().unwrap(), "mm2pl: /note public");
}

#[test]
fn endless_code_at_the_start_is_stopped() {
    for code in [
        "c2.register_command('/x', print) while true do end",
        "c2.later(function() while true do end end, 1)",
        "c2.register_callback(0, function() while true do end end)",
    ] {
        let mut env = two("bad", code);
        let tab = chatterino_core::completion::CompletionRequest {
            query: "x".to_owned(),
            full_text: "x".to_owned(),
            cursor: 1,
            is_first_word: true,
        };
        env.app.handle(Event::Complete(&tab));
        env.wait_until(|env| env.row("bad").notice.is_some());
        is_stopped(&mut env, "bad", TOO_LONG);
        // Nobody typed a command, so it is said in the chat that is open.
        assert!(env.app.system[0].starts_with("(selected): The plugin Plugin bad was stopped"));
        assert_eq!(env.app.system.len(), 1);
    }
}

/// Lua runs finalizers whenever it likes, without the hook, and when a
/// state is closed.
#[test]
fn finalizers_never_run() {
    let mut env = two(
        "bad",
        r#"
        local loop = { __gc = function() print("no") while true do end end }
        kept = setmetatable({}, loop)
        assert(getmetatable(kept) == loop and loop.__gc)
        for i = 1, 1000 do setmetatable({}, loop) end
        -- Lua looks a finalizer up later if there was anything.
        local later = { __gc = false }
        setmetatable({}, later)
        later.__gc = loop.__gc
        assert(rawget(later, "__gc") == loop.__gc)
        assert(pcall(setmetatable, 1, loop) == false and loop.__gc)
        collectgarbage()
        print("done")
        "#,
    );
    assert_eq!(env.row("bad").error, None);
    let started = Instant::now();
    env.app.handle(Event::Reload("bad"));
    env.enable(&[]);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(env.prints("bad"), ["done", "done"]);
}

#[test]
fn the_plugin_that_hangs_is_to_blame() {
    // `a` calls `b`, which never ends.
    let mut env = Env::new();
    env.tighten("a");
    env.tighten("b");
    env.write(
        "healthy",
        &[],
        "c2.register_command('/fine', function() return 'fine' end)",
    );
    let a = r#"
        c2.register_command("/a", function(ctx)
            ctx.channel:send_message("/b", true)
            ctx.channel:add_system_message("a goes on")
            local sum = 0
            for i = 1, 1000 do sum = sum + i end
            return "a finished"
        end)
        c2.register_command("/loop", function(ctx)
            while true do pcall(ctx.channel.send_message, ctx.channel, "/quick", true) end
        end)
        c2.register_command("/slow", function(ctx)
            local start = c2.DateTime.current_utc():to_unix_milliseconds()
            while c2.DateTime.current_utc():to_unix_milliseconds() < start + 150 do end
            ctx.channel:send_message("/slowish", true)
            for i = 1, 1000 do end
        end)
        "#;
    let b = r#"
        c2.register_command("/b", function(ctx) while true do end end)
        c2.register_command("/quick", function(ctx) print("quick") end)
        c2.register_command("/slowish", function(ctx)
            local start = c2.DateTime.current_utc():to_unix_milliseconds()
            while c2.DateTime.current_utc():to_unix_milliseconds() < start + 100 do end
        end)
        "#;
    env.write("a", &[], a);
    env.write("b", &[], b);
    env.enable(&["a", "b", "healthy"]);
    stops(&mut env, "b", "/a", TOO_LONG);
    assert_eq!(env.row("a").notice, None);
    assert_eq!(env.app.sent, ["mm2pl: a finished", "mm2pl: fine"]);
    assert_eq!(env.app.system[0], "mm2pl: a goes on");

    // `a` calls `b` again and again, which is quick each time.
    env.app.handle(Event::Reload("b"));
    stops(&mut env, "a", "/loop", TOO_LONG);
    assert_eq!(env.row("b").notice, None);
    assert!(!env.prints("b").is_empty());

    // `a` had used up most of its time. `b` still has all of its own.
    env.app.handle(Event::Reload("a"));
    stops(&mut env, "a", "/slow", TOO_LONG);
    assert_eq!(env.row("b").notice, None);
}

#[test]
fn a_plugin_that_grows_is_stopped() {
    for (what, code) in [
        ("tables", "local t = {} for i = 1, 1e9 do t[i] = { i } end"),
        ("a text", "local s = 'x' while true do s = s .. s end"),
        ("rep", "local s = ('x'):rep(1e9)"),
        (
            "caught",
            "pcall(function() local s = ('x'):rep(1e9) end) while true do end",
        ),
        (
            "caught in a coroutine",
            "coroutine.resume(coroutine.create(function() local s = ('x'):rep(1e9) end))
             print('went on')",
        ),
        (
            "wrapped",
            "pcall(coroutine.wrap(function() local s = ('x'):rep(1e9) end)) print('went on')",
        ),
        (
            "a file",
            "local f = io.open('big', 'w')
             local mb = ('x'):rep(1e6)
             for i = 1, 20 do f:write(mb) end
             f:close()
             pcall(function() return io.open('big'):read('a') end)
             print('went on')",
        ),
    ] {
        eprintln!("{what}");
        let init = format!("c2.register_command('/bad', function(ctx) {code} end)");
        let mut env = two("bad", &init);
        stops(&mut env, "bad", "/bad", TOO_BIG);
        assert!(env.prints("bad").is_empty(), "{what}");
        assert_eq!(env.app.system.len(), 1, "{:?}", env.app.system);
    }

    // A bit at every call.
    let mut env = two(
        "bad",
        "local all = {}
         c2.register_command('/bad', function() all[#all + 1] = ('x'):rep(1e6) .. #all end)",
    );
    for _ in 0..5 {
        env.app.run("mm2pl", "/bad");
        assert!(env.row("bad").loaded);
    }
    for _ in 0..5 {
        env.app.run("mm2pl", "/bad");
    }
    is_stopped(&mut env, "bad", TOO_BIG);
}

#[test]
fn a_panic_ends_the_plugin_only() {
    for code in [
        "ctx.channel:send_message('panic on purpose')",
        "print(pcall(ctx.channel.send_message, ctx.channel, 'panic on purpose'))",
        "coroutine.wrap(function() ctx.channel:send_message('panic on purpose') end)()",
        "local ok = xpcall(ctx.channel.send_message, print, ctx.channel, 'panic on purpose')",
        "pcall(ctx.channel.send_message, ctx.channel, '/bad', true)
         ctx.channel:send_message('panic on purpose')",
    ] {
        let init = format!("c2.register_command('/bad', function(ctx) {code} end)");
        let mut env = two("bad", &init);
        stops(&mut env, "bad", "/bad", PANICKED);
        // The app is as it was.
        env.app.handle(Event::Reload("bad"));
        assert!(env.row("bad").loaded);
    }
    // Panics outside of plugins aren't theirs.
    assert!(!crate::is_plugin_panic());
}

/// Runs `test` with the stack the app has on Windows ([`crate`]'s user sets
/// it), where a test's own would be 2 MB.
fn with_the_apps_stack(test: impl FnOnce() + Send) {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(8 << 20);
        let run = thread.spawn_scoped(scope, test).unwrap().join();
        run.unwrap();
    });
}

#[test]
fn commands_that_run_themselves_end() {
    with_the_apps_stack(|| {
        let mut env = Env::with(
            &[],
            r#"
            count = 0
            c2.register_command("/again", function(ctx)
                count = count + 1
                ctx.channel:send_message("/again", true)
                return "called"
            end)
            "#,
        );
        env.app.run("mm2pl", "/again");
        assert_eq!(env.script::<i64>("return count").unwrap(), 63);
        assert_eq!(env.app.sent.len(), 63);
        assert!(env.row("p").loaded);
    });
}

#[test]
fn deep_plugins_fit_on_the_stack() {
    with_the_apps_stack(|| {
        let mut env = Env::new();
        for (id, next) in [("a", "/b"), ("b", "/c"), ("c", "/none")] {
            let init = format!(
                r#"
                c2.register_command("/{id}", function(ctx)
                    local deepest = 0
                    local function deeper(depth)
                        deepest = math.max(deepest, depth)
                        if depth == 185 then
                            ctx.channel:send_message("{next}", true)
                        end
                        ("x"):gsub("x", function() deeper(depth + 1) end)
                    end
                    print(pcall(deeper, 1))
                    print(deepest)
                end)
                "#
            );
            env.write(id, &[], &init);
        }
        env.enable(&["a", "b", "c"]);
        env.app.run("mm2pl", "/a");
        for id in ["a", "b", "c"] {
            let prints = env.prints(id);
            assert!(prints[0].contains("C stack overflow"), "{prints:?}");
            assert!(prints[1].parse::<u32>().unwrap() >= 185, "{prints:?}");
        }
        assert_eq!(env.app.sent, ["mm2pl: /none"]);
    });
}

#[test]
fn our_own_long_loops_watch_the_time() {
    // A small table that refers to itself, and one with a wide indentation.
    let mut env = two(
        "bad",
        r#"
        local json = require("chatterino.json")
        c2.register_command("/bad", function(ctx)
            local t = {}
            for _ = 1, 40 do t = { t, t } end
            pcall(json.stringify, t)
            print("went on")
        end)
        "#,
    );
    stops(&mut env, "bad", "/bad", TOO_LONG);
    assert!(env.prints("bad").is_empty());

    let mut env = Env::with(
        &[],
        r#"
        json = require("chatterino.json")
        wide = { pretty = true, indent_size = 1e9, indent_char = "\t" }
        "#,
    );
    let text: String = env.script("return json.stringify({ 1 }, wide)").unwrap();
    assert_eq!(text, format!("[\n{}1\n]", "\t".repeat(64)));
    let err: String = env
        .script(
            "local t = 1
             for _ = 1, 250 do t = { t } end
             local all = {}
             for i = 1, 100 do all[i] = t end
             local _, err = pcall(json.stringify, all, wide)
             return err",
        )
        .unwrap();
    assert_eq!(err, "Output is too large");
}
