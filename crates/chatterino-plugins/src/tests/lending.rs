//! Lua works with the app itself, for the length of a call.

use super::*;

#[test]
fn a_call_sees_what_the_one_before_did() {
    let env = Env::with(
        &[],
        r##"
        print(c2.register_command("/one", function() end))
        print(c2.register_command("/one", function() end))
        print(c2.register_command("/ban", function() end))
        print(c2.Channel.by_name("#MM2PL"):get_name(), c2.Channel.by_name("other"))
        "##,
    );
    assert_eq!(env.prints("p"), ["true", "false", "false", "mm2pl nil"]);
    assert_eq!(env.app.commands.plugin_commands(), ["/one"]);
}

#[test]
fn plugins_call_each_other_through_commands() {
    let mut env = Env::new();
    for (id, own, other) in [("a", "/ping", "/pong"), ("b", "/pong", "/ping")] {
        let init = format!(
            r#"
            c2.register_command("{own}", function(ctx)
                local left = tonumber(ctx.words[2])
                print(left)
                if left > 0 then
                    ctx.channel:send_message("{other} " .. left - 1, true)
                end
                ctx.channel:add_system_message("{own} " .. left)
            end)
            "#
        );
        env.write(id, &[], &init);
    }
    env.enable(&["a", "b"]);
    env.app.run("mm2pl", "/ping 3");
    assert_eq!(env.prints("a"), ["3", "1"]);
    assert_eq!(env.prints("b"), ["2", "0"]);
    // Each call ended before the one around it went on.
    assert_eq!(
        env.app.system,
        [
            "mm2pl: /pong 0",
            "mm2pl: /ping 1",
            "mm2pl: /pong 2",
            "mm2pl: /ping 3"
        ]
    );
}

#[test]
fn coroutines_reach_the_app() {
    let mut env = Env::with(
        &[],
        r#"
        local co = coroutine.wrap(function(channel)
            while true do
                channel:add_system_message("from inside")
                channel = coroutine.yield(c2.Channel.by_name("mm2pl"))
            end
        end)
        c2.register_command("/co", function(ctx)
            return co(ctx.channel):get_name()
        end)
        "#,
    );
    // The second call goes on with a coroutine from an earlier one.
    env.app.run("mm2pl", "/co");
    env.app.run("mm2pl", "/co");
    assert_eq!(env.app.sent, ["mm2pl: mm2pl"; 2]);
    assert_eq!(env.app.system, ["mm2pl: from inside"; 2]);
}

/// `LuaUnwind`: an error on its way through our functions lets go of the app.
#[test]
fn errors_let_go_of_the_app() {
    let mut env = Env::with(
        &[],
        r#"
        local expired = c2.Channel.by_name("mm2pl")
        c2.register_command("/inner", function(ctx)
            ctx.channel:add_system_message(nil)
        end)
        c2.register_command("/outer", function(ctx)
            print(pcall(ctx.channel.add_system_message, ctx.channel, {}))
            ctx.channel:send_message("/inner", true)
            print(pcall(ctx.channel.send_message, ctx.channel))
            ctx.channel:send_message("still there")
            c2.later(nil, 1)
        end)
        "#,
    );
    env.app.run("mm2pl", "/outer");
    assert_eq!(env.app.sent, ["mm2pl: still there"]);
    let prints = env.prints("p");
    assert_eq!(prints.len(), 2);
    assert!(prints.iter().all(|line| line.starts_with("false ")));
    // Of both commands, the inner one first.
    assert_eq!(env.app.system.len(), 2);
    for line in &env.app.system {
        let failed = "mm2pl: Failed to evaluate command from plugin Plugin p: ";
        assert!(line.starts_with(failed), "{line}");
        assert!(!line.contains('\n'), "{line}");
    }
    env.script::<()>("c2.Channel.by_name('mm2pl'):send_message('again')")
        .unwrap();
    assert_eq!(env.app.sent[1], "mm2pl: again");
}

#[test]
fn outside_of_a_call_there_is_no_app() {
    let env = Env::with(&[], "channel = c2.Channel.by_name('mm2pl')");
    let plugin = env.app.plugins.plugin("p").unwrap();
    for code in [
        "c2.register_command('/x', print)",
        "channel:send_message('x')",
        "return tostring(channel)",
    ] {
        let err = plugin.lua().load(code).exec().unwrap_err();
        assert!(
            err.to_string()
                .contains("Chatterino can't be reached right now"),
            "{err}"
        );
    }
    // What needs no app works.
    plugin.lua().load("c2.log(1, 'x')").exec().unwrap();
}

#[test]
fn a_channel_is_only_the_one_it_was() {
    let mut env = Env::with(&[], "channel = c2.Channel.by_name('mm2pl')");
    env.script::<()>(
        "assert(channel:is_valid() and channel == c2.Channel.by_name('mm2pl'))
         assert(channel ~= 'mm2pl' and channel ~= c2.DateTime.current_utc())
         assert(tostring(channel) == '<c2.Channel mm2pl>')",
    )
    .unwrap();
    env.app.state.close(0);
    let expired = "assert(not channel:is_valid())
         assert(tostring(channel) == '<c2.Channel expired>')
         local ok, err = pcall(channel.get_name, channel)
         assert(err == 'Expired c2.Channel used - use c2.Channel:is_valid() to check validity')";
    env.script::<()>(expired).unwrap();
    // Another chat of the same name.
    env.app.state.open("mm2pl");
    env.script::<()>(expired).unwrap();
    env.script::<()>("assert(channel ~= c2.Channel.by_name('mm2pl'))")
        .unwrap();
}
