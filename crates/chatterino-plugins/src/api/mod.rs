//! The `c2` table and the other things Chatterino gives plugins.
//!
//! Ported from `PluginController::initSol` and `LuaAPI.cpp`.

mod account;
mod channel;
mod datetime;
mod io;
mod json;

use std::time::Duration;

use mlua::{Function, Lua, Table, Value, Variadic};

pub(crate) use channel::ChannelRef;

use crate::lend::with_host;
use crate::sandbox::{function, join_args};
use crate::state::LogLevel;

/// `lua::api::EventType::CompletionRequested`.
const EVENT_COMPLETION_REQUESTED: i64 = 0;

/// `createEnumTable`: the names to their numbers.
fn enum_table<T: Copy>(
    lua: &Lua,
    values: &[(&str, T)],
    number: impl Fn(T) -> i64,
) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, values.len())?;
    for (name, value) in values {
        table.raw_set(*name, number(*value))?;
    }
    Ok(table)
}

fn log_level(level: i64) -> mlua::Result<LogLevel> {
    LogLevel::ALL
        .iter()
        .find(|(_, l)| *l as i64 == level)
        .map(|(_, l)| *l)
        .ok_or_else(|| mlua::Error::runtime("c2.log: invalid c2.LogLevel"))
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let c2 = lua.create_table()?;

    c2.set(
        "register_command",
        function(lua, |lua, plugin, (name, handler): (String, Function)| {
            // `Plugin::registerCommand`, then
            // `CommandController::registerPluginCommand`.
            if plugin.state.borrow().commands.contains_key(&name) {
                return Ok(false);
            }
            let free = with_host(lua, |host| host.register_command(&name))?;
            if free {
                plugin.state.borrow_mut().commands.insert(name, handler);
            }
            Ok(free)
        })?,
    )?;
    c2.set(
        "register_callback",
        function(lua, |_, plugin, (event, callback): (i64, Function)| {
            if event != EVENT_COMPLETION_REQUESTED {
                return Err(mlua::Error::runtime(
                    "c2.register_callback: invalid c2.EventType",
                ));
            }
            plugin.state.borrow_mut().completion = Some(callback);
            Ok(())
        })?,
    )?;
    c2.set(
        "log",
        function(lua, |lua, plugin, (level, args): (i64, Variadic<Value>)| {
            plugin.log(log_level(level)?, &join_args(lua, &args)?);
            Ok(())
        })?,
    )?;
    c2.set(
        "later",
        function(lua, |_, plugin, (callback, time): (Function, f64)| {
            // C++ takes an `int` of milliseconds.
            let time = time as i32;
            let Some(time) = u64::try_from(time).ok().filter(|time| *time > 0) else {
                return Err(mlua::Error::runtime(
                    "c2.later time must be strictly greater than zero.",
                ));
            };
            plugin.later(callback, Duration::from_millis(time))
        })?,
    )?;

    c2.set(
        "ChannelType",
        enum_table(lua, &channel::ChannelType::ALL, |t| t as i64)?,
    )?;
    c2.set(
        "EventType",
        enum_table(
            lua,
            &[("CompletionRequested", EVENT_COMPLETION_REQUESTED)],
            |e| e,
        )?,
    )?;
    c2.set("LogLevel", enum_table(lua, &LogLevel::ALL, |l| l as i64)?)?;

    account::install(lua, &c2)?;
    channel::install(lua, &c2)?;
    datetime::install(lua, &c2)?;
    lua.globals().set("c2", c2)?;

    io::install(lua)?;
    lua.preload_module("chatterino.json", function(lua, json::load)?)?;
    Ok(())
}
