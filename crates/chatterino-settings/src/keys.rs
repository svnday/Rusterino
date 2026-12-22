//! Every setting of `singletons/Settings.hpp`, with the same path and
//! default as C++, plus the few settings other C++ classes own (theme,
//! current account).
//!
//! Names are the C++ member names in upper snake case
//! (`showTimestamps` → `SHOW_TIMESTAMPS`). Settings holding lists of
//! records (highlights, ignores, filters, ...) are only listed as paths at
//! the bottom; the features that own them read them with
//! [`Settings::get_serde`](crate::Settings::get_serde).

use serde_json::Value;

use crate::Setting;
use crate::enums::*;
use crate::value::{SettingValue, Size, TimeoutButton};

/// `DEFAULT_FONT_FAMILY` in `Settings.hpp`.
#[cfg(target_os = "windows")]
pub const DEFAULT_FONT_FAMILY: &str = "Segoe UI";
#[cfg(target_os = "macos")]
pub const DEFAULT_FONT_FAMILY: &str = "Helvetica Neue";
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const DEFAULT_FONT_FAMILY: &str = "Arial";

/// Technorino's logs page (`openLogs`), used when [`LOGS_URL`] is empty.
pub const DEFAULT_LOGS_URL: &str = "https://lurkology.com/logs?c={channel}&u={user}";

/// `DEFAULT_FONT_SIZE` in `Settings.hpp`.
#[cfg(target_os = "windows")]
pub const DEFAULT_FONT_SIZE: i32 = 10;
#[cfg(target_os = "macos")]
pub const DEFAULT_FONT_SIZE: i32 = 16;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const DEFAULT_FONT_SIZE: i32 = 11;

fn default_timeout_buttons() -> Vec<TimeoutButton> {
    [
        ("s", 1),
        ("s", 30),
        ("m", 1),
        ("m", 5),
        ("m", 30),
        ("h", 1),
        ("d", 1),
        ("w", 1),
    ]
    .map(timeout_button)
    .to_vec()
}

fn youtube_timeout_buttons() -> Vec<TimeoutButton> {
    // Up to the 24 hours YouTube has as its limit.
    [
        ("s", 10),
        ("m", 1),
        ("m", 5),
        ("m", 10),
        ("m", 30),
        ("d", 1),
    ]
    .map(timeout_button)
    .to_vec()
}

fn timeout_button((unit, amount): (&str, i32)) -> TimeoutButton {
    TimeoutButton {
        unit: unit.to_owned(),
        amount,
    }
}

macro_rules! settings {
    ($($(#[$meta:meta])* $name:ident: $ty:ty = $path:literal, $default:expr;)+) => {
        $(
            $(#[$meta])*
            pub const $name: Setting<$ty> = Setting::new($path, || $default);
        )+

        /// The path of every typed setting, for tests and the debug
        /// settings dump.
        pub const ALL_PATHS: &[&str] = &[$($path),+];

        /// `value` as the typed setting at `path` stores it; `None` when
        /// that setting can't read it, or for a path that isn't one.
        pub fn normalized(path: &str, value: &Value) -> Option<Value> {
            match path {
                $($path => <$ty as SettingValue>::from_json(value).map(|v| v.to_json()),)+
                _ => None,
            }
        }

        /// What [`normalized`] gives for the default of the setting at
        /// `path`.
        pub fn default_value(path: &str) -> Option<Value> {
            match path {
                $($path => Some($name.default().to_json()),)+
                _ => None,
            }
        }
    };
}

settings! {
    /// C++ `uiScale`.
    UI_SCALE: f32 = "/appearance/uiScale2", 1.0;
    /// C++ `windowTopMost`.
    WINDOW_TOP_MOST: bool = "/appearance/windowAlwaysOnTop", false;
    /// Rusterino (GPUI only): the Windows 11 Mica backdrop behind the
    /// window chrome. Read when the window opens.
    WINDOW_MICA: bool = "/appearance/windowMica", true;
    /// Rusterino (GPUI only): no fade-ins or other motion.
    REDUCE_MOTION: bool = "/appearance/reduceMotion", false;
    /// Rusterino (GPUI only): the mouse wheel eases toward its target at
    /// the monitor's refresh rate instead of jumping. New messages never
    /// animate because of this.
    SMOOTH_WHEEL: bool = "/appearance/smoothWheel", true;
    /// Rusterino (GPUI only): animated emotes play every frame at the
    /// rate their file asks for (most GIFs run at 20 to 50 fps) instead
    /// of at most 30 redraws a second.
    EMOTES_FULL_FRAME_RATE: bool = "/appearance/emotesFullFrameRate", false;
    /// Rusterino (GPUI only): space around chat lines: "compact",
    /// "normal" or "comfortable".
    GPUI_DENSITY: String = "/appearance/gpuiDensity", "normal".to_owned();
    /// Rusterino (GPUI only): emoji in chat are drawn with the system's
    /// color emoji font (Segoe UI Emoji on Windows) instead of images.
    GPUI_SYSTEM_EMOJI: bool = "/appearance/gpuiSystemEmoji", false;
    /// Rusterino (GPUI only): the window's look: "classic" (the chosen
    /// theme, Chatterino's shapes), "ember", "obsidian" or "studio".
    GPUI_LOOK: String = "/appearance/gpuiLook", "classic".to_owned();
    /// Rusterino (GPUI only): user cards, search and chatter lists open as
    /// borderless windows with rounded corners, a soft shadow and their own
    /// header, instead of normal Windows frames.
    ROUNDED_POPUPS: bool = "/appearance/roundedPopups", false;
    /// Rusterino (GPUI only): colors picked in Settings > GPUI Customization,
    /// a JSON object of window part to `#rrggbb`, laid over the look.
    GPUI_CUSTOM_COLORS: String = "/appearance/gpuiCustomColors", String::new();
    /// Rusterino (GPUI only): themes saved under a name, a JSON object of
    /// name to look, colors and font (`theme_colors::SavedLook`).
    GPUI_SAVED_LOOKS: String = "/appearance/gpuiSavedLooks", String::new();
    /// Rusterino (GPUI only): how see-through the Prism look's panels
    /// are, in percent (0 = solid).
    GLASS_TRANSPARENCY: i32 = "/appearance/glassTransparency", 50;
    /// Rusterino (GPUI only, Windows): what shows behind Prism:
    /// "blur" (the desktop blurred) or "clear" (the desktop as it is).
    /// Older versions' "frosted" (Windows acrylic) now reads as blur.
    GLASS_BACKDROP: String = "/appearance/glassBackdrop", "blur".to_owned();
    /// GPUI, Windows: the window is see-through in any look (Prism always
    /// is). How much: `GLASS_TRANSPARENCY`; what shows: `GLASS_BACKDROP`.
    GPUI_TRANSPARENT: bool = "/appearance/gpuiTransparent", false;
    /// GPUI: a rounded message box instead of the full-width bar.
    GPUI_ROUNDED_INPUT: bool = "/appearance/gpuiRoundedInput", false;
    /// GPUI: tabs drawn as separate rounded pills.
    GPUI_SEPARATED_TABS: bool = "/appearance/gpuiSeparatedTabs", false;
    /// C++ `showTimestamps`.
    SHOW_TIMESTAMPS: bool = "/appearance/messages/showTimestamps", true;
    /// C++ `showHeaderTimestamps`.
    SHOW_HEADER_TIMESTAMPS: bool = "/appearance/messages/header/showTimestamps", false;
    /// C++ `showAnnouncementHeader`.
    SHOW_ANNOUNCEMENT_HEADER: bool = "/appearance/messages/announcements/showHeader", true;
    /// C++ `showSubscriptionHeader`.
    SHOW_SUBSCRIPTION_HEADER: bool = "/appearance/messages/subscriptions/showHeader", true;
    /// C++ `showWatchStreakHeader`.
    SHOW_WATCH_STREAK_HEADER: bool = "/appearance/messages/watchstreaks/showHeader", true;
    /// C++ `animationsWhenFocused`.
    ANIMATIONS_WHEN_FOCUSED: bool = "/appearance/enableAnimationsWhenFocused", false;
    /// C++ `hideMessageTimestampsWhenLive`.
    HIDE_MESSAGE_TIMESTAMPS_WHEN_LIVE: bool = "/appearance/messages/hideMessageTimestampsWhenLive", false;
    /// C++ `timestampFormat`.
    TIMESTAMP_FORMAT: String = "/appearance/messages/timestampFormat", "h:mm".to_owned();
    /// C++ `showLastMessageIndicator`.
    SHOW_LAST_MESSAGE_INDICATOR: bool = "/appearance/messages/showLastMessageIndicator", false;
    /// C++ `lastMessagePattern`.
    LAST_MESSAGE_PATTERN: LastMessageLineStyle = "/appearance/messages/lastMessagePattern", LastMessageLineStyle::Solid;
    /// C++ `lastMessageColor`.
    LAST_MESSAGE_COLOR: String = "/appearance/messages/lastMessageColor", "#7f2026".to_owned();
    /// C++ `showEmptyInput`.
    SHOW_EMPTY_INPUT: bool = "/appearance/showEmptyInputBox", true;
    /// C++ `showMessageLength`.
    SHOW_MESSAGE_LENGTH: bool = "/appearance/messages/showMessageLength", false;
    /// C++ `showSendWaitTimer`.
    SHOW_SEND_WAIT_TIMER: bool = "/appearance/messages/showSendWaitTimer", false;
    /// Rusterino: while we're timed out or banned in a channel, its empty
    /// input box says so, with the time left.
    SHOW_TIMEOUT_IN_INPUT: bool = "/appearance/messages/showTimeoutInInput", true;
    /// C++ `messageOverflow`.
    MESSAGE_OVERFLOW: MessageOverflow = "/appearance/messages/messageOverflow", MessageOverflow::Highlight;
    /// C++ `wrapAsciiArt`.
    WRAP_ASCII_ART: bool = "/appearance/messages/wrapAsciiArt", false;
    /// C++ `showTwitchGifs`.
    SHOW_TWITCH_GIFS: bool = "/appearance/messages/showTwitchGifs", true;
    /// C++ `twitchGifScale`.
    TWITCH_GIF_SCALE: f32 = "/appearance/messages/twitchGifScale", 1.0;
    /// C++ `separateMessages`.
    SEPARATE_MESSAGES: bool = "/appearance/messages/separateMessages", false;
    /// C++ `fadeMessageHistory`.
    FADE_MESSAGE_HISTORY: bool = "/appearance/messages/fadeMessageHistory", true;
    /// C++ `hideModerated`.
    HIDE_MODERATED: bool = "/appearance/messages/hideModerated", false;
    /// C++ `hideModerationActions`.
    HIDE_MODERATION_ACTIONS: bool = "/appearance/messages/hideModerationActions", false;
    /// C++ `hideDeletionActions`.
    HIDE_DELETION_ACTIONS: bool = "/appearance/messages/hideDeletionActions", false;
    /// C++ `colorizeNicknames`.
    COLORIZE_NICKNAMES: bool = "/appearance/messages/colorizeNicknames", true;
    /// C++ `usernameDisplayMode`.
    USERNAME_DISPLAY_MODE: UsernameDisplayMode = "/appearance/messages/usernameDisplayMode", UsernameDisplayMode::UsernameAndLocalizedName;
    /// C++ `tabDirection`.
    TAB_DIRECTION: NotebookTabLocation = "/appearance/tabDirection", NotebookTabLocation::Top;
    /// C++ `tabVisibility`.
    TAB_VISIBILITY: NotebookTabVisibility = "/appearance/tabVisibility", NotebookTabVisibility::AllTabs;
    /// C++ `growWrappedNotebookLines`.
    GROW_WRAPPED_NOTEBOOK_LINES: bool = "/appearance/growWrappedNotebookLines", false;
    /// C++ `chatFontFamily`.
    CHAT_FONT_FAMILY: String = "/appearance/currentFontFamily", DEFAULT_FONT_FAMILY.to_owned();
    /// C++ `chatFontSize`.
    CHAT_FONT_SIZE: i32 = "/appearance/currentFontSize", DEFAULT_FONT_SIZE;
    /// C++ `chatFontWeight`.
    CHAT_FONT_WEIGHT: i32 = "/appearance/currentFontWeight", 400;
    /// C++ `hideReplyContext`.
    HIDE_REPLY_CONTEXT: bool = "/appearance/hideReplyContext", false;
    /// C++ `showReplyButton`.
    SHOW_REPLY_BUTTON: bool = "/appearance/showReplyButton", false;
    /// C++ `stripReplyMention`.
    STRIP_REPLY_MENTION: bool = "/appearance/stripReplyMention", true;
    /// C++ `collpseMessagesMinLines`.
    COLLPSE_MESSAGES_MIN_LINES: i32 = "/appearance/messages/collapseMessagesMinLines", 0;
    /// C++ `alternateMessages`.
    ALTERNATE_MESSAGES: bool = "/appearance/messages/alternateMessageBackground", false;
    /// C++ `boldScale`.
    BOLD_SCALE: f32 = "/appearance/boldScale", 63.0;
    /// C++ `showTabCloseButton`.
    SHOW_TAB_CLOSE_BUTTON: bool = "/appearance/showTabCloseButton", true;
    /// C++ `showTabLive`.
    SHOW_TAB_LIVE: bool = "/appearance/showTabLiveButton", true;
    /// Rusterino: the logo of the site a tab's chats are on, before its
    /// name.
    SHOW_TAB_PLATFORM_LOGO: bool = "/appearance/showTabPlatformLogo", false;
    /// Rusterino: a tab's name sits in the middle of the whole tab, not of
    /// the room its close button leaves.
    CENTER_TAB_NAMES: bool = "/appearance/centerTabNames", false;
    /// C++ `tabStyle`.
    /// What a tab group's tab shows next to its name.
    TAB_GROUP_LABEL: TabGroupLabel = "/appearance/tabGroupLabel", TabGroupLabel::Live;
    /// Whether tab groups have colors at all.
    SHOW_TAB_GROUP_COLORS: bool = "/appearance/showTabGroupColors", true;
    /// Colors chosen for tab groups: JSON, group name to palette name (or
    /// "None").
    TAB_GROUP_COLORS: String = "/appearance/tabGroupColors", String::new();
    TAB_STYLE: TabStyle = "/appearance/tabStyle", TabStyle::Normal;
    /// C++ `hidePreferencesButton`.
    HIDE_PREFERENCES_BUTTON: bool = "/appearance/hidePreferencesButton", false;
    /// C++ `hideUserButton`.
    HIDE_USER_BUTTON: bool = "/appearance/hideUserButton", false;
    /// C++ `enableSmoothScrolling`.
    ENABLE_SMOOTH_SCROLLING: bool = "/appearance/smoothScrolling", true;
    /// C++ `enableSmoothScrollingNewMessages`.
    ENABLE_SMOOTH_SCROLLING_NEW_MESSAGES: bool = "/appearance/smoothScrollingNewMessages", false;
    /// C++ `boldUsernames`.
    BOLD_USERNAMES: bool = "/appearance/messages/boldUsernames", true;
    /// C++ `colorUsernames`.
    COLOR_USERNAMES: bool = "/appearance/messages/colorUsernames", true;
    /// C++ `findAllUsernames`.
    FIND_ALL_USERNAMES: bool = "/appearance/messages/findAllUsernames", false;
    /// Technorino `channelLinks`: `#name` in chat opens that channel.
    CHANNEL_LINKS: bool = "/appearance/messages/channelLinks", false;
    /// Technorino `showTextInputPlaceholder`: the input box hint names the
    /// account and channel.
    SHOW_TEXT_INPUT_PLACEHOLDER: bool = "/appearance/showTextInputPlaceholder", true;
    /// Technorino `nonceFuckeryEnabled`: client detection on at all.
    CLIENT_DETECTION: bool = "/misc/nonceFuckeryEnabled", false;
    /// Technorino `normalNonceDetection`: backgrounds by client.
    CLIENT_DETECTION_HIGHLIGHTS: bool = "/misc/normalNonceDetection", false;
    /// Technorino `clientDetectionIcon`: an icon at the right of each message.
    CLIENT_DETECTION_ICON: bool = "/misc/clientDetectionIcon", false;
    /// Technorino `abnormalNonceDetection`: "Abnormal nonce: x" lines.
    ABNORMAL_NONCE_DETECTION: bool = "/misc/abnormalNonceDetection", false;
    /// Technorino's client detection colors (`#AARRGGBB`).
    WEBCHAT_COLOR: String = "/misc/webchatColor", "#3FFFA30B".to_owned();
    ANDROID_COLOR: String = "/misc/androidColor", "#3F25D300".to_owned();
    IOS_COLOR: String = "/misc/iosColor", "#3FFF69B4".to_owned();
    MOBILE_NEW_COLOR: String = "/misc/mobileNewColor", "#3F25D300".to_owned();
    /// Technorino `markdownParsing`: bold, italic, strikethrough and code
    /// in chat (experimental).
    MARKDOWN_PARSING: bool = "/misc/markdownParsing", false;
    /// Technorino `fakeWebChat`: sent messages carry a random
    /// `client-nonce` tag, as the Twitch website's chat does.
    FAKE_WEB_CHAT: bool = "/misc/fakeWebChat", false;
    /// C++ `headerViewerCount`.
    HEADER_VIEWER_COUNT: bool = "/appearance/splitheader/showViewerCount", false;
    /// C++ `headerStreamTitle`.
    HEADER_STREAM_TITLE: bool = "/appearance/splitheader/showTitle", false;
    /// C++ `headerGame`.
    HEADER_GAME: bool = "/appearance/splitheader/showGame", false;
    /// C++ `headerUptime`.
    HEADER_UPTIME: bool = "/appearance/splitheader/showUptime", false;
    /// C++ `customThemeMultiplier`.
    CUSTOM_THEME_MULTIPLIER: f32 = "/appearance/customThemeMultiplier", -0.5;
    /// C++ `overlayScaleFactor`.
    OVERLAY_SCALE_FACTOR: f32 = "/appearance/overlay/scaleFactor", 1.0;
    /// C++ `overlayBackgroundOpacity`.
    OVERLAY_BACKGROUND_OPACITY: i32 = "/appearance/overlay/backgroundOpacity", 50;
    /// C++ `enableOverlayShadow`.
    ENABLE_OVERLAY_SHADOW: bool = "/appearance/overlay/shadow", true;
    /// C++ `overlayShadowOpacity`.
    OVERLAY_SHADOW_OPACITY: i32 = "/appearance/overlay/shadowOpacity", 255;
    /// C++ `overlayShadowColor`.
    OVERLAY_SHADOW_COLOR: String = "/appearance/overlay/shadowColor", "#000".to_owned();
    /// C++ `overlayShadowOffsetX`.
    OVERLAY_SHADOW_OFFSET_X: i32 = "/appearance/overlay/shadowOffsetX", 2;
    /// C++ `overlayShadowOffsetY`.
    OVERLAY_SHADOW_OFFSET_Y: i32 = "/appearance/overlay/shadowOffsetY", 2;
    /// C++ `overlayShadowRadius`.
    OVERLAY_SHADOW_RADIUS: i32 = "/appearance/overlay/shadowRadius", 8;
    /// C++ `showBadgesGlobalAuthority`.
    SHOW_BADGES_GLOBAL_AUTHORITY: bool = "/appearance/badges/GlobalAuthority", true;
    /// C++ `showBadgesPredictions`.
    SHOW_BADGES_PREDICTIONS: bool = "/appearance/badges/predictions", true;
    /// C++ `showBadgesChannelAuthority`.
    SHOW_BADGES_CHANNEL_AUTHORITY: bool = "/appearance/badges/ChannelAuthority", true;
    /// C++ `showBadgesSubscription`.
    SHOW_BADGES_SUBSCRIPTION: bool = "/appearance/badges/subscription", true;
    /// C++ `showBadgesVanity`.
    SHOW_BADGES_VANITY: bool = "/appearance/badges/vanity", true;
    /// C++ `showBadgesChatterino`.
    SHOW_BADGES_CHATTERINO: bool = "/appearance/badges/chatterino", false;
    /// C++ `showBadgesFfz`.
    SHOW_BADGES_FFZ: bool = "/appearance/badges/ffz", false;
    /// Moltorino `showBadgesFfzAp`.
    SHOW_BADGES_FFZ_AP: bool = "/appearance/badges/ffzap", false;
    /// Moltorino `showBadgesBluzyrino`.
    SHOW_BADGES_BLUZYRINO: bool = "/appearance/badges/bluzyrino", false;
    /// Moltorino `showBadgesJilChat`.
    SHOW_BADGES_JIL_CHAT: bool = "/appearance/badges/jilchat", false;
    /// Moltorino `showBadgesWydios` (off: few people use it).
    SHOW_BADGES_WYDIOS: bool = "/appearance/badges/wydios", false;
    /// Moltorino `showBadgesBadgeHQ`.
    SHOW_BADGES_BADGE_HQ: bool = "/appearance/badges/badgehq", false;
    /// Moltorino `showBadgesHomiesSupporter`.
    SHOW_BADGES_HOMIES_SUPPORTER: bool = "/appearance/badges/homies/supporter", false;
    /// Moltorino `showBadgesHomiesCustom`.
    SHOW_BADGES_HOMIES_CUSTOM: bool = "/appearance/badges/homies/custom", false;
    /// Moltorino `hideConnectionMessagesAfter`: seconds, -1 never, 0 right away.
    HIDE_CONNECTION_MESSAGES_AFTER: i32 = "/appearance/messages/hideConnectionMessagesAfter", -1;
    /// Moltorino `blockDomainHighlights`: your own domain doesn't trigger
    /// the username highlight.
    BLOCK_DOMAIN_HIGHLIGHTS: bool = "/client/blockDomainHighlights", false;
    /// Moltorino `yourDomain`.
    YOUR_DOMAIN: String = "/client/yourDomain", String::new();
    /// C++ `useCustomFfzModeratorBadges`.
    USE_CUSTOM_FFZ_MODERATOR_BADGES: bool = "/appearance/badges/useCustomFfzModeratorBadges", false;
    /// C++ `useCustomFfzVipBadges`.
    USE_CUSTOM_FFZ_VIP_BADGES: bool = "/appearance/badges/useCustomFfzVipBadges", false;
    /// C++ `showBadgesBttv`.
    SHOW_BADGES_BTTV: bool = "/appearance/badges/bttv", false;
    /// C++ `showBadgesSevenTV`.
    SHOW_BADGES_SEVEN_TV: bool = "/appearance/badges/seventv", false;
    /// C++ `animateSevenTVBadges`.
    ANIMATE_SEVEN_TV_BADGES: bool = "/appearance/badges/animateSeventv", true;
    /// C++ `lastPopupSize`.
    LAST_POPUP_SIZE: Size = "/appearance/lastPopup/size", Size { width: 300, height: 500 };
    /// C++ `hideScrollbarThumb`.
    HIDE_SCROLLBAR_THUMB: bool = "/appearance/scrollbar/hideThumb", false;
    /// C++ `hideScrollbarHighlights`.
    HIDE_SCROLLBAR_HIGHLIGHTS: bool = "/appearance/scrollbar/hideHighlights", false;
    /// C++ `pulseTextInputOnSelfMessage`.
    PULSE_TEXT_INPUT_ON_SELF_MESSAGE: bool = "/appearance/pulseTextInputOnSelfMessage", false;
    /// chatterino7 `displaySevenTVPaints`.
    DISPLAY_SEVEN_TV_PAINTS: bool = "/misc/displaySevenTVPaints", true;
    /// chatterino7 `displaySevenTVPaintShadows`.
    DISPLAY_SEVEN_TV_PAINT_SHADOWS: bool = "/misc/displaySevenTVPaintShadows", true;
    /// chatterino7 `largeSevenTVPaintShadows`.
    LARGE_SEVEN_TV_PAINT_SHADOWS: bool = "/misc/largeSevenTVPaintShadows", true;
    /// Moltorino's poll and prediction banners (read-only here).
    SHOW_POLL_BANNERS: bool = "/behaviour/showPollAndPredictionBanners", true;
    /// C++ `alwaysShowPinnedMessage`.
    ALWAYS_SHOW_PINNED_MESSAGE: bool = "/behaviour/alwaysShowPinnedMessage", false;
    /// C++ `allowDuplicateMessages`.
    ALLOW_DUPLICATE_MESSAGES: bool = "/behaviour/allowDuplicateMessages", true;
    /// C++ `mentionUsersWithAt`.
    MENTION_USERS_WITH_AT: bool = "/behaviour/mentionUsersWithAt", false;
    /// C++ `showJoins`.
    SHOW_JOINS: bool = "/behaviour/showJoins", false;
    /// C++ `showParts`.
    SHOW_PARTS: bool = "/behaviour/showParts", false;
    /// C++ `mouseScrollMultiplier`.
    MOUSE_SCROLL_MULTIPLIER: f32 = "/behaviour/mouseScrollMultiplier", 1.0;
    /// C++ `autoCloseUserPopup`.
    /// Off by default here (C++ defaults to on), so user cards stay open
    /// until closed with X.
    AUTO_CLOSE_USER_POPUP: bool = "/behaviour/autoCloseUserPopup", false;
    /// C++ `autoCloseThreadPopup`.
    AUTO_CLOSE_THREAD_POPUP: bool = "/behaviour/autoCloseThreadPopup", false;
    /// C++ `searchEnabled`.
    SEARCH_ENABLED: bool = "/behaviour/search/enabled", false;
    /// C++ `searchEngineUrl`.
    SEARCH_ENGINE_URL: String = "/behaviour/search/engineUrl", String::new();
    /// C++ `searchEngineName`.
    SEARCH_ENGINE_NAME: String = "/behaviour/search/engineName", String::new();
    /// C++ `searchIncognito`.
    SEARCH_INCOGNITO: bool = "/behaviour/search/incognito", false;
    /// C++ `usernameRightClickBehavior`.
    USERNAME_RIGHT_CLICK_BEHAVIOR: UsernameRightClickBehavior = "/behaviour/usernameRightClickBehavior", UsernameRightClickBehavior::Mention;
    /// C++ `usernameRightClickModifierBehavior`.
    USERNAME_RIGHT_CLICK_MODIFIER_BEHAVIOR: UsernameRightClickBehavior = "/behaviour/usernameRightClickBehaviorWithModifier", UsernameRightClickBehavior::Reply;
    /// C++ `usernameRightClickModifier`.
    USERNAME_RIGHT_CLICK_MODIFIER: KeyboardModifier = "/behaviour/usernameRightClickModifier", KeyboardModifier::Shift;
    /// C++ `autoSubToParticipatedThreads`.
    AUTO_SUB_TO_PARTICIPATED_THREADS: bool = "/behaviour/autoSubToParticipatedThreads", true;
    /// C++ `deletedMessageLengthLimit`.
    DELETED_MESSAGE_LENGTH_LIMIT: i32 = "/behaviour/deletedMessageLengthLimit", 50;
    /// C++ `onlyFetchChattersForSmallerStreamers`.
    ONLY_FETCH_CHATTERS_FOR_SMALLER_STREAMERS: bool = "/behaviour/autocompletion/onlyFetchChattersForSmallerStreamers", true;
    /// C++ `smallStreamerLimit`.
    SMALL_STREAMER_LIMIT: i32 = "/behaviour/autocompletion/smallStreamerLimit", 1000;
    /// C++ `prefixOnlyEmoteCompletion`.
    PREFIX_ONLY_EMOTE_COMPLETION: bool = "/behaviour/autocompletion/prefixOnlyCompletion", true;
    /// C++ `userCompletionOnlyWithAt`.
    USER_COMPLETION_ONLY_WITH_AT: bool = "/behaviour/autocompletion/userCompletionOnlyWithAt", false;
    /// C++ `emoteCompletionWithColon`.
    EMOTE_COMPLETION_WITH_COLON: bool = "/behaviour/autocompletion/emoteCompletionWithColon", true;
    /// C++ `showUsernameCompletionMenu`.
    SHOW_USERNAME_COMPLETION_MENU: bool = "/behaviour/autocompletion/showUsernameCompletionMenu", true;
    /// C++ `alwaysIncludeBroadcasterInUserCompletions`.
    ALWAYS_INCLUDE_BROADCASTER_IN_USER_COMPLETIONS: bool = "/behaviour/autocompletion/alwaysIncludeBroadcasterInUserCompletions", true;
    /// C++ `useSmartEmoteCompletion`.
    USE_SMART_EMOTE_COMPLETION: bool = "/experiments/useSmartEmoteCompletion", false;
    /// C++ `enableSpellChecking`.
    ENABLE_SPELL_CHECKING: bool = "/behaviour/spellChecking/enabled", false;
    /// C++ `spellCheckingDefaultDictionary`.
    SPELL_CHECKING_DEFAULT_DICTIONARY: String = "/behaviour/spellChecking/defaultDictionary", String::new();
    /// C++ `nSpellCheckingSuggestions`.
    N_SPELL_CHECKING_SUGGESTIONS: i32 = "/behaviour/spellChecking/suggestions/count", -1;
    /// C++ `pauseOnHoverDuration`.
    PAUSE_ON_HOVER_DURATION: f32 = "/behaviour/pauseOnHoverDuration", 0.0;
    /// C++ `pauseChatModifier`.
    PAUSE_CHAT_MODIFIER: KeyboardModifier = "/behaviour/pauseChatModifier", KeyboardModifier::None;
    /// C++ `autorun`.
    AUTORUN: bool = "/behaviour/autorun", false;
    /// C++ `mentionUsersWithComma`.
    MENTION_USERS_WITH_COMMA: bool = "/behaviour/mentionUsersWithComma", true;
    /// C++ `disableTabRenamingOnClick`.
    DISABLE_TAB_RENAMING_ON_CLICK: bool = "/behaviour/disableTabRenamingOnClick", false;
    /// C++ `sharedChatSessionRefreshInterval`.
    SHARED_CHAT_SESSION_REFRESH_INTERVAL: i32 = "/behaviour/sharedChatSessionRefreshInterval", 60;
    /// C++ `sharedChatAlwaysShowBadge`.
    SHARED_CHAT_ALWAYS_SHOW_BADGE: bool = "/behaviour/sharedChatAlwaysShowBadge", true;
    /// C++ `scaleEmotesByLineHeight`.
    SCALE_EMOTES_BY_LINE_HEIGHT: bool = "/emotes/scaleEmotesByLineHeight", false;
    /// C++ `enableEmoteImages`.
    ENABLE_EMOTE_IMAGES: bool = "/emotes/enableEmoteImages", true;
    /// C++ `animateEmotes`.
    ANIMATE_EMOTES: bool = "/emotes/enableGifAnimations", true;
    /// C++ `enableZeroWidthEmotes`.
    ENABLE_ZERO_WIDTH_EMOTES: bool = "/emotes/enableZeroWidthEmotes", true;
    /// C++ `emoteScale`.
    EMOTE_SCALE: f32 = "/emotes/scale", 1.0;
    /// C++ `gigantifiedEmoteScale`.
    GIGANTIFIED_EMOTE_SCALE: f32 = "/emotes/gigantifiedScale", 4.0;
    /// C++ `emoteTooltipScale`.
    EMOTE_TOOLTIP_SCALE: EmoteTooltipScale = "/emotes/tooltipScale", EmoteTooltipScale::Medium;
    /// C++ `showUnlistedSevenTVEmotes`.
    SHOW_UNLISTED_SEVEN_TV_EMOTES: bool = "/emotes/showUnlistedSevenTVEmotes", false;
    /// C++ `emojiSet`.
    EMOJI_SET: EmojiStyle = "/emotes/emojiSet", EmojiStyle::Twitter;
    /// C++ `stackBits`.
    STACK_BITS: bool = "/emotes/stackBits", false;
    /// C++ `removeSpacesBetweenEmotes`.
    REMOVE_SPACES_BETWEEN_EMOTES: bool = "/emotes/removeSpacesBetweenEmotes", false;
    /// C++ `enableBTTVGlobalEmotes`.
    ENABLE_BTTV_GLOBAL_EMOTES: bool = "/emotes/bttv/global", true;
    /// C++ `enableBTTVChannelEmotes`.
    ENABLE_BTTV_CHANNEL_EMOTES: bool = "/emotes/bttv/channel", true;
    /// C++ `enableBTTVLiveUpdates`.
    ENABLE_BTTV_LIVE_UPDATES: bool = "/emotes/bttv/liveupdates", true;
    /// C++ `sendBTTVActivity`.
    SEND_BTTV_ACTIVITY: bool = "/emotes/bttv/sendActivity", true;
    /// C++ `enableFFZGlobalEmotes`.
    ENABLE_FFZ_GLOBAL_EMOTES: bool = "/emotes/ffz/global", true;
    /// C++ `enableFFZChannelEmotes`.
    ENABLE_FFZ_CHANNEL_EMOTES: bool = "/emotes/ffz/channel", true;
    /// C++ `enableSevenTVGlobalEmotes`.
    ENABLE_SEVEN_TV_GLOBAL_EMOTES: bool = "/emotes/seventv/global", true;
    /// C++ `enableSevenTVChannelEmotes`.
    ENABLE_SEVEN_TV_CHANNEL_EMOTES: bool = "/emotes/seventv/channel", true;
    /// C++ `enableSevenTVPersonalEmotes`.
    ENABLE_SEVEN_TV_PERSONAL_EMOTES: bool = "/emotes/seventv/personal", true;
    /// C++ `enableSevenTVEventAPI`.
    ENABLE_SEVEN_TV_EVENT_API: bool = "/emotes/seventv/eventapi", true;
    /// C++ `sendSevenTVActivity`.
    SEND_SEVEN_TV_ACTIVITY: bool = "/emotes/seventv/sendActivity", true;
    /// C++ `favouriteEmotes`.
    FAVOURITE_EMOTES: Vec<String> = "/emotes/favouriteEmotes", Vec::new();
    /// C++ `favouriteEmojis`.
    FAVOURITE_EMOJIS: Vec<String> = "/emotes/favouriteEmojis", Vec::new();
    /// C++ `linksDoubleClickOnly`.
    LINKS_DOUBLE_CLICK_ONLY: bool = "/links/doubleClickToOpen", false;
    /// C++ `linkInfoTooltip`.
    LINK_INFO_TOOLTIP: bool = "/links/linkInfoTooltip", false;
    /// C++ `thumbnailSize`.
    THUMBNAIL_SIZE: i32 = "/appearance/thumbnailSize", 0;
    /// C++ `thumbnailSizeStream`.
    THUMBNAIL_SIZE_STREAM: i32 = "/appearance/thumbnailSizeStream", 2;
    /// C++ `unshortLinks`.
    UNSHORT_LINKS: bool = "/links/unshortLinks", false;
    /// C++ `lowercaseDomains`.
    LOWERCASE_DOMAINS: bool = "/links/linkLowercase", true;
    /// C++ `enableStreamerMode`.
    ENABLE_STREAMER_MODE: StreamerModeSetting = "/streamerMode/enabled", StreamerModeSetting::DetectStreamingSoftware;
    /// C++ `streamerModeHideUsercardAvatars`.
    STREAMER_MODE_HIDE_USERCARD_AVATARS: bool = "/streamerMode/hideUsercardAvatars", true;
    /// Moltorino `streamerModeHideUsercardBanners`.
    STREAMER_MODE_HIDE_USERCARD_BANNERS: bool = "/streamerMode/hideUsercardBanners", true;
    /// C++ `streamerModeHideLinkThumbnails`.
    STREAMER_MODE_HIDE_LINK_THUMBNAILS: bool = "/streamerMode/hideLinkThumbnails", true;
    /// C++ `streamerModeHideViewerCountAndDuration`.
    STREAMER_MODE_HIDE_VIEWER_COUNT_AND_DURATION: bool = "/streamerMode/hideViewerCountAndDuration", false;
    /// C++ `streamerModeHideModActions`.
    STREAMER_MODE_HIDE_MOD_ACTIONS: bool = "/streamerMode/hideModActions", true;
    /// C++ `streamerModeHideRestrictedUsers`.
    STREAMER_MODE_HIDE_RESTRICTED_USERS: bool = "/streamerMode/hideRestrictedUsers", true;
    /// C++ `streamerModeMuteMentions`.
    STREAMER_MODE_MUTE_MENTIONS: bool = "/streamerMode/muteMentions", true;
    /// C++ `streamerModeSuppressLiveNotifications`.
    STREAMER_MODE_SUPPRESS_LIVE_NOTIFICATIONS: bool = "/streamerMode/supressLiveNotifications", false;
    /// C++ `streamerModeSuppressInlineWhispers`.
    STREAMER_MODE_SUPPRESS_INLINE_WHISPERS: bool = "/streamerMode/suppressInlineWhispers", true;
    /// C++ `streamerModeHideBlockedTermText`.
    STREAMER_MODE_HIDE_BLOCKED_TERM_TEXT: bool = "/streamerMode/hideBlockedTermText", true;
    /// C++ `streamerModeHideUserNotes`.
    STREAMER_MODE_HIDE_USER_NOTES: bool = "/streamerMode/hideUserNotes", true;
    /// C++ `enableTwitchBlockedUsers`.
    ENABLE_TWITCH_BLOCKED_USERS: bool = "/ignore/enableTwitchBlockedUsers", true;
    /// C++ `showBlockedUsersMessages`.
    SHOW_BLOCKED_USERS_MESSAGES: i32 = "/ignore/showBlockedUsers", 0;
    /// C++ `timeoutAction`.
    TIMEOUT_ACTION: String = "/moderation/timeoutAction", "Disable".to_owned();
    /// C++ `timeoutStackStyle`.
    TIMEOUT_STACK_STYLE: TimeoutStackStyle = "/moderation/timeoutStackStyle", TimeoutStackStyle::DontStackBeyondUserMessage;
    /// C++ `showBlockedTermAutomodMessages`.
    SHOW_BLOCKED_TERM_AUTOMOD_MESSAGES: ShowModerationState = "/moderation/showBlockedTermAutomodMessages", ShowModerationState::Always;
    /// C++ `longAlerts`.
    LONG_ALERTS: bool = "/highlighting/alerts", false;
    /// C++ `highlightMentions`.
    HIGHLIGHT_MENTIONS: bool = "/highlighting/mentions", true;
    /// C++ `excludeUserMessagesFromFilter`.
    EXCLUDE_USER_MESSAGES_FROM_FILTER: bool = "/filtering/excludeUserMessages", false;
    /// C++ `enableLogging`.
    ENABLE_LOGGING: bool = "/logging/enabled", false;
    /// C++ `onlyLogListedChannels`.
    ONLY_LOG_LISTED_CHANNELS: bool = "/logging/onlyLogListedChannels", false;
    /// C++ `separatelyStoreStreamLogs`.
    SEPARATELY_STORE_STREAM_LOGS: bool = "/logging/separatelyStoreStreamLogs", false;
    /// C++ `logTimestampFormat`.
    LOG_TIMESTAMP_FORMAT: String = "/logging/logTimestampFormat", "hh:mm:ss".to_owned();
    /// C++ `tryUseTwitchTimestamps`.
    TRY_USE_TWITCH_TIMESTAMPS: bool = "/logging/tryUseTwitchTimestamps", false;
    /// C++ `logPath`.
    LOG_PATH: String = "/logging/path", String::new();
    /// C++ `highlightAlwaysPlaySound`.
    HIGHLIGHT_ALWAYS_PLAY_SOUND: bool = "/highlighting/alwaysPlaySound", false;
    /// C++ `inlineWhispers`.
    INLINE_WHISPERS: bool = "/whispers/enableInlineWhispers", true;
    /// C++ `notificationFlashTaskbar`.
    NOTIFICATION_FLASH_TASKBAR: bool = "/notifications/enableFlashTaskbar", false;
    /// C++ `notificationPlaySound`.
    NOTIFICATION_PLAY_SOUND: bool = "/notifications/enablePlaySound", false;
    /// C++ `notificationCustomSound`.
    NOTIFICATION_CUSTOM_SOUND: bool = "/notifications/customPlaySound", false;
    /// C++ `notificationPathSound`.
    NOTIFICATION_PATH_SOUND: String = "/notifications/highlightSoundPath", "qrc:/sounds/ping3.wav".to_owned();
    /// C++ `notificationOnAnyChannel`.
    NOTIFICATION_ON_ANY_CHANNEL: bool = "/notifications/onAnyChannel", false;
    /// C++ `suppressInitialLiveNotification`.
    SUPPRESS_INITIAL_LIVE_NOTIFICATION: bool = "/notifications/suppressInitialLive", false;
    /// C++ `notificationToast`.
    NOTIFICATION_TOAST: bool = "/notifications/enableToast", false;
    /// C++ `openFromToast`.
    OPEN_FROM_TOAST: ToastReaction = "/notifications/openFromToast", ToastReaction::OpenInBrowser;
    /// C++ `streamlinkUseCustomPath`.
    STREAMLINK_USE_CUSTOM_PATH: bool = "/external/streamlink/useCustomPath", false;
    /// C++ `streamlinkPath`.
    STREAMLINK_PATH: String = "/external/streamlink/customPath", String::new();
    /// C++ `preferredQuality`.
    PREFERRED_QUALITY: StreamLinkPreferredQuality = "/external/streamlink/quality", StreamLinkPreferredQuality::Choose;
    /// C++ `streamlinkOpts`.
    STREAMLINK_OPTS: String = "/external/streamlink/options", String::new();
    /// C++ `customURIScheme`.
    CUSTOM_URI_SCHEME: String = "/external/urischeme", String::new();
    /// C++ `imageUploaderEnabled`.
    IMAGE_UPLOADER_ENABLED: bool = "/external/imageUploader/enabled", false;
    /// C++ `imageUploaderUrl`.
    IMAGE_UPLOADER_URL: String = "/external/imageUploader/url", String::new();
    /// C++ `imageUploaderFormField`.
    IMAGE_UPLOADER_FORM_FIELD: String = "/external/imageUploader/formField", String::new();
    /// C++ `imageUploaderHeaders`.
    IMAGE_UPLOADER_HEADERS: String = "/external/imageUploader/headers", String::new();
    /// C++ `imageUploaderLink`.
    IMAGE_UPLOADER_LINK: String = "/external/imageUploader/link", String::new();
    /// C++ `imageUploaderDeletionLink`.
    IMAGE_UPLOADER_DELETION_LINK: String = "/external/imageUploader/deletionLink", String::new();
    /// C++ `betaUpdates`.
    BETA_UPDATES: bool = "/misc/beta", false;
    /// C++ `startUpNotification`.
    START_UP_NOTIFICATION: i32 = "/misc/startUpNotification", 0;
    /// C++ `currentVersion`.
    CURRENT_VERSION: String = "/misc/currentVersion", String::new();
    /// C++ `overlayKnowledgeLevel`.
    OVERLAY_KNOWLEDGE_LEVEL: i32 = "/misc/overlayKnowledgeLevel", 0;
    /// C++ `loadTwitchMessageHistoryOnConnect`.
    LOAD_TWITCH_MESSAGE_HISTORY_ON_CONNECT: bool = "/misc/twitch/loadMessageHistoryOnConnect", true;
    /// C++ `messageHistoryUrl`.
    MESSAGE_HISTORY_URL: String = "/misc/twitch/messageHistoryUrl", String::new();
    /// The `/logs` command's and the user card Logs button's page, with
    /// `{channel}` and `{user}`; empty uses Technorino's lurkology.com.
    LOGS_URL: String = "/misc/logsUrl", String::new();
    /// Technorino `stvUsercardButton`: the "7TV User" button on user cards.
    STV_USERCARD_BUTTON: bool = "/misc/stvUsercardButton", true;
    /// Moltorino `showUsercardNameHistoryButton`: the "aka" button that
    /// lists a user's past logins.
    SHOW_USERCARD_NAME_HISTORY_BUTTON: bool = "/usercard/showNameHistoryButton", true;
    /// Moltorino `showUsercardBanners`: the profile banner atop the card.
    SHOW_USERCARD_BANNERS: bool = "/usercard/showBanners", false;
    /// Moltorino's "Logs view" in the card (logs.zonian.dev).
    SHOW_USERCARD_LOGS_VIEW: bool = "/usercard/showLogsView", true;
    /// C++ `twitchMessageHistoryLimit`.
    TWITCH_MESSAGE_HISTORY_LIMIT: i32 = "/misc/twitch/messageHistoryLimit", 800;
    /// C++ `scrollbackSplitLimit`.
    SCROLLBACK_SPLIT_LIMIT: i32 = "/misc/scrollback/splitLimit", 1000;
    /// C++ `scrollbackUsercardLimit`.
    SCROLLBACK_USERCARD_LIMIT: i32 = "/misc/scrollback/usercardLimit", 1000;
    /// chatterino7 `twitchReadConnectionMode`.
    TWITCH_READ_CONNECTION_MODE: TwitchReadConnectionMode = "/misc/x-7tv/twitchReadConnectionMode", TwitchReadConnectionMode::Authenticated;
    /// C++ `chatSendProtocol`.
    CHAT_SEND_PROTOCOL: ChatSendProtocol = "/misc/chatSendProtocol", ChatSendProtocol::Default;
    /// C++ `openLinksIncognito`.
    OPEN_LINKS_INCOGNITO: bool = "/misc/openLinksIncognito", false;
    /// C++ `openStreamsIncognito`.
    OPEN_STREAMS_INCOGNITO: bool = "/misc/openStreamsIncognito", true;
    /// C++ `emotesTooltipPreview`.
    EMOTES_TOOLTIP_PREVIEW: ThumbnailPreviewMode = "/misc/emotesTooltipPreview", ThumbnailPreviewMode::AlwaysShow;
    /// C++ `cachePath`.
    CACHE_PATH: String = "/cache/path", String::new();
    /// C++ `attachExtensionToAnyProcess`.
    ATTACH_EXTENSION_TO_ANY_PROCESS: bool = "/misc/attachExtensionToAnyProcess", false;
    /// C++ `askOnImageUpload`.
    ASK_ON_IMAGE_UPLOAD: bool = "/misc/askOnImageUpload", true;
    /// C++ `informOnTabVisibilityToggle`.
    INFORM_ON_TAB_VISIBILITY_TOGGLE: bool = "/misc/askOnTabVisibilityToggle", true;
    /// C++ `lockNotebookLayout`.
    LOCK_NOTEBOOK_LAYOUT: bool = "/misc/lockNotebookLayout", false;
    /// C++ `showPronouns`.
    SHOW_PRONOUNS: bool = "/misc/showPronouns", false;
    /// C++ `displaySevenTVAnimatedProfile`.
    DISPLAY_SEVEN_TV_ANIMATED_PROFILE: bool = "/misc/displaySevenTVAnimatedProfile", true;
    /// C++ `allowAvifImages`, off by default and under its own name: our
    /// AVIF decoder stops after a few frames of most animated 7TV emotes
    /// and can't read their 4x files, so a value saved while this was on
    /// by default (as `/emotes/allowAvif`) must not carry over.
    ALLOW_AVIF_IMAGES: bool = "/emotes/allowAvifExperimental", false;
    /// C++ `showTitleInLiveMessage`.
    SHOW_TITLE_IN_LIVE_MESSAGE: bool = "/extraChannels/live/showTitle", false;
    /// C++ `showSendButton`.
    SHOW_SEND_BUTTON: bool = "/ui/showSendButton", false;
    /// C++ `enabled`.
    PLUGIN_REPL_ENABLED: bool = "/plugins/repl/enabled", false;
    /// C++ `fontFamily`.
    PLUGIN_REPL_FONT_FAMILY: String = "/plugins/repl/fontFamily", String::new();
    /// C++ `fontStyle`.
    PLUGIN_REPL_FONT_STYLE: String = "/plugins/repl/fontStyle", "Regular".to_owned();
    /// C++ `fontSize`.
    PLUGIN_REPL_FONT_SIZE: i32 = "/plugins/repl/fontSize", 10;
    /// C++ `similarityEnabled`.
    SIMILARITY_ENABLED: bool = "/similarity/similarityEnabled", false;
    /// C++ `colorSimilarDisabled`.
    COLOR_SIMILAR_DISABLED: bool = "/similarity/colorSimilarDisabled", true;
    /// C++ `hideSimilar`.
    HIDE_SIMILAR: bool = "/similarity/hideSimilar", false;
    /// C++ `hideSimilarBySameUser`.
    HIDE_SIMILAR_BY_SAME_USER: bool = "/similarity/hideSimilarBySameUser", true;
    /// C++ `hideSimilarMyself`.
    HIDE_SIMILAR_MYSELF: bool = "/similarity/hideSimilarMyself", false;
    /// C++ `shownSimilarTriggerHighlights`.
    SHOWN_SIMILAR_TRIGGER_HIGHLIGHTS: bool = "/similarity/shownSimilarTriggerHighlights", false;
    /// C++ `similarityPercentage`.
    SIMILARITY_PERCENTAGE: f32 = "/similarity/similarityPercentage", 0.9;
    /// C++ `hideSimilarMaxDelay`.
    HIDE_SIMILAR_MAX_DELAY: i32 = "/similarity/hideSimilarMaxDelay", 5;
    /// C++ `hideSimilarMaxMessagesToCheck`.
    HIDE_SIMILAR_MAX_MESSAGES_TO_CHECK: i32 = "/similarity/hideSimilarMaxMessagesToCheck", 3;
    /// C++ `timeoutButtons`.
    TIMEOUT_BUTTONS: Vec<TimeoutButton> = "/timeouts/timeoutButtons", default_timeout_buttons();
    /// C++ `pluginsEnabled`.
    PLUGINS_ENABLED: bool = "/plugins/supportEnabled", false;
    /// C++ `enabledPlugins`.
    ENABLED_PLUGINS: Vec<String> = "/plugins/enabledPlugins", Vec::new();
    /// Whether the performance log is written (a Rust addition; see the
    /// app's `perf` module).
    PERFORMANCE_LOG: bool = "/dev/performanceLog", false;
    /// The UI toolkit that draws the app (a Rust addition).
    RENDERER: Renderer = "/appearance/renderer", Renderer::Gpui;
    /// C++ `soundBackend`.
    SOUND_BACKEND: SoundBackend = "/sound/backend", SoundBackend::Miniaudio;
    /// C++ `soundMiniaudioKeepEngineAlive`.
    SOUND_MINIAUDIO_KEEP_ENGINE_ALIVE: bool = "/sound/miniaudio/keepEngineAlive", false;
    /// C++ `additionalExtensionIDs`.
    ADDITIONAL_EXTENSION_IDS: String = "/misc/additionalExtensionIDs", String::new();
    /// C++ `customNativeMessagingManifestPath`.
    CUSTOM_NATIVE_MESSAGING_MANIFEST_PATH: String = "/misc/extension/customManifestPath", String::new();
    /// C++ `customNativeMessagingManifestFormat`.
    CUSTOM_NATIVE_MESSAGING_MANIFEST_FORMAT: BrowserManifestFormat = "/misc/extension/customManifestFormat", BrowserManifestFormat::Chrome;
    /// C++ `mutedChannelsSetting`.
    MUTED_CHANNELS: Vec<String> = "/pings/muted", Vec::new();
    /// C++ `settingsVersion`.
    SETTINGS_VERSION: i32 = "/misc/settingsVersion", 0;
    /// Moltorino `activityFeedSubscriptions`: subs and resubs in the
    /// activity feed.
    ACTIVITY_FEED_SUBS: bool = "/moltorino/activityFeed/subscriptions", true;
    /// Moltorino `activityFeedGiftSubs`.
    ACTIVITY_FEED_GIFT_SUBS: bool = "/moltorino/activityFeed/giftSubs", true;
    /// Moltorino `activityFeedBits`: cheers and charity donations.
    ACTIVITY_FEED_BITS: bool = "/moltorino/activityFeed/bits", true;
    /// Moltorino `activityFeedRaids`.
    ACTIVITY_FEED_RAIDS: bool = "/moltorino/activityFeed/raids", true;
    /// Moltorino `activityFeedRedemptions`: channel point redemptions.
    ACTIVITY_FEED_REDEMPTIONS: bool = "/moltorino/activityFeed/redemptions", true;
    /// Moltorino `activityFeedWatchStreaks`: watch streaks and bits badges.
    ACTIVITY_FEED_WATCH_STREAKS: bool = "/moltorino/activityFeed/watchStreaks", true;
    /// Moltorino `activityFeedMinBits`: smaller cheers stay out of the feed.
    ACTIVITY_FEED_MIN_BITS: i32 = "/moltorino/activityFeed/minBits", 0;
    /// Moltorino `activityFeedHiddenUsers`: logins whose alerts are left out.
    ACTIVITY_FEED_HIDDEN_USERS: String = "/moltorino/activityFeed/hiddenUsers", String::new();
    /// Moltorino `activityFeedChannels`: only these channels; empty for
    /// every open channel.
    ACTIVITY_FEED_CHANNELS: String = "/moltorino/activityFeed/channels", String::new();
    /// Rusterino: the units a day the user's Google project has for the
    /// YouTube API. New projects get 10,000; Google raises it on request.
    YOUTUBE_DAILY_QUOTA: i32 = "/youtube/dailyQuota", 10_000;
    /// Rusterino: Super Chats in YouTube chats.
    YOUTUBE_SHOW_SUPER_CHATS: bool = "/youtube/showSuperChats", true;
    /// Rusterino: Super Stickers and gifts in YouTube chats.
    YOUTUBE_SHOW_STICKERS: bool = "/youtube/showStickers", true;
    /// Rusterino: new, renewed and gifted memberships in YouTube chats.
    YOUTUBE_SHOW_MEMBERSHIPS: bool = "/youtube/showMemberships", true;
    /// Rusterino: a background behind Super Chats and Super Stickers.
    YOUTUBE_HIGHLIGHT_SUPER_CHATS: bool = "/youtube/highlightSuperChats", true;
    /// Rusterino: the timeout buttons in the user cards of YouTube chats.
    YOUTUBE_TIMEOUT_BUTTONS: Vec<TimeoutButton> = "/youtube/timeoutButtons",
        youtube_timeout_buttons();
    /// Rusterino: the "Ban" button in those cards asks before it bans.
    YOUTUBE_CONFIRM_BAN: bool = "/youtube/confirmBan", true;
    // Settings that live outside `Settings.hpp`.

    /// `createShortcutForToasts`, set in the `Settings` constructor: on
    /// unless Chatterino runs portable or externally packaged.
    CREATE_SHORTCUT_FOR_TOASTS: bool = "/notifications/createShortcutForToasts", true;
    /// `Theme::themeName` (`singletons/Theme.hpp`).
    THEME_NAME: String = "/appearance/theme/name", "Dark".to_owned();
    /// `Theme::lightSystemThemeName`.
    LIGHT_SYSTEM_THEME_NAME: String = "/appearance/theme/lightSystem", "Light".to_owned();
    /// `Theme::darkSystemThemeName`.
    DARK_SYSTEM_THEME_NAME: String = "/appearance/theme/darkSystem", "Dark".to_owned();
    /// `TwitchAccountManager::currentUsername`: the login name of the
    /// current account, empty for anonymous.
    CURRENT_ACCOUNT: String = "/accounts/current", String::new();
}

/// C++ `ChatterinoSetting<std::vector<HighlightBlacklistUser>>`.
pub const BLACKLISTED_USERS: &str = "/highlighting/blacklist";
/// C++ `ChatterinoSetting<std::vector<IgnorePhrase>>`.
pub const IGNORED_MESSAGES: &str = "/ignore/phrases";
/// Moltorino's hidden users: lowercase Twitch logins, local only.
pub const HIDDEN_USERS: &str = "/moltorino/hiddenUsers";
/// C++ `ChatterinoSetting<std::vector<FilterRecordPtr>>`.
pub const FILTER_RECORDS: &str = "/filtering/filters";
/// C++ `ChatterinoSetting<std::vector<Nickname>>`.
pub const NICKNAMES: &str = "/nicknames";
/// C++ `ChatterinoSetting<std::vector<ModerationAction>>`.
pub const MODERATION_ACTIONS: &str = "/moderation/actions";
/// C++ `ChatterinoSetting<std::vector<ChannelLog>>`.
pub const LOGGED_CHANNELS: &str = "/logging/channels";
