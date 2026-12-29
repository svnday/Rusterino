//! The split header's main menu and the split hotkeys, for any renderer:
//! which entries the menu has, and what picking one does. What only a
//! UI can do (dialogs, popups, the chat view) comes back as a
//! [`SplitCommand`] for the renderer to carry out.

use chatterino_core::layout::Split;
use chatterino_core::multi_channel::MultiChannel;
use chatterino_core::platform::{Platform, split_key};
use chatterino_core::split_menu::{self, MenuAction, MenuContext, MenuEntry, Toggle};
use chatterino_core::{AUTOMOD_CHANNEL, Channel, LIVE_CHANNEL, MENTIONS_CHANNEL, WHISPERS_CHANNEL};
use chatterino_settings::hotkeys::{Category, Hotkeys};
use chatterino_settings::{Settings, keys};

use crate::commands::command_env;
use crate::hotkeys::command_line;
use crate::notifications::{is_muted_channel, toggle_muted_channel};
use crate::room_modes::room_modes_text;
use crate::{NOTIFIED_CHANNELS, Session};

/// What the renderer does for a menu entry or split hotkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitCommand {
    ChangeChannel,
    Close,
    /// `Split::popup`.
    Popup,
    /// `Split::showOverlayWindow`.
    PopupOverlay,
    /// `toggleOverlayInertia` with its argument.
    ToggleOverlayInertia(Option<String>),
    Search,
    SetFilters,
    /// chatterino7's "Set Context": the multi-channel split's child at
    /// this index.
    SetContext(usize),
    FollowedChannels,
    /// "How to..." → "move split".
    ExplainMoving,
    /// "How to..." → "add/split".
    ExplainSplitting,
    ChatterList,
    ClearMessages,
    /// `Split::setModerationMode`.
    SetModerationMode(bool),
    /// Run this line in the split's channel as if it was typed (`/clip`,
    /// a `runCommand` hotkey).
    Run {
        channel: String,
        line: String,
    },
}

/// Turns the live notifications of `channel` on or off. Like everything
/// that is done to a split, Cancel in the settings leaves it: "toggle" goes
/// by what the user sees now, not by what Cancel puts back.
fn set_notified(settings: &mut Settings, channel: &str, mode: Toggle) {
    let list = |s: &Settings| s.get_serde::<Vec<String>>(NOTIFIED_CHANNELS);
    let on = !split_menu::is_notified(&list(settings), channel);
    settings.change_for_good(|settings| {
        let mut channels = list(settings);
        match mode {
            Toggle::Toggle if split_menu::is_notified(&channels, channel) == on => {}
            _ => split_menu::set_notification(&mut channels, channel, mode),
        }
        settings.set_serde(NOTIFIED_CHANNELS, &channels);
    });
    settings.save();
}

/// Turns the highlight sounds of `channel` on or off, as [`set_notified`]
/// does the notifications.
fn set_muted(settings: &mut Settings, channel: &str, mode: Toggle) {
    let mute = !is_muted_channel(&settings.get(&keys::MUTED_CHANNELS), channel);
    settings.change_for_good(|settings| {
        let mut muted = settings.get(&keys::MUTED_CHANNELS);
        match mode {
            Toggle::Toggle if is_muted_channel(&muted, channel) == mute => {}
            Toggle::Toggle => toggle_muted_channel(&mut muted, channel),
            _ => split_menu::set_muted(&mut muted, channel, mode),
        }
        settings.set(&keys::MUTED_CHANNELS, muted);
    });
    settings.save();
}

/// The channel a split shows messages from; for a multi-channel split,
/// its context channel (`Split::getSelectedChannel`).
pub fn split_channel_name(split: &Split) -> Option<String> {
    match split.kind.as_str() {
        "multi" => split
            .multi
            .as_ref()
            .and_then(|m| {
                m.children
                    .get(m.active.min(m.children.len().saturating_sub(1)))
            })
            .cloned(),
        "mentions" => Some(MENTIONS_CHANNEL.to_owned()),
        "automod" => Some(AUTOMOD_CHANNEL.to_owned()),
        "live" => Some(LIVE_CHANNEL.to_owned()),
        "activity" => Some(chatterino_core::ACTIVITY_CHANNEL.to_owned()),
        "whispers" => Some(WHISPERS_CHANNEL.to_owned()),
        _ => split.chat_channel().map(Channel::normalize_name),
    }
}

/// Whether `now` sends to another chat than `before`, the same split
/// earlier. A reply that was started in it ends then: the message being
/// answered is in the chat it sent to before.
pub fn sends_elsewhere(before: &Split, now: &Split) -> bool {
    split_channel_name(before) != split_channel_name(now)
}

/// The Twitch channel a split's menu and banners are about: its own, or a
/// multi-channel split's context channel.
pub fn twitch_name(split: &Split) -> Option<String> {
    match split.kind.as_str() {
        "twitch" | "multi" => {
            split_channel_name(split).filter(|c| Platform::of(c) == Platform::Twitch)
        }
        _ => None,
    }
}

/// The chat on another site a split's menu acts on, likewise.
fn other_site_chat(split: &Split) -> Option<String> {
    split_channel_name(split).filter(|c| Platform::of(c) != Platform::Twitch)
}

/// The chat whose emotes a split's menu reloads. YouTube's have none.
fn emotes_name(split: &Split) -> Option<String> {
    twitch_name(split)
        .or_else(|| other_site_chat(split).filter(|c| Platform::of(c) == Platform::Kick))
}

/// The chat whose highlight sounds a split's menu turns off.
fn muted_name(split: &Split) -> Option<String> {
    twitch_name(split).or_else(|| other_site_chat(split))
}

/// The moderation mode the hotkey asks for; `None` in a split without a
/// chat, where it does nothing. The chats of other sites have mod tools too.
fn moderation_mode(split: &Split, mode: Toggle) -> Option<bool> {
    twitch_name(split).or_else(|| other_site_chat(split))?;
    Some(match mode {
        Toggle::On => true,
        Toggle::Off => false,
        Toggle::Toggle => !split.moderation_mode,
    })
}

/// The shortcut text of a menu action (`getDisplaySequence`).
pub fn shortcut(hotkeys: &Hotkeys, action: MenuAction) -> String {
    let Some(hotkey) = split_menu::hotkey_for(action) else {
        return String::new();
    };
    let category = if hotkey.window {
        Category::Window
    } else {
        Category::Split
    };
    let (name, arguments) = (hotkey.action, hotkey.arguments);
    if arguments.is_empty() {
        return hotkeys.display_sequence(category, name, None).to_string();
    }
    arguments
        .iter()
        .map(|args| {
            hotkeys
                .display_sequence(category, name, Some(args))
                .to_string()
        })
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

/// Opens a link in the browser (`QDesktopServices::openUrl`).
pub fn open_url(url: &str) {
    if let Err(err) = webbrowser::open(url) {
        tracing::warn!("could not open {url}: {err}");
    }
}

/// `changeMultichannelContext` and "Set Context": picks the channel a
/// multi-channel split sends to: `next`, `prev` or an index.
pub fn change_multichannel_context(split: &mut Split, arg: Option<&str>) -> bool {
    let Some(spec) = split.multi.as_mut() else {
        return false;
    };
    let mut multi = MultiChannel::new(spec.children.clone(), spec.indicator, spec.active);
    match multi.change_context(arg) {
        Ok(()) => {
            spec.active = multi.active_index();
            true
        }
        Err(err) => {
            tracing::warn!(%err, "changeMultichannelContext");
            false
        }
    }
}

impl Session {
    /// The page of a chat on another site.
    fn other_site_url(&self, key: &str) -> Option<String> {
        match split_key(key) {
            (Platform::YouTube, _) => self.youtube.url(key),
            (Platform::Kick, _) => self.kick.url(key),
            (Platform::Twitch, _) => None,
        }
    }

    /// The `reloadEmotes` split action (`Split::actions`) for `channel`:
    /// its third-party emotes unless the argument is `subscriber`, and the
    /// global badges of a Twitch chat unless it is `channel` or
    /// `subscriber`. Twitch subscriber emotes are not reloaded: the Rust app
    /// has none to reload.
    pub fn reload_emotes(&mut self, channel: &str, arg: Option<&str>) {
        let Some(chat) = self.state.channel(channel) else {
            return;
        };
        let is_twitch = chat.is_twitch();
        if !is_twitch && chat.platform() != Platform::Kick {
            return;
        }
        if arg != Some("subscriber") {
            self.emotes
                .reload_channel_emotes(channel, std::time::Instant::now());
        }
        if is_twitch && !matches!(arg, Some("channel" | "subscriber")) {
            self.emotes.reload_global_badges(channel);
        }
    }

    /// `TwitchChannel::hasModRights`: moderator or broadcaster.
    pub fn has_mod_rights(&self, channel: &Channel) -> bool {
        if channel.platform() == Platform::YouTube {
            return self.has_youtube_mod_rights(channel);
        }
        if channel.platform() == Platform::Kick {
            return self.kick.can_moderate(channel);
        }
        channel.has_mod_rights()
            || self
                .account
                .as_ref()
                .is_some_and(|a| a.login.eq_ignore_ascii_case(&channel.name))
    }

    /// The room modes a split's header shows. Moderators get at least
    /// "none" on Twitch, to open the menu that changes them.
    pub fn header_room_modes(&self, channel: &Channel) -> String {
        if channel.is_twitch() {
            room_modes_text(&channel.room_state, self.has_mod_rights(channel))
        } else if channel.platform() == Platform::Kick {
            room_modes_text(&channel.room_state, false)
        } else {
            String::new()
        }
    }

    /// The entries of a split's main menu, built when it opens.
    pub fn split_menu_entries(&self, split: &Split, hotkeys: &Hotkeys) -> Vec<MenuEntry> {
        let twitch_name = twitch_name(split);
        let channel = twitch_name.as_deref().and_then(|c| self.state.channel(c));
        let (children, active): (&[String], usize) = match &split.multi {
            Some(m) if split.kind == "multi" => (&m.children, m.active),
            _ => (&[], 0),
        };
        let ctx = MenuContext {
            kind: &split.kind,
            is_twitch: twitch_name.is_some(),
            other_site: other_site_chat(split).is_some(),
            has_mod_rights: channel.is_some_and(|c| self.has_mod_rights(c)),
            live: channel.is_some_and(|c| c.live.status.live),
            has_custom_player: !self.settings.get(&keys::CUSTOM_URI_SCHEME).is_empty(),
            notified: twitch_name.as_deref().is_some_and(|name| {
                split_menu::is_notified(
                    &self.settings.get_serde::<Vec<String>>(NOTIFIED_CHANNELS),
                    name,
                )
            }),
            muted: muted_name(split).is_some_and(|name| {
                crate::notifications::is_muted_channel(
                    &self.settings.get(&keys::MUTED_CHANNELS),
                    &name,
                )
            }),
            mention_tab_highlights: self.settings.get(&keys::HIGHLIGHT_MENTIONS),
            logged_in: self.account.is_some(),
            can_reload_emotes: emotes_name(split).is_some(),
            multi_children: children,
            multi_active: active,
        };
        split_menu::main_menu(&ctx, &|a| shortcut(hotkeys, a))
    }

    /// Runs what was picked in a split's main menu. What needs the UI is
    /// handed back.
    pub fn split_menu_action(&mut self, split: &Split, action: MenuAction) -> Option<SplitCommand> {
        let twitch_name = twitch_name(split);
        let command = match action {
            MenuAction::ChangeChannel => SplitCommand::ChangeChannel,
            MenuAction::Close => SplitCommand::Close,
            MenuAction::Popup => SplitCommand::Popup,
            MenuAction::PopupOverlay => SplitCommand::PopupOverlay,
            MenuAction::Search => SplitCommand::Search,
            MenuAction::SetFilters => SplitCommand::SetFilters,
            MenuAction::SetContext(index) => SplitCommand::SetContext(index),
            MenuAction::FollowedChannels => SplitCommand::FollowedChannels,
            MenuAction::ExplainMoving => SplitCommand::ExplainMoving,
            MenuAction::ExplainSplitting => SplitCommand::ExplainSplitting,
            MenuAction::ChatterList => SplitCommand::ChatterList,
            MenuAction::ClearMessages => SplitCommand::ClearMessages,
            MenuAction::ToggleModerationMode => {
                SplitCommand::SetModerationMode(!split.moderation_mode)
            }
            // `twitchChannel->createClip({}, {})`: what a bare /clip does.
            MenuAction::CreateClip => SplitCommand::Run {
                channel: twitch_name?,
                line: "/clip".to_owned(),
            },
            MenuAction::OpenInBrowser => {
                let url = match other_site_chat(split) {
                    Some(key) => self.other_site_url(&key)?,
                    None => split_menu::channel_url(&twitch_name?),
                };
                crate::incognito::open_stream(&url);
                return None;
            }
            MenuAction::OpenPlayerInBrowser => {
                crate::incognito::open_stream(&split_menu::player_url(&twitch_name?));
                return None;
            }
            // `Split::openInStreamlink`.
            MenuAction::OpenInStreamlink => {
                crate::streamlink::request(&twitch_name?);
                return None;
            }
            MenuAction::OpenInCustomPlayer => {
                let scheme = self.settings.get(&keys::CUSTOM_URI_SCHEME);
                open_url(&split_menu::custom_player_url(&scheme, &twitch_name?)?);
                return None;
            }
            MenuAction::OpenModView => {
                open_url(&split_menu::mod_view_url(&twitch_name?));
                return None;
            }
            MenuAction::OpenWhispersInBrowser => {
                open_url(&split_menu::whispers_url(&self.account.as_ref()?.login));
                return None;
            }
            MenuAction::Subscribe => {
                open_url(&split_menu::subscription_url(&twitch_name?));
                return None;
            }
            // `TwitchChannel::reconnect` → `TwitchIrcServer::connect`: a
            // fresh connection that joins every channel again.
            MenuAction::Reconnect => {
                let own = split.chat_channel().map(str::to_owned);
                let merged = split.multi.iter().filter(|_| split.kind == "multi");
                let mut chats: Vec<String> = own
                    .into_iter()
                    .chain(merged.flat_map(|m| m.children.iter().cloned()))
                    .collect();
                let before = chats.len();
                chats.retain(|key| Platform::of(key) != Platform::Twitch);
                for key in &chats {
                    self.youtube.reconnect(key, &mut self.state);
                    self.kick.reconnect(key, &mut self.state);
                }
                // One connection has all the Twitch chats.
                if chats.len() < before || before == 0 {
                    self.reconnect();
                }
                return None;
            }
            // SplitHeader::reloadChannelEmotes
            MenuAction::ReloadChannelEmotes => {
                self.emotes
                    .reload_channel_emotes(&emotes_name(split)?, std::time::Instant::now());
                return None;
            }
            MenuAction::ToggleMentionTabHighlights => {
                let on = self.settings.get(&keys::HIGHLIGHT_MENTIONS);
                self.settings.set_for_good(&keys::HIGHLIGHT_MENTIONS, !on);
                self.settings.save();
                return None;
            }
            MenuAction::ToggleNotify => {
                set_notified(&mut self.settings, &twitch_name?, Toggle::Toggle);
                return None;
            }
            MenuAction::ToggleMuted => {
                let name = Channel::normalize_name(&muted_name(split)?);
                set_muted(&mut self.settings, &name, Toggle::Toggle);
                return None;
            }
        };
        Some(command)
    }

    /// A split hotkey (`Split::addShortcuts`) for the focused split. The
    /// notification and mute hotkeys take `on`, `off` or `toggle`; `input`
    /// is what's in the split's input box.
    pub fn split_hotkey(
        &mut self,
        split: &Split,
        name: &str,
        args: &[String],
        input: &str,
    ) -> Option<SplitCommand> {
        let is_whispers = split.kind == "whispers";
        let twitch_name = twitch_name(split);
        let mode = Toggle::from_arg(args.first().map(String::as_str));
        let action = match name {
            "delete" => MenuAction::Close,
            "changeChannel" => MenuAction::ChangeChannel,
            "reconnect" => MenuAction::Reconnect,
            "pickFilters" => MenuAction::SetFilters,
            "openInBrowser" if is_whispers => MenuAction::OpenWhispersInBrowser,
            "openInBrowser" => MenuAction::OpenInBrowser,
            "openInCustomPlayer" => MenuAction::OpenInCustomPlayer,
            "openPlayerInBrowser" => MenuAction::OpenPlayerInBrowser,
            "openInStreamlink" => MenuAction::OpenInStreamlink,
            "openViewerList" => MenuAction::ChatterList,
            "popupOverlay" => MenuAction::PopupOverlay,
            "toggleOverlayInertia" => {
                return Some(SplitCommand::ToggleOverlayInertia(args.first().cloned()));
            }
            "runCommand" => {
                let channel = split_channel_name(split)?;
                let env = command_env(self, &channel);
                let line = command_line(args, &env, input)?;
                return Some(SplitCommand::Run { channel, line });
            }
            "clearMessages" => MenuAction::ClearMessages,
            "openModView" => MenuAction::OpenModView,
            // "Cannot create clips in a non-Twitch channel."
            "createClip" => MenuAction::CreateClip,
            "setModerationMode" => {
                return moderation_mode(split, mode).map(SplitCommand::SetModerationMode);
            }
            "openSubscriptionPage" => MenuAction::Subscribe,
            "setChannelNotification" => {
                set_notified(&mut self.settings, &twitch_name?, mode);
                return None;
            }
            "setHighlightSounds" => {
                set_muted(&mut self.settings, &muted_name(split)?, mode);
                return None;
            }
            _ => return None,
        };
        self.split_menu_action(split, action)
    }
}

#[cfg(test)]
mod tests {
    use chatterino_core::layout::MultiSpec;
    use chatterino_core::multi_channel::IndicatorMode;

    use super::*;

    #[test]
    fn cancel_in_the_settings_leaves_a_split_as_it_was_set() {
        let mut settings = Settings::in_memory();
        let notified = |s: &Settings| s.get_serde::<Vec<String>>(NOTIFIED_CHANNELS);
        let muted = |s: &Settings| s.get(&keys::MUTED_CHANNELS);
        settings.save_snapshot();
        for name in ["a", "b"] {
            set_notified(&mut settings, name, Toggle::Toggle);
            set_muted(&mut settings, name, Toggle::Toggle);
        }
        set_notified(&mut settings, "a", Toggle::Off);
        set_muted(&mut settings, "a", Toggle::On);
        settings.restore_snapshot();
        assert_eq!(notified(&settings), ["b"]);
        assert_eq!(muted(&settings), ["b"]);

        // Taken off the lists in the settings, then on again here.
        settings.save_snapshot();
        settings.set_serde(NOTIFIED_CHANNELS, &Vec::<String>::new());
        settings.set(&keys::MUTED_CHANNELS, Vec::new());
        set_notified(&mut settings, "b", Toggle::Toggle);
        set_muted(&mut settings, "b", Toggle::Toggle);
        assert_eq!(notified(&settings), ["b"]);
        assert_eq!(muted(&settings), ["b"]);
        settings.restore_snapshot();
        assert_eq!(notified(&settings), ["b"]);
        assert_eq!(muted(&settings), ["b"]);
    }

    #[test]
    fn a_multi_split_shows_its_context_channel() {
        let mut split = Split::chat(1, "Forsen");
        assert_eq!(split_channel_name(&split).as_deref(), Some("forsen"));
        assert_eq!(twitch_name(&split).as_deref(), Some("forsen"));
        split.kind = "mentions".to_owned();
        assert_eq!(
            split_channel_name(&split).as_deref(),
            Some(MENTIONS_CHANNEL)
        );
        assert_eq!(twitch_name(&split), None);
    }

    #[test]
    fn a_split_sends_elsewhere_with_another_chat() {
        let before = Split::chat(1, "Forsen");
        let mut now = before.clone();
        now.filters.push("one".to_owned());
        assert!(!sends_elsewhere(&before, &now));
        now.set_chat("kick:forsen");
        assert!(sends_elsewhere(&before, &now));
        let spec = MultiSpec {
            children: vec!["other".to_owned(), "forsen".to_owned()],
            indicator: IndicatorMode::default(),
            active: 1,
        };
        let mut now = Split::multi(1, spec);
        assert!(!sends_elsewhere(&before, &now));
        now.multi.as_mut().unwrap().active = 0;
        assert!(sends_elsewhere(&before, &now));
    }

    #[test]
    fn a_merged_split_is_about_its_context_on_twitch_only() {
        let spec = chatterino_core::layout::MultiSpec {
            children: vec!["forsen".to_owned(), "kick:forsen".to_owned()],
            indicator: Default::default(),
            active: 0,
        };
        let mut merged = Split::multi(1, spec);
        assert_eq!(twitch_name(&merged).as_deref(), Some("forsen"));
        merged.multi.as_mut().unwrap().active = 1;
        assert_eq!(twitch_name(&merged), None);
    }

    #[test]
    fn moderation_mode_is_for_the_chats_of_any_site() {
        let mut split = Split::chat(1, "Forsen");
        for name in ["forsen", "kick:forsen", "youtube:@forsen"] {
            split.set_chat(name);
            assert_eq!(moderation_mode(&split, Toggle::Toggle), Some(true));
            assert_eq!(moderation_mode(&split, Toggle::Off), Some(false));
        }
        let spec = chatterino_core::layout::MultiSpec {
            children: vec!["forsen".to_owned(), "kick:forsen".to_owned()],
            indicator: Default::default(),
            active: 1,
        };
        let mut merged = Split::multi(2, spec);
        merged.moderation_mode = true;
        assert_eq!(moderation_mode(&merged, Toggle::Toggle), Some(false));
        split.kind = "mentions".to_owned();
        assert_eq!(moderation_mode(&split, Toggle::On), None);
    }

    #[test]
    fn chats_of_any_site_can_be_muted() {
        let mut split = Split::chat(1, "Forsen");
        for name in ["forsen", "kick:quiet", "youtube:@quiet"] {
            split.set_chat(name);
            assert_eq!(muted_name(&split).as_deref(), Some(name));
        }
        split.kind = "mentions".to_owned();
        assert_eq!(muted_name(&split), None);
    }

    #[test]
    fn chats_with_emotes_of_their_own_can_reload_them() {
        let mut split = Split::chat(1, "Forsen");
        assert_eq!(emotes_name(&split).as_deref(), Some("forsen"));
        split.set_chat("kick:xqc");
        assert_eq!(emotes_name(&split).as_deref(), Some("kick:xqc"));
        split.set_chat("youtube:@quiet");
        assert_eq!(emotes_name(&split), None);
        split.kind = "mentions".to_owned();
        assert_eq!(emotes_name(&split), None);
    }
}
