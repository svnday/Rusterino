//! The split header's main menu (`SplitHeader::createMainMenu`) as plain
//! data, plus the URLs and toggles its actions use. The app turns the
//! entries into an egui menu; nothing here depends on the UI.
//!
//! Left out until their features exist: "Reset
//! /watching" and "Reload subscriber emotes" (no Twitch user emotes yet).

use crate::platform::split_key;

/// What a menu entry does when picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    ChangeChannel,
    Close,
    /// "Popup" (`Split::popup`): the split in a new popup window.
    Popup,
    /// "Popup overlay" (`Split::showOverlayWindow`): the split's channel
    /// in a transparent, always-on-top overlay window.
    PopupOverlay,
    Search,
    SetFilters,
    /// "Open stream in browser" (`Split::openInBrowser`).
    OpenInBrowser,
    /// "Open player in browser" (`Split::openBrowserPlayer`).
    OpenPlayerInBrowser,
    /// "Open in streamlink" (`Split::openInStreamlink`).
    OpenInStreamlink,
    /// "Open in custom player" (`Split::openWithCustomScheme`).
    OpenInCustomPlayer,
    /// "Open whispers in browser" (`Split::openWhispersInBrowser`).
    OpenWhispersInBrowser,
    /// "Followed channels" (`Window::showFollowedChannels`).
    FollowedChannels,
    Reconnect,
    ReloadChannelEmotes,
    /// "How to..." → "move split" (`Split::explainMoving`).
    ExplainMoving,
    /// "How to..." → "add/split" (`Split::explainSplitting`).
    ExplainSplitting,
    /// "Enable /mention tab highlights" (`highlightMentions`).
    ToggleMentionTabHighlights,
    ChatterList,
    /// "Subscribe" (`Split::openSubPage`).
    Subscribe,
    /// "Notify when live" (`updateChannelNotification`).
    ToggleNotify,
    /// "Mute highlight sounds" (`toggleMutedChannel`).
    ToggleMuted,
    ClearMessages,
    /// "Open mod view in browser" (`Split::openModViewInBrowser`).
    OpenModView,
    /// "Create a clip" (`TwitchChannel::createClip`), while live.
    CreateClip,
    /// "Toggle moderation mode" (`Split::setModerationMode`).
    ToggleModerationMode,
    /// chatterino7's "Set Context" for multi-channel splits: the child at
    /// this index.
    SetContext(usize),
}

/// One row of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Item {
        label: String,
        /// The bound hotkey, e.g. `Ctrl+R`; empty when unbound.
        shortcut: String,
        action: MenuAction,
        /// `Some` for a checkable action.
        checked: Option<bool>,
    },
    Separator,
    Submenu {
        label: String,
        entries: Vec<MenuEntry>,
    },
}

/// What the menu depends on, gathered by the app when it opens.
pub struct MenuContext<'a> {
    /// The split's type (`twitch`, `multi`, `mentions`, `whispers`, …).
    pub kind: &'a str,
    /// The selected channel is a Twitch channel
    /// (`dynamic_cast<TwitchChannel *>(getSelectedChannel())`).
    pub is_twitch: bool,
    /// The selected channel is another site's chat.
    pub other_site: bool,
    pub has_mod_rights: bool,
    /// The channel is live ("Create a clip" shows only then).
    pub live: bool,
    /// `/external/urischeme` is set.
    pub has_custom_player: bool,
    /// The channel is in `/notifications/twitch`.
    pub notified: bool,
    /// The channel is in `/pings/muted`.
    pub muted: bool,
    /// `/highlighting/mentions`.
    pub mention_tab_highlights: bool,
    /// An account is logged in ("Open whispers in browser" needs its
    /// name; the anonymous one has no whispers page).
    pub logged_in: bool,
    /// The selected channel has emotes to reload: a Twitch or Kick channel.
    pub can_reload_emotes: bool,
    /// A multi-channel split's children and the active one.
    pub multi_children: &'a [String],
    pub multi_active: usize,
}

fn item(label: &str, action: MenuAction, shortcut: &dyn Fn(MenuAction) -> String) -> MenuEntry {
    MenuEntry::Item {
        label: label.to_owned(),
        shortcut: shortcut(action),
        action,
        checked: None,
    }
}

fn check(
    label: &str,
    action: MenuAction,
    on: bool,
    shortcut: &dyn Fn(MenuAction) -> String,
) -> MenuEntry {
    MenuEntry::Item {
        label: label.to_owned(),
        shortcut: shortcut(action),
        action,
        checked: Some(on),
    }
}

/// `SplitHeader::createMainMenu`. `shortcut` gives the hotkey text for
/// an action (`getDisplaySequence`).
pub fn main_menu(ctx: &MenuContext, shortcut: &dyn Fn(MenuAction) -> String) -> Vec<MenuEntry> {
    use MenuAction as A;
    let mut menu = vec![
        item("Change channel", A::ChangeChannel, shortcut),
        item("Close", A::Close, shortcut),
        MenuEntry::Separator,
        item("Popup", A::Popup, shortcut),
        item("Popup overlay", A::PopupOverlay, shortcut),
        item("Search…", A::Search, shortcut),
        item("Set filters…", A::SetFilters, shortcut),
    ];
    // chatterino7: a multi-channel split picks the channel the menu and
    // input act on.
    if ctx.kind == "multi" && !ctx.multi_children.is_empty() {
        menu.push(MenuEntry::Submenu {
            label: "Set Context".to_owned(),
            entries: ctx
                .multi_children
                .iter()
                .enumerate()
                .map(|(i, child)| MenuEntry::Item {
                    label: {
                        let (platform, name) = split_key(child);
                        format!("{name} ({})", platform.name())
                    },
                    shortcut: String::new(),
                    action: A::SetContext(i),
                    checked: Some(ctx.multi_active == i),
                })
                .collect(),
        });
    }
    menu.push(MenuEntry::Separator);

    if ctx.is_twitch {
        menu.push(item("Open stream in browser", A::OpenInBrowser, shortcut));
        menu.push(item(
            "Open player in browser",
            A::OpenPlayerInBrowser,
            shortcut,
        ));
        menu.push(item("Open in streamlink", A::OpenInStreamlink, shortcut));
        if ctx.has_custom_player {
            menu.push(item(
                "Open in custom player",
                A::OpenInCustomPlayer,
                shortcut,
            ));
        }
        if ctx.has_mod_rights {
            menu.push(item("Open mod view in browser", A::OpenModView, shortcut));
        }
    } else if ctx.other_site {
        menu.push(item("Open stream in browser", A::OpenInBrowser, shortcut));
    }
    menu.push(item("Followed channels", A::FollowedChannels, shortcut));
    menu.push(MenuEntry::Separator);

    if ctx.is_twitch && ctx.live {
        menu.push(item("Create a clip", A::CreateClip, shortcut));
        menu.push(MenuEntry::Separator);
    }

    if ctx.kind == "whispers" && ctx.logged_in {
        menu.push(item(
            "Open whispers in browser",
            A::OpenWhispersInBrowser,
            shortcut,
        ));
        menu.push(MenuEntry::Separator);
    }

    // Channel::canReconnect: Twitch and multi-channel splits.
    if ctx.is_twitch || ctx.other_site || ctx.kind == "multi" {
        menu.push(item("Reconnect", A::Reconnect, shortcut));
    }
    if ctx.can_reload_emotes {
        menu.push(item(
            "Reload channel emotes",
            A::ReloadChannelEmotes,
            shortcut,
        ));
    }
    menu.push(MenuEntry::Separator);

    menu.push(MenuEntry::Submenu {
        label: "How to...".to_owned(),
        entries: vec![
            item("move split", A::ExplainMoving, &|_| String::new()),
            item("add/split", A::ExplainSplitting, &|_| String::new()),
        ],
    });
    menu.push(MenuEntry::Separator);

    let mut more = vec![item(
        "Toggle moderation mode",
        A::ToggleModerationMode,
        shortcut,
    )];
    if ctx.kind == "mentions" {
        more.push(check(
            "Enable /mention tab highlights",
            A::ToggleMentionTabHighlights,
            ctx.mention_tab_highlights,
            &|_| String::new(),
        ));
    }
    if ctx.is_twitch {
        if ctx.has_mod_rights {
            more.push(item("Show chatter list", A::ChatterList, shortcut));
        }
        more.push(item("Subscribe", A::Subscribe, shortcut));
        more.push(check(
            "Notify when live",
            A::ToggleNotify,
            ctx.notified,
            shortcut,
        ));
    }
    // C++ has this for Twitch alone; here other sites' chats can be muted too.
    if ctx.is_twitch || ctx.other_site {
        more.push(check(
            "Mute highlight sounds",
            A::ToggleMuted,
            ctx.muted,
            shortcut,
        ));
    }
    more.push(MenuEntry::Separator);
    more.push(item("Clear messages", A::ClearMessages, shortcut));
    menu.push(MenuEntry::Submenu {
        label: "More".to_owned(),
        entries: more,
    });
    menu
}

/// The hotkey behind a menu action, for its shortcut text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyRef {
    /// Category `window` rather than `split`.
    pub window: bool,
    pub action: &'static str,
    /// The first argument list that has a bound key wins, as in
    /// `createMainMenu`; no lists means any arguments.
    pub arguments: &'static [&'static [&'static str]],
}

/// The hotkey behind an action, if it has one.
pub fn hotkey_for(action: MenuAction) -> Option<HotkeyRef> {
    use MenuAction as A;
    const NONE: &[&[&str]] = &[];
    const CHANNEL: &[&[&str]] = &[&["channel"], &[]];
    const TOGGLE: &[&[&str]] = &[&["toggle"], &[]];
    if action == A::FollowedChannels {
        return Some(HotkeyRef {
            window: true,
            action: "openFollowedChannels",
            arguments: NONE,
        });
    }
    if action == A::Popup {
        return Some(HotkeyRef {
            window: true,
            action: "popup",
            arguments: &[&["split"]],
        });
    }
    let (name, arguments) = match action {
        A::ChangeChannel => ("changeChannel", NONE),
        A::Close => ("delete", NONE),
        A::PopupOverlay => ("popupOverlay", NONE),
        A::Search => ("showSearch", NONE),
        A::SetFilters => ("pickFilters", NONE),
        A::OpenInBrowser | A::OpenWhispersInBrowser => ("openInBrowser", NONE),
        A::OpenPlayerInBrowser => ("openPlayerInBrowser", NONE),
        A::OpenInStreamlink => ("openInStreamlink", NONE),
        A::OpenInCustomPlayer => ("openInCustomPlayer", NONE),
        A::Reconnect => ("reconnect", NONE),
        A::ReloadChannelEmotes => ("reloadEmotes", CHANNEL),
        A::ChatterList => ("openViewerList", NONE),
        A::Subscribe => ("openSubscriptionPage", NONE),
        A::ToggleNotify => ("setChannelNotification", TOGGLE),
        A::ToggleMuted => ("setHighlightSounds", TOGGLE),
        A::ClearMessages => ("clearMessages", NONE),
        A::OpenModView => ("openModView", NONE),
        A::CreateClip => ("createClip", NONE),
        A::ToggleModerationMode => ("setModerationMode", TOGGLE),
        A::ExplainMoving
        | A::ExplainSplitting
        | A::ToggleMentionTabHighlights
        | A::FollowedChannels
        | A::Popup
        | A::SetContext(_) => return None,
    };
    Some(HotkeyRef {
        window: false,
        action: name,
        arguments,
    })
}

/// `TwitchChannel::channelUrl_`.
pub fn channel_url(channel: &str) -> String {
    format!("https://www.twitch.tv/{channel}")
}

/// `TWITCH_PLAYER_URL`.
pub fn player_url(channel: &str) -> String {
    format!("https://player.twitch.tv/?channel={channel}&parent=twitch.tv")
}

/// `Split::openModViewInBrowser`.
pub fn mod_view_url(channel: &str) -> String {
    format!("https://www.twitch.tv/moderator/{channel}")
}

/// `TwitchChannel::subscriptionUrl_`.
pub fn subscription_url(channel: &str) -> String {
    format!("https://www.twitch.tv/subs/{channel}")
}

/// `Split::openWhispersInBrowser`.
pub fn whispers_url(login: &str) -> String {
    format!("https://www.twitch.tv/popout/moderator/{login}/whispers")
}

/// `openInCustomPlayer`: the scheme followed by the percent-encoded
/// channel URL; `None` when no scheme is set.
pub fn custom_player_url(scheme: &str, channel: &str) -> Option<String> {
    if scheme.is_empty() {
        return None;
    }
    Some(format!("{scheme}{}", percent_encode(&channel_url(channel))))
}

/// `QUrl::toPercentEncoding`: everything but `A-Z a-z 0-9 - . _ ~`.
pub fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The `on`/`off`/toggle argument of the `setChannelNotification` and
/// `setHighlightSounds` hotkeys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    On,
    Off,
    Toggle,
}

impl Toggle {
    /// `off` and `on`; anything else (or nothing) toggles.
    pub fn from_arg(arg: Option<&str>) -> Self {
        match arg {
            Some("off") => Self::Off,
            Some("on") => Self::On,
            _ => Self::Toggle,
        }
    }
}

/// `setChannelNotification`: `add`/`remove`/`updateChannelNotification`.
/// Adding appends even when the channel is already there, like C++.
pub fn set_notification(channels: &mut Vec<String>, channel: &str, mode: Toggle) {
    match mode {
        Toggle::On => channels.push(channel.to_owned()),
        Toggle::Off => channels.retain(|c| !c.eq_ignore_ascii_case(channel)),
        Toggle::Toggle => toggle_notification(channels, channel),
    }
}

/// `setHighlightSounds`: `Settings::mute`, `unmute` (note: `on` means
/// sounds on, so it unmutes) or `toggleMutedChannel`. Muted names are
/// compared case-insensitively.
pub fn set_muted(muted: &mut Vec<String>, channel: &str, mode: Toggle) {
    let is_muted = muted.iter().any(|c| c.eq_ignore_ascii_case(channel));
    let mute = match mode {
        Toggle::Off => true,
        Toggle::On => false,
        Toggle::Toggle => !is_muted,
    };
    if mute && !is_muted {
        muted.push(channel.to_owned());
    } else if !mute {
        muted.retain(|c| !c.eq_ignore_ascii_case(channel));
    }
}

/// `NotificationController::isChannelNotified`.
pub fn is_notified(channels: &[String], channel: &str) -> bool {
    channels.iter().any(|c| c.eq_ignore_ascii_case(channel))
}

/// `NotificationController::updateChannelNotification`: removes every
/// case-insensitive match, or appends the channel.
pub fn toggle_notification(channels: &mut Vec<String>, channel: &str) {
    if is_notified(channels, channel) {
        channels.retain(|c| !c.eq_ignore_ascii_case(channel));
    } else {
        channels.push(channel.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(kind: &'static str) -> MenuContext<'static> {
        MenuContext {
            kind,
            is_twitch: kind == "twitch",
            other_site: ["youtube", "kick"].contains(&kind),
            has_mod_rights: false,
            live: false,
            has_custom_player: false,
            notified: false,
            muted: false,
            mention_tab_highlights: true,
            can_reload_emotes: ["twitch", "kick"].contains(&kind),
            logged_in: true,
            multi_children: &[],
            multi_active: 0,
        }
    }

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                MenuEntry::Item { label, .. } => label.clone(),
                MenuEntry::Separator => "-".to_owned(),
                MenuEntry::Submenu { label, entries } => {
                    format!("{label}[{}]", labels(entries).join(","))
                }
            })
            .collect()
    }

    #[test]
    fn twitch_menu_follows_cpp_order() {
        let menu = main_menu(&ctx("twitch"), &|_| String::new());
        assert_eq!(
            labels(&menu),
            [
                "Change channel",
                "Close",
                "-",
                "Popup",
                "Popup overlay",
                "Search…",
                "Set filters…",
                "-",
                "Open stream in browser",
                "Open player in browser",
                "Open in streamlink",
                "Followed channels",
                "-",
                "Reconnect",
                "Reload channel emotes",
                "-",
                "How to...[move split,add/split]",
                "-",
                "More[Toggle moderation mode,Subscribe,Notify when live,Mute highlight sounds,-,Clear messages]",
            ]
        );
    }

    #[test]
    fn a_kick_chats_emotes_can_be_reloaded() {
        let reconnect = |kind| {
            let entries = labels(&main_menu(&ctx(kind), &|_| String::new()));
            let at = entries.iter().position(|label| label == "Reconnect");
            entries[at.unwrap() + 1].clone()
        };
        assert_eq!(reconnect("kick"), "Reload channel emotes");
        assert_eq!(reconnect("youtube"), "-");
    }

    #[test]
    fn other_sites_chats_can_be_muted() {
        let more = |kind| labels(&main_menu(&ctx(kind), &|_| String::new())).pop();
        assert_eq!(
            more("youtube").as_deref(),
            Some("More[Toggle moderation mode,Mute highlight sounds,-,Clear messages]")
        );
        assert_eq!(
            more("whispers").as_deref(),
            Some("More[Toggle moderation mode,-,Clear messages]")
        );
    }

    #[test]
    fn optional_entries() {
        let mut c = ctx("twitch");
        c.has_custom_player = true;
        c.has_mod_rights = true;
        c.muted = true;
        c.live = true;
        let menu = main_menu(&c, &|a| {
            if a == MenuAction::ClearMessages {
                "Ctrl+L".into()
            } else {
                String::new()
            }
        });
        let l = labels(&menu);
        assert!(l.contains(&"Open in custom player".to_owned()));
        let at = |label: &str| l.iter().position(|x| x == label).unwrap();
        assert_eq!(
            at("Open mod view in browser"),
            at("Open in custom player") + 1
        );
        assert_eq!(at("Create a clip"), at("Followed channels") + 2);
        assert!(
            l.last()
                .unwrap()
                .starts_with("More[Toggle moderation mode,Show chatter list,")
        );
        let MenuEntry::Submenu { entries, .. } = menu.last().unwrap() else {
            panic!()
        };
        assert!(entries.contains(&MenuEntry::Item {
            label: "Mute highlight sounds".into(),
            shortcut: String::new(),
            action: MenuAction::ToggleMuted,
            checked: Some(true),
        }));
        assert!(entries.contains(&MenuEntry::Item {
            label: "Clear messages".into(),
            shortcut: "Ctrl+L".into(),
            action: MenuAction::ClearMessages,
            checked: None,
        }));

        let menu = main_menu(&ctx("mentions"), &|_| String::new());
        assert_eq!(
            labels(&menu).last().unwrap(),
            "More[Toggle moderation mode,Enable /mention tab highlights,-,Clear messages]"
        );
        assert!(!labels(&menu).contains(&"Reconnect".to_owned()));

        let menu = main_menu(&ctx("whispers"), &|_| String::new());
        assert!(labels(&menu).contains(&"Open whispers in browser".to_owned()));

        let children = ["a".to_owned(), "b".to_owned()];
        let mut c = ctx("multi");
        c.is_twitch = true;
        c.multi_children = &children;
        c.multi_active = 1;
        let menu = main_menu(&c, &|_| String::new());
        assert!(labels(&menu).contains(&"Set Context[a (Twitch),b (Twitch)]".to_owned()));
    }

    #[test]
    fn urls() {
        assert_eq!(channel_url("forsen"), "https://www.twitch.tv/forsen");
        assert_eq!(
            player_url("forsen"),
            "https://player.twitch.tv/?channel=forsen&parent=twitch.tv"
        );
        assert_eq!(
            subscription_url("forsen"),
            "https://www.twitch.tv/subs/forsen"
        );
        assert_eq!(custom_player_url("", "forsen"), None);
        assert_eq!(
            custom_player_url("iina://weblink?url=", "forsen").as_deref(),
            Some("iina://weblink?url=https%3A%2F%2Fwww.twitch.tv%2Fforsen")
        );
        assert_eq!(percent_encode("a b~_.-ü"), "a%20b~_.-%C3%BC");
    }

    #[test]
    fn notification_toggle_is_case_insensitive() {
        let mut list = vec!["Forsen".to_owned(), "x".to_owned(), "forsen".to_owned()];
        assert!(is_notified(&list, "FORSEN"));
        toggle_notification(&mut list, "forsen");
        assert_eq!(list, ["x"]);
        toggle_notification(&mut list, "pajlada");
        assert_eq!(list, ["x", "pajlada"]);
    }

    #[test]
    fn hotkey_on_off_arguments() {
        assert_eq!(Toggle::from_arg(Some("on")), Toggle::On);
        assert_eq!(Toggle::from_arg(Some("off")), Toggle::Off);
        assert_eq!(Toggle::from_arg(Some("toggle")), Toggle::Toggle);
        assert_eq!(Toggle::from_arg(None), Toggle::Toggle);

        let mut list = vec!["Forsen".to_owned()];
        set_notification(&mut list, "forsen", Toggle::On);
        assert_eq!(list.len(), 2);
        set_notification(&mut list, "forsen", Toggle::Off);
        assert!(list.is_empty());
        set_notification(&mut list, "forsen", Toggle::Toggle);
        assert_eq!(list, ["forsen"]);

        // "off" turns the sounds off: the channel is muted.
        let mut muted = Vec::new();
        set_muted(&mut muted, "forsen", Toggle::Off);
        set_muted(&mut muted, "forsen", Toggle::Off);
        assert_eq!(muted, ["forsen"]);
        set_muted(&mut muted, "FORSEN", Toggle::On);
        assert!(muted.is_empty());
        set_muted(&mut muted, "forsen", Toggle::Toggle);
        assert_eq!(muted, ["forsen"]);
        set_muted(&mut muted, "forsen", Toggle::Toggle);
        assert!(muted.is_empty());
    }

    #[test]
    fn every_hotkey_action_exists() {
        use MenuAction as A;
        for a in [
            A::ChangeChannel,
            A::Close,
            A::OpenInBrowser,
            A::Reconnect,
            A::ReloadChannelEmotes,
            A::ToggleNotify,
            A::ClearMessages,
        ] {
            assert!(hotkey_for(a).is_some());
        }
        assert_eq!(hotkey_for(A::ExplainMoving), None);
    }
}
