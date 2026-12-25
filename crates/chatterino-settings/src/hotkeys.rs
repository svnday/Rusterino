//! Hotkeys: what keybindings run which actions, stored under `/hotkeys`
//! in `settings.json` like the C++ app.
//!
//! Ported from `controllers/hotkeys/HotkeyController.cpp` (load, save,
//! defaults, duplicates), `Hotkey.cpp`, `HotkeyCategory.hpp`,
//! `HotkeyHelpers.cpp` and `ActionNames.hpp`.
//!
//! Each hotkey is `/hotkeys/<name>` with `action`, `keySequence` (Qt's
//! portable text, e.g. `Ctrl+Shift+T`), `category` and `arguments`;
//! `/hotkeys/addedDefaults` lists the default hotkeys already added once,
//! so a default the user deleted doesn't come back.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::Settings;

const ROOT: &str = "/hotkeys";
const ADDED_DEFAULTS: &str = "/hotkeys/addedDefaults";

/// `HotkeyCategory`, in the C++ enum order (which sorts the list).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    PopupWindow,
    Split,
    SplitInput,
    Window,
}

impl Category {
    pub const ALL: [Category; 4] = [
        Category::PopupWindow,
        Category::Split,
        Category::SplitInput,
        Category::Window,
    ];

    /// `hotkeyCategoryName`: the name stored in the settings.
    pub fn name(self) -> &'static str {
        match self {
            Category::PopupWindow => "popupWindow",
            Category::Split => "split",
            Category::SplitInput => "splitInput",
            Category::Window => "window",
        }
    }

    /// `hotkeyCategoryDisplayName`.
    pub fn display_name(self) -> &'static str {
        match self {
            Category::PopupWindow => "Popup Windows",
            Category::Split => "Split",
            Category::SplitInput => "Split input box",
            Category::Window => "Window",
        }
    }

    /// `HotkeyController::hotkeyCategoryFromName`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }
}

/// One key press of a sequence: modifiers and Qt's key name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KeyCombo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    /// Qt's portable key name: `A`, `F5`, `Return`, `Esc`, `PgUp`, `+`.
    pub key: String,
}

impl KeyCombo {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        // The key itself can be `+` (`Ctrl++`).
        let (mods, key) = if text == "+" {
            ("", "+")
        } else if let Some(rest) = text.strip_suffix("++") {
            (rest, "+")
        } else {
            match text.rfind('+') {
                Some(i) => (&text[..i], &text[i + 1..]),
                None => ("", text),
            }
        };
        let mut combo = KeyCombo {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
            key: canonical_key(key.trim())?,
        };
        for m in mods.split('+').map(str::trim).filter(|m| !m.is_empty()) {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => combo.ctrl = true,
                "alt" => combo.alt = true,
                "shift" => combo.shift = true,
                "meta" | "win" => combo.meta = true,
                _ => return None,
            }
        }
        Some(combo)
    }

    /// Whether one key press can be both. The Shift that types a sign may
    /// be written down or not (`Ctrl++` and `Ctrl+Shift++`), and a key
    /// pressed with Shift goes by two names (`Shift+2` and `Shift+@`).
    pub fn same_press(&self, other: &Self) -> bool {
        let shift = |combo: &Self| combo.shift && !is_shifted_sign(&combo.key);
        (self.ctrl, self.alt, self.meta) == (other.ctrl, other.alt, other.meta)
            && if same_key(&self.key, &other.key) {
                shift(self) == shift(other)
            } else {
                self.shift && other.shift && shifted_name(&self.key) == Some(other.key.as_str())
            }
    }

    /// Whether Ctrl, Alt or Meta is held (`EditHotkeyDialog::afterEdit`).
    pub fn has_modifier(&self) -> bool {
        self.ctrl || self.alt || self.meta
    }
}

impl std::fmt::Display for KeyCombo {
    /// `QKeySequence::toString`: modifiers in Qt's order.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        if self.meta {
            f.write_str("Meta+")?;
        }
        f.write_str(&self.key)
    }
}

/// Whether `key` is a sign (`|`, `+`), not a letter, digit or named key.
pub fn is_sign(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| !c.is_alphanumeric()) && chars.next().is_none()
}

/// The signs Shift makes of a US keyboard's keys, as Windows and Qt know
/// keys without a layout of their own.
const SHIFTED: [(&str, &str); 21] = [
    ("1", "!"),
    ("2", "@"),
    ("3", "#"),
    ("4", "$"),
    ("5", "%"),
    ("6", "^"),
    ("7", "&"),
    ("8", "*"),
    ("9", "("),
    ("0", ")"),
    ("-", "_"),
    ("=", "+"),
    ("[", "{"),
    ("]", "}"),
    ("\\", "|"),
    (";", ":"),
    ("'", "\""),
    (",", "<"),
    (".", ">"),
    ("/", "?"),
    ("`", "~"),
];

fn is_shifted_sign(key: &str) -> bool {
    SHIFTED.iter().any(|(_, sign)| *sign == key)
}

/// The other name of a key that is pressed with Shift: hotkeys were saved
/// as `Ctrl+Shift+2` and as `Ctrl+Shift+@`.
pub fn shifted_name(key: &str) -> Option<&'static str> {
    SHIFTED.iter().find_map(|&(plain, sign)| {
        if key == plain {
            Some(sign)
        } else {
            (key == sign).then_some(plain)
        }
    })
}

/// Whether two key names mean one key, whatever the letter case.
pub fn same_key(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

/// The upper case of a key's letter, where that is one letter: `ß` stays.
pub fn upper_case(letter: char) -> char {
    let mut upper = letter.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(upper), None) => upper,
        _ => letter,
    }
}

/// Whether a hotkey can be on the key with this name. Shift, Ctrl and
/// the like only come with another key.
pub fn is_key(name: &str) -> bool {
    canonical_key(name).is_some()
}

/// The names egui has for Shift, Ctrl and the like. Up to 0.4.1 a hotkey
/// recorded in the egui renderer was saved with them in front
/// (`ShiftRight, Shift+|`).
const MODIFIER_KEYS: [&str; 8] = [
    "ShiftLeft",
    "ShiftRight",
    "ControlLeft",
    "ControlRight",
    "AltLeft",
    "AltRight",
    "SuperLeft",
    "SuperRight",
];

/// Whether `part` of a saved hotkey is only a Shift, Ctrl or the like,
/// held or not (`Shift+ControlLeft`).
fn only_modifiers(part: &str) -> bool {
    let key = part.rsplit('+').next().unwrap_or(part).trim();
    MODIFIER_KEYS.contains(&key)
}

/// Qt's key names (`QKeySequence` `keyname` table), case-insensitive, with
/// the aliases `QKeySequence::fromString` accepts.
fn canonical_key(key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let lower = key.to_ascii_lowercase();
    let named = match lower.as_str() {
        "esc" | "escape" => "Esc",
        "tab" => "Tab",
        "backtab" => "Backtab",
        "backspace" => "Backspace",
        "return" => "Return",
        "enter" => "Enter",
        "ins" | "insert" => "Ins",
        "del" | "delete" => "Del",
        "pause" => "Pause",
        "print" => "Print",
        "home" => "Home",
        "end" => "End",
        "left" => "Left",
        "up" => "Up",
        "right" => "Right",
        "down" => "Down",
        "pgup" | "pageup" => "PgUp",
        "pgdown" | "pagedown" => "PgDown",
        "space" => "Space",
        "menu" => "Menu",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_owned());
    }
    if let Some(n) = lower.strip_prefix('f')
        && let Ok(n) = n.parse::<u8>()
        && (1..=35).contains(&n)
    {
        return Some(format!("F{n}"));
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(upper_case(c).to_string()),
        _ => None,
    }
}

/// A `QKeySequence`: up to four key presses.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeySequence(pub Vec<KeyCombo>);

impl KeySequence {
    /// `QKeySequence(QString)` with portable text; unknown text gives an
    /// empty sequence, like Qt.
    pub fn parse(text: &str) -> Self {
        if text.trim().is_empty() {
            return Self::default();
        }
        let mut combos = Vec::new();
        for part in split_chords(text) {
            if only_modifiers(part) {
                continue;
            }
            match KeyCombo::parse(part) {
                Some(c) => combos.push(c),
                None => return Self::default(),
            }
        }
        combos.truncate(4);
        Self(combos)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `normalizeKeySequence`: the numpad Enter counts as Return. Qt also
    /// has a name of its own for Shift+Tab.
    pub fn normalized(mut self) -> Self {
        for combo in &mut self.0 {
            if combo.key == "Enter" {
                combo.key = "Return".to_owned();
            } else if combo.key == "Backtab" {
                combo.key = "Tab".to_owned();
                combo.shift = true;
            }
        }
        self
    }

    /// `QKeySequence::matches(seq) != NoMatch`: whether `self` (the search)
    /// is `other` or the start of it.
    pub fn matches(&self, other: &KeySequence) -> bool {
        let start = other.0.get(..self.0.len());
        !self.0.is_empty() && start.is_some_and(|start| same_presses(&self.0, start))
    }

    /// Whether the same key presses can be both.
    pub fn same_presses(&self, other: &KeySequence) -> bool {
        self.0.len() == other.0.len() && same_presses(&self.0, &other.0)
    }
}

fn same_presses(a: &[KeyCombo], b: &[KeyCombo]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.same_press(b))
}

/// Splits `Ctrl+K, Ctrl+C` into its key presses; a `,` key stays a key.
fn split_chords(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if *b == b',' && i > start && bytes[i - 1] != b'+' && bytes.get(i + 1) == Some(&b' ') {
            parts.push(&text[start..i]);
            start = i + 1;
        }
    }
    parts.push(&text[start..]);
    parts
}

impl std::fmt::Display for KeySequence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, combo) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{combo}")?;
        }
        Ok(())
    }
}

/// `Hotkey`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub category: Category,
    pub key_sequence: KeySequence,
    pub action: String,
    pub arguments: Vec<String>,
    pub name: String,
}

impl Hotkey {
    pub fn new(
        category: Category,
        key_sequence: &str,
        action: &str,
        arguments: &[&str],
        name: &str,
    ) -> Self {
        Self {
            category,
            key_sequence: KeySequence::parse(key_sequence),
            action: action.to_owned(),
            arguments: arguments.iter().map(|a| (*a).to_owned()).collect(),
            name: name.to_owned(),
        }
    }

    /// `Hotkey::validAction`: the action exists in its category.
    pub fn valid_action(&self) -> bool {
        find_action(self.category, &self.action).is_some()
    }
}

/// `ActionDefinition`.
#[derive(Debug)]
pub struct ActionDefinition {
    pub display_name: &'static str,
    pub argument_description: &'static str,
    pub min_count_arguments: u8,
    pub max_count_arguments: u8,
    /// Option name and the arguments it stands for.
    pub possible_arguments: &'static [(&'static str, &'static [&'static str])],
    pub arguments_prompt: &'static str,
    pub arguments_prompt_hover: &'static str,
}

const fn simple(display_name: &'static str) -> ActionDefinition {
    ActionDefinition {
        display_name,
        argument_description: "",
        min_count_arguments: 0,
        max_count_arguments: 0,
        possible_arguments: &[],
        arguments_prompt: "",
        arguments_prompt_hover: "",
    }
}

const fn with_args(
    display_name: &'static str,
    argument_description: &'static str,
    count: u8,
) -> ActionDefinition {
    ActionDefinition {
        display_name,
        argument_description,
        min_count_arguments: count,
        max_count_arguments: count,
        possible_arguments: &[],
        arguments_prompt: "",
        arguments_prompt_hover: "",
    }
}

#[allow(clippy::too_many_arguments)]
const fn picker(
    display_name: &'static str,
    argument_description: &'static str,
    min: u8,
    max: u8,
    possible_arguments: &'static [(&'static str, &'static [&'static str])],
    arguments_prompt: &'static str,
    arguments_prompt_hover: &'static str,
) -> ActionDefinition {
    ActionDefinition {
        display_name,
        argument_description,
        min_count_arguments: min,
        max_count_arguments: max,
        possible_arguments,
        arguments_prompt,
        arguments_prompt_hover,
    }
}

const ON_OFF_TOGGLE: &[(&str, &[&str])] = &[
    ("Toggle", &[]),
    ("Set to on", &["on"]),
    ("Set to off", &["off"]),
];
const WITH_OR_WITHOUT_SELECTION: &[(&str, &[&str])] =
    &[("No", &["withoutSelection"]), ("Yes", &["withSelection"])];
const UP_DOWN: &[(&str, &[&str])] = &[("Up", &["up"]), ("Down", &["down"])];

/// `actionNames`: each category's actions, sorted by id like the C++
/// `std::map` (the Add/Edit dialog lists them in this order).
pub fn actions(category: Category) -> &'static [(&'static str, ActionDefinition)] {
    match category {
        Category::PopupWindow => POPUP_ACTIONS,
        Category::Split => SPLIT_ACTIONS,
        Category::SplitInput => SPLIT_INPUT_ACTIONS,
        Category::Window => WINDOW_ACTIONS,
    }
}

/// `findHotkeyActionDefinition`.
pub fn find_action(category: Category, action: &str) -> Option<&'static ActionDefinition> {
    actions(category)
        .iter()
        .find(|(id, _)| *id == action)
        .map(|(_, d)| d)
}

static POPUP_ACTIONS: &[(&str, ActionDefinition)] = &[
    ("accept", simple("Confirmable popups: Confirm")),
    ("delete", simple("Close")),
    (
        "execModeratorAction",
        with_args(
            "Usercard: execute moderation action",
            "<ban, unban or number of the timeout button to use>",
            1,
        ),
    ),
    (
        "openTab",
        with_args(
            "Select Tab",
            "<next, previous, or index of tab to select>",
            1,
        ),
    ),
    ("pin", simple("Usercard, reply thread: pin window")),
    ("reject", simple("Confirmable popups: Cancel")),
    (
        "scrollPage",
        picker(
            "Scroll",
            "<direction: up or down>",
            1,
            1,
            UP_DOWN,
            "Direction:",
            "",
        ),
    ),
    ("search", simple("Focus search box")),
];

static SPLIT_ACTIONS: &[(&str, ActionDefinition)] = &[
    ("changeChannel", simple("Change channel")),
    (
        "changeMultichannelContext",
        picker(
            "Change multi channel context",
            "[{index} or next or prev. default: next]",
            1,
            1,
            &[
                ("Next", &["next"]),
                ("Previous", &["prev"]),
                ("1st channel", &["0"]),
                ("2nd channel", &["1"]),
                ("3rd channel", &["2"]),
                ("4th channel", &["3"]),
                ("5th channel", &["4"]),
                ("6th channel", &["5"]),
                ("7th channel", &["6"]),
                ("8th channel", &["7"]),
                ("9th channel", &["8"]),
                ("10th channel", &["9"]),
            ],
            "Action:",
            "Direction or index to change context to",
        ),
    ),
    ("clearMessages", simple("Clear messages")),
    ("createClip", simple("Create a clip")),
    ("debug", simple("Show debug popup")),
    ("delete", simple("Close")),
    (
        "focus",
        picker(
            "Focus neighbouring split",
            "<direction: up, down, left or right>",
            1,
            1,
            &[
                ("Up", &["up"]),
                ("Down", &["down"]),
                ("Left", &["left"]),
                ("Right", &["right"]),
            ],
            "Direction:",
            "Which direction to look for a split to focus?",
        ),
    ),
    ("openInBrowser", simple("Open channel in browser")),
    ("openInCustomPlayer", simple("Open stream in custom player")),
    ("openInStreamlink", simple("Open stream in streamlink")),
    ("openModView", simple("Open mod view in browser")),
    (
        "openPlayerInBrowser",
        simple("Open stream in browser player"),
    ),
    ("openSubscriptionPage", simple("Open subscription page")),
    ("openViewerList", simple("Open chatter list")),
    ("pickFilters", simple("Pick filters")),
    ("popupOverlay", simple("New overlay popup")),
    ("reconnect", simple("Reconnect to chat")),
    (
        "reloadEmotes",
        picker(
            "Reload emotes",
            "[type: channel or subscriber; default: all emotes]",
            0,
            1,
            &[
                ("All emotes", &[]),
                ("Channel emotes only", &["channel"]),
                ("Subscriber emotes only", &["subscriber"]),
            ],
            "Emote type:",
            "Which emotes should Chatterino reload",
        ),
    ),
    (
        "runCommand",
        with_args("Run a command", "<name of command>", 1),
    ),
    (
        "scrollPage",
        picker(
            "Scroll",
            "<up or down>",
            1,
            1,
            UP_DOWN,
            "Direction:",
            "Which direction do you want to see more messages",
        ),
    ),
    ("scrollToBottom", simple("Scroll to the bottom")),
    ("scrollToTop", simple("Scroll to the top")),
    (
        "setChannelNotification",
        picker(
            "Set channel live notification",
            "[on or off. default: toggle]",
            0,
            1,
            ON_OFF_TOGGLE,
            "New value:",
            "Should the channel live notification be enabled, disabled or toggled",
        ),
    ),
    (
        "setHighlightSounds",
        picker(
            "Set highlight sounds",
            "[on or off. default: toggle]",
            0,
            1,
            ON_OFF_TOGGLE,
            "New value:",
            "Should highlight sounds be enabled, disabled or toggled",
        ),
    ),
    (
        "setModerationMode",
        picker(
            "Set moderation mode",
            "[on or off. default: toggle]",
            0,
            1,
            ON_OFF_TOGGLE,
            "New value:",
            "Should the moderation mode be enabled, disabled or toggled",
        ),
    ),
    ("showGlobalSearch", simple("Search all channels")),
    ("showSearch", simple("Search current channel")),
    (
        "toggleOverlayInertia",
        picker(
            "Toggle overlay click-through",
            "<target popup: this or thisOrAll or all>",
            1,
            1,
            &[
                ("This", &["this"]),
                ("All", &["all"]),
                ("This or all", &["thisOrAll"]),
            ],
            "Target popup:",
            "",
        ),
    ),
];

static SPLIT_INPUT_ACTIONS: &[(&str, ActionDefinition)] = &[
    ("cancelReply", simple("Cancel reply")),
    ("clear", simple("Clear message")),
    (
        "copy",
        picker(
            "Copy",
            "<source of text: auto, split or splitInput>",
            1,
            1,
            &[
                ("Automatic", &["auto"]),
                ("Split", &["split"]),
                ("Split Input", &["splitInput"]),
            ],
            "Source of text:",
            "",
        ),
    ),
    (
        "cursorToEnd",
        picker(
            "To end of message",
            "<selection mode: withSelection or withoutSelection>",
            1,
            1,
            WITH_OR_WITHOUT_SELECTION,
            "Select text from cursor to end:",
            "",
        ),
    ),
    (
        "cursorToStart",
        picker(
            "To start of message",
            "<selection mode: withSelection or withoutSelection>",
            1,
            1,
            WITH_OR_WITHOUT_SELECTION,
            "Select text from cursor to start:",
            "",
        ),
    ),
    (
        "incremental-search-history",
        picker(
            "Incrementally search through the input history",
            "<forward/backward> <loop/noloop>",
            2,
            2,
            &[
                ("Backward (looping)", &["backward", "loop"]),
                ("Backward (no looping)", &["backward", "noloop"]),
                ("Forward (looping)", &["forward", "loop"]),
                ("Forward (no looping)", &["forward", "noloop"]),
            ],
            "Direction:",
            "",
        ),
    ),
    ("nextMessage", simple("Choose next sent message")),
    ("openEmotesPopup", simple("Open emotes list")),
    ("paste", simple("Paste")),
    ("previousMessage", simple("Choose previously sent message")),
    ("redo", simple("Redo")),
    ("selectAll", simple("Select all")),
    (
        "selectReplyTarget",
        picker(
            "Select message to reply to",
            "<direction: older or newer>",
            1,
            1,
            &[("Older", &["older"]), ("Newer", &["newer"])],
            "Direction:",
            "Which direction to select a message from?",
        ),
    ),
    ("selectWord", simple("Select word")),
    (
        "sendMessage",
        picker(
            "Send message",
            "[keepInput to not clear the text after sending]",
            0,
            1,
            &[
                ("Default behavior", &[]),
                ("Keep message in input after sending it", &["keepInput"]),
            ],
            "Behavior:",
            "",
        ),
    ),
    ("undo", simple("Undo")),
];

// The C++ debug-build-only `add*Message` actions are left out, as in a
// release build.
static WINDOW_ACTIONS: &[(&str, ActionDefinition)] = &[
    (
        "moveTab",
        with_args(
            "Move tab",
            "<where to move the tab: next, previous, or new index of tab>",
            1,
        ),
    ),
    ("newSplit", simple("Create a new split")),
    ("newTab", simple("Create a new tab")),
    ("openAccountSelector", simple("Open account selector")),
    ("openFollowedChannels", simple("Open Following window")),
    ("openQuickSwitcher", simple("Open the quick switcher")),
    ("openSettings", simple("Open settings")),
    (
        "openTab",
        with_args(
            "Select tab",
            "<which tab to select: last, next, previous, nextInGroup, previousInGroup, or index>",
            1,
        ),
    ),
    (
        "popup",
        picker(
            "New popup",
            "<split or window>",
            1,
            1,
            &[("Focused Split", &["split"]), ("Entire Tab", &["window"])],
            "Include:",
            "What should be included in the new popup",
        ),
    ),
    ("quit", simple("Quit Chatterino")),
    ("removeTab", simple("Remove current tab")),
    ("reopenSplit", simple("Reopen closed split")),
    (
        "selectTabHistoryBack",
        simple("Select previous tab from visit history"),
    ),
    (
        "selectTabHistoryForward",
        simple("Select next tab from visit history"),
    ),
    (
        "setStreamerMode",
        picker(
            "Set streamer mode",
            "[on, off, toggle, or auto. default: toggle]",
            0,
            1,
            &[
                ("Toggle on/off", &[]),
                ("Set to on", &["on"]),
                ("Set to off", &["off"]),
                ("Set to automatic", &["auto"]),
            ],
            "New value:",
            "Should streamer mode be enabled, disabled, toggled (on/off) or set to auto",
        ),
    ),
    (
        "setTabVisibility",
        picker(
            "Set tab visibility",
            "[on, off, toggle, or liveOnly. default: toggle]",
            0,
            1,
            &[
                ("Toggle", &[]),
                ("Show all tabs", &["on"]),
                ("Hide all tabs", &["off"]),
                ("Only show live tabs", &["liveOnly"]),
            ],
            "New value:",
            "Should the tabs be enabled, disabled, toggled, or live-only.",
        ),
    ),
    ("toggleLocalR9K", simple("Toggle local unique chat (R9K)")),
    (
        "zoom",
        picker(
            "Zoom in/out",
            "Argument:",
            1,
            1,
            &[
                ("Zoom in", &["in"]),
                ("Zoom out", &["out"]),
                ("Reset zoom", &["reset"]),
            ],
            "Option:",
            "",
        ),
    ),
];

/// `parseHotkeyArguments`: one argument per line, trimmed.
pub fn parse_arguments(text: &str) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n').map(|a| a.trim().to_owned()).collect()
}

/// `HotkeyController::addDefaults`, Windows build (`Q_OS_MACOS` parts left
/// out, `QKeySequence::ZoomIn/ZoomOut` are `Ctrl++` / `Ctrl+-`).
pub fn defaults() -> Vec<Hotkey> {
    use Category::*;
    let mut out = Vec::new();
    let mut add = |c, seq: &str, action: &str, args: &[&str], name: &str| {
        out.push(Hotkey::new(c, seq, action, args, name));
    };

    // popup window
    add(PopupWindow, "Escape", "delete", &[], "close popup window");
    for i in 0..8 {
        let index = i.to_string();
        add(
            PopupWindow,
            &format!("Ctrl+{}", i + 1),
            "openTab",
            &[&index],
            &format!("popup select tab #{}", i + 1),
        );
    }
    add(
        PopupWindow,
        "Ctrl+9",
        "openTab",
        &["last"],
        "popup select last tab",
    );
    add(
        PopupWindow,
        "Ctrl+Tab",
        "openTab",
        &["next"],
        "popup select next tab",
    );
    add(
        PopupWindow,
        "Ctrl+Shift+Tab",
        "openTab",
        &["previous"],
        "popup select previous tab",
    );
    add(
        PopupWindow,
        "PgUp",
        "scrollPage",
        &["up"],
        "popup scroll up",
    );
    add(
        PopupWindow,
        "PgDown",
        "scrollPage",
        &["down"],
        "popup scroll down",
    );
    add(PopupWindow, "Return", "accept", &[], "popup accept");
    add(PopupWindow, "Escape", "reject", &[], "popup reject");
    add(
        PopupWindow,
        "Ctrl+F",
        "search",
        &[],
        "popup focus search box",
    );

    // split
    add(Split, "Ctrl+W", "delete", &[], "delete");
    add(Split, "Ctrl+R", "changeChannel", &[], "change channel");
    add(Split, "Ctrl+F", "showSearch", &[], "show search");
    add(
        Split,
        "Ctrl+Shift+F",
        "showGlobalSearch",
        &[],
        "show global search",
    );
    add(Split, "Ctrl+F5", "reconnect", &[], "reconnect");
    add(Split, "F5", "reloadEmotes", &[], "reload emotes");
    add(Split, "Alt+x", "createClip", &[], "create clip");
    add(Split, "Alt+left", "focus", &["left"], "focus left");
    add(Split, "Alt+down", "focus", &["down"], "focus down");
    add(Split, "Alt+up", "focus", &["up"], "focus up");
    add(Split, "Alt+right", "focus", &["right"], "focus right");
    add(Split, "PgUp", "scrollPage", &["up"], "scroll page up");
    add(Split, "PgDown", "scrollPage", &["down"], "scroll page down");
    add(Split, "Ctrl+End", "scrollToBottom", &[], "scroll to bottom");
    add(Split, "Ctrl+Home", "scrollToTop", &[], "scroll to top");
    add(Split, "F10", "debug", &[], "open debug popup");
    add(Split, "Ctrl+Alt+N", "popupOverlay", &[], "open overlay");
    add(
        Split,
        "Ctrl+Shift+U",
        "toggleOverlayInertia",
        &["all"],
        "toggle overlay click-through",
    );
    add(
        Split,
        "Ctrl+F6",
        "changeMultichannelContext",
        &["next"],
        "select next multi channel context",
    );

    // split input
    add(SplitInput, "Escape", "cancelReply", &[], "cancel reply");
    add(SplitInput, "Ctrl+E", "openEmotesPopup", &[], "emote picker");
    add(SplitInput, "Return", "sendMessage", &[], "send message");
    add(
        SplitInput,
        "Ctrl+Return",
        "sendMessage",
        &["keepInput"],
        "send message and keep text",
    );
    add(
        SplitInput,
        "Shift+Return",
        "sendMessage",
        &[],
        "send message",
    );
    add(
        SplitInput,
        "Ctrl+Shift+Return",
        "sendMessage",
        &["keepInput"],
        "send message and keep text",
    );
    add(
        SplitInput,
        "Home",
        "cursorToStart",
        &["withoutSelection"],
        "go to start of input",
    );
    add(
        SplitInput,
        "End",
        "cursorToEnd",
        &["withoutSelection"],
        "go to end of input",
    );
    add(
        SplitInput,
        "Shift+Home",
        "cursorToStart",
        &["withSelection"],
        "go to start of input with selection",
    );
    add(
        SplitInput,
        "Shift+End",
        "cursorToEnd",
        &["withSelection"],
        "go to end of input with selection",
    );
    add(SplitInput, "Up", "previousMessage", &[], "previous message");
    add(SplitInput, "Down", "nextMessage", &[], "next message");
    add(
        SplitInput,
        "Ctrl+Up",
        "selectReplyTarget",
        &["older"],
        "select older reply target",
    );
    add(
        SplitInput,
        "Ctrl+Down",
        "selectReplyTarget",
        &["newer"],
        "select newer reply target",
    );

    // window
    add(Window, "Ctrl+P", "openSettings", &[], "open settings");
    add(Window, "Ctrl+T", "newSplit", &[], "new split");
    for i in 0..8 {
        let index = i.to_string();
        add(
            Window,
            &format!("Ctrl+{}", i + 1),
            "openTab",
            &[&index],
            &format!("select tab #{}", i + 1),
        );
    }
    add(Window, "Ctrl+9", "openTab", &["last"], "select last tab");
    add(Window, "Ctrl+Tab", "openTab", &["next"], "select next tab");
    add(
        Window,
        "Ctrl+Shift+Tab",
        "openTab",
        &["previous"],
        "select previous tab",
    );
    add(
        Window,
        "Ctrl+PgDown",
        "openTab",
        &["nextInGroup"],
        "select next tab in group",
    );
    add(
        Window,
        "Ctrl+PgUp",
        "openTab",
        &["previousInGroup"],
        "select previous tab in group",
    );
    add(Window, "Ctrl+N", "popup", &["split"], "new popup window");
    add(
        Window,
        "Ctrl+Shift+N",
        "popup",
        &["window"],
        "new popup window from tab",
    );
    add(Window, "Ctrl++", "zoom", &["in"], "zoom in");
    add(Window, "Ctrl+-", "zoom", &["out"], "zoom out");
    add(Window, "CTRL+0", "zoom", &["reset"], "zoom reset");
    add(Window, "Ctrl+Shift+T", "newTab", &[], "new tab");
    add(Window, "Ctrl+Shift+W", "removeTab", &[], "remove tab");
    add(Window, "Ctrl+G", "reopenSplit", &[], "reopen split");
    add(Window, "Ctrl+H", "toggleLocalR9K", &[], "toggle local r9k");
    add(
        Window,
        "Ctrl+K",
        "openQuickSwitcher",
        &[],
        "open quick switcher",
    );
    add(
        Window,
        "Ctrl+U",
        "setTabVisibility",
        &["toggle"],
        "toggle tab visibility",
    );
    out
}

/// `HotkeyController`: the hotkey list, kept sorted by category then name
/// (`hotkeySortCompare_`).
#[derive(Clone, Debug, Default)]
pub struct Hotkeys {
    hotkeys: Vec<Hotkey>,
    removed_or_deprecated: BTreeSet<String>,
}

impl Hotkeys {
    /// `HotkeyController()`: `loadHotkeys` then `clearRemovedDefaults`.
    /// Writes new defaults back into the settings, like the C++.
    pub fn load(settings: &mut Settings) -> Self {
        let mut this = Self::default();
        this.load_hotkeys(settings);
        this.clear_removed_defaults();
        this
    }

    pub fn all(&self) -> &[Hotkey] {
        &self.hotkeys
    }

    /// `removedOrDeprecatedHotkeys`: names of hotkeys using removed actions.
    pub fn removed_or_deprecated(&self) -> &BTreeSet<String> {
        &self.removed_or_deprecated
    }

    /// `SortedSignalVector::append`: inserts in sort order, returns the
    /// index.
    pub fn append(&mut self, hotkey: Hotkey) -> usize {
        let index = self
            .hotkeys
            .partition_point(|h| (h.category, &h.name) <= (hotkey.category, &hotkey.name));
        self.hotkeys.insert(index, hotkey);
        index
    }

    pub fn remove_at(&mut self, index: usize) {
        if index < self.hotkeys.len() {
            self.hotkeys.remove(index);
        }
    }

    /// `getHotkeyByName`.
    pub fn by_name(&self, name: &str) -> Option<&Hotkey> {
        self.hotkeys.iter().find(|h| h.name == name)
    }

    /// `replaceHotkey`.
    pub fn replace(&mut self, old_name: &str, hotkey: Hotkey) -> usize {
        if let Some(i) = self.hotkeys.iter().position(|h| h.name == old_name) {
            self.hotkeys.remove(i);
        }
        self.append(hotkey)
    }

    /// `isDuplicate`: another hotkey in the category has the same keys.
    pub fn is_duplicate(&self, hotkey: &Hotkey, ignore_named: &str) -> bool {
        self.hotkeys.iter().any(|h| {
            h.name != ignore_named
                && h.name != hotkey.name
                && h.category == hotkey.category
                && h.key_sequence.same_presses(&hotkey.key_sequence)
        })
    }

    /// `findLike`: the first hotkey for an action (and arguments, if given).
    pub fn find_like(
        &self,
        category: Category,
        action: &str,
        arguments: Option<&[&str]>,
    ) -> Option<&Hotkey> {
        self.hotkeys.iter().find(|h| {
            h.category == category
                && h.action == action
                && arguments.is_none_or(|args| h.arguments.iter().eq(args.iter()))
        })
    }

    /// `getDisplaySequence`.
    pub fn display_sequence(
        &self,
        category: Category,
        action: &str,
        arguments: Option<&[&str]>,
    ) -> KeySequence {
        self.find_like(category, action, arguments)
            .map(|h| h.key_sequence.clone())
            .unwrap_or_default()
    }

    fn load_hotkeys(&mut self, settings: &mut Settings) {
        let mut added: BTreeSet<String> = settings
            .get_serde::<Vec<String>>(ADDED_DEFAULTS)
            .into_iter()
            .collect();
        let from_settings = added.len();
        let keys = settings.object_keys(ROOT);
        self.add_defaults(&mut added);
        let combined = added.len();
        settings.set_serde(ADDED_DEFAULTS, &added.iter().collect::<Vec<_>>());

        for key in keys {
            if key == "addedDefaults" {
                continue;
            }
            let Some(section) = settings
                .get_raw(ROOT)
                .and_then(Value::as_object)
                .and_then(|o| o.get(&key))
                .and_then(Value::as_object)
            else {
                continue;
            };
            let text = |field: &str| {
                section
                    .get(field)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let (category, key_sequence, action) =
                (text("category"), text("keySequence"), text("action"));
            if category.is_empty() || key_sequence.is_empty() || action.is_empty() {
                continue;
            }
            let Some(category) = Category::from_name(&category) else {
                continue;
            };
            let arguments = section
                .get("arguments")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            self.append(Hotkey {
                category,
                key_sequence: KeySequence::parse(&key_sequence),
                action,
                arguments,
                name: key,
            });
        }

        if from_settings != combined {
            // A default the user hasn't seen yet was added.
            self.save(settings);
        }
    }

    fn add_defaults(&mut self, added: &mut BTreeSet<String>) {
        for hotkey in defaults() {
            // `tryAddDefault`
            if added.insert(hotkey.name.clone()) {
                self.append(hotkey);
            }
        }
    }

    /// `saveHotkeys`: rewrites `/hotkeys` from the list.
    pub fn save(&self, settings: &mut Settings) {
        let added = settings
            .get_raw(ADDED_DEFAULTS)
            .cloned()
            .unwrap_or_else(|| json!([]));
        let mut root = Map::new();
        root.insert("addedDefaults".to_owned(), added);
        for hotkey in &self.hotkeys {
            root.insert(
                hotkey.name.clone(),
                json!({
                    "action": hotkey.action,
                    "keySequence": hotkey.key_sequence.to_string(),
                    "category": hotkey.category.name(),
                    "arguments": hotkey.arguments,
                }),
            );
        }
        settings.set_raw(ROOT, Value::Object(root));
    }

    /// `resetToDefaults`: forgets the added defaults and every hotkey,
    /// then loads again, which adds all defaults.
    pub fn reset_to_defaults(&mut self, settings: &mut Settings) {
        settings.set_serde(ADDED_DEFAULTS, &Vec::<String>::new());
        self.hotkeys.clear();
        self.save(settings);
        self.load_hotkeys(settings);
    }

    /// `clearRemovedDefaults`.
    fn clear_removed_defaults(&mut self) {
        // The "toggleLiveOnly" argument was removed 2024-08-04.
        let removed = Hotkey::new(
            Category::Window,
            "Ctrl+Shift+L",
            "setTabVisibility",
            &["toggleLiveOnly"],
            "toggle live tabs only",
        );
        if let Some(i) = self.hotkeys.iter().position(|h| *h == removed) {
            self.hotkeys.remove(i);
        }
        self.warn_for_removed(Category::Window, "setTabVisibility", &["toggleLiveOnly"]);
        self.warn_for_removed(Category::Window, "selectTabHistory", &["previous"]);
        self.warn_for_removed(Category::Window, "selectTabHistory", &["next"]);
    }

    /// `warnForRemovedHotkeyActions`.
    fn warn_for_removed(&mut self, category: Category, action: &str, args: &[&str]) {
        for h in &self.hotkeys {
            if h.category == category && h.action == action && h.arguments.iter().eq(args.iter()) {
                self.removed_or_deprecated.insert(h.name.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_sequences_round_trip_like_qt() {
        assert_eq!(KeySequence::parse("Alt+x").to_string(), "Alt+X");
        assert_eq!(KeySequence::parse("CTRL+0").to_string(), "Ctrl+0");
        assert_eq!(KeySequence::parse("Escape").to_string(), "Esc");
        assert_eq!(KeySequence::parse("Alt+left").to_string(), "Alt+Left");
        assert_eq!(KeySequence::parse("Ctrl++").to_string(), "Ctrl++");
        assert_eq!(
            KeySequence::parse("Shift+Ctrl+T").to_string(),
            "Ctrl+Shift+T"
        );
        assert_eq!(
            KeySequence::parse("Ctrl+K, Ctrl+C").to_string(),
            "Ctrl+K, Ctrl+C"
        );
        assert_eq!(KeySequence::parse("Ctrl+,").to_string(), "Ctrl+,");
        assert!(KeySequence::parse("Ctrl+Nonsense").is_empty());
        assert_eq!(KeySequence::parse("Shift+|").to_string(), "Shift+|");
        assert_eq!(
            KeySequence::parse("Ctrl+Shift++").to_string(),
            "Ctrl+Shift++"
        );
        // Saved by the egui renderer up to 0.4.1 (issue 229).
        assert_eq!(
            KeySequence::parse("ShiftRight, Shift+|").to_string(),
            "Shift+|"
        );
        assert_eq!(
            KeySequence::parse("Ctrl+ControlLeft, Ctrl+Shift+ShiftLeft, Ctrl+Shift+T").to_string(),
            "Ctrl+Shift+T"
        );
        assert_eq!(
            KeySequence::parse("Ctrl+Enter").normalized(),
            KeySequence::parse("Ctrl+Return")
        );
    }

    #[test]
    fn search_matches_prefix_only() {
        let query = KeySequence::parse("Ctrl+F");
        assert!(query.matches(&KeySequence::parse("Ctrl+F")));
        assert!(!query.matches(&KeySequence::parse("Ctrl+Shift+F")));
        assert!(!query.matches(&KeySequence::parse("Ctrl+F5")));
        assert!(query.matches(&KeySequence::parse("Ctrl+F, Ctrl+G")));
        assert!(!KeySequence::parse("Ctrl+F, Ctrl+G").matches(&query));
        // One press of the same key, whether or not it takes Shift.
        let plus = KeySequence::parse("Ctrl+Shift++");
        assert!(plus.matches(&KeySequence::parse("Ctrl++")));
        assert!(KeySequence::parse("Ctrl++").same_presses(&plus));
        assert!(!KeySequence::parse("Ctrl+T").same_presses(&KeySequence::parse("Ctrl+Shift+T")));
    }

    #[test]
    fn defaults_are_added_once_and_saved_in_cpp_format() {
        let mut settings = Settings::in_memory();
        let hotkeys = Hotkeys::load(&mut settings);
        // "send message" and "send message and keep text" are listed twice;
        // `tryAddDefault` keeps the first of each name.
        let unique: BTreeSet<String> = defaults().into_iter().map(|h| h.name).collect();
        assert_eq!(hotkeys.all().len(), unique.len());
        assert_eq!(
            hotkeys
                .by_name("send message")
                .unwrap()
                .key_sequence
                .to_string(),
            "Return"
        );
        // Sorted by category, then name.
        assert_eq!(hotkeys.all()[0].name, "close popup window");
        assert_eq!(hotkeys.all().last().unwrap().name, "zoom reset");
        let saved = settings.get_raw("/hotkeys").unwrap();
        assert_eq!(
            saved["new tab"],
            json!({"action": "newTab", "keySequence": "Ctrl+Shift+T",
                   "category": "window", "arguments": []})
        );
        assert_eq!(saved["zoom in"]["keySequence"], "Ctrl++");

        // A deleted default stays deleted.
        let mut hotkeys = hotkeys;
        let i = hotkeys
            .all()
            .iter()
            .position(|h| h.name == "new tab")
            .unwrap();
        hotkeys.remove_at(i);
        hotkeys.save(&mut settings);
        let again = Hotkeys::load(&mut settings);
        assert!(again.by_name("new tab").is_none());
        assert_eq!(again.all().len(), unique.len() - 1);

        // Reset brings it back.
        let mut again = again;
        again.reset_to_defaults(&mut settings);
        assert!(again.by_name("new tab").is_some());
    }

    #[test]
    fn loads_cpp_hotkeys_and_flags_removed_actions() {
        let mut settings = Settings::in_memory();
        let added: Vec<String> = defaults().into_iter().map(|h| h.name).collect();
        settings.set_serde(ADDED_DEFAULTS, &added);
        settings.set_raw(
            "/hotkeys/my live",
            json!({"action": "setTabVisibility", "keySequence": "Ctrl+Shift+L",
                   "category": "window", "arguments": ["toggleLiveOnly"]}),
        );
        settings.set_raw(
            "/hotkeys/toggle live tabs only",
            json!({"action": "setTabVisibility", "keySequence": "Ctrl+Shift+L",
                   "category": "window", "arguments": ["toggleLiveOnly"]}),
        );
        settings.set_raw(
            "/hotkeys/broken",
            json!({"action": "", "keySequence": "Ctrl+B", "category": "window"}),
        );
        let hotkeys = Hotkeys::load(&mut settings);
        assert_eq!(hotkeys.all().len(), 1);
        assert!(hotkeys.by_name("toggle live tabs only").is_none());
        assert!(hotkeys.removed_or_deprecated().contains("my live"));
    }

    #[test]
    fn duplicates_and_arguments() {
        let mut settings = Settings::in_memory();
        let hotkeys = Hotkeys::load(&mut settings);
        let dup = Hotkey::new(Category::Window, "Ctrl+T", "newTab", &[], "x");
        assert!(hotkeys.is_duplicate(&dup, ""));
        assert!(!hotkeys.is_duplicate(&dup, "new split"));
        let other = Hotkey::new(Category::Split, "Ctrl+T", "newTab", &[], "x");
        assert!(!hotkeys.is_duplicate(&other, ""));
        assert_eq!(parse_arguments("  a \n b\n"), ["a", "b"]);
        assert!(parse_arguments("  ").is_empty());
        assert!(dup.valid_action());
        assert!(!Hotkey::new(Category::Split, "A", "newTab", &[], "y").valid_action());
        assert_eq!(
            hotkeys
                .display_sequence(Category::Window, "zoom", Some(&["reset"]))
                .to_string(),
            "Ctrl+0"
        );
    }

    #[test]
    fn action_tables_are_sorted_like_std_map() {
        for c in Category::ALL {
            let ids: Vec<_> = actions(c).iter().map(|(id, _)| *id).collect();
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            assert_eq!(ids, sorted, "{c:?}");
        }
    }
}
