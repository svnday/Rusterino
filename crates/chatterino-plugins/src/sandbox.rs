//! A plugin's Lua state: the libraries it gets and the functions that
//! differ from plain Lua.
//!
//! Ported from `PluginController::openLibrariesFor`, the changed globals of
//! `LuaAPI.cpp` (`load`, `require`'s searchers, `print`) and
//! `api/DebugLibrary.cpp`.

use std::path::{Path, PathBuf};

use mlua::chunk::ChunkMode;
use mlua::{FromLuaMulti, Function, IntoLuaMulti, Lua, LuaOptions, MultiValue, StdLib, Table};
use mlua::{Value, Variadic};

use crate::limits::{self, NO_MEMORY, Stop, is_memory_error};
use crate::meta::without_bom;
use crate::paths::canonicalize;
use crate::state::without_position;
use crate::state::{LogLevel, OUR_CHUNK, Plugin, display, error_text, plugin_of};

/// Wrappers around Lua functions that catch errors, and around the one
/// that can set a finalizer.
///
/// - mlua hands errors of Rust functions to `pcall` as a value that can't
///   be concatenated or matched. Plugins expect the message
///   (`local ok, err = pcall(json.parse, text)`), so `convert` makes it
///   one. It raises where a plugin has to end: out of memory, or a panic.
/// - An `xpcall` handler runs inside of the hook that stops the plugin,
///   where no hook runs, so an endless one would never end.
/// - The same goes for `__gc` functions, and Lua also calls those when the
///   state is closed. Hiding them from the real `setmetatable` is what
///   keeps Lua from ever calling them.
///
/// The wrapped functions keep their names here, because Lua puts them into
/// its error messages.
const WRAPPERS: &str = r#"
local convert, stopped, pcall, xpcall, resume, close, setmetatable = ...
local type, rawget, rawset, error = type, rawget, rawset, error
local function fix(ok, ...)
    if ok then
        return ok, ...
    end
    return ok, convert(...)
end
function _G.pcall(...)
    return fix(pcall(...))
end
function _G.xpcall(f, handler, ...)
    if type(handler) ~= "function" then
        return xpcall(f, handler, ...)
    end
    return fix(xpcall(f, function(err)
        if stopped() then
            return err
        end
        local result = handler(convert(err))
        return result
    end, ...))
end
function coroutine.resume(...)
    return fix(resume(...))
end
function coroutine.close(...)
    return fix(close(...))
end
local plain = {}
function _G.setmetatable(...)
    local value, metatable = ...
    local finalizer
    if type(metatable) == "table" then
        finalizer = rawget(metatable, "__gc")
    end
    -- `false` counts: Lua would look the function up later.
    if finalizer == nil then
        return setmetatable(...)
    end
    rawset(metatable, "__gc", nil)
    local ok, err = pcall(setmetatable, value, metatable)
    rawset(metatable, "__gc", finalizer)
    if ok then
        return value
    end
    if err == "not enough memory" then
        error(err, 0)
    end
    -- Fails in the same way, and says where.
    return setmetatable(value, plain)
end
"#;

/// A Lua state with the libraries plugins may use, like C++: `_G`,
/// `coroutine`, `table`, `string`, `math`, `utf8` and `package`. There is
/// no `os`, and `io` and `debug` are ours.
pub(crate) fn create(memory: usize) -> mlua::Result<Lua> {
    let libs = StdLib::COROUTINE
        | StdLib::TABLE
        | StdLib::STRING
        | StdLib::MATH
        | StdLib::UTF8
        | StdLib::PACKAGE;
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    lua.set_memory_limit(memory)?;
    Ok(lua)
}

/// A function for plugins that fails once the plugin's time is up.
pub(crate) fn function<A, R, F>(lua: &Lua, f: F) -> mlua::Result<Function>
where
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&Lua, &Plugin, A) -> mlua::Result<R> + 'static,
{
    lua.create_function(move |lua, args| {
        let plugin = plugin_of(lua)?;
        plugin.check()?;
        f(lua, &plugin, args)
    })
}

/// Turns the bare state into what plugins see.
pub(crate) fn furnish(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();

    // ban functions
    globals.set("loadfile", Value::Nil)?;
    globals.set("dofile", Value::Nil)?;
    let real_load: Function = globals.get("load")?;
    globals.set(
        "load",
        function(
            lua,
            move |_, plugin, data: Value| -> mlua::Result<MultiValue> {
                if !plugin.allow_load {
                    return Err(mlua::Error::runtime("load() is only usable in debug mode"));
                }
                // Text chunks only.
                real_load.call((data, "=(load)", "t"))
            },
        )?,
    )?;
    globals.set(
        "print",
        function(lua, |lua, plugin, args: Variadic<Value>| {
            plugin.log(LogLevel::Info, &join_args(lua, &args)?);
            Ok(())
        })?,
    )?;

    // set up package lib
    let package: Table = globals.get("package")?;
    package.set("cpath", "")?;
    package.set("path", "")?;
    // `searchpath` isn't a stub in C++. It tells whether any file on the
    // computer exists.
    for name in ["loadlib", "searchpath"] {
        package.set(
            name,
            lua.create_function(move |_, _: MultiValue| -> mlua::Result<()> {
                Err(mlua::Error::runtime(format!(
                    "package.{name}: this function is a stub!"
                )))
            })?,
        )?;
    }
    // Only searcher_preload stays; ours find files next to the calling
    // file and in the plugin directory.
    let searchers: Table = package.get("searchers")?;
    for index in (2..=searchers.raw_len()).rev() {
        searchers.raw_remove(index)?;
    }
    searchers.raw_push(function(lua, searcher_relative)?)?;
    searchers.raw_push(function(lua, searcher_absolute)?)?;

    // set up debug lib
    let debug = lua.create_table()?;
    debug.set("traceback", function(lua, debug_traceback)?)?;
    globals.set("debug", debug)?;

    let coroutine: Table = globals.get("coroutine")?;
    let stopped = lua.create_function(|lua, ()| Ok(plugin_of(lua)?.check().is_err()))?;
    lua.load(WRAPPERS)
        .set_name(format!("={OUR_CHUNK}"))
        .call::<()>((
            lua.create_function(convert)?,
            stopped,
            globals.get::<Function>("pcall")?,
            globals.get::<Function>("xpcall")?,
            coroutine.get::<Function>("resume")?,
            coroutine.get::<Function>("close")?,
            globals.get::<Function>("setmetatable")?,
        ))?;

    crate::api::install(lua)?;
    limits::watch(lua)
}

/// What a failed call gives Lua code: the error value, or the message of an
/// error from one of our functions.
fn convert(lua: &Lua, mut values: MultiValue) -> mlua::Result<MultiValue> {
    let message = match values.front() {
        Some(Value::Error(err)) if is_memory_error(err) => NO_MEMORY.to_owned(),
        Some(Value::Error(err)) => error_text(err),
        Some(Value::String(text)) => {
            let text = text.as_bytes();
            if text == NO_MEMORY.as_bytes() {
                NO_MEMORY.to_owned()
            } else if text.starts_with(OUR_CHUNK.as_bytes()) {
                without_position(&String::from_utf8_lossy(&text)).to_owned()
            } else {
                drop(text);
                return Ok(values);
            }
        }
        _ => return Ok(values),
    };
    if message == NO_MEMORY {
        let plugin = plugin_of(lua)?;
        plugin.stop(Stop::Memory);
        plugin.check()?;
    }
    values[0] = Value::String(lua.create_string(message)?);
    Ok(values)
}

/// The arguments of `print` and `c2.log`, with blanks between them.
pub(crate) fn join_args(lua: &Lua, args: &[Value]) -> mlua::Result<String> {
    let mut text = String::new();
    for arg in args {
        // None as long as there is no text, as in C++.
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&display(lua, arg)?);
    }
    Ok(text)
}

/// Runs `init.lua` (`luaL_dofile`), from text only.
pub(crate) fn run_file(lua: &Lua, path: &Path) -> mlua::Result<()> {
    let source = std::fs::read(path)
        .map_err(|err| mlua::Error::runtime(format!("cannot open {}: {err}", path.display())))?;
    chunk(lua, &source, path).exec()
}

fn chunk<'a>(lua: &Lua, source: &'a [u8], path: &Path) -> mlua::chunk::Chunk<'a> {
    lua.load(skip_comment(source))
        .set_name(format!("@{}", path.display()))
        .set_mode(ChunkMode::Text)
}

/// `luaL_loadfilex` skips a UTF-8 BOM and a first line starting with `#`.
fn skip_comment(source: &[u8]) -> &[u8] {
    let source = without_bom(source);
    if source.first() == Some(&b'#') {
        // The newline stays, so line numbers are right.
        let end = source
            .iter()
            .position(|&b| b == b'\n')
            .unwrap_or(source.len());
        return &source[end..];
    }
    source
}

/// `lua::api::loadfile`: what a searcher returns for `path`. A string says
/// why the file can't be used; a broken file is an error.
fn load_file(
    lua: &Lua,
    plugin: &Plugin,
    module: &str,
    path: Option<&Path>,
) -> mlua::Result<MultiValue> {
    let message = |text: String| text.into_lua_multi(lua);
    // Links are resolved, so they can't lead out of the directory.
    let resolved = path.map(|p| canonicalize(p).unwrap_or_else(|_| p.to_owned()));
    let Some(resolved) =
        resolved.filter(|p| p.starts_with(&plugin.load_dir) && *p != plugin.load_dir)
    else {
        // XXX: This intentionally hides the resolved path to not leak it
        return message("requested module is outside of the plugin directory".to_owned());
    };
    if resolved.starts_with(&plugin.data_dir) {
        return message(
            "requested file is data, not code, see Chatterino documentation".to_owned(),
        );
    }
    let filename = resolved.display().to_string();
    if !resolved.is_file() {
        return message(format!("no file '{filename}'"));
    }
    let loaded = std::fs::read(&resolved)
        .map_err(|err| mlua::Error::runtime(format!("cannot read {filename}: {err}")))
        .and_then(|source| chunk(lua, &source, &resolved).into_function());
    match loaded {
        Ok(function) => (function, filename).into_lua_multi(lua),
        Err(err) if is_memory_error(&err) => Err(err),
        Err(err) => Err(mlua::Error::runtime(format!(
            "error loading module '{module}' from file '{filename}':\n\t{}",
            error_text(&err)
        ))),
    }
}

/// `a.b` is `a/b.lua`.
fn module_file(name: &str) -> PathBuf {
    let mut path: PathBuf = name.split('.').collect();
    path.as_mut_os_string().push(".lua");
    path
}

/// `searcherAbsolute`: the module in the plugin directory.
fn searcher_absolute(lua: &Lua, plugin: &Plugin, name: String) -> mlua::Result<MultiValue> {
    // `QFileInfo::canonicalFilePath` is empty for a missing file, which
    // then counts as outside of the plugin directory.
    let file = canonicalize(&plugin.load_dir.join(module_file(&name))).ok();
    load_file(lua, plugin, &name, file.as_deref())
}

/// `searcherRelative`: the module next to the file that called `require`.
fn searcher_relative(lua: &Lua, plugin: &Plugin, name: String) -> mlua::Result<MultiValue> {
    // Level 0 is this function and 1 is `require`. C++ looks at level 2
    // only, which is `pcall` for `pcall(require, name)`; here the nearest
    // Lua file up the stack counts.
    let source = (2..)
        .map_while(|level| {
            lua.inspect_stack(level, |debug| debug.source().source.map(|s| s.into_owned()))
        })
        .flatten()
        .find(|source| source.starts_with('@'))
        .unwrap_or_default();
    let Some(current) = source.strip_prefix('@') else {
        return "Unable to load relative to file:caller has no source file".into_lua_multi(lua);
    };
    let parent = Path::new(current).parent().unwrap_or(Path::new(""));
    let parent = canonicalize(parent).unwrap_or_else(|_| parent.to_owned());
    load_file(lua, plugin, &name, Some(&parent.join(module_file(&name))))
}

/// `debugTraceback`: `debug.traceback([thread,] [message [, level]])`.
fn debug_traceback(lua: &Lua, _: &Plugin, args: MultiValue) -> mlua::Result<Value> {
    let mut args = args.into_iter().peekable();
    let mut other_thread = false;
    if let Some(Value::Thread(thread)) = args.peek() {
        other_thread = thread.to_pointer() != lua.current_thread().to_pointer();
        args.next();
    }
    // The message is an optional string. Anything but a string, number or
    // nil is returned as is.
    let message = match args.next() {
        None | Some(Value::Nil) => None,
        Some(Value::String(s)) => Some(s.to_string_lossy()),
        Some(number @ (Value::Integer(_) | Value::Number(_))) => Some(display(lua, &number)?),
        Some(other) => return Ok(other),
    };
    let level = match args.next() {
        None | Some(Value::Nil) => usize::from(!other_thread),
        Some(value) => match lua.coerce_integer(value.clone())? {
            Some(level) => usize::try_from(level).unwrap_or(usize::MAX),
            None => {
                return Err(mlua::Error::runtime(format!(
                    "bad argument to 'traceback' (number expected, got {})",
                    value.type_name()
                )));
            }
        },
    };
    let text = if other_thread {
        // mlua has no safe call for another coroutine's stack.
        let message = message.map_or(String::new(), |message| message + "\n");
        message + "stack traceback:\n\t(not available for other coroutines)"
    } else {
        let text = lua.traceback(message.as_deref(), level)?.to_string_lossy();
        without_our_lines(&text)
    };
    Ok(Value::String(lua.create_string(text)?))
}

/// A traceback without the lines of [`WRAPPERS`]. What they wrap gets the
/// name Lua code knows it by.
fn without_our_lines(text: &str) -> String {
    let stack = text.rfind("stack traceback:\n").unwrap_or(0);
    let (message, stack) = text.split_at(stack);
    let mut lines: Vec<String> = Vec::new();
    let ours = format!("\t{OUR_CHUNK}:");
    for line in stack.split('\n') {
        if !line.starts_with(&ours) {
            lines.push(line.to_owned());
        } else if let Some((_, name)) = line.split_once(": in function '")
            && let Some(wrapped) = lines.last_mut()
            && wrapped.starts_with("\t[C]: in ")
        {
            *wrapped = format!("\t[C]: in function '{name}");
        }
    }
    message.to_owned() + &lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_what_lua_skips() {
        assert_eq!(skip_comment(b"\xEF\xBB\xBFreturn 1"), b"return 1");
        assert_eq!(skip_comment(b"#!/usr/bin/lua\nreturn 1"), b"\nreturn 1");
        assert_eq!(skip_comment(b"\xEF\xBB\xBF#x\r\ny"), b"\ny");
        assert_eq!(skip_comment(b"#"), b"");
    }

    #[test]
    fn tracebacks_show_no_wrappers() {
        let text = "x\nstack traceback:\n\t[C]: in function 'error'\n\ta.lua:1: in local 'f'\n\t\
                    [C]: in upvalue 'pcall'\n\t(chatterino):12: in function 'pcall'\n\t\
                    a.lua:3: in main chunk";
        assert_eq!(
            without_our_lines(text),
            "x\nstack traceback:\n\t[C]: in function 'error'\n\ta.lua:1: in local 'f'\n\t\
             [C]: in function 'pcall'\n\ta.lua:3: in main chunk"
        );
    }
}
