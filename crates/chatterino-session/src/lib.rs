//! The running Chatterino session, without a UI.
//!
//! Everything here is shared by the renderers (egui today, GPUI as the
//! experimental second one), so nothing in this crate may depend on a UI
//! toolkit. Background work wakes the UI through [`Repaint`].

pub mod account_check;
pub mod accounts;
pub mod activity;
pub mod add_chat;
pub mod autorun;
pub mod browser;
pub mod card_extras;
pub mod card_tools;
mod chat_options;
pub mod chatter_list;
pub mod commands;
pub mod crash;
pub mod custom_fonts;
pub mod emotes;
pub mod followed_channels;
pub mod hotkeys;
pub mod import;
pub mod incognito;
pub mod kick;
pub mod kick_account;
mod kick_actions;
mod kick_message;
mod kick_tools;
pub mod link_info;
pub mod merged;
pub mod message_menu;
pub mod names;
pub mod notifications;
pub mod people;
pub mod perf_log;
pub mod pinned;
pub mod polls;
mod repaint;
pub mod room_modes;
mod session;
pub mod settings_pages;
pub mod sound;
pub mod split_filters;
pub mod split_menu;
pub mod streamer_mode;
pub mod streamlink;
pub mod tab_group_colors;
pub mod theme_colors;
pub mod toasts;
pub mod twitch_services;
pub mod unreadable_files;
pub mod updates;
pub mod uploads;
pub mod user_card;
pub mod youtube;
pub mod youtube_account;
pub mod youtube_actions;
mod youtube_message;
mod youtube_tools;

pub use chat_options::{
    BadgeOptions, automod_error_message, badge_tooltip, completion_settings, disk_cache,
    moderation_actions, read_local_image, tooltip_image,
};
pub use repaint::Repaint;
pub use session::{
    Legacy, NOTIFIED_CHANNELS, Placeholder, Pumped, Session, TokenNotice, WINDOW_LAYOUT_FILENAME,
    helix_auth, logs_dir, message_limit, moderation_options, settings_dir,
};
