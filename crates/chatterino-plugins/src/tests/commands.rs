//! Commands, completion and timers.

use chatterino_core::completion::{CompletionRequest, PluginCompletions};

use super::*;

/// `testCommands`
#[test]
fn chatterinos_command_test() {
    let mut env = Env::with(
        &[],
        r#"
        _G.called = false
        _G.words = nil
        _G.channel = nil
        c2.register_command("/test", function(ctx)
            _G.called = true
            _G.words = ctx.words
            _G.channel = ctx.channel
        end)
        "#,
    );
    assert_eq!(env.app.commands.plugin_commands(), ["/test"]);
    assert_eq!(env.row("p").commands, ["/test"]);
    env.app.run("mm2pl", "/test with arguments");
    assert!(env.script::<bool>("return called").unwrap());
    assert_eq!(
        env.script::<Vec<String>>("return words").unwrap(),
        ["/test", "with", "arguments"]
    );
    assert_eq!(
        env.script::<String>("return channel:get_name()").unwrap(),
        "mm2pl"
    );
    assert!(env.app.sent.is_empty() && env.app.system.is_empty());
}

#[test]
fn what_a_command_returns_is_sent() {
    let mut env = Env::with(
        &[],
        r#"
        c2.register_command("/shout", function(ctx)
            table.remove(ctx.words, 1)
            ctx.channel:send_message(table.concat(ctx.words, " "):upper())
            ctx.channel:send_message("/ban\nmm2pl", true)
            ctx.channel:add_system_message("two\nlines")
            return "sent by " .. ctx.channel:get_name()
        end)
        "#,
    );
    env.app.run("mm2pl", "/shout hello world");
    assert_eq!(
        env.app.sent,
        [
            "mm2pl: HELLO WORLD",
            "mm2pl: built-in",
            "mm2pl: sent by mm2pl"
        ]
    );
    assert_eq!(env.app.system, ["mm2pl: two lines"]);
}

/// The cases of `tryCallTest` that commands can meet.
#[test]
fn commands_that_return_something_else() {
    let mut env = Env::with(&[], "");
    for (returned, why) in [
        ("", None),
        ("nil", None),
        ("''", None),
        (
            "{ a = 'b' }",
            Some("Expected std::optional<QString> to be returned but table was returned"),
        ),
        (
            "12",
            Some("Expected std::optional<QString> to be returned but number was returned"),
        ),
        (
            "false",
            Some("Expected std::optional<QString> to be returned but boolean was returned"),
        ),
        (
            "'a', 'b'",
            Some("Expected one value to be returned but 2 values were returned"),
        ),
        ("error('nope', 0)", Some("nope")),
        ("error('I failed :)')", Some("init.lua:1: I failed :)")),
        ("error({ 1 })", Some("table: ")),
    ] {
        env.app.system.clear();
        let init = format!("c2.register_command('/x', function() return {returned} end)");
        env.write("p", &[], &init);
        env.app.handle(Event::Reload("p"));
        assert_eq!(env.row("p").runtime_error, None);
        env.app.run("mm2pl", "/x");
        assert!(env.app.sent.is_empty(), "{returned}");
        let Some(why) = why else {
            assert!(env.app.system.is_empty(), "{returned}");
            assert_eq!(env.row("p").runtime_error, None);
            continue;
        };
        let [text] = &env.app.system[..] else {
            panic!("{:?}", env.app.system);
        };
        let start = "mm2pl: Failed to evaluate command from plugin Plugin p: ";
        assert!(text.starts_with(start) && text.contains(why), "{text}");
        let noted = env.row("p").runtime_error.unwrap().text;
        assert_eq!(format!("mm2pl: {noted}"), *text);
    }
}

#[test]
fn completions_that_return_something_else() {
    let mut env = Env::with(&[], "");
    for (returned, why) in [
        (
            "",
            "Expected sol::table to be returned but none was returned",
        ),
        (
            "nil",
            "Expected sol::table to be returned but lua_nil was returned",
        ),
        (
            "'x'",
            "Expected sol::table to be returned but string was returned",
        ),
        (
            "{}, {}",
            "Expected one value to be returned but 2 values were returned",
        ),
    ] {
        let init = format!("c2.register_callback(0, function() return {returned} end)");
        env.write("p", &[], &init);
        env.app.handle(Event::Reload("p"));
        assert_eq!(complete(&mut env, "x"), PluginCompletions::default());
        assert_eq!(
            env.row("p").runtime_error.unwrap().text,
            format!("Got error while refreshing tab completion - {why}")
        );
    }
}

fn complete(env: &mut Env, query: &str) -> PluginCompletions {
    let request = CompletionRequest {
        query: query.to_owned(),
        full_text: query.to_owned(),
        cursor: query.len(),
        is_first_word: true,
    };
    env.app.handle(Event::Complete(&request)).completions
}

fn completions(values: &[&str], hide_others: bool) -> PluginCompletions {
    PluginCompletions {
        values: values.iter().map(|value| (*value).to_owned()).collect(),
        hide_others,
    }
}

/// `testCompletion`
#[test]
fn chatterinos_completion_test() {
    let mut env = Env::with(
        &[],
        r#"
        c2.register_callback(
            c2.EventType.CompletionRequested,
            function(ev)
                _G.query = ev.query
                _G.full_text_content = ev.full_text_content
                _G.cursor_position = ev.cursor_position
                _G.is_first_word = ev.is_first_word
                if ev.query == "exclusive" then
                    return {
                        hide_others = true,
                        values = {"Completion1", "Completion2"}
                    }
                end
                return {
                    hide_others = false,
                    values = {"Completion"},
                }
            end
        )
        "#,
    );
    for (query, full_text, cursor, is_first_word, answer) in [
        ("foo", "foo", 3, true, completions(&["Completion"], false)),
        (
            "exclusive",
            "foo exclusive",
            13,
            false,
            completions(&["Completion1", "Completion2"], true),
        ),
    ] {
        let request = CompletionRequest {
            query: query.to_owned(),
            full_text: full_text.to_owned(),
            cursor,
            is_first_word,
        };
        let reply = env.app.handle(Event::Complete(&request));
        assert_eq!(reply.completions, answer);
        let seen: (String, String, usize, bool) = env
            .script("return query, full_text_content, cursor_position, is_first_word")
            .unwrap();
        assert_eq!(
            seen,
            (
                query.to_owned(),
                full_text.to_owned(),
                cursor,
                is_first_word
            )
        );
    }
}

#[test]
fn completions_of_several_plugins() {
    let mut env = Env::new();
    env.write(
        "a",
        &[],
        r#"
        c2.register_callback(c2.EventType.CompletionRequested, function(event)
            if event.query == "boom" then error("broken") end
            return { hide_others = event.query == "!jo", values = { "a1", "a2" } }
        end)
        assert(not pcall(c2.register_callback, 7, function() end))
        "#,
    );
    env.write(
        "b",
        &[],
        "c2.register_callback(0, function() return { values = { 'b1' } } end)",
    );
    env.write("c", &[], "");
    // `init.lua` failed after it registered something.
    env.write(
        "d",
        &[],
        "c2.register_callback(0, function() return { values = { 'd1' } } end) error('x')",
    );
    env.enable(&["d", "c", "b", "a"]);
    assert_eq!(
        complete(&mut env, "x"),
        completions(&["a1", "a2", "b1"], false)
    );
    assert_eq!(complete(&mut env, "!jo"), completions(&["a1", "a2"], true));
    // One that fails is skipped.
    assert_eq!(complete(&mut env, "boom"), completions(&["b1"], false));
    let error = env.row("a").runtime_error.unwrap().text;
    assert!(error.ends_with("init.lua:3: broken"), "{error}");
}

/// `testTimerRec`
#[test]
fn chatterinos_timer_test() {
    let mut env = Env::with(
        &[],
        r#"
        local i = 0
        f = function()
            i = i + 1
            c2.log(c2.LogLevel.Info, "cb", i)
            if i < 1024 then
                c2.later(f, 1)
            else
                done = true
            end
        end
        c2.later(f, 1)
        "#,
    );
    env.wait_until(|env| env.app.plugins.next_due().is_none());
    assert!(env.script::<bool>("return done").unwrap());
    assert_eq!(env.prints("p").last().unwrap(), "cb 1024");
    assert!(env.wakes.load(Ordering::SeqCst) >= 1024);
}

#[test]
fn timers_run_in_order_and_once() {
    let mut env = Env::with(
        &[],
        r#"
        print(pcall(c2.later, print, 0))
        print(pcall(c2.later, print, -1))
        print(pcall(c2.later, print, 0.9))
        c2.later(function() print("never") end, 2147483647)
        c2.later(function() print("third") end, 40)
        c2.later(function() print("first") c2.later(function() print("second") end, 1) end, 5)
        c2.later(function() error("timer broke") end, 50)
        "#,
    );
    let error = "false c2.later time must be strictly greater than zero.";
    assert_eq!(env.prints("p"), [error; 3]);
    env.wait_until(|env| env.row("p").runtime_error.is_some());
    assert_eq!(env.prints("p")[3..], ["first", "second", "third"]);
    let text = env.row("p").runtime_error.unwrap().text;
    assert!(text.starts_with("c2.later - "), "{text}");
    assert!(text.ends_with("init.lua:8: timer broke"), "{text}");
    // Only the one that takes 24 days is left, and goes with the plugin.
    let left = env.app.plugins.next_due().unwrap() - Instant::now();
    assert!(left > Duration::from_secs(24 * 24 * 3600));
    env.enable(&[]);
    assert_eq!(env.app.plugins.next_due(), None);
}

#[test]
fn only_so_many_timers_wait() {
    let env = Env::with(
        &[],
        "while pcall(c2.later, print, 1e6) do count = (count or 0) + 1 end
         print(count, pcall(c2.later, print, 1))",
    );
    assert_eq!(
        env.prints("p"),
        ["10000 false c2.later: too many callbacks are waiting"]
    );
}

#[test]
fn timers_leave_the_app_time_to_draw() {
    let mut env = Env::new();
    for id in ["a", "b", "c"] {
        env.write(
            id,
            &[],
            r#"
            count = 0
            local function work()
                c2.later(work, 1)
                local start = c2.DateTime.current_utc():to_unix_milliseconds()
                while c2.DateTime.current_utc():to_unix_milliseconds() < start + 3 do end
                count = count + 1
                print(count)
            end
            work()
            "#,
        );
    }
    env.enable(&["a", "b", "c"]);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(500) {
        let tick = Instant::now();
        env.app.handle(Event::Tick);
        assert!(tick.elapsed() < Duration::from_millis(50));
        // What is left is due right away.
        assert!(env.app.plugins.next_due().unwrap() < Instant::now() + Duration::from_millis(5));
    }
    // Each gets its turn.
    let counts = ["a", "b", "c"].map(|id| env.prints(id).len());
    let most = counts.iter().max().unwrap();
    assert!(counts.iter().all(|count| count * 2 > *most), "{counts:?}");
}
