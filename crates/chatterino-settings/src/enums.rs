//! Enums held by settings, with the same stored values as C++.
//!
//! `EnumSetting<E>` in C++ stores the enum's integer value;
//! `EnumStringSetting<E>` stores its magic_enum name in lower case and reads
//! it back case-insensitively, falling back to the default.

use serde_json::Value;

use crate::value::SettingValue;

/// An enum stored as its integer value (`EnumSetting`). Unknown integers
/// are kept as `Other` so a value written by a newer C++ build survives.
macro_rules! int_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $value:expr),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn to_int(self) -> i32 {
                match self { $(Self::$variant => $value),+ }
            }

            pub fn from_int(value: i32) -> Option<Self> {
                match value { $(v if v == $value => Some(Self::$variant),)+ _ => None }
            }
        }

        impl SettingValue for $name {
            fn from_json(value: &Value) -> Option<Self> {
                i32::from_json(value).and_then(Self::from_int)
            }
            fn to_json(&self) -> Value {
                Value::from(self.to_int())
            }
        }
    };
}

/// An enum stored as its lower-case name (`EnumStringSetting`).
macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $value:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The magic_enum name, as shown in combo boxes.
            pub fn name(self) -> &'static str {
                match self { $(Self::$variant => $value),+ }
            }

            pub fn from_name(name: &str) -> Option<Self> {
                $(if name.eq_ignore_ascii_case($value) { return Some(Self::$variant); })+
                None
            }
        }

        impl SettingValue for $name {
            fn from_json(value: &Value) -> Option<Self> {
                value.as_str().and_then(Self::from_name)
            }
            fn to_json(&self) -> Value {
                Value::String(self.name().to_lowercase())
            }
        }
    };
}

int_enum! {
    /// `common/enums/MessageOverflow.hpp`
    MessageOverflow { Highlight = 0, Prevent = 1, Allow = 2 }
}

int_enum! {
    /// `common/enums/UsernameDisplayMode.hpp`
    UsernameDisplayMode { Username = 1, LocalizedName = 2, UsernameAndLocalizedName = 3 }
}

int_enum! {
    /// `common/LastMessageLineStyle.hpp` (values of `Qt::BrushStyle`).
    LastMessageLineStyle { Solid = 1, Dotted = 10 }
}

int_enum! {
    /// `widgets/NotebookEnums.hpp`
    NotebookTabLocation { Top = 0, Left = 1, Right = 2, Bottom = 3 }
}

int_enum! {
    /// `widgets/NotebookEnums.hpp`
    NotebookTabVisibility { AllTabs = 0, LiveOnly = 1 }
}

int_enum! {
    /// `UsernameRightClickBehavior` in `singletons/Settings.hpp`.
    UsernameRightClickBehavior { Reply = 0, Mention = 1, Ignore = 2 }
}

int_enum! {
    /// The `Qt::KeyboardModifier` values the settings use.
    KeyboardModifier {
        None = 0,
        Shift = 0x0200_0000,
        Control = 0x0400_0000,
        Alt = 0x0800_0000,
        Meta = 0x1000_0000,
    }
}

int_enum! {
    /// `common/StreamerModeSetting.hpp`
    StreamerModeSetting { Disabled = 0, Enabled = 1, DetectStreamingSoftware = 2 }
}

impl StreamerModeSetting {
    /// `qmagicenumDisplayName`.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Enabled => "Enabled",
            Self::DetectStreamingSoftware => "Automatic (Detect streaming software)",
        }
    }
}

int_enum! {
    /// `common/ThumbnailPreviewMode.hpp`
    ThumbnailPreviewMode { DontShow = 0, AlwaysShow = 1, ShowOnShift = 2 }
}

int_enum! {
    /// `common/TimeoutStackStyle.hpp` (stored through an `IntSetting`).
    TimeoutStackStyle { StackHard = 0, DontStackBeyondUserMessage = 1, DontStack = 2 }
}

int_enum! {
    /// `ToastReaction` in `singletons/Toasts.hpp` (stored through an
    /// `IntSetting`).
    ToastReaction {
        OpenInBrowser = 0,
        OpenInPlayer = 1,
        OpenInStreamlink = 2,
        DontOpen = 3,
        OpenInCustomPlayer = 4,
    }
}

string_enum! {
    /// `TabStyle` in `singletons/Settings.hpp`.
    TabStyle { Normal = "Normal", Compact = "Compact" }
}

string_enum! {
    /// What a tab group's tab shows next to its name (a Rust addition).
    TabGroupLabel { Total = "Total", Live = "Live", LiveOfTotal = "LiveOfTotal" }
}

impl TabGroupLabel {
    /// The group's tab text: its name and counts, then the selected
    /// member's title when it holds the selected tab.
    pub fn format(self, name: &str, selected: Option<&str>, total: usize, live: usize) -> String {
        let counts = match self {
            Self::Total => format!(" ({total})"),
            Self::Live if live > 0 => format!(" · {live} live"),
            Self::Live => String::new(),
            Self::LiveOfTotal => format!(" ({live}/{total} live)"),
        };
        match selected {
            Some(title) => format!("{name}{counts}: {title} ▾"),
            None => format!("{name}{counts} ▾"),
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Total => "Total channels",
            Self::Live => "Live count",
            Self::LiveOfTotal => "Live of total",
        }
    }
}

string_enum! {
    /// `EmoteTooltipScale` in `singletons/Settings.hpp`.
    EmoteTooltipScale { Small = "Small", Medium = "Medium", Large = "Large", Huge = "Huge" }
}

string_enum! {
    /// `providers/emoji/EmojiStyle.hpp`
    EmojiStyle { Twitter = "Twitter", Facebook = "Facebook", Apple = "Apple", Google = "Google" }
}

string_enum! {
    /// `ShowModerationState` in `singletons/Settings.hpp`.
    ShowModerationState { Always = "Always", Never = "Never" }
}

string_enum! {
    /// chatterino7 `TwitchReadConnectionMode`; `AnonymousParallel` is
    /// customized to "Anonymous (parallel)" in `Settings.hpp`.
    TwitchReadConnectionMode {
        Authenticated = "Authenticated",
        Anonymous = "Anonymous",
        AnonymousParallel = "Anonymous (parallel)",
    }
}

string_enum! {
    /// `ChatSendProtocol` in `singletons/Settings.hpp`.
    ChatSendProtocol { Default = "Default", Irc = "IRC", Helix = "Helix" }
}

string_enum! {
    /// `StreamLinkPreferredQuality`; `AudioOnly` is customized to
    /// "Audio only" at the bottom of `Settings.hpp`.
    StreamLinkPreferredQuality {
        Choose = "Choose",
        Source = "Source",
        High = "High",
        Medium = "Medium",
        Low = "Low",
        AudioOnly = "Audio only",
    }
}

string_enum! {
    /// `controllers/sound/ISoundController.hpp`
    SoundBackend { Miniaudio = "Miniaudio", Null = "Null" }
}

string_enum! {
    /// Which UI toolkit draws the app (a Rust addition). Read once at
    /// startup, so a change needs a restart. GPUI is the default; egui is
    /// kept as the "legacy" option. The names are what gets stored, so they
    /// stay as earlier versions wrote them.
    Renderer { Egui = "egui", Gpui = "GPUI (experimental)" }
}

string_enum! {
    /// `BrowserManifestFormat` in `singletons/NativeMessaging.hpp`.
    BrowserManifestFormat { Chrome = "Chrome", Firefox = "Firefox" }
}
