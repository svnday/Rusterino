//! The settings dialog's pages, in the order and sections of
//! `SettingsDialog::addTabs`, and where it opens
//! (`SettingsDialogPreference`).

/// `SettingsTabId` plus the tabs that have no id in C++.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    General,
    Accounts,
    Nicknames,
    Commands,
    Highlights,
    Ignores,
    Filters,
    Hotkeys,
    Moderation,
    LiveNotifications,
    ExternalTools,
    /// Rusterino's: sending and moderating on YouTube.
    YouTube,
    /// Rusterino's: the same for Kick.
    Kick,
    Plugins,
    Gpui,
    /// Rusterino's GPUI theme customizer.
    GpuiColors,
    Dev,
    About,
}

/// `SettingsDialogPreference`: which page to open on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preference {
    #[default]
    None,
    StreamerMode,
    Accounts,
    ModerationActions,
    Highlights,
    YouTube,
    Kick,
    About,
}

/// The space above a tab in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    None,
    /// `addSpacing(16)` between sections.
    Section,
    /// Pinned to the bottom of the list.
    Bottom,
}

/// A tab in the list: the page, its name, its icon (a file in
/// `resources/settings/`) and the space above it.
#[derive(Clone, Copy, Debug)]
pub struct TabEntry {
    pub tab: Tab,
    pub name: &'static str,
    pub icon: &'static str,
    pub gap: Gap,
}

const fn t(tab: Tab, name: &'static str, icon: &'static str, gap: Gap) -> TabEntry {
    TabEntry {
        tab,
        name,
        icon,
        gap,
    }
}

/// `SettingsDialog::addTabs`, in the same order and sections.
pub const TABS: [TabEntry; 18] = [
    t(Tab::General, "General", "about.svg", Gap::None),
    t(Tab::Accounts, "Accounts", "accounts.svg", Gap::Section),
    t(Tab::Nicknames, "Nicknames", "accounts.svg", Gap::None),
    t(Tab::Commands, "Commands", "commands.svg", Gap::Section),
    t(
        Tab::Highlights,
        "Highlights",
        "notifications.svg",
        Gap::None,
    ),
    t(Tab::Ignores, "Ignores", "ignore.svg", Gap::None),
    t(Tab::Filters, "Filters", "filters.svg", Gap::None),
    t(Tab::Hotkeys, "Hotkeys", "keybinds.svg", Gap::Section),
    t(Tab::Moderation, "Moderation", "moderation.svg", Gap::None),
    t(
        Tab::LiveNotifications,
        "Live Notifications",
        "notification2.svg",
        Gap::None,
    ),
    t(
        Tab::ExternalTools,
        "External tools",
        "externaltools.svg",
        Gap::None,
    ),
    t(Tab::YouTube, "YouTube", "youtube.svg", Gap::None),
    t(Tab::Kick, "Kick", "kick.svg", Gap::None),
    t(Tab::Plugins, "Plugins", "plugins.svg", Gap::None),
    t(Tab::Gpui, "GPUI", "plugins.svg", Gap::Section),
    t(
        Tab::GpuiColors,
        "GPUI Customization",
        "plugins.svg",
        Gap::None,
    ),
    t(Tab::Dev, "Dev", "externaltools.svg", Gap::None),
    t(Tab::About, "About", "about.svg", Gap::Bottom),
];

/// The page a [`Preference`] opens on, and the search it starts with.
pub fn preferred(preference: Preference) -> Option<(Tab, &'static str)> {
    match preference {
        Preference::None => None,
        Preference::Accounts => Some((Tab::Accounts, "")),
        Preference::Highlights => Some((Tab::Highlights, "")),
        Preference::ModerationActions => Some((Tab::Moderation, "")),
        Preference::StreamerMode => Some((Tab::General, "Streamer Mode")),
        Preference::YouTube => Some((Tab::YouTube, "")),
        Preference::Kick => Some((Tab::Kick, "")),
        Preference::About => Some((Tab::About, "")),
    }
}

/// Which page to show after a search: the one the user last picked if
/// it is still visible, else the current one, else the first visible.
pub fn select_visible(selected: Tab, last_selected_by_user: Option<Tab>, visible: &[bool]) -> Tab {
    let is_visible = |tab: Tab| TABS.iter().zip(visible).any(|(t, v)| t.tab == tab && *v);
    if let Some(last) = last_selected_by_user
        && is_visible(last)
    {
        last
    } else if !is_visible(selected)
        && let Some((first, _)) = TABS.iter().zip(visible).find(|(_, v)| **v)
    {
        first.tab
    } else {
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_match_cpp_order() {
        let names: Vec<&str> = TABS.iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            [
                "General",
                "Accounts",
                "Nicknames",
                "Commands",
                "Highlights",
                "Ignores",
                "Filters",
                "Hotkeys",
                "Moderation",
                "Live Notifications",
                "External tools",
                "YouTube",
                "Kick",
                "Plugins",
                "GPUI",
                "GPUI Customization",
                "Dev",
                "About"
            ]
        );
    }

    #[test]
    fn selection_follows_the_search() {
        let mut visible = vec![true; TABS.len()];
        assert_eq!(select_visible(Tab::About, None, &visible), Tab::About);
        visible[TABS.len() - 1] = false;
        assert_eq!(select_visible(Tab::About, None, &visible), Tab::General);
        visible[0] = false;
        assert_eq!(
            select_visible(Tab::General, Some(Tab::Accounts), &visible),
            Tab::Accounts
        );
    }
}
