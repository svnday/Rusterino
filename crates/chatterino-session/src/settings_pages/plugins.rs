//! The Plugins page's model.
//!
//! Ported from `widgets/settingspages/PluginsPage.cpp`. Finding plugins and
//! reading their `info.json` is in the `chatterino-plugins` crate.
//!
//! No plugin runs yet: the page lists the plugins found in the Plugins
//! directory with their metadata and keeps `/plugins/enabledPlugins` like
//! the C++, but registers no commands.

use std::path::PathBuf;

pub use chatterino_plugins::{FoundPlugin, Permission, PluginMeta, find_plugins};
use chatterino_settings::{Settings, keys};

pub const MANUAL_URL: &str =
    "https://github.com/Chatterino/chatterino2/blob/master/docs/wip-plugins.md";

/// `SettingsPage::filterElements`: only the "Enable plugins" checkbox is
/// an `SCheckBox`.
pub fn filter(query: &str) -> bool {
    query.is_empty()
        || "Enable plugins"
            .to_lowercase()
            .contains(&query.to_lowercase())
}

pub fn plugins_dir() -> Option<PathBuf> {
    chatterino_core::paths::Paths::new(None)
        .ok()
        .map(|p| p.plugins)
}

/// `rebuildContent` after `loadPlugins`: the plugins found, none while
/// plugins are disabled.
pub fn load(settings: &Settings) -> Vec<FoundPlugin> {
    if settings.get(&keys::PLUGINS_ENABLED) {
        plugins_dir().map(|d| find_plugins(&d)).unwrap_or_default()
    } else {
        Vec::new()
    }
}

/// Enable / Disable: adds or removes a plugin in `/plugins/enabledPlugins`.
pub fn toggle(settings: &mut Settings, id: &str) {
    let mut list = settings.get(&keys::ENABLED_PLUGINS);
    if list.iter().any(|p| p == id) {
        list.retain(|p| p != id);
    } else {
        list.push(id.to_owned());
    }
    settings.set(&keys::ENABLED_PLUGINS, list);
}

/// The general group's text before the manual link.
pub const INTRO: &str = "Plugins can expand functionality of Chatterino. They can be made in Lua. This functionality is still in public alpha stage. Use ONLY the plugins you trust. The permission system is best effort, always assume plugins can bypass permissions and can execute arbitrary code. To see how to create plugins ";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_by_the_checkbox() {
        assert!(filter(""));
        assert!(filter("enable p"));
        assert!(!filter("lua"));
    }
}
