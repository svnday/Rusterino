//! The libraries plugins get, and how errors look to them.

use super::*;

#[test]
fn dangerous_things_are_gone() {
    let env = Env::with(
        &[],
        r#"
        print(os, loadfile, dofile)
        print(io.stdin, io.stdout, io.stderr)
        print(package.path == "", package.cpath == "")
        local names = {}
        for name in pairs(debug) do names[#names + 1] = name end
        print(table.concat(names, ","))
        print(pcall(package.loadlib, "libc.so.6", "system"))
        print(pcall(package.searchpath, "x", "/etc/?"))
        print(pcall(io.popen, "ls"))
        print(pcall(io.tmpfile))
        print(#package.searchers)
        print(require("io") == io, require("string") == string, require("package") == package)
        for _, name in ipairs({ "string", "utf8", "coroutine", "math", "table" }) do
            assert(type(_G[name]) == "table", name)
        end
        assert(string.dump and coroutine.running and coroutine.isyieldable and table.move)
        print(pcall(require, "os"))
        "#,
    );
    let prints = env.prints("p");
    assert_eq!(
        prints[..10],
        [
            "nil nil nil",
            "nil nil nil",
            "true true",
            "traceback",
            "false package.loadlib: this function is a stub!",
            "false package.searchpath: this function is a stub!",
            "false io.popen: This function is a stub!",
            "false io.tmpfile: This function is a stub!",
            "3",
            "true true true",
        ]
    );
    let os = &prints[10];
    assert!(os.starts_with("false module 'os' not found:"), "{os}");
}

#[test]
fn load_works_in_debug_builds_only() {
    let mut env = Env::with(&[], "");
    assert_eq!(
        env.script::<String>("return select(2, pcall(load, 'return 1'))")
            .unwrap(),
        "load() is only usable in debug mode"
    );
    env.app.plugins.set_allow_load(true);
    env.app.handle(Event::Reload("p"));
    env.script::<()>(
        r#"
        assert(load("return 1 + 1")() == 2)
        local parts = { "return ", "3" }
        assert(load(function() return table.remove(parts, 1) end)() == 3)
        local f, err = load(string.dump(function() return 1 end))
        assert(f == nil and err:find("attempt to load a binary chunk"), err)
        local g, syntax = load("return +")
        assert(g == nil and type(syntax) == "string")
        "#,
    )
    .unwrap();
}

#[test]
fn log_lines() {
    let env = Env::with(
        &[],
        r#"
        c2.log(c2.LogLevel.Debug, "d")
        c2.log(c2.LogLevel.Warning, "w", 2)
        c2.log(c2.LogLevel.Critical, setmetatable({}, { __tostring = function() return "custom" end }))
        print(pcall(c2.log, 99, "x"))
        print("", "", 1, nil, true, 1.0, 1e20)
        print()
        "#,
    );
    let log: Vec<_> = env
        .app
        .plugins
        .log("p")
        .into_iter()
        .map(|line| (line.level, line.text))
        .collect();
    let line = |level, text: &str| (level, text.to_owned());
    assert_eq!(
        log,
        [
            line(LogLevel::Debug, "d"),
            line(LogLevel::Warning, "w 2"),
            line(LogLevel::Critical, "custom"),
            line(LogLevel::Info, "false c2.log: invalid c2.LogLevel"),
            // Blanks only between texts, as in C++.
            line(LogLevel::Info, "1 nil true 1.0 1e+20"),
            line(LogLevel::Info, ""),
        ]
    );
}

#[test]
fn errors_of_our_functions_are_texts() {
    let mut env = Env::with(&[], "");
    env.script::<()>(
        r##"
        local later = "c2.later time must be strictly greater than zero."
        local function check(want, ok, err)
            assert(ok == false and err == want, tostring(err))
        end
        check(later, pcall(c2.later, print, 0))
        check("handled: " .. later, xpcall(c2.later, function(e) return "handled: " .. e end, print, -5))
        local co = coroutine.create(function() c2.later(print, 0) end)
        check(later, coroutine.resume(co))
        check(later, coroutine.close(co))
        check(later, pcall(coroutine.wrap(function() c2.later(print, 0) end)))
        -- Raised again on the way.
        check(later, pcall(function()
            local ok, err = pcall(c2.later, print, 0)
            error(err, 0)
        end))

        -- Lua's own stay as they are.
        local thing = { code = 1 }
        check(thing, pcall(error, thing))
        check(nil, pcall(error))
        assert(select("#", pcall(function() return 1, 2, 3 end)) == 4)
        assert(select("#", pcall(function() return nil, nil end)) == 3)
        assert(select(2, pcall(function() local x = nil; x.y = 1 end)):find("attempt to index a nil value"))

        -- Coroutines still yield through pcall.
        local step = coroutine.wrap(function()
            local ok, value = pcall(function() return coroutine.yield(1) + 1 end)
            coroutine.yield(value)
        end)
        assert(step() == 1 and step(41) == 42)
        "##,
    )
    .unwrap();
}

/// What has a wrapper of ours acts like the original.
#[test]
fn wrapped_functions_act_like_luas() {
    let mut env = Env::with(&[], "");
    env.script::<()>(
        r##"
        local function fails(want, f, ...)
            local ok, err = pcall(f, ...)
            assert(not ok and err == want, tostring(err))
        end
        fails("bad argument #2 to 'setmetatable' (nil or table expected, got no value)", setmetatable, {})
        fails("bad argument #2 to 'setmetatable' (nil or table expected, got number)", setmetatable, {}, 1)
        fails("bad argument #1 to 'setmetatable' (table expected, got number)", setmetatable, 1, {})
        fails("bad argument #1 to 'setmetatable' (table expected, got number)", setmetatable, 1, { __gc = print })
        fails("cannot change a protected metatable", setmetatable, setmetatable({}, { __metatable = 1 }), {})
        fails("cannot change a protected metatable", setmetatable, setmetatable({}, { __metatable = 1 }), { __gc = 1 })
        fails("bad argument #1 to 'pcall' (value expected)", pcall)
        fails("bad argument #2 to 'xpcall' (function expected, got table)", xpcall, print, {})
        fails("bad argument #1 to 'close' (thread expected, got no value)", coroutine.close)
        fails("bad argument #1 to 'resume' (thread expected, got number)", coroutine.resume, 1)
        local t = {}
        assert(setmetatable(t, nil) == t and setmetatable(t, { __gc = print }) == t)
        assert(coroutine.close(coroutine.create(print)) == true)
        local ok, err = coroutine.resume(coroutine.create(function() error({ 1 }) end))
        assert(not ok and err[1] == 1)
        assert(select(2, xpcall(error, function() return nil end)) == nil)
        "##,
    )
    .unwrap();
}

#[test]
fn debug_traceback() {
    let mut env = Env::with(&[], "");
    let traceback: String = env
        .script(
            r#"
        local function other()
            error("oh no")
        end
        local function main()
            local function inner()
                other()
            end
            inner()
        end

        local ok, res = xpcall(main, debug.traceback)
        return res
    "#,
        )
        .unwrap();
    let has = |traceback: &str, lines: &[&str]| {
        for line in lines {
            assert!(traceback.contains(line), "no {line:?} in {traceback}");
        }
        assert!(!traceback.contains("(chatterino)"), "{traceback}");
    };
    has(
        &traceback,
        &[
            "[string \"...\"]:3: oh no\nstack traceback:\n",
            "[C]: in function 'error'",
            "[string \"...\"]:3: in upvalue 'other'",
            "[string \"...\"]:7: in local 'inner'",
            "[string \"...\"]:9: in function <[string \"...\"]:5>",
            "[C]: in function 'xpcall'",
            "[string \"...\"]:12: in main chunk",
        ],
    );

    let traceback: String = env
        .script("\n        return debug.traceback()\n    ")
        .unwrap();
    has(&traceback, &["[string \"...\"]:2: in main chunk"]);
    let traceback: String = env
        .script("\n        return debug.traceback(\"my message\")\n    ")
        .unwrap();
    has(
        &traceback,
        &["my message\n", "[string \"...\"]:2: in main chunk"],
    );
    env.script::<()>(
        r#"
        local t = {}
        assert(debug.traceback(t) == t and debug.traceback(c2) == c2)
        assert(debug.traceback(12):find("^12\nstack traceback:\n"))
        assert(debug.traceback("x", 1000) == "x\nstack traceback:")
        local co = coroutine.create(function() coroutine.yield() end)
        coroutine.resume(co)
        assert(debug.traceback(co, "hi"):find("^hi\nstack traceback:\n"))
        "#,
    )
    .unwrap();
}

#[test]
fn require_finds_files_in_the_plugin() {
    let mut env = Env::new();
    env.write(
        "p",
        &[],
        r#"
        local a = require("sub.a")
        assert(a.name == "a" and a.sibling == "sub/b")
        assert(require("sub.a") == a)
        assert(require("top") == "top")
        assert(require("bom") == "bom")
        -- `pcall(require, name)` still knows the file it was called from.
        assert(select(2, pcall(require, "c")) == "sub/b")
        local json = require("chatterino.json")
        assert(type(json.parse) == "function" and require("chatterino.json") == json)
        "#,
    );
    // Relative to the requiring file first: `sub/b.lua`, not `b.lua`.
    env.file(
        "p",
        "sub/a.lua",
        "return { name = 'a', sibling = require('b') }",
    );
    env.file("p", "sub/b.lua", "return 'sub/b'");
    env.file("p", "b.lua", "return 'b'");
    env.file("p", "c.lua", "return require('sub.b')");
    env.file("p", "top.lua", "#!/usr/bin/lua\nreturn 'top'");
    env.file("p", "bom.lua", "\u{feff}return 'bom'");
    env.enable(&["p"]);
    assert_eq!(env.row("p").error, None);
}

/// `requireNoData` and more.
#[test]
fn require_refuses_what_is_no_code_of_the_plugin() {
    let mut env = Env::with(
        &["FilesystemRead", "FilesystemWrite"],
        r#"
        local f = io.open("thisiscode.lua", "w")
        f:write("print('Data was executed')")
        f:close()
        "#,
    );
    env.file("p", "binary.lua", b"\x1bLua\x54\x00\x19\x93\r\n\x1a\n");
    env.file("p", "broken.lua", "return +");
    env.file("p", "fails.lua", "error('while loading')");
    std::fs::write(env.dir.join("Plugins/outside.lua"), "return 1").unwrap();
    for (name, why) in [
        (
            "data.thisiscode",
            "requested file is data, not code, see Chatterino documentation",
        ),
        (
            "missing",
            "requested module is outside of the plugin directory",
        ),
        ("missing", "no field package.preload['missing']"),
        ("..outside", "requested module is outside"),
        ("binary", "attempt to load a binary chunk"),
        ("broken", "error loading module 'broken' from file '"),
        ("broken", "broken.lua:1: unexpected symbol near"),
        ("fails", "fails.lua:1: while loading"),
    ] {
        let code = format!("return pcall(require, '{name}')");
        let (ok, err): (bool, String) = env.script(&code).unwrap();
        assert!(!ok && err.contains(why), "{name}: {err}");
    }
    assert!(env.prints("p").is_empty());
}

#[cfg(unix)]
#[test]
fn require_does_not_follow_links_out_of_the_plugin() {
    use std::os::unix::fs::symlink;

    let mut env = Env::with(&[], "");
    let outside = env.dir.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.lua"), "return 'secret'").unwrap();
    let dir = env.plugin_dir("p");
    symlink(outside.join("secret.lua"), dir.join("escape.lua")).unwrap();
    symlink(&outside, dir.join("linked")).unwrap();
    for name in ["escape", "linked.secret"] {
        let code = format!("return pcall(require, '{name}')");
        let (ok, err): (bool, String) = env.script(&code).unwrap();
        assert!(!ok, "{err}");
        assert!(
            err.contains("requested module is outside of the plugin directory"),
            "{err}"
        );
        assert!(!err.contains("no file"), "{err}");
    }
}
