//! The settings pages that are a declarative list of rows (General,
//! External tools), without a UI: each renderer draws the same
//! [`view::Item`]s and applies the same search filter.

pub mod about;
pub mod commands;
pub mod dev;
pub mod external_tools;
pub mod filters;
pub mod general;
pub mod gpui;
pub mod highlights;
pub mod hotkeys;
pub mod ignores;
pub mod kick;
pub mod moderation;
pub mod nicknames;
pub mod notifications;
pub mod parts;
pub mod plugins;
pub mod table;
pub mod tabs;
pub mod view;
pub mod youtube;

use chatterino_core::paths::Paths;
use chatterino_settings::keys;

use crate::Session;

/// The note at the top of the page of a site other than Twitch: a heading
/// and a text.
pub fn experimental(site: &str) -> (&'static str, String) {
    let text = format!(
        "{site} support is new and experimental. Some things may be missing or not work right, \
         and a change on {site}'s side can break it until Rusterino is updated."
    );
    ("Experimental", text)
}

/// What the pages show of the app: folders, the chat font, the
/// current account's blocked users.
pub fn page_context(session: &Session) -> view::PageContext {
    let settings = &session.settings;
    let paths = Paths::new(None).ok();
    view::PageContext {
        settings_dir: crate::settings_dir(),
        app_data_dir: paths.as_ref().map(|p| p.root.clone()),
        cache_dir: paths
            .as_ref()
            .map(|p| p.cache_directory(&settings.get(&keys::CACHE_PATH))),
        font_label: format!(
            "{}, {}pt",
            settings.get(&keys::CHAT_FONT_FAMILY),
            settings.get(&keys::CHAT_FONT_SIZE)
        ),
        blocked_users: if session.account.is_some() {
            session
                .state
                .ignores()
                .blocked_user_logins
                .iter()
                .cloned()
                .collect()
        } else {
            Vec::new()
        },
    }
}
