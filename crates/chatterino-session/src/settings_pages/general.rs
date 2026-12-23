//! The General settings page, ported from
//! `widgets/settingspages/GeneralPage.cpp` (`GeneralPage::initLayout`).
//! Every row, label, tooltip, keyword and dropdown mapping follows the C++
//! code in the same order.

use chatterino_settings::enums::*;
use chatterino_settings::{Setting, Settings, keys};

#[cfg(test)]
use super::view::DropdownArgs;
use super::view::{Action, Item, Layout, Selected, Widget};

const CHROME_EXTENSION_LINK: &str = "https://chrome.google.com/webstore/detail/chatterino-native-host/glknmaideaikkmemifbfkhnomoknepka";
const FIREFOX_EXTENSION_LINK: &str =
    "https://addons.mozilla.org/en-US/firefox/addon/chatterino-native-host/";

/// `recentmessages::DEFAULT_API_URL`.
pub const DEFAULT_MESSAGE_HISTORY_URL: &str =
    "https://recent-messages.robotty.de/api/v2/recent-messages/%1";

#[cfg(windows)]
const META_KEY: &str = "Windows";
#[cfg(not(windows))]
const META_KEY: &str = "Meta";

const ZOOM_LEVELS: &[&str] = &[
    "0.5x", "0.6x", "0.7x", "0.8x", "0.9x", "Default", "1.2x", "1.4x", "1.6x", "1.8x", "2x",
    "2.33x", "2.66x", "3x", "3.5x", "4x",
];

/// The default key bindings the C++ tooltips mention
/// (`HotkeyController::addDefaults`), until hotkeys are ported.
const REMOVE_TAB_HOTKEY: &str = "Ctrl+Shift+W";
const TOGGLE_LOCAL_R9K_HOTKEY: &str = "Ctrl+H";
const OPEN_SETTINGS_HOTKEY: &str = "Ctrl+P";

/// `Theme::availableThemes`: the built-in themes, then the custom ones
/// from the Themes folder, as `(label, key)`.
pub fn available_themes() -> Vec<(String, String)> {
    let paths = chatterino_core::paths::Paths::new(None).ok();
    chatterino_core::theme::available_themes(paths.as_ref().map(|p| p.themes.as_path()))
        .into_iter()
        .map(|t| (t.name, t.key))
        .collect()
}

/// `QString::number(float)`: shortest form, no trailing zeros.
pub fn qt_number(value: f32) -> String {
    let s = format!("{value}");
    s.strip_suffix(".0").map(str::to_owned).unwrap_or(s)
}

/// `fuzzyToFloat`: the first number in the text, or the default.
pub fn fuzzy_to_float(text: &str, default: f32) -> f32 {
    let start = text.find(|c: char| c.is_ascii_digit());
    let Some(start) = start else { return default };
    let rest = &text[start..];
    let int_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let mut end = int_end;
    if rest[int_end..].starts_with('.') {
        let frac = &rest[int_end + 1..];
        let frac_len = frac
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(frac.len());
        if frac_len > 0 {
            end = int_end + 1 + frac_len;
        }
    }
    rest[..end].parse().unwrap_or(default)
}

/// `fuzzyToInt`: the first run of digits, or the default.
pub fn fuzzy_to_int(text: &str, default: i32) -> i32 {
    let Some(start) = text.find(|c: char| c.is_ascii_digit()) else {
        return default;
    };
    let rest = &text[start..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().unwrap_or(default)
}

/// The common "Default / 1.5x" float dropdown.
fn multiplier_dropdown(
    label: &str,
    items: &[&str],
    setting: &'static Setting<f32>,
    editable: bool,
) -> Widget {
    Widget::dropdown(
        label,
        items,
        editable,
        move |s| {
            let v = s.get(setting);
            Selected::Text(if v == 1.0 {
                "Default".to_owned()
            } else {
                format!("{}x", qt_number(v))
            })
        },
        move |s, args| s.set(setting, fuzzy_to_float(args.value, 1.0)),
    )
}

/// `addKeyboardModifierSetting`: None/Shift/Control/Alt/Meta.
fn keyboard_modifier(label: &str, setting: &'static Setting<KeyboardModifier>) -> Widget {
    const ORDER: [KeyboardModifier; 5] = [
        KeyboardModifier::None,
        KeyboardModifier::Shift,
        KeyboardModifier::Control,
        KeyboardModifier::Alt,
        KeyboardModifier::Meta,
    ];
    Widget::dropdown(
        label,
        &["None", "Shift", "Control", "Alt", META_KEY],
        false,
        move |s| {
            let v = s.get(setting);
            Selected::Index(ORDER.iter().position(|m| *m == v).unwrap_or(0))
        },
        move |s, args| s.set(setting, ORDER[args.index.unwrap_or(0).min(4)]),
    )
}

fn int_index_dropdown<T: chatterino_settings::SettingValue + Copy + 'static>(
    label: &str,
    items: &[&str],
    setting: &'static Setting<T>,
    values: &'static [T],
    tooltip: &str,
) -> Widget {
    Widget::dropdown(
        label,
        items,
        false,
        move |s| {
            let v = s.get(setting);
            Selected::Index(values.iter().position(|x| *x == v).unwrap_or(0))
        },
        move |s, args| {
            if let Some(v) = args.index.and_then(|i| values.get(i)) {
                s.set(setting, *v);
            }
        },
    )
    .tooltip(tooltip)
}

/// Builds the General page.
pub fn layout() -> Vec<Item> {
    let mut l = Layout::default();

    l.title("Interface");
    {
        let mut themes = available_themes();
        themes.push(("System".to_owned(), "System".to_owned()));
        l.add(Widget::string_dropdown("Theme", &keys::THEME_NAME, themes));
        l.add(
            Widget::string_dropdown("Dark system theme", &keys::DARK_SYSTEM_THEME_NAME, available_themes())
                .tooltip("This theme is selected if your system is in a dark theme and you enabled the adaptive 'System' theme.")
                .enabled_if(|s| s.get(&keys::THEME_NAME) == "System"),
        );
        l.add(
            Widget::string_dropdown("Light system theme", &keys::LIGHT_SYSTEM_THEME_NAME, available_themes())
                .tooltip("This theme is selected if your system is in a light theme and you enabled the adaptive 'System' theme.")
                .enabled_if(|s| s.get(&keys::THEME_NAME) == "System"),
        );
    }
    l.add(multiplier_dropdown(
        "Zoom",
        ZOOM_LEVELS,
        &keys::UI_SCALE,
        true,
    ));
    l.add(Widget::dropdown(
        "Tab layout",
        &["Top", "Left", "Right", "Bottom"],
        false,
        |s| {
            Selected::Text(
                match s.get(&keys::TAB_DIRECTION) {
                    NotebookTabLocation::Top => "Top",
                    NotebookTabLocation::Left => "Left",
                    NotebookTabLocation::Right => "Right",
                    NotebookTabLocation::Bottom => "Bottom",
                }
                .to_owned(),
            )
        },
        |s, args| {
            let v = match args.value {
                "Bottom" => NotebookTabLocation::Bottom,
                "Left" => NotebookTabLocation::Left,
                "Right" => NotebookTabLocation::Right,
                _ => NotebookTabLocation::Top,
            };
            s.set(&keys::TAB_DIRECTION, v);
        },
    ));
    l.add(
        Widget::dropdown(
            "Tab visibility",
            &["All tabs", "Only live tabs"],
            false,
            |s| {
                Selected::Text(
                    match s.get(&keys::TAB_VISIBILITY) {
                        NotebookTabVisibility::LiveOnly => "Only live tabs",
                        NotebookTabVisibility::AllTabs => "All tabs",
                    }
                    .to_owned(),
                )
            },
            |s, args| {
                let v = if args.value == "Only live tabs" {
                    NotebookTabVisibility::LiveOnly
                } else {
                    NotebookTabVisibility::AllTabs
                };
                s.set(&keys::TAB_VISIBILITY, v);
            },
        )
        .tooltip("Choose which tabs are visible in the notebook"),
    );
    l.add(Widget::enum_dropdown(
        "Tab style",
        &keys::TAB_STYLE,
        TabStyle::ALL,
        TabStyle::name,
    ));
    l.add(
        Widget::enum_dropdown(
            "Tab group label",
            &keys::TAB_GROUP_LABEL,
            TabGroupLabel::ALL,
            TabGroupLabel::display,
        )
        .tooltip("What a tab group shows next to its name: its channel count, only its live count, or live out of total."),
    );
    l.add(
        Widget::checkbox("Show tab group colors", &keys::SHOW_TAB_GROUP_COLORS).tooltip(
            "When disabled, tab groups and their tabs look like any other tab.\nTo change one group only, right-click it and use Group Color.",
        ),
    );
    l.add(
        Widget::checkbox("Extend wrapped tabs", &keys::GROW_WRAPPED_NOTEBOOK_LINES).tooltip(
            "When horizontal tabs are wrapped, extend the line for the whole width of the window.",
        ),
    );
    l.add(
        Widget::checkbox("Center tab names", &keys::CENTER_TAB_NAMES)
            .keywords(&["align", "middle", "title"])
            .tooltip("Puts each name in the exact middle of its tab. When off, names sit a little to the left to leave room for the close button."),
    );
    // `FontSettingWidget`: "Font:", the current family and size, and an
    // edit button that opens the font dialog.
    l.add(
        Widget::dynamic_label("Font", |_, ctx| (ctx.font_label.clone(), String::new()))
            .keywords(&["font", "weight", "size"]),
    );
    l.add(
        Widget::inverse_checkbox("Show message reply context", &keys::HIDE_REPLY_CONTEXT)
            .tooltip("This setting will only affect how messages are shown. You can reply to a message regardless of this setting."),
    );
    l.add(
        Widget::checkbox("Show message reply button", &keys::SHOW_REPLY_BUTTON)
            .tooltip("Show a reply button next to every chat message"),
    );
    l.add(
        Widget::checkbox("Show tab close button", &keys::SHOW_TAB_CLOSE_BUTTON).tooltip(format!(
            "When disabled, the x to close a tab will be hidden.\nTabs can still be closed by right-clicking or pressing {REMOVE_TAB_HOTKEY}."
        )),
    );
    l.add(
        Widget::checkbox("Always on top", &keys::WINDOW_TOP_MOST)
            .tooltip("Always keep Rusterino as the top window."),
    );
    #[cfg(windows)]
    l.add(
        Widget::checkbox("Start with Windows", &keys::AUTORUN)
            .tooltip("Start Rusterino when your computer starts."),
    );
    // `!BaseWindow::supportsCustomWindowFrame()`. C++ hides these on
    // Windows, where the buttons sit in its own title bar; Rusterino has no
    // custom title bar yet, so the buttons are in the tab bar everywhere.
    l.add(Widget::inverse_checkbox(
        format!("Show preferences button ({OPEN_SETTINGS_HOTKEY} to show)"),
        &keys::HIDE_PREFERENCES_BUTTON,
    ));
    l.add(Widget::inverse_checkbox(
        "Show user button",
        &keys::HIDE_USER_BUTTON,
    ));
    l.add(
        Widget::checkbox("Mark tabs with live channels", &keys::SHOW_TAB_LIVE)
            .tooltip("Shows a red dot in the top right corner of a tab to indicate one of the channels in the tab is live."),
    );
    l.add(
        Widget::checkbox("Show platform logo on tabs", &keys::SHOW_TAB_PLATFORM_LOGO)
            .keywords(&["youtube", "twitch", "kick", "icon"])
            .tooltip("Shows a logo next to each tab's name: purple for Twitch, red for YouTube, green for Kick. Useful when the same streamer's chats are open on more than one site."),
    );

    l.title("Chat");
    l.add(Widget::dropdown(
        "Pause on mouse hover",
        &["Disabled", "0.5s", "1s", "2s", "5s", "Indefinite"],
        true,
        |s| {
            let v = s.get(&keys::PAUSE_ON_HOVER_DURATION);
            Selected::Text(if v < -0.5 {
                "Indefinite".to_owned()
            } else if v < 0.001 {
                "Disabled".to_owned()
            } else {
                format!("{}s", qt_number(v))
            })
        },
        |s, args| {
            let v = if args.index == Some(0) {
                0.0
            } else if args.value == "Indefinite" {
                -1.0
            } else {
                fuzzy_to_float(args.value, f32::INFINITY)
            };
            s.set(&keys::PAUSE_ON_HOVER_DURATION, v);
        },
    ));
    l.add(keyboard_modifier(
        "Pause while holding a key",
        &keys::PAUSE_CHAT_MODIFIER,
    ));
    l.add(multiplier_dropdown(
        "Mousewheel scroll speed",
        &["0.5x", "0.75x", "Default", "1.5x", "2x"],
        &keys::MOUSE_SCROLL_MULTIPLIER,
        true,
    ));
    l.add(Widget::checkbox(
        "Smooth scrolling",
        &keys::ENABLE_SMOOTH_SCROLLING,
    ));
    l.add(Widget::checkbox(
        "Smooth scrolling on new messages",
        &keys::ENABLE_SMOOTH_SCROLLING_NEW_MESSAGES,
    ));
    l.add(
        Widget::checkbox("Show input when it's empty", &keys::SHOW_EMPTY_INPUT)
            .tooltip("Show the chat box even when there is nothing typed."),
    );
    l.add(
        Widget::checkbox("Show message length while typing", &keys::SHOW_MESSAGE_LENGTH)
            .tooltip("Show how many characters are currently in your input box.\nUseful for making sure you don't go past the 500 character Twitch limit, or a lower limit enforced by a moderation bot"),
    );
    l.add(
        Widget::checkbox("Show countdown on slow mode or when timed out", &keys::SHOW_SEND_WAIT_TIMER)
            .tooltip("Show how long you may need to wait before being able to send in a Twitch channel again if the channel is in slow mode or if you have been timed out")
            .keywords(&["slowmode", "timeout"]),
    );
    l.add(
        Widget::checkbox("Show my timeout or ban in the message box", &keys::SHOW_TIMEOUT_IN_INPUT)
            .tooltip("While you are timed out or banned in a channel, its empty message box says so and counts down the time left.\nTwitch doesn't tell chat apps the reason.")
            .keywords(&["timeout", "ban", "timed out"]),
    );
    l.add(
        Widget::checkbox(
            "Allow sending duplicate messages",
            &keys::ALLOW_DUPLICATE_MESSAGES,
        )
        .tooltip("Allow a single message to be repeatedly sent without any changes."),
    );
    l.add(int_index_dropdown(
        "Message overflow",
        &["Highlight", "Prevent", "Allow"],
        &keys::MESSAGE_OVERFLOW,
        MessageOverflow::ALL,
        "Specify how Rusterino will handle messages that exceed Twitch message limits",
    ));
    l.add(int_index_dropdown(
        "Username right-click behavior",
        &["Reply", "Mention", "Ignore"],
        &keys::USERNAME_RIGHT_CLICK_BEHAVIOR,
        UsernameRightClickBehavior::ALL,
        "Specify how Rusterino will handle right-clicking a username in chat when not holding the modifier.",
    ));
    l.add(int_index_dropdown(
        "Username right-click with modifier behavior",
        &["Reply", "Mention", "Ignore"],
        &keys::USERNAME_RIGHT_CLICK_MODIFIER_BEHAVIOR,
        UsernameRightClickBehavior::ALL,
        "Specify how Rusterino will handle right-clicking a username in chat when holding down the modifier.",
    ));
    {
        const ORDER: [KeyboardModifier; 4] = [
            KeyboardModifier::Shift,
            KeyboardModifier::Control,
            KeyboardModifier::Alt,
            KeyboardModifier::Meta,
        ];
        l.add(Widget::dropdown(
            "Modifier for alternate right-click action",
            &["Shift", "Control", "Alt", META_KEY],
            false,
            |s| {
                let v = s.get(&keys::USERNAME_RIGHT_CLICK_MODIFIER);
                Selected::Index(ORDER.iter().position(|m| *m == v).unwrap_or(0))
            },
            |s, args| {
                let v = args
                    .index
                    .and_then(|i| ORDER.get(i).copied())
                    .unwrap_or(KeyboardModifier::None);
                s.set(&keys::USERNAME_RIGHT_CLICK_MODIFIER, v);
            },
        ));
    }
    l.add(
        Widget::checkbox("Hide scrollbar thumb", &keys::HIDE_SCROLLBAR_THUMB)
            .tooltip("Hiding the scrollbar thumb (the handle you can drag) will disable all mouse interaction in the scrollbar.")
            .keywords(&["scroll bar"]),
    );
    l.add(
        Widget::checkbox(
            "Hide scrollbar highlights",
            &keys::HIDE_SCROLLBAR_HIGHLIGHTS,
        )
        .keywords(&["scroll bar"]),
    );
    l.add(
        Widget::checkbox(
            "Pulse text input when one of your messages is successfully sent",
            &keys::PULSE_TEXT_INPUT_ON_SELF_MESSAGE,
        )
        .tooltip("Pulses the text input in a green color whenever a message of yours is successfully sent in the matching channel."),
    );

    l.title("Messages");
    l.add(
        Widget::checkbox("Separate with lines", &keys::SEPARATE_MESSAGES)
            .tooltip("Adds a line between each message to help better tell them apart."),
    );
    l.add(
        Widget::checkbox("Alternate background color", &keys::ALTERNATE_MESSAGES)
            .tooltip("Slightly change the background behind every other message to help better tell them apart."),
    );
    l.add(
        Widget::checkbox("Reduce opacity of message history", &keys::FADE_MESSAGE_HISTORY)
            .tooltip("Reduce opacity of messages that were posted before Rusterino was started or while re-connecting."),
    );
    l.add(
        Widget::checkbox("Hide deleted messages", &keys::HIDE_MODERATED)
            .tooltip("When enabled, messages deleted by moderators will be hidden."),
    );
    l.add(
        Widget::dropdown(
            "Hide connection messages",
            &["Never", "Right away", "10s", "30s", "60s", "120s", "300s"],
            true,
            |s| {
                Selected::Text(match s.get(&keys::HIDE_CONNECTION_MESSAGES_AFTER) {
                    ..0 => "Never".to_owned(),
                    0 => "Right away".to_owned(),
                    n => format!("{n}s"),
                })
            },
            |s, args| {
                // Anything typed without a number in it means never.
                let seconds = if args.value == "Right away" {
                    0
                } else {
                    fuzzy_to_int(args.value, -1)
                };
                s.set(&keys::HIDE_CONNECTION_MESSAGES_AFTER, seconds);
            },
        )
        .tooltip("Hides messages about the chat connection, like \"connected\" and \"disconnected\", after this many seconds. You can also type your own number of seconds."),
    );
    l.add(Widget::checkbox(
        "Hide message timestamps when channel is live",
        &keys::HIDE_MESSAGE_TIMESTAMPS_WHEN_LIVE,
    ));
    l.add(
        Widget::checkbox("Correct ASCII art wrapping", &keys::WRAP_ASCII_ART)
            .tooltip("Limit the width of messages containing ASCII art to match the width of Twitch web chat."),
    );
    l.add(
        Widget::dropdown(
            "Message timestamp format",
            &[
                "Disable",
                "h:mm",
                "hh:mm",
                "h:mm a",
                "hh:mm a",
                "h:mm:ss",
                "hh:mm:ss",
                "h:mm:ss a",
                "hh:mm:ss a",
                "h:mm:ss.zzz",
                "h:mm:ss.zzz a",
                "hh:mm:ss.zzz",
                "hh:mm:ss.zzz a",
            ],
            true,
            |s| {
                Selected::Text(if s.get(&keys::SHOW_TIMESTAMPS) {
                    s.get(&keys::TIMESTAMP_FORMAT)
                } else {
                    "Disable".to_owned()
                })
            },
            |s, args| {
                // Index 0 is "Disable": timestamps off, format kept.
                let disable = args.index == Some(0);
                s.set(&keys::SHOW_TIMESTAMPS, !disable);
                if !disable {
                    s.set(&keys::TIMESTAMP_FORMAT, args.value.to_owned());
                }
            },
        )
        .tooltip("a = am/pm, zzz = milliseconds"),
    );
    l.add(Widget::checkbox(
        "Show header timestamps",
        &keys::SHOW_HEADER_TIMESTAMPS,
    ));
    l.add(Widget::checkbox(
        "Show announcement header",
        &keys::SHOW_ANNOUNCEMENT_HEADER,
    ));
    l.add(Widget::checkbox(
        "Show subscription header",
        &keys::SHOW_SUBSCRIPTION_HEADER,
    ));
    l.add(Widget::checkbox(
        "Show watch streak header",
        &keys::SHOW_WATCH_STREAK_HEADER,
    ));
    l.add(
        Widget::checkbox("Show Twitch GIFs", &keys::SHOW_TWITCH_GIFS)
            .tooltip("Twitch GIFs will be shown inline. When disabled, they're shown as links."),
    );
    l.add(
        Widget::dropdown(
            "Twitch GIF size",
            &[
                "0.5x",
                "0.75x",
                "Default",
                "1.25x",
                "1.4x (Twitch)",
                "1.5x",
                "2x",
            ],
            true,
            |s| {
                let v = s.get(&keys::TWITCH_GIF_SCALE);
                Selected::Text(if v == 1.0 {
                    "Default".to_owned()
                } else if (v - 1.4).abs() < 1e-5 {
                    "1.4x (Twitch)".to_owned()
                } else {
                    format!("{}x", qt_number(v))
                })
            },
            |s, args| s.set(&keys::TWITCH_GIF_SCALE, fuzzy_to_float(args.value, 1.0)),
        )
        .enabled_if(|s| s.get(&keys::SHOW_TWITCH_GIFS)),
    );
    l.add(Widget::dropdown(
        "Limit message height",
        &["Never", "2 lines", "3 lines", "4 lines", "5 lines"],
        true,
        |s| {
            let v = s.get(&keys::COLLPSE_MESSAGES_MIN_LINES);
            Selected::Text(if v != 0 {
                format!("{v} lines")
            } else {
                "Never".to_owned()
            })
        },
        |s, args| {
            s.set(
                &keys::COLLPSE_MESSAGES_MIN_LINES,
                fuzzy_to_int(args.value, 0),
            )
        },
    ));
    l.add(
        Widget::dropdown(
            "Limit length of deleted messages",
            &[
                "No limit",
                "50 characters",
                "100 characters",
                "200 characters",
                "300 characters",
                "400 characters",
            ],
            true,
            |s| {
                let v = s.get(&keys::DELETED_MESSAGE_LENGTH_LIMIT);
                Selected::Text(if v != 0 {
                    format!("{v} characters")
                } else {
                    "No limit".to_owned()
                })
            },
            |s, args| s.set(&keys::DELETED_MESSAGE_LENGTH_LIMIT, fuzzy_to_int(args.value, 0)),
        )
        .tooltip("Limits the amount of characters displayed in deleted messages when announced via system message."),
    );
    l.separator();
    l.add(
        Widget::checkbox(
            "Draw a line below the most recent message before switching applications.",
            &keys::SHOW_LAST_MESSAGE_INDICATOR,
        )
        .tooltip("Adds an underline below the most recent message sent before you tabbed out of Rusterino."),
    );
    l.add(Widget::enum_dropdown(
        "Line style",
        &keys::LAST_MESSAGE_PATTERN,
        LastMessageLineStyle::ALL,
        |v| match v {
            LastMessageLineStyle::Solid => "Solid",
            LastMessageLineStyle::Dotted => "Dotted",
        },
    ));
    l.add(Widget::color("Line color", &keys::LAST_MESSAGE_COLOR));

    // Technorino's client detection, from the `client-nonce` tag.
    l.subtitle("Client detection");
    l.add(
        Widget::checkbox("Enable client detection", &keys::CLIENT_DETECTION).tooltip(
            "Technorino: guess the client each message was sent from. \
             Required for the options below.",
        ),
    );
    let on = |s: &Settings| s.get(&keys::CLIENT_DETECTION);
    l.add(
        Widget::checkbox(
            "Client detection highlights",
            &keys::CLIENT_DETECTION_HIGHLIGHTS,
        )
        .tooltip("Highlights messages sent from specified clients using the specified color below.")
        .enabled_if(on),
    );
    l.add(Widget::color("Webchat color", &keys::WEBCHAT_COLOR).enabled_if(on));
    l.add(Widget::color("Android color", &keys::ANDROID_COLOR).enabled_if(on));
    l.add(Widget::color("iOS color", &keys::IOS_COLOR).enabled_if(on));
    l.add(Widget::color("Mobile (new) color", &keys::MOBILE_NEW_COLOR).enabled_if(on));
    l.add(
        Widget::checkbox("Client detection icons", &keys::CLIENT_DETECTION_ICON)
            .tooltip("Displays client icons beside messages")
            .enabled_if(on),
    );
    l.add(
        Widget::checkbox("Abnormal nonce detection", &keys::ABNORMAL_NONCE_DETECTION)
            .tooltip("Adds an \"Abnormal nonce\" line above messages whose nonce no official client sends, e.g. from bots and scripts.")
            .enabled_if(on),
    );

    l.title("Emotes");
    l.add(Widget::checkbox("Enable", &keys::ENABLE_EMOTE_IMAGES));
    l.add(Widget::checkbox("Animate", &keys::ANIMATE_EMOTES));
    l.add(Widget::checkbox(
        "Animate only when Rusterino is focused",
        &keys::ANIMATIONS_WHEN_FOCUSED,
    ));
    l.add(
        Widget::checkbox("Enable zero-width emotes", &keys::ENABLE_ZERO_WIDTH_EMOTES)
            .tooltip("When disabled, emotes that overlap other emotes, such as BTTV's cvMask and 7TV's RainTime, will appear as normal emotes."),
    );
    l.add(
        Widget::checkbox("Enable emote completion by typing :", &keys::EMOTE_COMPLETION_WITH_COLON)
            .tooltip("With this setting enabled, typing the colon character opens the colon-completion popup which gives you an updating list of emotes matching the text after the colon."),
    );
    l.add(Widget::checkbox(
        "Use experimental smarter emote completion.",
        &keys::USE_SMART_EMOTE_COMPLETION,
    ));
    l.add(multiplier_dropdown(
        "Size",
        &["0.5x", "0.75x", "Default", "1.25x", "1.5x", "2x"],
        &keys::EMOTE_SCALE,
        true,
    ));
    l.add(Widget::dropdown(
        "Gigantified emote size",
        &["1x", "2x", "4x"],
        true,
        |s| {
            Selected::Text(format!(
                "{}x",
                qt_number(s.get(&keys::GIGANTIFIED_EMOTE_SCALE))
            ))
        },
        |s, args| {
            s.set(
                &keys::GIGANTIFIED_EMOTE_SCALE,
                fuzzy_to_float(args.value, 4.0),
            )
        },
    ));
    l.add(
        Widget::checkbox(
            "Remove spaces between emotes",
            &keys::REMOVE_SPACES_BETWEEN_EMOTES,
        )
        .tooltip(
            "When enabled, adjacent emotes will no longer have an added space separating them.",
        ),
    );
    l.add(
        Widget::checkbox(
            "Show unlisted 7TV emotes",
            &keys::SHOW_UNLISTED_SEVEN_TV_EMOTES,
        )
        .keywords(&["seventv"]),
    );
    l.add(Widget::enum_dropdown(
        "Show emote & badge thumbnail on hover",
        &keys::EMOTES_TOOLTIP_PREVIEW,
        ThumbnailPreviewMode::ALL,
        |v| match v {
            ThumbnailPreviewMode::DontShow => "Don't show",
            ThumbnailPreviewMode::AlwaysShow => "Always show",
            ThumbnailPreviewMode::ShowOnShift => "Hold shift",
        },
    ));
    l.add(Widget::enum_dropdown(
        "Emote & badge thumbnail size on hover",
        &keys::EMOTE_TOOLTIP_SCALE,
        EmoteTooltipScale::ALL,
        |v| match v {
            EmoteTooltipScale::Medium => "Medium (default)",
            other => other.name(),
        },
    ));
    l.add(Widget::enum_dropdown(
        "Emoji style",
        &keys::EMOJI_SET,
        EmojiStyle::ALL,
        EmojiStyle::name,
    ));
    l.add(
        Widget::checkbox(
            "Show BetterTTV global emotes",
            &keys::ENABLE_BTTV_GLOBAL_EMOTES,
        )
        .keywords(&["bttv"]),
    );
    l.add(
        Widget::checkbox(
            "Show BetterTTV channel emotes",
            &keys::ENABLE_BTTV_CHANNEL_EMOTES,
        )
        .keywords(&["bttv"]),
    );
    l.add(
        Widget::checkbox(
            "Enable BetterTTV live emote updates (requires restart)",
            &keys::ENABLE_BTTV_LIVE_UPDATES,
        )
        .keywords(&["bttv"]),
    );
    l.add(
        Widget::checkbox("Send activity to BetterTTV", &keys::SEND_BTTV_ACTIVITY)
            .tooltip("When enabled, Rusterino will signal an activity to BetterTTV when you send a chat message. This is used for badges,  and personal emotes. When disabled, no activity is sent and others won't see your cosmetics.")
            .keywords(&["bttv"]),
    );
    l.add(
        Widget::checkbox(
            "Show FrankerFaceZ global emotes",
            &keys::ENABLE_FFZ_GLOBAL_EMOTES,
        )
        .keywords(&["ffz"]),
    );
    l.add(
        Widget::checkbox(
            "Show FrankerFaceZ channel emotes",
            &keys::ENABLE_FFZ_CHANNEL_EMOTES,
        )
        .keywords(&["ffz"]),
    );
    l.add(
        Widget::checkbox(
            "Show 7TV global emotes",
            &keys::ENABLE_SEVEN_TV_GLOBAL_EMOTES,
        )
        .keywords(&["seventv"]),
    );
    l.add(
        Widget::checkbox(
            "Show 7TV channel emotes",
            &keys::ENABLE_SEVEN_TV_CHANNEL_EMOTES,
        )
        .keywords(&["seventv"]),
    );
    // c7 labels this one "Show 7TV channel emotes" too, by mistake.
    l.add(
        Widget::checkbox(
            "Show 7TV personal emotes",
            &keys::ENABLE_SEVEN_TV_PERSONAL_EMOTES,
        )
        .tooltip("This requires '7TV live updates' to work.")
        .keywords(&["seventv"]),
    );
    l.add(
        Widget::checkbox(
            "Enable 7TV live emote updates (requires restart)",
            &keys::ENABLE_SEVEN_TV_EVENT_API,
        )
        .keywords(&["seventv"]),
    );
    l.add(
        Widget::checkbox("Send activity to 7TV", &keys::SEND_SEVEN_TV_ACTIVITY)
            .tooltip("When enabled, Rusterino will signal an activity to 7TV when you send a chat message. This is used for badges, paints, and personal emotes. When disabled, no activity is sent and others won't see your cosmetics.")
            .keywords(&["seventv"]),
    );

    l.title("Streamer Mode");
    l.description("Rusterino can automatically change behavior if it detects that any streaming software is running.\nSelect which things you want to change while streaming");
    l.add(Widget::enum_dropdown(
        "Enable Streamer Mode",
        &keys::ENABLE_STREAMER_MODE,
        StreamerModeSetting::ALL,
        StreamerModeSetting::display_name,
    ));
    l.add(
        Widget::checkbox(
            "Hide usercard avatars",
            &keys::STREAMER_MODE_HIDE_USERCARD_AVATARS,
        )
        .tooltip("Prevent potentially explicit avatars from showing."),
    );
    l.add(
        Widget::checkbox(
            "Hide usercard banners",
            &keys::STREAMER_MODE_HIDE_USERCARD_BANNERS,
        )
        .tooltip("Prevent potentially explicit banners from showing."),
    );
    l.add(
        Widget::checkbox(
            "Hide link thumbnails",
            &keys::STREAMER_MODE_HIDE_LINK_THUMBNAILS,
        )
        .tooltip("Prevent potentially explicit thumbnails from showing when hovering links."),
    );
    l.add(Widget::checkbox(
        "Hide viewer count and stream length while hovering over split header",
        &keys::STREAMER_MODE_HIDE_VIEWER_COUNT_AND_DURATION,
    ));
    l.add(
        Widget::checkbox(
            "Hide moderation actions",
            &keys::STREAMER_MODE_HIDE_MOD_ACTIONS,
        )
        .tooltip("Hide bans, timeouts, and automod messages from appearing in chat."),
    );
    l.add(
        Widget::checkbox(
            "Hide messages from restricted users",
            &keys::STREAMER_MODE_HIDE_RESTRICTED_USERS,
        )
        .tooltip("Restricted users can be marked by you, your moderators, or Twitch's AutoMod"),
    );
    l.add(
        Widget::checkbox("Hide blocked terms", &keys::STREAMER_MODE_HIDE_BLOCKED_TERM_TEXT)
            .tooltip("Hide blocked terms from showing up in places like AutoMod messages. This can be useful in case you have some blocked terms that you don't want to show on stream."),
    );
    l.add(
        Widget::checkbox("Hide user notes", &keys::STREAMER_MODE_HIDE_USER_NOTES)
            .tooltip("Hide user notes from showing in usercards."),
    );
    l.add(
        Widget::checkbox("Mute mention sounds", &keys::STREAMER_MODE_MUTE_MENTIONS)
            .tooltip("Mute your ping sound from playing."),
    );
    l.add(
        Widget::checkbox(
            "Suppress Live Notifications",
            &keys::STREAMER_MODE_SUPPRESS_LIVE_NOTIFICATIONS,
        )
        .tooltip("Hide Live notification popups from appearing. (Windows Only)"),
    );
    l.add(
        Widget::checkbox(
            "Suppress Inline Whispers",
            &keys::STREAMER_MODE_SUPPRESS_INLINE_WHISPERS,
        )
        .tooltip("Hide whispers sent to you from appearing in chat."),
    );

    l.title("Link Previews");
    l.description("Extra information like \"youtube video stats\" or title of webpages can be loaded for all links if enabled. Optionally you can also show thumbnails for emotes, videos and more. The information is pulled from our servers. The Link Previews are loaded through <a href=\"https://github.com/Chatterino/api\">an API</a> hosted by the Chatterino developers. These are the API <a href=\"https://braize.pajlada.com/chatterino/legal/terms-of-service\">Terms of Services</a> and <a href=\"https://braize.pajlada.com/chatterino/legal/privacy-policy\">Privacy Policy</a>.");
    l.add(Widget::checkbox("Enable", &keys::LINK_INFO_TOOLTIP));
    l.add(Widget::dropdown(
        "Also show thumbnails if available",
        &["Off", "Small", "Medium", "Large"],
        true,
        |s| {
            Selected::Text(match s.get(&keys::THUMBNAIL_SIZE) {
                0 => "Off".to_owned(),
                100 => "Small".to_owned(),
                200 => "Medium".to_owned(),
                300 => "Large".to_owned(),
                v => v.to_string(),
            })
        },
        |s, args| {
            let v = match args.value {
                "Small" => 100,
                "Medium" => 200,
                "Large" => 300,
                other => fuzzy_to_int(other, 0),
            };
            s.set(&keys::THUMBNAIL_SIZE, v);
        },
    ));
    l.add(Widget::dropdown(
        "Show thumbnails of streams",
        &["Off", "Small", "Medium", "Large"],
        true,
        |s| {
            Selected::Text(match s.get(&keys::THUMBNAIL_SIZE_STREAM) {
                0 => "Off".to_owned(),
                1 => "Small".to_owned(),
                2 => "Medium".to_owned(),
                3 => "Large".to_owned(),
                v => v.to_string(),
            })
        },
        |s, args| {
            let v = match args.value {
                "Small" => 1,
                "Medium" => 2,
                "Large" => 3,
                other => fuzzy_to_int(other, 0),
            };
            s.set(&keys::THUMBNAIL_SIZE_STREAM, v);
        },
    ));

    l.title("Activity Feed");
    l.description("An Activity split (pick \"Activity\" when choosing a split's channel) shows these alerts from your open channels in one place. Right-click an alert to hide its user or its kind.");
    l.add(Widget::checkbox("Subs", &keys::ACTIVITY_FEED_SUBS));
    l.add(Widget::checkbox(
        "Gifted subs",
        &keys::ACTIVITY_FEED_GIFT_SUBS,
    ));
    l.add(Widget::checkbox(
        "Cheers and donations",
        &keys::ACTIVITY_FEED_BITS,
    ));
    l.add(Widget::int_input(
        "Minimum bits",
        &keys::ACTIVITY_FEED_MIN_BITS,
        0,
        1_000_000,
        100,
        "",
    ));
    l.add(Widget::checkbox("Raids", &keys::ACTIVITY_FEED_RAIDS));
    l.add(Widget::checkbox(
        "Reward redemptions",
        &keys::ACTIVITY_FEED_REDEMPTIONS,
    ));
    l.add(Widget::checkbox(
        "Watch streaks and bits badges",
        &keys::ACTIVITY_FEED_WATCH_STREAKS,
    ));
    l.add(
        Widget::line_edit(
            "Only these channels",
            &keys::ACTIVITY_FEED_CHANNELS,
            "All open channels",
        )
        .tooltip(
            "Channel names separated by spaces or commas. Leave empty for every open channel.",
        ),
    );
    l.add(
        Widget::line_edit("Hidden users", &keys::ACTIVITY_FEED_HIDDEN_USERS, "Nobody")
            .tooltip("Usernames separated by spaces or commas whose alerts are left out."),
    );

    l.navigation_spacing();
    l.title("Beta");
    // `Version::isSupportedOS`: Windows, macOS and Linux get builds.
    l.description("You can receive updates earlier by ticking the box below. Report issues <a href='https://chatterino.com/link/issues'>here</a>.");
    l.add(Widget::checkbox(
        "Receive beta updates",
        &keys::BETA_UPDATES,
    ));

    l.title("Browser Integration");
    #[cfg(windows)]
    l.description("The browser extension replaces the default Twitch.tv chat with Chatterino, and updates the /watching split on Chatterino when Twitch.tv is open.");
    #[cfg(not(windows))]
    l.description(
        "The browser extension updates the /watching split on Chatterino when Twitch.tv is open.",
    );
    l.description(format!(
        "<a href=\"{CHROME_EXTENSION_LINK}\">Download for Google Chrome and similar browsers.</a>"
    ));
    l.description(format!(
        "<a href=\"{FIREFOX_EXTENSION_LINK}\">Download for Firefox</a>"
    ));
    #[cfg(windows)]
    {
        l.description("Chatterino only attaches to known browsers to avoid attaching to other windows by accident.");
        l.add(
            Widget::checkbox("Attach to any browser (may cause issues)", &keys::ATTACH_EXTENSION_TO_ANY_PROCESS)
                .tooltip("Attempt to force the Chatterino Browser Extension to work in certain browsers that do not work automatically.\ne.g. Librewolf"),
        );
    }
    l.description("A semicolon-separated list of Chrome or Firefox extension IDs allowed to interact with Chatterino's browser integration (requires restart).\nUsing multiple extension IDs from different browsers may cause issues.");
    l.add(Widget::line_edit(
        "Extra extension IDs",
        &keys::ADDITIONAL_EXTENSION_IDS,
        "Extension;IDs;separated;by;semicolons",
    ));
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "linux")]
        l.description("A path to write the native messaging manifest to. The manifest is already automatically created for Firefox and Google Chrome if they are installed.\nYou may use $XDG_CONFIG_HOME or $XDG_DATA_HOME in the path.");
        #[cfg(not(target_os = "linux"))]
        l.description("A path to write the native messaging manifest to. The manifest is already automatically created for Firefox and Google Chrome if they are installed.");
        l.add(Widget::line_edit(
            "Custom manifest path",
            &keys::CUSTOM_NATIVE_MESSAGING_MANIFEST_PATH,
            "/full/path/to/native/messaging/manifest.json",
        ));
        l.add(Widget::enum_dropdown(
            "Custom manifest format",
            &keys::CUSTOM_NATIVE_MESSAGING_MANIFEST_FORMAT,
            BrowserManifestFormat::ALL,
            BrowserManifestFormat::name,
        ));
    }

    l.title("Import from Chatterino or Moltorino");
    l.description("Adds what you set up in Chatterino, Chatterino7 or Moltorino: timeout and moderation buttons, highlights, filters, commands, hotkeys and more. What you've already set up in Rusterino stays as it is.");
    l.add(
        Widget::buttons(vec![
            ("Import settings from Chatterino", Action::ImportSettings),
            ("Import from another folder", Action::ImportSettingsFrom),
        ])
        .keywords(&[
            "import",
            "moltorino",
            "chatterino7",
            "timeout buttons",
            "copy settings",
        ]),
    );

    l.title("AppData & Cache");
    l.subtitle("Application Data");
    l.description("All local files like settings and cache files are stored in this directory.");
    l.add(Widget::buttons(vec![(
        "Open AppData directory",
        Action::OpenAppDataDirectory,
    )]));
    l.subtitle("Temporary files (Cache)");
    l.description("Files that are used often (such as emotes) are saved to disk to reduce bandwidth usage and to speed up loading.");
    l.add(Widget::dynamic_label("", |s, ctx| {
        let custom = s.get(&keys::CACHE_PATH);
        let path = if custom.is_empty() {
            ctx.cache_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        } else {
            custom
        };
        (format!("Cache saved at {}", shorten(&path, 50)), path)
    }));
    l.add(Widget::buttons(vec![
        ("Choose cache path", Action::ChooseCachePath),
        ("Reset", Action::ResetCachePath),
        ("Clear Cache", Action::ClearCache),
    ]));

    l.title("Sound");
    l.add(
        Widget::enum_dropdown(
            "Sound backend (requires restart)",
            &keys::SOUND_BACKEND,
            SoundBackend::ALL,
            SoundBackend::name,
        )
        .tooltip("Change this only if you're noticing issues with sound playback on your system"),
    );
    l.add(
        Widget::checkbox("Keep sound backend alive (requires restart)", &keys::SOUND_MINIAUDIO_KEEP_ENGINE_ALIVE)
            .tooltip("This setting makes Rusterino output silence to your sound device, even if no ping is being played. Try this setting if you have issues with wireless devices not playing the first sound. Note that this can prevent your monitor or computer from sleeping."),
    );

    l.title("Advanced");
    l.subtitle("Chat title");
    l.description("In live channels show:");
    l.add(
        Widget::checkbox("Uptime", &keys::HEADER_UPTIME)
            .tooltip("Show how long the channel has been live"),
    );
    l.add(
        Widget::checkbox("Viewer count", &keys::HEADER_VIEWER_COUNT)
            .tooltip("Show how many users are watching"),
    );
    l.add(
        Widget::checkbox("Category", &keys::HEADER_GAME)
            .tooltip("Show what Category the stream is listed under"),
    );
    l.add(Widget::checkbox("Title", &keys::HEADER_STREAM_TITLE).tooltip("Show the stream title"));

    l.subtitle("Unique chat (R9K)");
    l.description(format!(
        "Hide similar messages to those previously seen. Toggle hidden messages by pressing {TOGGLE_LOCAL_R9K_HOTKEY}."
    ));
    l.add(Widget::checkbox(
        "Enable similarity checks",
        &keys::SIMILARITY_ENABLED,
    ));
    l.add(
        Widget::checkbox("Only if by the same user", &keys::HIDE_SIMILAR_BY_SAME_USER)
            .tooltip("When checked, messages that are very similar to each other can still be shown as long as they're sent by different users."),
    );
    l.add(Widget::checkbox(
        "Hide my own messages",
        &keys::HIDE_SIMILAR_MYSELF,
    ));
    l.add(Widget::checkbox(
        "Receive notification sounds from hidden messages",
        &keys::SHOWN_SIMILAR_TRIGGER_HIGHLIGHTS,
    ));
    l.add(
        Widget::dropdown(
            "Similarity threshold",
            &["0.5", "0.75", "0.9"],
            true,
            |s| Selected::Text(qt_number(s.get(&keys::SIMILARITY_PERCENTAGE))),
            |s, args| {
                s.set(
                    &keys::SIMILARITY_PERCENTAGE,
                    fuzzy_to_float(args.value, 0.9),
                )
            },
        )
        .tooltip(
            "A value of 0.9 means the messages need to be 90% similar to be marked as similar.",
        ),
    );
    l.add(
        Widget::dropdown(
            "Maximum delay between messages",
            &["5s", "10s", "15s", "30s", "60s", "120s"],
            true,
            |s| Selected::Text(format!("{}s", s.get(&keys::HIDE_SIMILAR_MAX_DELAY))),
            |s, args| s.set(&keys::HIDE_SIMILAR_MAX_DELAY, fuzzy_to_int(args.value, 5)),
        )
        .tooltip("A value of 5s means if there's a 5s break between messages, we will stop looking further through the messages for similarities."),
    );
    l.add(
        Widget::dropdown(
            "Amount of previous messages to check",
            &["1", "2", "3", "4", "5"],
            true,
            |s| Selected::Text(s.get(&keys::HIDE_SIMILAR_MAX_MESSAGES_TO_CHECK).to_string()),
            |s, args| s.set(&keys::HIDE_SIMILAR_MAX_MESSAGES_TO_CHECK, fuzzy_to_int(args.value, 3)),
        )
        .tooltip("How many messages in the history should be compared to a new one to establish its similarity rating. Messages in the history will be compared to only if they are new enough."),
    );

    l.subtitle("Visible badges");
    l.add(
        Widget::checkbox("Authority", &keys::SHOW_BADGES_GLOBAL_AUTHORITY)
            .tooltip("e.g. staff, admin"),
    );
    l.add(Widget::checkbox(
        "Predictions",
        &keys::SHOW_BADGES_PREDICTIONS,
    ));
    l.add(
        Widget::checkbox("Channel", &keys::SHOW_BADGES_CHANNEL_AUTHORITY)
            .tooltip("e.g. broadcaster, moderator"),
    );
    l.add(Widget::checkbox(
        "Subscriber ",
        &keys::SHOW_BADGES_SUBSCRIPTION,
    ));
    l.add(
        Widget::checkbox("Vanity", &keys::SHOW_BADGES_VANITY)
            .tooltip("e.g. prime, bits, sub gifter"),
    );
    l.add(
        Widget::checkbox("Chatterino", &keys::SHOW_BADGES_CHATTERINO)
            .tooltip("e.g. Chatterino Supporter/Contributor/Developer"),
    );
    l.add(
        Widget::checkbox("FrankerFaceZ", &keys::SHOW_BADGES_FFZ)
            .keywords(&["ffz"])
            .tooltip("e.g. Bot, FrankerFaceZ supporter, FrankerFaceZ developer"),
    );
    l.add(
        Widget::checkbox("7TV", &keys::SHOW_BADGES_SEVEN_TV)
            .keywords(&["seventv"])
            .tooltip("Badges for 7TV admins, developers, and supporters"),
    );
    l.add(Widget::checkbox("BetterTTV", &keys::SHOW_BADGES_BTTV).keywords(&["bttv"]));
    l.add(
        Widget::checkbox("FFZ:AP", &keys::SHOW_BADGES_FFZ_AP)
            .keywords(&["ffzap", "ffz ap"])
            .tooltip("Badges for FFZ:AP developers, helpers and supporters"),
    );
    l.add(
        Widget::checkbox("Bluzyrino", &keys::SHOW_BADGES_BLUZYRINO)
            .tooltip("Badges from the Bluzyrino badge registry"),
    );
    l.add(
        Widget::checkbox("JilChat", &keys::SHOW_BADGES_JIL_CHAT)
            .keywords(&["jil"])
            .tooltip("Badges from jil.chat"),
    );
    l.add(
        Widget::checkbox("Wydios", &keys::SHOW_BADGES_WYDIOS)
            .tooltip("Badges from wydios.de. Looks up each chatter once, so it is off by default"),
    );
    l.add(
        Widget::checkbox("BadgeHQ", &keys::SHOW_BADGES_BADGE_HQ)
            .keywords(&["badge hq"])
            .tooltip("Badges from badgehq.xyz"),
    );
    l.add(
        Widget::checkbox("Homies Supporter", &keys::SHOW_BADGES_HOMIES_SUPPORTER)
            .keywords(&["chatterino homies"])
            .tooltip("Supporter badges from Chatterino Homies"),
    );
    l.add(
        Widget::checkbox("Homies Custom", &keys::SHOW_BADGES_HOMIES_CUSTOM)
            .keywords(&["chatterino homies"])
            .tooltip("Custom badges from Chatterino Homies"),
    );
    l.separator();
    l.add(
        Widget::checkbox(
            "Use custom FrankerFaceZ moderator badges",
            &keys::USE_CUSTOM_FFZ_MODERATOR_BADGES,
        )
        .keywords(&["ffz"]),
    );
    l.add(
        Widget::checkbox(
            "Use custom FrankerFaceZ VIP badges",
            &keys::USE_CUSTOM_FFZ_VIP_BADGES,
        )
        .keywords(&["ffz"]),
    );
    l.add(Widget::checkbox(
        "Animate 7TV badges",
        &keys::ANIMATE_SEVEN_TV_BADGES,
    ));

    l.subtitle("Overlay");
    l.add(
        Widget::dropdown(
            "Zoom factor",
            ZOOM_LEVELS,
            true,
            |s| {
                let v = s.get(&keys::OVERLAY_SCALE_FACTOR);
                Selected::Text(if v == 1.0 {
                    "Default".to_owned()
                } else {
                    format!("{}x", qt_number(v))
                })
            },
            |s, args| s.set(&keys::OVERLAY_SCALE_FACTOR, fuzzy_to_float(args.value, 1.0)),
        )
        .tooltip("The final scale of the messages in the overlay is computed by multiplying this zoom factor with the global zoom level."),
    );
    l.add(
        Widget::int_input("Background opacity (0-255)", &keys::OVERLAY_BACKGROUND_OPACITY, 0, 255, 1, "")
            .tooltip("Controls the opacity of the (possibly alternating) background behind messages. The color is set through the current theme. 255 corresponds to a fully opaque background."),
    );
    l.add(
        Widget::checkbox("Enable Shadow", &keys::ENABLE_OVERLAY_SHADOW)
            .tooltip("Enables a drop shadow on the overlay. This will use more processing power."),
    );
    l.add(
        Widget::int_input("Shadow opacity (0-255)", &keys::OVERLAY_SHADOW_OPACITY, 0, 255, 1, "")
            .tooltip("Controls the opacity of the added drop shadow. 255 corresponds to a fully opaque shadow."),
    );
    l.add(Widget::color("Shadow color", &keys::OVERLAY_SHADOW_COLOR));
    l.add(
        Widget::int_input(
            "Shadow radius",
            &keys::OVERLAY_SHADOW_RADIUS,
            0,
            40,
            1,
            "dp",
        )
        .tooltip(
            "Controls how far the shadow is spread (the blur radius) in device-independent pixels.",
        ),
    );
    l.add(
        Widget::int_input("Shadow offset x", &keys::OVERLAY_SHADOW_OFFSET_X, -20, 20, 1, "dp")
            .tooltip("Controls how far the shadow is offset on the x axis in device-independent pixels. A negative value offsets to the left and a positive to the right."),
    );
    l.add(
        Widget::int_input("Shadow offset y", &keys::OVERLAY_SHADOW_OFFSET_Y, -20, 20, 1, "dp")
            .tooltip("Controls how far the shadow is offset on the y axis in device-independent pixels. A negative value offsets to the top and a positive to the bottom."),
    );

    l.subtitle("Search");
    l.description("Search engine which appears when you select text and right-click a message. Select a search engine preset from the dropdown below, or fill in your custom search engine URL and name.");
    l.add(
        Widget::checkbox("Enable search in right-click context menu", &keys::SEARCH_ENABLED)
            .tooltip("Allow searching selected text using a search engine from the right-click context menu."),
    );
    l.add(
        Widget::preset(
            "Search engine preset",
            vec!["DuckDuckGo", "Bing", "Google"],
            |s, i| {
                let (url, name) = match i {
                    0 => ("https://duckduckgo.com/?q=", "DuckDuckGo"),
                    1 => ("https://www.bing.com/search?q=", "Bing"),
                    _ => ("https://www.google.com/search?q=", "Google"),
                };
                s.set(&keys::SEARCH_ENGINE_URL, url.to_owned());
                s.set(&keys::SEARCH_ENGINE_NAME, name.to_owned());
            },
        )
        .tooltip("Select a search engine preset")
        .enabled_if(|s| s.get(&keys::SEARCH_ENABLED)),
    );
    l.add(
        Widget::line_edit("Search engine URL", &keys::SEARCH_ENGINE_URL, "")
            .enabled_if(|s| s.get(&keys::SEARCH_ENABLED)),
    );
    l.add(
        Widget::line_edit("Search engine name", &keys::SEARCH_ENGINE_NAME, "")
            .enabled_if(|s| s.get(&keys::SEARCH_ENABLED)),
    );
    if supports_incognito_links() {
        l.add(Widget::checkbox(
            "Search in incognito/private mode",
            &keys::SEARCH_INCOGNITO,
        ));
    }

    l.subtitle("Miscellaneous");
    if supports_incognito_links() {
        l.add(Widget::checkbox(
            "Open links in incognito/private mode",
            &keys::OPEN_LINKS_INCOGNITO,
        ));
        l.add(
            Widget::checkbox(
                "Open streams and players in incognito/private mode",
                &keys::OPEN_STREAMS_INCOGNITO,
            )
            .enabled_if(|s| s.get(&keys::OPEN_LINKS_INCOGNITO)),
        );
    }
    l.add(
        Widget::custom_checkbox(
            "Restart on crash (requires restart)",
            crate::crash::should_recover,
            crate::crash::set_should_recover,
        )
        .tooltip("When possible, restart Rusterino if the program crashes"),
    );
    l.add(
        Widget::checkbox(
            "Show 7TV Animated Profile Picture",
            &keys::DISPLAY_SEVEN_TV_ANIMATED_PROFILE,
        )
        .keywords(&["seventv"]),
    );
    l.add(
        Widget::checkbox("\"7TV User\" usercard button", &keys::STV_USERCARD_BUTTON)
            .tooltip("Add \"7TV User\" button to usercard directly (needs the 7TV profile picture setting, which loads the 7TV user)")
            .keywords(&["seventv"]),
    );
    l.add(
        Widget::checkbox(
            "Show name history button in usercard",
            &keys::SHOW_USERCARD_NAME_HISTORY_BUTTON,
        )
        .tooltip("Add an \"aka\" button that lists the user's previous names, from logs.zonian.dev")
        .keywords(&["aka", "username", "rename"]),
    );
    l.add(
        Widget::checkbox("Show usercard banners", &keys::SHOW_USERCARD_BANNERS)
            .tooltip("Show the user's profile banner on their usercard if they have one."),
    );
    l.add(
        Widget::checkbox("Show logs view in usercard", &keys::SHOW_USERCARD_LOGS_VIEW)
            .tooltip("Add a \"Logs view\" button that shows the user's logged messages in the channel, from logs.zonian.dev")
            .keywords(&["logs", "history"]),
    );
    l.add(
        Widget::checkbox("Load AVIF images (experimental)", &keys::ALLOW_AVIF_IMAGES)
            .keywords(&["seventv", "avif"])
            .tooltip(
                "Prefer AVIF over WEBP images on 7TV. This saves bandwidth, but many animated emotes freeze on their first frame or don't show at all.",
            ),
    );
    l.add(
        Widget::inverse_checkbox("Show moderation messages", &keys::HIDE_MODERATION_ACTIONS)
            .tooltip("Show messages for timeouts, bans, and other moderator actions."),
    );
    l.add(
        Widget::inverse_checkbox(
            "Show deletions of single messages",
            &keys::HIDE_DELETION_ACTIONS,
        )
        .tooltip(
            "Show when a single message is deleted.\ne.g. A message from TreuKS was deleted: abc",
        ),
    );
    l.add(
        Widget::checkbox(
            "Colorize users without color set (gray names)",
            &keys::COLORIZE_NICKNAMES,
        )
        .tooltip("Grant a random color to users who never set a color for themselves"),
    );
    l.add(
        Widget::checkbox("Mention users with a comma", &keys::MENTION_USERS_WITH_COMMA)
            .tooltip("When using tab-completion, if the username is at the start of the message, include a comma at the end of the name.\ne.g. pajl -> pajlada,"),
    );
    l.add(
        Widget::checkbox("Show joined users (< 1000 chatters)", &keys::SHOW_JOINS)
            .tooltip("Show a Twitch system message stating what users have joined the chat, only available when the chat has less than 1000 users"),
    );
    l.add(
        Widget::checkbox("Show parted users (< 1000 chatters)", &keys::SHOW_PARTS)
            .tooltip("Show a Twitch system message stating what users have left the chat, only available when chat has less than 1000 users"),
    );
    l.add(Widget::checkbox(
        "Automatically close user popup when it loses focus",
        &keys::AUTO_CLOSE_USER_POPUP,
    ));
    l.add(Widget::checkbox(
        "Automatically close reply thread popup when it loses focus",
        &keys::AUTO_CLOSE_THREAD_POPUP,
    ));
    l.add(
        Widget::checkbox("Always show pinned channel message", &keys::ALWAYS_SHOW_PINNED_MESSAGE)
            .tooltip("When enabled, pinned messages will stay visible instead of automatically hiding after a few seconds."),
    );
    l.add(
        Widget::checkbox("Show poll and prediction banners", &keys::SHOW_POLL_BANNERS)
            .tooltip("Show the channel's live poll or prediction above chat, with an \"Open on Twitch\" button to vote or predict."),
    );
    l.add(Widget::checkbox(
        "Display 7TV Paints",
        &keys::DISPLAY_SEVEN_TV_PAINTS,
    ));
    l.add(Widget::checkbox(
        "Display 7TV Paint Shadows",
        &keys::DISPLAY_SEVEN_TV_PAINT_SHADOWS,
    ));
    l.add(
        Widget::checkbox(
            "Use larger 7TV Paint Shadows",
            &keys::LARGE_SEVEN_TV_PAINT_SHADOWS,
        )
        .description("This aims to match the appearance of paints in the browser."),
    );
    l.add(
        Widget::checkbox(
            "Lowercase domains (anti-phishing)",
            &keys::LOWERCASE_DOMAINS,
        )
        .tooltip("Make all clickable links lowercase to deter phishing attempts."),
    );
    l.add(
        Widget::checkbox("Show user's pronouns in user card", &keys::SHOW_PRONOUNS).description(
            r#"Pronouns are retrieved from <a href="https://pr.alejo.io">pr.alejo.io</a> when a user card is opened."#,
        ),
    );
    l.add(
        Widget::checkbox("Show stream title in live message", &keys::SHOW_TITLE_IN_LIVE_MESSAGE)
            .tooltip("The title in the message will be the title the streamer set when they went live, and will not update as the streamer updates their title."),
    );
    l.add(
        Widget::checkbox("Bold @usernames", &keys::BOLD_USERNAMES)
            .tooltip("Bold @mentions to make them more noticeable."),
    );
    l.add(
        Widget::checkbox("Color @usernames", &keys::COLOR_USERNAMES).tooltip(
            "If Rusterino has seen a user, highlight @mention's of them with their Twitch color.",
        ),
    );
    l.add(
        Widget::checkbox(
            "Try to find usernames without @ prefix",
            &keys::FIND_ALL_USERNAMES,
        )
        .tooltip("Find mentions of users in chat without the @ prefix."),
    );
    l.add(
        Widget::checkbox("Block domain highlights", &keys::BLOCK_DOMAIN_HIGHLIGHTS)
            .tooltip("Prevent your own domain from triggering username mention highlights. Links remain clickable."),
    );
    l.add(
        Widget::line_edit("Your domain", &keys::YOUR_DOMAIN, "e.g. example.com")
            .tooltip(
                "Your domain, without https:// or a path. Subdomains are included automatically.",
            )
            .enabled_if(|s| s.get(&keys::BLOCK_DOMAIN_HIGHLIGHTS)),
    );
    l.add(
        Widget::checkbox("Convert #text to channel links", &keys::CHANNEL_LINKS)
            .tooltip("Technorino: clicking #name in chat opens that channel."),
    );
    l.add(Widget::checkbox(
        "Show placeholder in text input box",
        &keys::SHOW_TEXT_INPUT_PLACEHOLDER,
    ));
    l.add(
        Widget::checkbox("Markdown parsing (Experimental)", &keys::MARKDOWN_PARSING).tooltip(
            "Technorino: show **bold**, *italic*, ~~strikethrough~~ and `code` in new messages.",
        ),
    );
    l.add(
        Widget::checkbox("Fake messages as webchat", &keys::FAKE_WEB_CHAT).tooltip(
            "Technorino: your messages carry a random client-nonce tag, like the ones sent from the Twitch website.",
        ),
    );
    l.add(Widget::checkbox(
        "Show username autocompletion popup menu",
        &keys::SHOW_USERNAME_COMPLETION_MENU,
    ));
    l.add(
        Widget::checkbox(
            "Always include broadcaster in user completions",
            &keys::ALWAYS_INCLUDE_BROADCASTER_IN_USER_COMPLETIONS,
        )
        .tooltip("This will ensure a broadcaster is always easy to ping, even if they don't have chat open or have typed recently."),
    );
    l.add(
        Widget::dropdown(
            "Username style",
            &["Username", "Localized name", "Username and localized name"],
            false,
            // UsernameDisplayMode counts from 1.
            |s| Selected::Index((s.get(&keys::USERNAME_DISPLAY_MODE).to_int() - 1).max(0) as usize),
            |s, args| {
                let mode = args
                    .index
                    .and_then(|i| UsernameDisplayMode::from_int(i as i32 + 1))
                    .unwrap_or(UsernameDisplayMode::UsernameAndLocalizedName);
                s.set(&keys::USERNAME_DISPLAY_MODE, mode);
            },
        )
        .tooltip("Customizes how you see Asian Language names.\nUsing an option that includes \"localized\" will display the username in its respective Asian language.\ne.g. Username and localized: testaccount_420(테스트계정420)\nUsername: testaccount_420\nLocalized name: 테스트계정420"),
    );
    l.add(Widget::dropdown(
        "Username font weight",
        &["50", "Default", "75", "100"],
        true,
        |s| {
            let v = s.get(&keys::BOLD_SCALE);
            Selected::Text(if v == 63.0 {
                "Default".to_owned()
            } else {
                qt_number(v)
            })
        },
        |s, args| s.set(&keys::BOLD_SCALE, fuzzy_to_float(args.value, 63.0)),
    ));
    l.add(
        Widget::checkbox(
            "Double click to open links and other elements in chat",
            &keys::LINKS_DOUBLE_CLICK_ONLY,
        )
        .tooltip("When enabled, opening links/usercards requires double-clicking.\nUseful for making sure you don't accidentally click on suspicious links.\nClicking a link once will pause the chat briefly to allow for a less accident-prone double-clicking.")
        .keywords(&["pause"]),
    );
    l.add(
        Widget::checkbox("Unshorten links", &keys::UNSHORT_LINKS)
            .tooltip("When enabled, \"right-click + copy link\" will copy the unshortened version of the link.\ne.g. https://bit.ly/mrfors -> https://forsen.tv/"),
    );
    l.add(
        Widget::checkbox(
            "Only search for emote autocompletion at the start of emote names",
            &keys::PREFIX_ONLY_EMOTE_COMPLETION,
        )
        .tooltip("When disabled, emote tab-completion will complete based on any part of the name.\ne.g. sheffy -> DatSheffy"),
    );
    l.add(
        Widget::checkbox(
            "Only search for username autocompletion with an @",
            &keys::USER_COMPLETION_ONLY_WITH_AT,
        )
        .tooltip("When enabled, username tab-completion will only complete when using @\ne.g. pajl -> pajl | @pajl -> @pajlada"),
    );
    l.add(
        Widget::checkbox("Show Twitch whispers inline", &keys::INLINE_WHISPERS)
            .tooltip("Show whispers as messages in all splits instead of just /whispers.\nHighlighting of this is now controlled in the Highlights page."),
    );
    l.add(
        Widget::checkbox(
            "Automatically subscribe to participated reply threads",
            &keys::AUTO_SUB_TO_PARTICIPATED_THREADS,
        )
        .tooltip("When enabled, you will automatically subscribe to reply threads you participate in.\nThis means reply threads you participate in will use your \"Subscribed Reply Threads\" highlight settings."),
    );
    l.add(Widget::checkbox(
        "Load message history on connect",
        &keys::LOAD_TWITCH_MESSAGE_HISTORY_ON_CONNECT,
    ));
    l.add(
        Widget::line_edit("Message history URL", &keys::MESSAGE_HISTORY_URL, DEFAULT_MESSAGE_HISTORY_URL)
            .tooltip(format!(
                "Use %1 where the channel name should be inserted, for example: {DEFAULT_MESSAGE_HISTORY_URL}"
            )),
    );
    l.add(
        Widget::line_edit("Logs URL", &keys::LOGS_URL, keys::DEFAULT_LOGS_URL).tooltip(
            "Technorino: the page /logs and the user card's Logs button open. Use {channel} and {user}.",
        ),
    );
    l.add(Widget::int_input(
        "Max number of history messages to load on connect",
        &keys::TWITCH_MESSAGE_HISTORY_LIMIT,
        10,
        // Technorino raises chatterino7's 800.
        10_000,
        10,
        "",
    ));
    l.add(Widget::int_input(
        "Split message scrollback limit (requires restart)",
        &keys::SCROLLBACK_SPLIT_LIMIT,
        100,
        100_000,
        100,
        "",
    ));
    l.add(Widget::int_input(
        "Usercard scrollback limit (requires restart)",
        &keys::SCROLLBACK_USERCARD_LIMIT,
        100,
        100_000,
        100,
        "",
    ));
    l.add(
        Widget::enum_dropdown(
            "Show blocked term automod messages",
            &keys::SHOW_BLOCKED_TERM_AUTOMOD_MESSAGES,
            ShowModerationState::ALL,
            ShowModerationState::name,
        )
        .tooltip("Show messages that are blocked by AutoMod for containing a public blocked term in the current channel."),
    );
    l.add(int_index_dropdown(
        "Stack timeouts",
        &["Stack", "Stack until timeout", "Don't stack"],
        &keys::TIMEOUT_STACK_STYLE,
        TimeoutStackStyle::ALL,
        "Combine consecutive timeout messages into a single message.",
    ));
    l.add(
        Widget::checkbox("Combine multiple bit tips into one", &keys::STACK_BITS).tooltip(
            "Combine consecutive cheermotes (sent in a single message) into one cheermote.",
        ),
    );
    l.add(
        Widget::checkbox(
            "Messages in /mentions highlights tab",
            &keys::HIGHLIGHT_MENTIONS,
        )
        .tooltip(
            "When disabled, the /mentions tab will not highlight in red when you are mentioned.",
        ),
    );
    l.add(
        Widget::checkbox("Strip leading mention in replies", &keys::STRIP_REPLY_MENTION)
            .tooltip("When disabled, messages sent in reply threads will include the @mention for the related thread. If the reply context is hidden, these mentions will never be stripped."),
    );
    l.add(
        Widget::enum_dropdown(
            "Chat send protocol",
            &keys::CHAT_SEND_PROTOCOL,
            ChatSendProtocol::ALL,
            ChatSendProtocol::name,
        )
        .tooltip("'Helix' will use Twitch's Helix API to send messages. 'IRC' will use IRC to send messages."),
    );
    l.add(
        Widget::checkbox("Show send message button", &keys::SHOW_SEND_BUTTON).tooltip(
            "Show a Send button next to each split input that can be clicked to send the message",
        ),
    );
    l.add(
        Widget::checkbox(
            "Disable renaming of tabs on double-click",
            &keys::DISABLE_TAB_RENAMING_ON_CLICK,
        )
        .tooltip("Prevents the rename dialog from opening when a tab is double-clicked"),
    );
    l.add(
        Widget::int_input(
            "Shared chat session status refresh interval",
            &keys::SHARED_CHAT_SESSION_REFRESH_INTERVAL,
            5,
            999,
            1,
            "s",
        )
        .tooltip("How often Rusterino polls the Twitch API for the shared chat session status."),
    );
    l.add(
        Widget::checkbox(
            "Show shared chat badge for all messages",
            &keys::SHARED_CHAT_ALWAYS_SHOW_BADGE,
        )
        .tooltip("If turned off, only messages from other participants have a shared chat badge"),
    );
    l.add(
        Widget::enum_dropdown(
            "Twitch read connection mode (requires restart)",
            &keys::TWITCH_READ_CONNECTION_MODE,
            TwitchReadConnectionMode::ALL,
            TwitchReadConnectionMode::name,
        )
        .tooltip(
            "The read connection is the one where Chatterino joins a channel and listens to the messages.\n\
             - Authenticated: Join as your logged in user.\n\
             - Anonymous: Join as an anonymous user. This causes to you not show up in the viewer list.\n\
             - Anonymous (parallel): Join as an anonymous user on multiple connections at once. This speeds up the connection phase when joining many channels. The other modes will join in delayed batches.",
        ),
    );

    l.items
}

/// `supportsIncognitoLinks`: the default browser has a private mode we
/// know how to ask for.
pub fn supports_incognito_links() -> bool {
    crate::incognito::supported()
}

/// `shortenString`: keeps the start and end of long paths.
pub fn shorten(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text.to_owned();
    }
    let half = (limit - 3) / 2;
    let start: String = chars[..half].iter().collect();
    let end: String = chars[chars.len() - half..].iter().collect();
    format!("{start}...{end}")
}

/// Applies a font chosen in the font dialog.
pub fn set_font(settings: &mut Settings, family: &str, size: i32, weight: i32) {
    settings.set(&keys::CHAT_FONT_FAMILY, family.to_owned());
    settings.set(&keys::CHAT_FONT_SIZE, size);
    settings.set(&keys::CHAT_FONT_WEIGHT, weight);
}

#[cfg(test)]
mod tests {
    use super::super::view::filter;
    use super::*;

    #[test]
    fn fuzzy_conversions_match_cpp() {
        assert_eq!(fuzzy_to_float("1.5x", 1.0), 1.5);
        assert_eq!(fuzzy_to_float("Default", 1.0), 1.0);
        assert_eq!(fuzzy_to_float("2x", 1.0), 2.0);
        assert_eq!(fuzzy_to_float("1.4x (Twitch)", 1.0), 1.4);
        assert_eq!(fuzzy_to_float("0.5s", 9.0), 0.5);
        assert_eq!(fuzzy_to_int("50 characters", 0), 50);
        assert_eq!(fuzzy_to_int("No limit", 0), 0);
        assert_eq!(fuzzy_to_int("120s", 5), 120);
    }

    #[test]
    fn qt_numbers() {
        assert_eq!(qt_number(1.0), "1");
        assert_eq!(qt_number(0.5), "0.5");
        assert_eq!(qt_number(2.33), "2.33");
        assert_eq!(qt_number(63.0), "63");
    }

    #[test]
    fn timestamp_dropdown_disable_keeps_format() {
        let items = layout();
        let Some(Item::Widget(w)) = items
            .iter()
            .find(|i| matches!(i, Item::Widget(w) if w.label == "Message timestamp format"))
        else {
            panic!()
        };
        let super::super::view::Kind::Dropdown { set, get, .. } = &w.kind else {
            panic!()
        };
        let mut s = Settings::in_memory();
        set(
            &mut s,
            DropdownArgs {
                value: "hh:mm:ss",
                index: Some(6),
            },
        );
        assert_eq!(s.get(&keys::TIMESTAMP_FORMAT), "hh:mm:ss");
        set(
            &mut s,
            DropdownArgs {
                value: "Disable",
                index: Some(0),
            },
        );
        assert!(!s.get(&keys::SHOW_TIMESTAMPS));
        assert_eq!(s.get(&keys::TIMESTAMP_FORMAT), "hh:mm:ss");
        assert!(matches!(get(&s), Selected::Text(t) if t == "Disable"));
    }

    #[test]
    fn has_every_cpp_group() {
        let items = layout();
        let titles: Vec<&str> = items
            .iter()
            .filter_map(|i| match i {
                Item::Title(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            titles,
            [
                "Interface",
                "Chat",
                "Messages",
                "Emotes",
                "Streamer Mode",
                "Link Previews",
                "Activity Feed",
                "Beta",
                "Browser Integration",
                "Import from Chatterino or Moltorino",
                "AppData & Cache",
                "Sound",
                "Advanced"
            ]
        );
    }

    #[test]
    fn streamer_mode_search_finds_its_group() {
        // `SettingsDialog::showDialog(StreamerMode)` filters on this.
        let items = layout();
        let f = filter(&items, "Streamer Mode");
        assert!(f.any);
        let shown_titles: Vec<&str> = items
            .iter()
            .zip(&f.visible)
            .filter_map(|(i, v)| match i {
                Item::Title(t) if *v => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(shown_titles, ["Streamer Mode"]);
    }

    #[test]
    fn username_style_counts_from_one() {
        let items = layout();
        let Some(Item::Widget(w)) = items
            .iter()
            .find(|i| matches!(i, Item::Widget(w) if w.label == "Username style"))
        else {
            panic!()
        };
        let super::super::view::Kind::Dropdown { set, get, .. } = &w.kind else {
            panic!()
        };
        let mut s = Settings::in_memory();
        assert!(matches!(get(&s), Selected::Index(2)));
        set(
            &mut s,
            DropdownArgs {
                value: "Username",
                index: Some(0),
            },
        );
        assert_eq!(
            s.get(&keys::USERNAME_DISPLAY_MODE),
            UsernameDisplayMode::Username
        );
    }
}
