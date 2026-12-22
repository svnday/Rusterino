//! Lua plugins, as Chatterino has them.
//!
//! Ported from `controllers/plugins/**`; what plugins can do is described in
//! `docs/wip-plugins.md` and `docs/lua-meta/globals.lua` there. This crate
//! has no UI and knows no renderer. The app owns [`Plugins`], tells it what
//! happens through [`Plugins::handle`], and lends itself to the plugins as a
//! [`PluginHost`] for as long as that runs.
//!
//! - [`Plugins`]: the list, and every way into a plugin (`runtime`)
//! - `lend`: how Lua gets at the running app, without `unsafe`
//! - `limits`: time, memory, nesting, panics
//! - `sandbox`: the libraries and the changed globals
//! - `api`: the `c2` table, `io`, `chatterino.json`

mod api;
mod lend;
mod limits;
mod meta;
mod paths;
mod runtime;
mod sandbox;
mod state;

#[cfg(test)]
mod tests;

use chatterino_core::ChatState;

pub use lend::Adapt;
pub use limits::{Limits, is_plugin_panic};
pub use meta::{FoundPlugin, Permission, PluginMeta, find_plugins};
pub use runtime::{Event, PluginEnv, PluginRow, Plugins, Reply};
pub use state::{LogLevel, LogLine, RuntimeError};

/// Who is signed in to Twitch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub login: String,
    pub id: String,
}

/// The app, as plugins work with it.
///
/// Whatever a method leads to happens before it returns, other plugins'
/// callbacks included, as in C++.
pub trait PluginHost {
    fn state(&self) -> &ChatState;

    /// `TwitchAccountManager::getCurrent`; `None` when anonymous.
    fn account(&self) -> Option<Account>;

    /// Whether this account is in the user's list.
    fn has_account(&self, login: &str) -> bool;

    /// `Channel::sendMessage`, after `execCommand` with `execute_commands`.
    fn send_message(&mut self, channel: &str, text: &str, execute_commands: bool);

    /// `Channel::addSystemMessage`; without a channel in the selected chat.
    fn add_system_message(&mut self, channel: Option<&str>, text: &str);

    /// `CommandController::registerPluginCommand`: `false` if a built-in or
    /// another plugin has the name.
    fn register_command(&mut self, name: &str) -> bool;

    fn unregister_command(&mut self, name: &str);
}
