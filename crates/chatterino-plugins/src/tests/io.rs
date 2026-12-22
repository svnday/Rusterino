//! Files, in the data directory only.

use super::*;

const DENIED: &str = "Plugin does not have permissions to access given file.";
const BOTH: &[&str] = &["FilesystemRead", "FilesystemWrite"];
const TEST_FILE_DATA: &str = "Test file data\nWith a new line.\n";

/// `ioTest`
#[test]
fn chatterinos_io_test() {
    let mut env = Env::with(BOTH, "");
    env.call("p", |lua| lua.globals().set("TEST_DATA", TEST_FILE_DATA))
        .unwrap();
    env.script::<()>(
        r#"
        f, err = io.open("testfile", "w")
        print(f, err)
        f:write(TEST_DATA)
        f:close()

        f, err = io.open("testfile", "r")
        out = f:read("a")
        f:close()
        "#,
    )
    .unwrap();
    assert_eq!(env.script::<String>("return out").unwrap(), TEST_FILE_DATA);
    env.script::<()>("io.input('testfile') out = io.read('a')")
        .unwrap();
    assert_eq!(env.script::<String>("return out").unwrap(), TEST_FILE_DATA);
    assert!(env.script::<()>("io.popen('/bin/sh', '-c')").is_err());
    assert!(env.script::<()>("io.tmpfile()").is_err());
}

/// `ioNoPerms`, and with only one of the permissions.
#[test]
fn files_need_permissions() {
    for (permissions, read, write) in [
        (&[][..], false, false),
        (&["FilesystemRead"][..], true, false),
        (&["FilesystemWrite"][..], false, true),
        (&["Network"][..], false, false),
    ] {
        let mut env = Env::with(permissions, "");
        env.file("p", "data/testfile", TEST_FILE_DATA);
        for (code, allowed) in [
            ("return io.open('testfile', 'r')", read),
            ("return io.open('testfile', 'rb')", read),
            ("return io.open('new', 'w')", write),
            ("return io.open('new', 'a')", write),
            ("return io.open('testfile', 'r+')", write),
        ] {
            let (file, err, number): (mlua::Value, Option<String>, Option<i64>) =
                env.script(code).unwrap();
            if allowed {
                assert!(file.is_userdata() && err.is_none(), "{code}");
            } else {
                assert!(file.is_nil(), "{code}");
                assert_eq!(err.as_deref(), Some(DENIED));
                assert_eq!(number, Some(13));
            }
            drop(file);
        }
        for (code, allowed) in [
            ("io.input('testfile')", read),
            ("io.lines('testfile')", read),
            ("io.output('other')", write),
        ] {
            let result = env.script::<()>(code);
            assert_eq!(result.is_ok(), allowed, "{code}");
            if let Err(err) = result {
                assert_eq!(crate::state::error_text(&err), DENIED);
            }
        }
        let data = env.plugin_dir("p").join("data");
        assert_eq!(
            std::fs::read_to_string(data.join("testfile")).unwrap(),
            TEST_FILE_DATA
        );
        assert_eq!(data.join("new").exists(), write);
    }
}

#[test]
fn files_outside_of_the_data_directory_are_refused() {
    let mut env = Env::with(BOTH, "");
    env.file("p", "data/sub/ok.txt", "fine");
    std::fs::write(env.dir.join("outside.txt"), "secret").unwrap();
    let outside = env.dir.join("outside.txt").to_string_lossy().into_owned();
    let data = env.plugin_dir("p").join("data");
    for (name, allowed) in [
        ("../init.lua", false),
        ("../../../outside.txt", false),
        ("sub/../../info.json", false),
        (outside.as_str(), false),
        ("/etc/passwd", false),
        ("C:\\Windows\\win.ini", false),
        ("C:ok.txt", false),
        ("\\\\?\\C:\\x", false),
        ("//server/share/x", false),
        ("", false),
        (".", false),
        ("sub/..", false),
        ("CON", false),
        ("sub/conin$.txt", false),
        ("sub/ok.txt::$DATA", false),
        ("sub/ok.txt:stream", false),
        ("sub/ok.txt.", false),
        ("sub/ok.txt", true),
        ("./sub/../sub/ok.txt", true),
        // Its own full path, as Chatterino allows.
        (data.join("sub/ok.txt").to_str().unwrap(), !cfg!(windows)),
    ] {
        for mode in ["r", "r+"] {
            let result = env.call("p", |lua| {
                let open: mlua::Function = lua.load("return io.open").eval()?;
                let (file, err): (mlua::Value, Option<String>) = open.call((name, mode))?;
                Ok((file.is_userdata(), err))
            });
            let (opened, err) = result.unwrap();
            assert_eq!(opened, allowed, "{name} {err:?}");
            if !allowed {
                assert_eq!(err.as_deref(), Some(DENIED), "{name}");
            }
        }
    }
    assert_eq!(std::fs::read_to_string(&*outside).unwrap(), "secret");
}

#[cfg(unix)]
#[test]
fn links_out_of_the_data_directory_are_refused() {
    use std::os::unix::fs::symlink;

    let mut env = Env::with(BOTH, "");
    let outside = env.dir.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    let data = env.plugin_dir("p").join("data");
    symlink(outside.join("secret.txt"), data.join("link.txt")).unwrap();
    symlink(outside.join("new.txt"), data.join("dangling.txt")).unwrap();
    symlink(&outside, data.join("dir")).unwrap();
    for name in ["link.txt", "dangling.txt", "dir/secret.txt", "dir/new.txt"] {
        for mode in ["r", "w"] {
            let code = format!("return select(2, io.open('{name}', '{mode}'))");
            assert_eq!(env.script::<String>(&code).unwrap(), DENIED, "{name}");
        }
    }
    assert!(!outside.join("new.txt").exists());
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "secret"
    );
}

/// The data directory itself may be a link.
#[cfg(unix)]
#[test]
fn a_linked_data_directory_works() {
    let mut env = Env::new();
    let elsewhere = env.dir.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    env.write(
        "p",
        BOTH,
        "local f = assert(io.open('x', 'w')) f:write('1') f:close()",
    );
    std::os::unix::fs::symlink(&elsewhere, env.plugin_dir("p").join("data")).unwrap();
    env.enable(&["p"]);
    assert_eq!(env.row("p").error, None);
    assert_eq!(std::fs::read(elsewhere.join("x")).unwrap(), b"1");
}

#[test]
fn reads_and_writes_like_lua() {
    let mut env = Env::with(BOTH, "");
    env.script::<()>(
        r##"
        local function same(want, ...)
            local got = { n = select("#", ...), ... }
            assert(#want == got.n, "got " .. got.n .. " values")
            for i = 1, #want do
                assert(got[i] == want[i], i .. ": " .. tostring(got[i]))
            end
        end
        local f = assert(io.open("notes.txt", "w"))
        same({ "file" }, io.type(f))
        assert(io.type(42) == nil and io.type({}) == nil)
        assert(tostring(f):find("^file %("))
        assert(f:write("line one\n", 2, " ", 2.5, "\nlast") == f)
        assert(f:write() == f and f:flush() and f:setvbuf("no"))
        same({ true }, f:close())
        same({ "closed file" }, io.type(f))
        assert(tostring(f) == "file (closed)")
        for _, name in ipairs({ "write", "read", "lines", "seek", "close", "flush", "setvbuf" }) do
            same({ false, "attempt to use a closed file" }, pcall(f[name], f))
        end

        f = assert(io.open("notes.txt"))
        same({ "line one" }, f:read())
        same({ 2, 2.5 }, f:read("n", "n"))
        same({ "\n" }, f:read("L"))
        same({ "la", "" }, f:read(2, 0))
        same({ "st" }, f:read("a"))
        same({ "" }, f:read("a"))
        assert(f:read("l") == nil and f:read(0) == nil and f:read(5) == nil and f:read("n") == nil)
        same({ 5 }, f:seek("set", 5))
        same({ "one" }, f:read(3))
        same({ 8 }, f:seek("cur"))
        same({ 8 }, f:seek())
        same({ 19 }, f:seek("end"))
        same({ 15 }, f:seek("end", -4))
        same({ "last" }, f:read("*l"))
        local at, why, number = f:seek("set", -5)
        assert(at == nil and why == "Invalid argument" and number == 22)
        assert(select(2, pcall(f.seek, f, "nowhere")):find("invalid option 'nowhere'"))
        -- The first that isn't there ends it.
        f:seek("set")
        local line, none, nothing = f:read("l", "n", "l")
        same({ "line one" }, line)
        f:seek("set")
        assert(select("#", f:read("n", "l")) == 1)
        f:close()

        f = assert(io.open("notes.txt", "a"))
        f:write("!")
        f:close()
        f = assert(io.open("notes.txt", "r+"))
        f:read("l")
        f:write("LINE")
        f:seek("set")
        same({ "line one\nLINE5\nlast!" }, f:read("a"))
        f:close()
        "##,
    )
    .unwrap();
}

#[test]
fn numbers_from_files() {
    let mut env = Env::with(BOTH, "");
    env.file(
        "p",
        "data/n",
        " 12 0x10 -3.5e2 9223372036854775808 1.0 12-3 x",
    );
    env.script::<()>(
        r#"
        local f = io.open("n")
        local function is(want)
            local got = f:read("n")
            assert(got == want and math.type(got) == math.type(want), tostring(got))
        end
        is(12) is(16) is(-350.0) is(9223372036854775808.0) is(1.0)
        -- Not one run of "12-3".
        is(12) is(-3) is(nil)
        assert(f:read("a") == "x")
        "#,
    )
    .unwrap();
}

#[test]
fn lines_and_default_files() {
    let mut env = Env::with(BOTH, "");
    env.file("p", "data/lines", "one\ntwo\n\nlast");
    env.script::<()>(
        r#"
        local function collect(...)
            local lines = {}
            for a, b in ... do lines[#lines + 1] = tostring(a) .. "|" .. tostring(b) end
            return table.concat(lines, ",")
        end
        assert(collect(io.lines("lines")) == "one|nil,two|nil,|nil,last|nil")
        assert(collect(io.lines("lines", "L", 2)) == "one\n|tw,o\n|\nl,ast|nil")
        local f = io.open("lines")
        assert(collect(f:lines(4)) == "one\n|nil,two\n|nil,\nlas|nil,t|nil")
        assert(io.type(f) == "file")
        f:close()

        -- The fourth value closes the file when a loop is left early.
        local iterator, a, b, file = io.lines("lines")
        assert(a == nil and b == nil and io.type(file) == "file")
        for line in iterator, a, b, file do break end
        assert(io.type(file) == "closed file")
        assert(select(2, pcall(iterator)) == "file is already closed")
        -- And the end closes it.
        local iterator, _, _, file = io.lines("lines")
        for line in iterator do end
        assert(io.type(file) == "closed file")

        local function fails(want, f, ...)
            local ok, err = pcall(f, ...)
            assert(not ok and err == want, tostring(err))
        end
        fails("missing: No such file or directory", io.lines, "missing")
        fails("bad argument #1 to 'lines' (string expected, got table)", io.lines, {})
        fails("bad argument #2 to 'lines' (invalid format)", f.lines, assert(io.open("lines")), 1, "x")
        fails("Input not set to a file", io.read)
        fails("Input not set to a file", io.lines)
        fails("Output not set to a file", io.write, "x")
        fails("Output not set to a file", io.close)
        fails("Output not set to a file", io.flush)
        fails("missing: No such file or directory", io.input, "missing")
        fails("a file must be a userdata.", io.input, {})
        fails("a file must be a userdata.", io.close, c2)
        assert(io.input() == nil and io.output() == nil)

        assert(io.type(io.output("out")) == "file")
        assert(io.write("a", 1) == io.output())
        io.flush()
        assert(io.close() == true)
        assert(io.type(io.output()) == "closed file")
        io.input("out")
        assert(io.read("a") == "a1")
        assert(collect(io.lines()) == "")
        assert(io.type(io.input()) == "file")
        assert(io.input(io.open("lines")) == io.input())
        assert(io.read(3) == "one")
        "#,
    )
    .unwrap();
    let out = env.plugin_dir("p").join("data/out");
    assert_eq!(std::fs::read(out).unwrap(), b"a1");
}

#[test]
fn wrong_arguments() {
    let mut env = Env::with(BOTH, "");
    env.file("p", "data/f", "text");
    env.script::<()>(
        r#"
        local function fails(want, f, ...)
            local ok, err = pcall(f, ...)
            assert(not ok and err == want, tostring(err))
        end
        fails("Invalid mode, use one matching /[rwa][+]?b?/. Parsing failed at 1st character.", io.open, "f", "x")
        fails("Empty mode given, use one matching /[rwa][+]?b?/.", io.open, "f", "")
        assert(not pcall(io.open) and not pcall(io.open, {}))
        local f = io.open("f", "r+")
        fails("bad argument #1 to 'read' (invalid format)", f.read, f, "x")
        fails("bad argument #2 to 'read' (invalid format)", f.read, f, 1, "")
        fails("bad argument #1 to 'read' (number has no integer representation)", f.read, f, 1.5)
        fails("bad argument #1 to 'read' (invalid count)", f.read, f, -1)
        fails("bad argument #1 to 'read' (string expected, got table)", f.read, f, {})
        fails("bad argument #2 to 'write' (string expected, got nil)", f.write, f, "", nil)
        fails("bad argument #1 to 'write' (string expected, got boolean)", f.write, f, true)
        -- More than there is is no error.
        assert(f:read(1 << 40) == "text")
        local none, why, number = io.open("missing/file", "w")
        assert(none == nil and why == "missing/file: No such file or directory" and number == 2)
        local none, why, number = io.open("missing")
        assert(none == nil and why == "missing: No such file or directory" and number == 2)
        "#,
    )
    .unwrap();
}

#[test]
fn only_so_many_files_are_open() {
    let mut env = Env::with(BOTH, "");
    env.file("p", "data/f", "text");
    env.script::<()>(
        r#"
        -- Files nobody holds any more are closed for new ones.
        for _ = 1, 2000 do assert(io.open("f")) end
        local all = {}
        local why, number
        for i = 1, 600 do
            all[i], why, number = io.open("f")
            if not all[i] then break end
        end
        assert(#all == 512, #all)
        assert(why == "f: Too many open files" and number == 24)
        all[7]:close()
        assert(io.open("f"))
        "#,
    )
    .unwrap();
}
