//! Highlights: which messages get a background color, a sound, a taskbar
//! alert, or a copy in the `/mentions` channel.
//!
//! Ported from `src/controllers/highlights/` (`HighlightController.cpp`,
//! `HighlightResult.cpp`, `HighlightBlacklistUser.hpp`, `Sounds.cpp` and
//! every type in `types/`). The JSON format is the C++ one, so a list
//! saved under `/highlighting/highlights2` and `/highlighting/blacklist`
//! in Chatterino's `settings.json` loads as is.

use std::fmt;

use chatterino_twitch::Badge;
use fancy_regex::{Regex, RegexBuilder};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// A color with alpha, as Qt's `QColor` stores it for highlights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Parses a color the way `QColor(QString)` does for the forms
    /// Chatterino writes: `#RGB`, `#RRGGBB`, `#AARRGGBB` and
    /// `transparent`. Anything else is an invalid color.
    pub fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("transparent") {
            return Some(Self::new(0, 0, 0, 0));
        }
        let hex = s.strip_prefix('#')?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        match hex.len() {
            3 => {
                let n = |i: usize| u8::from_str_radix(&hex[i..=i], 16).ok().map(|v| v * 17);
                Some(Self::new(n(0)?, n(1)?, n(2)?, 255))
            }
            6 => Some(Self::new(byte(0)?, byte(2)?, byte(4)?, 255)),
            8 => Some(Self::new(byte(2)?, byte(4)?, byte(6)?, byte(0)?)),
            _ => None,
        }
    }

    /// `QColor::name(QColor::HexArgb)`: `#aarrggbb`.
    pub fn to_hex_argb(self) -> String {
        format!("#{:02x}{:02x}{:02x}{:02x}", self.a, self.r, self.g, self.b)
    }
}

/// A built-in sound (`highlights::defaultSounds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultSound {
    pub id: &'static str,
    pub display_name: &'static str,
    /// File name under `resources/sounds/`.
    pub file: &'static str,
}

pub const DEFAULT_SOUNDS: [DefaultSound; 4] = [
    DefaultSound {
        id: "001-ping2",
        display_name: "Chatterino default",
        file: "ping2.wav",
    },
    DefaultSound {
        id: "002-sadiquecat-c4-harmonic",
        display_name: "Sadiquecat C4 Harmonic",
        file: "sadiquecat-c4-harmonic.wav",
    },
    DefaultSound {
        id: "003-cat-fox_alex-fx-jump-3",
        display_name: "CAT-FOX_Alex FX-Jump 3",
        file: "cat-fox_alex-8bit-fx-jump-3.wav",
    },
    DefaultSound {
        id: "004-yfjesse-notification",
        display_name: "yfjesse Notification",
        file: "yfjesse-notification.wav",
    },
];

/// `resolveDefaultSound`.
pub fn resolve_default_sound(id: &str) -> Option<&'static DefaultSound> {
    DEFAULT_SOUNDS.iter().find(|s| s.id == id)
}

/// What a matched highlight wants played.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sound {
    Default(&'static DefaultSound),
    /// A custom sound, usually a `file:///` URL.
    Custom(String),
}

/// A highlight's configured background color (`Outcome::backgroundColor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Background {
    Color(Rgba),
    /// The user turned the color off (`"none"`, or any invalid color).
    None,
}

/// What a highlight does when it matches (`highlights::Outcome`). `None`
/// fields use the highlight type's defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub show_in_mentions: Option<bool>,
    pub alert: Option<bool>,
    /// `None`: the type's default sound. `Some("")`: no sound. Otherwise a
    /// built-in sound ID or a custom sound URL.
    pub sound: Option<String>,
    pub background_color: Option<Background>,
}

/// The kinds of highlight (`AnyHighlight`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    YourUsername,
    Whispers,
    Announcements {
        override_colored_announcements: Option<bool>,
    },
    Subscriptions,
    ChannelPoints,
    FirstMessage,
    SubscribedThread,
    AutomodCaught,
    WatchStreak,
    YourMessages,
    LowTrustUser,
    UncategorizedNotification,
    Message {
        pattern: String,
        regex: Option<bool>,
        case_sensitive: Option<bool>,
    },
    User {
        username: String,
    },
    Badge {
        badge_name: String,
    },
    /// Matches with the filter language, which isn't ported yet: kept so
    /// it round-trips, but never matches.
    Filter {
        filter_text: String,
    },
}

/// Per-type constants (`ID`, `TYPE`, `*_DEFAULT` in each `types/*.hpp`).
#[derive(Debug, Clone, Copy)]
pub struct TypeInfo {
    /// The fixed ID of a built-in highlight.
    pub builtin_id: Option<&'static str>,
    /// The `type` of a user-defined highlight.
    pub user_type: Option<&'static str>,
    pub type_name: &'static str,
    pub default_name: &'static str,
    pub enabled: bool,
    pub show_in_mentions: bool,
    pub alert: bool,
    pub sound: Option<&'static str>,
    pub color: Rgba,
}

const MENTION_RED: Rgba = Rgba::new(127, 63, 73, 127);
const PURPLE_SUB: Rgba = Rgba::new(196, 102, 255, 100);
const AUTOMOD_GREY: Rgba = Rgba::new(64, 64, 64, 127);

/// Announcement colors (`AnnouncementsHighlight.cpp`).
pub const ANNOUNCEMENT_BLUE: Rgba = Rgba::new(102, 148, 255, 100);
pub const ANNOUNCEMENT_GREEN: Rgba = Rgba::new(96, 255, 96, 100);
pub const ANNOUNCEMENT_ORANGE: Rgba = Rgba::new(233, 210, 0, 100);
pub const ANNOUNCEMENT_PURPLE: Rgba = Rgba::new(255, 102, 237, 100);

#[allow(clippy::too_many_arguments)] // One row of the C++ constants each.
const fn builtin(
    id: &'static str,
    type_name: &'static str,
    default_name: &'static str,
    enabled: bool,
    show_in_mentions: bool,
    alert: bool,
    sound: Option<&'static str>,
    color: Rgba,
) -> TypeInfo {
    TypeInfo {
        builtin_id: Some(id),
        user_type: None,
        type_name,
        default_name,
        enabled,
        show_in_mentions,
        alert,
        sound,
        color,
    }
}

const fn user_defined(user_type: &'static str, type_name: &'static str) -> TypeInfo {
    TypeInfo {
        builtin_id: None,
        user_type: Some(user_type),
        type_name,
        default_name: "",
        enabled: true,
        show_in_mentions: true,
        alert: true,
        sound: None,
        color: MENTION_RED,
    }
}

impl Kind {
    pub fn info(&self) -> TypeInfo {
        use Kind::*;
        let ping = Some("001-ping2");
        match self {
            YourUsername => builtin(
                "yourusername",
                "Your username",
                "Your Username",
                true,
                true,
                true,
                ping,
                MENTION_RED,
            ),
            Whispers => builtin(
                "whispers",
                "Whisper",
                "Whispers",
                true,
                false,
                false,
                None,
                MENTION_RED,
            ),
            Announcements { .. } => builtin(
                "announcements",
                "Announcements",
                "Announcements",
                true,
                false,
                false,
                None,
                ANNOUNCEMENT_PURPLE,
            ),
            Subscriptions => builtin(
                "subscriptions",
                "Subscriptions",
                "Subscriptions",
                true,
                false,
                false,
                None,
                PURPLE_SUB,
            ),
            ChannelPoints => builtin(
                "channelpoints",
                "Channel point redemption",
                "Channel Point Redemptions",
                true,
                false,
                false,
                None,
                Rgba::new(28, 126, 141, 60),
            ),
            FirstMessage => builtin(
                "firstmessage",
                "First message",
                "First Messages",
                true,
                false,
                false,
                None,
                Rgba::new(72, 127, 63, 60),
            ),
            SubscribedThread => builtin(
                "subscribedthread",
                "Subscribed thread",
                "Subscribed Reply Threads",
                true,
                true,
                true,
                ping,
                Rgba::new(143, 48, 24, 60),
            ),
            AutomodCaught => builtin(
                "automodcaught",
                "AutoMod Caught Message",
                "AutoMod Caught Messages",
                true,
                false,
                false,
                None,
                AUTOMOD_GREY,
            ),
            WatchStreak => builtin(
                "watchstreak",
                "Watch Streak",
                "Watch Streaks",
                true,
                false,
                false,
                None,
                Rgba::new(0, 130, 255, 70),
            ),
            YourMessages => builtin(
                "yourmessages",
                "Your message",
                "Your messages",
                false,
                false,
                false,
                None,
                Rgba::new(0, 118, 221, 115),
            ),
            LowTrustUser => builtin(
                "lowtrustuser",
                "Low trust user",
                "Low Trust User",
                true,
                false,
                false,
                None,
                AUTOMOD_GREY,
            ),
            UncategorizedNotification => builtin(
                "uncategorizednotification",
                "Uncategorized notification",
                "Uncategorized Notification",
                true,
                false,
                false,
                None,
                PURPLE_SUB,
            ),
            Message { .. } => user_defined("message", "Message"),
            User { .. } => user_defined("user", "User"),
            Badge { .. } => user_defined("badge", "Badge"),
            Filter { .. } => user_defined("filter", "Filter"),
        }
    }

    /// Every built-in highlight in the order a fresh install lists them
    /// (`Settings::migrateHighlights`).
    pub fn builtins() -> Vec<Kind> {
        use Kind::*;
        vec![
            FirstMessage,
            WatchStreak,
            Subscriptions,
            Whispers,
            YourUsername,
            YourMessages,
            SubscribedThread,
            Announcements {
                override_colored_announcements: None,
            },
            ChannelPoints,
            AutomodCaught,
            LowTrustUser,
            UncategorizedNotification,
        ]
    }

    fn from_builtin_id(id: &str) -> Option<Kind> {
        Self::builtins()
            .into_iter()
            .find(|k| k.info().builtin_id == Some(id))
    }

    /// Only user-defined highlights can be removed.
    pub fn is_user_defined(&self) -> bool {
        self.info().user_type.is_some()
    }
}

/// Badges offered for badge highlights (`highlights::twitchBadges`):
/// display name and `badgeName`.
pub const TWITCH_BADGES: [(&str, &str); 11] = [
    ("Broadcaster", "broadcaster"),
    ("Admin", "admin"),
    ("Staff", "staff"),
    ("Moderator", "moderator"),
    ("Lead Moderator", "lead_moderator"),
    ("Verified", "partner"),
    ("VIP", "vip"),
    ("Founder", "founder"),
    ("Subscriber", "subscriber"),
    ("Predicted Blue", "predictions/blue-1,predictions/blue-2"),
    ("Predicted Pink", "predictions/pink-2,predictions/pink-1"),
];

/// One row of the highlights list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlight {
    /// A UUID for user-defined highlights, the fixed ID for built-ins.
    pub id: String,
    pub kind: Kind,
    /// Empty means the default name.
    pub name: String,
    pub enabled: Option<bool>,
    pub outcome: Outcome,
}

impl Highlight {
    pub fn builtin(kind: Kind) -> Self {
        Self {
            id: kind.info().builtin_id.unwrap_or_default().to_owned(),
            kind,
            name: String::new(),
            enabled: None,
            outcome: Outcome::default(),
        }
    }

    /// A new user-defined highlight with a random ID (`generateID`).
    pub fn user_defined(kind: Kind) -> Self {
        Self {
            id: generate_id(),
            kind,
            name: String::new(),
            enabled: None,
            outcome: Outcome::default(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(self.kind.info().enabled)
    }

    /// Whether it can match anything: not without a pattern, nor with a
    /// regex or a filter that isn't valid.
    pub fn can_match(&self) -> bool {
        let on = Self {
            enabled: Some(true),
            ..self.clone()
        };
        let settings = HighlightSettings {
            highlights: vec![on],
            blacklist: Vec::new(),
            block_domain: None,
        };
        !HighlightController::new(&settings, Some("someone"))
            .checks
            .is_empty()
    }

    /// `getName`: the user's name for it, or a default.
    pub fn display_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        match &self.kind {
            Kind::Message { pattern, .. } => pattern.clone(),
            Kind::User { username } => username.clone(),
            Kind::Badge { badge_name } => TWITCH_BADGES
                .iter()
                .find(|(_, id)| id == badge_name)
                .map(|(name, _)| (*name).to_owned())
                .unwrap_or_default(),
            Kind::Filter { filter_text } => filter_text.clone(),
            kind => kind.info().default_name.to_owned(),
        }
    }

    pub fn show_in_mentions(&self) -> bool {
        self.outcome
            .show_in_mentions
            .unwrap_or(self.kind.info().show_in_mentions)
    }

    pub fn alert(&self) -> bool {
        self.outcome.alert.unwrap_or(self.kind.info().alert)
    }

    /// `Outcome::getSoundURL`.
    pub fn sound(&self) -> Option<Sound> {
        match &self.outcome.sound {
            None => self
                .kind
                .info()
                .sound
                .and_then(resolve_default_sound)
                .map(Sound::Default),
            Some(s) if s.is_empty() => None,
            Some(s) => Some(match resolve_default_sound(s) {
                Some(d) => Sound::Default(d),
                None => Sound::Custom(s.clone()),
            }),
        }
    }

    /// `Outcome::getBackgroundColor`: `None` when the color is turned off.
    pub fn background_color(&self) -> Option<Rgba> {
        match self.outcome.background_color {
            None => Some(self.kind.info().color),
            Some(Background::Color(c)) => Some(c),
            Some(Background::None) => None,
        }
    }

    fn simple_result(&self) -> HighlightResult {
        HighlightResult {
            alert: self.alert(),
            sound: self.sound(),
            color: self.background_color(),
            show_in_mentions: self.show_in_mentions(),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut o = Map::new();
        let info = self.kind.info();
        o.insert("id".into(), self.id.clone().into());
        if let Some(t) = info.user_type {
            o.insert("type".into(), t.into());
        }
        if !self.name.is_empty() {
            o.insert("name".into(), self.name.clone().into());
        }
        if let Some(e) = self.enabled {
            o.insert("enabled".into(), e.into());
        }
        match &self.kind {
            Kind::Announcements {
                override_colored_announcements: Some(v),
            } => {
                o.insert("overrideColoredAnnouncements".into(), (*v).into());
            }
            Kind::Message {
                pattern,
                regex,
                case_sensitive,
            } => {
                if !pattern.is_empty() {
                    o.insert("pattern".into(), pattern.clone().into());
                }
                if let Some(r) = regex {
                    o.insert("regex".into(), (*r).into());
                }
                if let Some(c) = case_sensitive {
                    o.insert("caseSensitive".into(), (*c).into());
                }
            }
            Kind::User { username } if !username.is_empty() => {
                o.insert("username".into(), username.clone().into());
            }
            Kind::Badge { badge_name } if !badge_name.is_empty() => {
                o.insert("badgeName".into(), badge_name.clone().into());
            }
            Kind::Filter { filter_text } if !filter_text.is_empty() => {
                o.insert("filterText".into(), filter_text.clone().into());
            }
            _ => {}
        }
        let out = &self.outcome;
        if let Some(v) = out.show_in_mentions {
            o.insert("showInMentions".into(), v.into());
        }
        if let Some(v) = out.alert {
            o.insert("alert".into(), v.into());
        }
        if let Some(v) = &out.sound {
            o.insert("sound".into(), v.clone().into());
        }
        match out.background_color {
            Some(Background::Color(c)) => {
                o.insert("backgroundColor".into(), c.to_hex_argb().into());
            }
            Some(Background::None) => {
                o.insert("backgroundColor".into(), "none".into());
            }
            None => {}
        }
        Value::Object(o)
    }

    /// Reads one entry. Unknown or invalid entries give `None`, and
    /// `Settings::cleanupHighlights` drops them.
    pub fn from_json(v: &Value) -> Option<Self> {
        let o = v.as_object()?;
        let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_owned);
        let b = |k: &str| o.get(k).and_then(Value::as_bool);
        let id = s("id")?;
        let kind = match s("type").as_deref() {
            Some("message") => Kind::Message {
                pattern: s("pattern").unwrap_or_default(),
                regex: b("regex"),
                case_sensitive: b("caseSensitive"),
            },
            Some("user") => Kind::User {
                username: s("username").unwrap_or_default(),
            },
            Some("badge") => Kind::Badge {
                badge_name: s("badgeName").unwrap_or_default(),
            },
            Some("filter") => Kind::Filter {
                filter_text: s("filterText").unwrap_or_default(),
            },
            Some(_) => return None,
            None => match Kind::from_builtin_id(&id)? {
                Kind::Announcements { .. } => Kind::Announcements {
                    override_colored_announcements: b("overrideColoredAnnouncements"),
                },
                k => k,
            },
        };
        let outcome = Outcome {
            show_in_mentions: b("showInMentions"),
            alert: b("alert"),
            sound: s("sound"),
            background_color: s("backgroundColor").map(|c| match Rgba::parse(&c) {
                Some(c) => Background::Color(c),
                None => Background::None,
            }),
        };
        Some(Self {
            id,
            kind,
            name: s("name").unwrap_or_default(),
            enabled: b("enabled"),
            outcome,
        })
    }
}

/// A random UUID without braces, like `QUuid::createUuid()`.
pub fn generate_id() -> String {
    let mut bytes: [u8; 16] = std::array::from_fn(|_| fastrand::u8(..));
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// A user whose messages never trigger highlights
/// (`HighlightBlacklistUser`, the "Excluded users" list).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlacklistUser {
    pub pattern: String,
    pub regex: bool,
}

impl BlacklistUser {
    pub fn is_match(&self, login: &str) -> bool {
        if self.regex {
            return self
                .compiled()
                .is_some_and(|r| r.is_match(login).unwrap_or(false));
        }
        login.to_lowercase() == self.pattern.to_lowercase()
    }

    /// The pattern as a case-insensitive regex; `None` when invalid.
    fn compiled(&self) -> Option<Regex> {
        RegexBuilder::new(&format!("(?i){}", self.pattern))
            .build()
            .ok()
    }
}

/// Everything the Highlights settings page edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSettings {
    /// `/highlighting/highlights2`
    pub highlights: Vec<Highlight>,
    /// `/highlighting/blacklist`
    pub blacklist: Vec<BlacklistUser>,
    /// "Block domain highlights": your own domain, whose name doesn't
    /// trigger the "Your username" highlight. Not stored with the
    /// highlights (`/client/yourDomain`).
    pub block_domain: Option<String>,
}

impl HighlightSettings {
    /// `HighlightController::isSubscribedThreadHighlightEnabled`: the
    /// "Subscribed thread" highlight is on.
    pub fn subscribed_thread_highlight_enabled(&self) -> bool {
        self.highlights
            .iter()
            .any(|h| h.is_enabled() && matches!(h.kind, Kind::SubscribedThread))
    }
}

impl Default for HighlightSettings {
    fn default() -> Self {
        Self {
            highlights: Kind::builtins()
                .into_iter()
                .map(Highlight::builtin)
                .collect(),
            blacklist: Vec::new(),
            block_domain: None,
        }
    }
}

impl HighlightSettings {
    /// `Settings::cleanupHighlights` and `recreateMissingHighlights`:
    /// drops duplicate built-ins and adds back missing ones.
    pub fn cleanup(&mut self) {
        let mut seen = Vec::new();
        self.highlights.retain(|h| {
            if h.kind.is_user_defined() {
                return true;
            }
            if seen.contains(&h.id) {
                return false;
            }
            seen.push(h.id.clone());
            true
        });
        for kind in Kind::builtins() {
            let id = kind.info().builtin_id.unwrap_or_default();
            if !seen.iter().any(|s| s == id) {
                self.highlights.push(Highlight::builtin(kind));
            }
        }
    }
}

impl HighlightSettings {
    /// `/highlighting/highlights2` key.
    pub const HIGHLIGHTS_PATH: &'static str = "/highlighting/highlights2";
    /// `/highlighting/blacklist` key.
    pub const BLACKLIST_PATH: &'static str = "/highlighting/blacklist";

    /// Builds the settings from the two `settings.json` values. A missing
    /// highlight list means a fresh install: the built-in defaults.
    pub fn from_values(highlights: Option<&Value>, blacklist: Option<&Value>) -> Self {
        let mut v = Map::new();
        if let Some(h) = highlights {
            v.insert("highlights2".into(), h.clone());
        }
        if let Some(b) = blacklist {
            v.insert("blacklist".into(), b.clone());
        }
        serde_json::from_value(Value::Object(v)).unwrap_or_default()
    }

    /// The `/highlighting/highlights2` value.
    pub fn highlights_value(&self) -> Value {
        Value::Array(self.highlights.iter().map(Highlight::to_json).collect())
    }

    /// The `/highlighting/blacklist` value.
    pub fn blacklist_value(&self) -> Value {
        Value::Array(
            self.blacklist
                .iter()
                .map(|b| serde_json::json!({ "pattern": b.pattern, "regex": b.regex }))
                .collect(),
        )
    }
}

/// `Settings::migrateHighlights` (settings version 0 to 1): builds the
/// highlight list from the pre-2.6 settings. `get` reads a `settings.json`
/// path. Only settings the user had set are carried over; others keep the
/// new defaults.
pub fn migrate_legacy(get: &dyn Fn(&str) -> Option<Value>) -> Vec<Highlight> {
    let bool_at = |p: &str| get(p).and_then(|v| v.as_bool());
    let str_at = |p: &str| get(p).and_then(|v| v.as_str().map(str::to_owned));
    let color_at = |p: &str| {
        str_at(p).map(|c| match Rgba::parse(&c) {
            Some(c) => Background::Color(c),
            None => Background::None,
        })
    };
    // migrateSound
    let sound = |enable: &str, url: &str| {
        bool_at(enable).map(|on| {
            if !on {
                String::new()
            } else {
                match str_at(url).filter(|u| !u.is_empty()) {
                    Some(u) => u,
                    None => "001-ping2".to_owned(),
                }
            }
        })
    };
    struct Legacy<'a> {
        enabled: Option<&'a str>,
        mentions: Option<&'a str>,
        alert: Option<&'a str>,
        sound: Option<(&'a str, &'a str)>,
        color: Option<&'a str>,
    }
    let builtin = |kind: Kind, l: Legacy<'_>| {
        let mut h = Highlight::builtin(kind);
        h.enabled = l.enabled.and_then(bool_at);
        h.outcome.show_in_mentions = l.mentions.and_then(bool_at);
        h.outcome.alert = l.alert.and_then(bool_at);
        h.outcome.sound = l.sound.and_then(|(e, u)| sound(e, u));
        h.outcome.background_color = l.color.and_then(color_at);
        h
    };
    // The legacy HighlightPhrase / HighlightBadge lists.
    let legacy_list = |path: &str, make: &dyn Fn(&Map<String, Value>) -> Kind| -> Vec<Highlight> {
        let Some(Value::Array(items)) = get(path) else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(Value::as_object)
            .map(|o| {
                let b = |k: &str| o.get(k).and_then(Value::as_bool).unwrap_or(false);
                let mut h = Highlight::user_defined(make(o));
                h.outcome.show_in_mentions = Some(b("showInMentions"));
                h.outcome.alert = Some(b("alert"));
                let url = o
                    .get("soundUrl")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                h.outcome.sound = Some(if !b("sound") {
                    String::new()
                } else if url.is_empty() {
                    "001-ping2".to_owned()
                } else {
                    url.to_owned()
                });
                // An invalid color fell back to the default highlight color.
                let color = o
                    .get("color")
                    .and_then(Value::as_str)
                    .and_then(Rgba::parse)
                    .unwrap_or(MENTION_RED);
                h.outcome.background_color = Some(Background::Color(color));
                h
            })
            .collect()
    };
    let text = |o: &Map<String, Value>, k: &str| {
        o.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let flag = |o: &Map<String, Value>, k: &str| o.get(k).and_then(Value::as_bool).unwrap_or(false);

    let mut out = vec![
        builtin(
            Kind::FirstMessage,
            Legacy {
                enabled: Some("/highlighting/firstMessageHighlight/highlighted"),
                mentions: None,
                alert: None,
                sound: None,
                color: Some("/highlighting/firstMessageHighlightColor"),
            },
        ),
        builtin(
            Kind::WatchStreak,
            Legacy {
                enabled: Some("/highlighting/watchStreak/enabled"),
                mentions: None,
                alert: None,
                sound: None,
                color: Some("/highlighting/watchStreak/color"),
            },
        ),
        builtin(
            Kind::Subscriptions,
            Legacy {
                enabled: Some("/highlighting/subHighlight/subsHighlighted"),
                mentions: None,
                alert: Some("/highlighting/subHighlight/enableTaskbarFlashing"),
                sound: Some((
                    "/highlighting/subHighlight/enableSound",
                    "/highlighting/subHighlightSoundUrl",
                )),
                color: Some("/highlighting/subHighlightColor"),
            },
        ),
        builtin(
            Kind::Whispers,
            Legacy {
                enabled: Some("/highlighting/whisperHighlight/whispersHighlighted"),
                mentions: None,
                alert: Some("/highlighting/whisperHighlight/enableTaskbarFlashing"),
                sound: Some((
                    "/highlighting/whisperHighlight/enableSound",
                    "/highlighting/whisperHighlightSoundUrl",
                )),
                color: Some("/highlighting/whisperHighlightColor"),
            },
        ),
        builtin(
            Kind::YourUsername,
            Legacy {
                enabled: Some("/highlighting/selfHighlight/nameIsHighlightKeyword"),
                mentions: Some("/highlighting/selfHighlight/showSelfHighlightInMentions"),
                alert: Some("/highlighting/selfHighlight/enableTaskbarFlashing"),
                sound: Some((
                    "/highlighting/selfHighlight/enableSound",
                    "/highlighting/selfHighlightSoundUrl",
                )),
                color: Some("/highlighting/selfHighlightColor"),
            },
        ),
    ];
    out.extend(legacy_list("/highlighting/highlights", &|o| {
        Kind::Message {
            pattern: text(o, "pattern"),
            regex: Some(flag(o, "regex")),
            case_sensitive: Some(flag(o, "case")),
        }
    }));
    out.push(builtin(
        Kind::YourMessages,
        Legacy {
            enabled: Some("/highlighting/selfMessageHighlight/enabled"),
            mentions: Some("/highlighting/selfMessageHighlight/showInMentions"),
            alert: None,
            sound: None,
            color: Some("/highlighting/selfMessageHighlight/color"),
        },
    ));
    out.extend(legacy_list("/highlighting/users", &|o| Kind::User {
        username: text(o, "pattern"),
    }));
    out.push(builtin(
        Kind::SubscribedThread,
        Legacy {
            enabled: Some("/highlighting/thread/nameIsHighlightKeyword"),
            mentions: Some("/highlighting/thread/showSelfHighlightInMentions"),
            alert: Some("/highlighting/thread/enableTaskbarFlashing"),
            sound: Some((
                "/highlighting/thread/enableSound",
                "/highlighting/threadHighlightSoundUrl",
            )),
            color: Some("/highlighting/threadHighlightColor"),
        },
    ));
    out.extend(legacy_list("/highlighting/badges", &|o| Kind::Badge {
        badge_name: text(o, "name"),
    }));
    let mut announcements = builtin(
        Kind::Announcements {
            override_colored_announcements: bool_at(
                "/highlighting/announcement/coloredAnnouncement/enabled",
            )
            .map(|colored| !colored),
        },
        Legacy {
            enabled: Some("/highlighting/announcement/enabled"),
            mentions: None,
            alert: None,
            sound: None,
            color: Some("/highlighting/announcement/color"),
        },
    );
    announcements.id = "announcements".to_owned();
    out.push(announcements);
    out.push(builtin(
        Kind::ChannelPoints,
        Legacy {
            enabled: Some("/highlighting/redeemedHighlight/highlighted"),
            mentions: None,
            alert: None,
            sound: None,
            color: Some("/highlighting/redeemedHighlightColor"),
        },
    ));
    out.push(builtin(
        Kind::AutomodCaught,
        Legacy {
            enabled: Some("/highlighting/automod/enabled"),
            mentions: Some("/highlighting/automod/showInMentions"),
            alert: Some("/highlighting/automod/enableTaskbarFlashing"),
            sound: Some((
                "/highlighting/automod/enableSound",
                "/highlighting/automod/soundUrl",
            )),
            color: Some("/highlighting/automod/color"),
        },
    ));
    // Low trust users used the AutoMod highlight's switch and color.
    out.push(builtin(
        Kind::LowTrustUser,
        Legacy {
            enabled: Some("/highlighting/automod/enabled"),
            mentions: None,
            alert: None,
            sound: None,
            color: Some("/highlighting/automod/color"),
        },
    ));
    out.push(Highlight::builtin(Kind::UncategorizedNotification));
    out
}

impl Serialize for HighlightSettings {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let highlights: Vec<Value> = self.highlights.iter().map(Highlight::to_json).collect();
        let blacklist: Vec<Value> = self
            .blacklist
            .iter()
            .map(|b| serde_json::json!({ "pattern": b.pattern, "regex": b.regex }))
            .collect();
        serde_json::json!({ "highlights2": highlights, "blacklist": blacklist }).serialize(s)
    }
}

impl<'de> Deserialize<'de> for HighlightSettings {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let mut settings = Self {
            highlights: match v.get("highlights2").and_then(Value::as_array) {
                Some(list) => list.iter().filter_map(Highlight::from_json).collect(),
                None => Self::default().highlights,
            },
            blacklist: v
                .get("blacklist")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|b| {
                            Some(BlacklistUser {
                                pattern: b.get("pattern")?.as_str()?.to_owned(),
                                regex: b.get("regex").and_then(Value::as_bool).unwrap_or(false),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            block_domain: None,
        };
        settings.cleanup();
        Ok(settings)
    }
}

/// The merged effect of every matching highlight (`HighlightResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HighlightResult {
    pub alert: bool,
    pub sound: Option<Sound>,
    pub color: Option<Rgba>,
    pub show_in_mentions: bool,
}

impl HighlightResult {
    fn full(&self) -> bool {
        self.alert && self.sound.is_some() && self.color.is_some() && self.show_in_mentions
    }
}

/// Message properties highlights look at (`MessageFlag`s set by the
/// message builder before `parseHighlights`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MessageTraits {
    pub received_whisper: bool,
    pub subscription: bool,
    pub announcement: bool,
    pub announcement_color: AnnouncementColor,
    pub first_message: bool,
    pub redeemed: bool,
    pub automod: bool,
    pub low_trust: bool,
    /// `MessageFlag::RestrictedMessage`: a restricted suspicious user's
    /// message, hidden by streamer mode (`hideRestrictedUsers`).
    pub restricted: bool,
    pub watch_streak: bool,
    pub uncategorized_notification: bool,
    pub subscribed_thread: bool,
    /// `gigantified-emote-message` (`TextState::gigantifiedEmote`): the
    /// last Twitch emote is drawn at `gigantifiedEmoteScale`.
    pub gigantified_emote: bool,
    /// `MessageFlag::Collapsed` on a system message (join and part
    /// lists): long ones are cut off like chat messages.
    pub collapsed: bool,
    /// `MessageFlag::AutoModBlockedTerm`: AutoMod held it for a blocked
    /// term (`showBlockedTermAutomodMessages` can hide these).
    pub automod_blocked_term: bool,
}

/// `HelixAnnouncementColor`, from the `msg-param-color` tag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AnnouncementColor {
    #[default]
    Primary,
    Blue,
    Green,
    Orange,
    Purple,
}

impl AnnouncementColor {
    pub fn parse(tag: &str) -> Self {
        match tag.to_ascii_uppercase().as_str() {
            "BLUE" => Self::Blue,
            "GREEN" => Self::Green,
            "ORANGE" => Self::Orange,
            "PURPLE" => Self::Purple,
            _ => Self::Primary,
        }
    }
}

/// `HighlightCheckParams`.
#[derive(Clone, Copy)]
pub struct CheckParams<'a> {
    pub sender_login: &'a str,
    pub text: &'a str,
    pub badges: &'a [Badge],
    pub traits: MessageTraits,
    /// The message is from the logged-in user.
    pub is_self: bool,
    /// The message's own color, instead of the one set for subscriptions
    /// (a Super Chat's).
    pub subscription_color: Option<Rgba>,
    /// What filter highlights read (`runContext`); filter highlights never
    /// match without one.
    pub filter_context: Option<&'a dyn crate::filters::Context>,
}

enum Matcher {
    Regex(Regex),
    /// "Your username" with your own domain blocked.
    OutsideDomain {
        name: Regex,
        domain: Regex,
    },
    Filter(crate::filters::Filter),
    Whisper,
    Subscription,
    Announcement {
        override_colors: bool,
    },
    ChannelPoints,
    FirstMessage,
    SubscribedThread,
    Automod,
    WatchStreak,
    YourMessages,
    LowTrust,
    Uncategorized,
    User(String),
    Badge(Vec<(String, Option<String>)>),
}

struct Check {
    highlight: Highlight,
    /// Phrase checks skip our own messages.
    skip_self: bool,
    matcher: Matcher,
}

/// The compiled list of enabled highlights (`HighlightController`).
#[derive(Default)]
pub struct HighlightController {
    checks: Vec<Check>,
    /// The excluded users, with regex patterns compiled once (`None` for
    /// one that doesn't compile, which matches nobody).
    blacklist: Vec<(BlacklistUser, Option<Regex>)>,
}

impl fmt::Debug for HighlightController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HighlightController")
            .field("checks", &self.checks.len())
            .finish()
    }
}

/// `REGEX_START_BOUNDARY` + escaped text + `REGEX_END_BOUNDARY`.
fn word_regex(text: &str, case_sensitive: bool) -> Option<Regex> {
    let pattern = format!(r"(?:\b|\s|^){}(?:\b|\s|$)", fancy_regex::escape(text));
    build_regex(&pattern, case_sensitive)
}

/// `isMatchInsideDomain`'s regex: your domain and its subdomains. `None`
/// for text that holds no host.
fn domain_regex(domain: &str) -> Option<Regex> {
    let host = domain.trim().to_lowercase();
    let host = host
        .strip_prefix("https://")
        .or_else(|| host.strip_prefix("http://"))
        .unwrap_or(&host);
    let host = host.split(['/', '?', '#', ':']).next().unwrap_or_default();
    if host.is_empty() {
        return None;
    }
    build_regex(
        &format!(
            r"(?<![A-Z0-9.-])(?:[A-Z0-9-]+\.)*{}(?![A-Z0-9.-])",
            fancy_regex::escape(host)
        ),
        false,
    )
}

/// A highlight that counts only if some match of `name` is outside every
/// match of `domain` (Moltorino's "Block domain highlights").
fn matches_outside(name: &Regex, domain: &Regex, text: &str) -> bool {
    let domains: Vec<_> = domain
        .find_iter(text)
        .filter_map(Result::ok)
        .map(|m| m.range())
        .collect();
    let mut from = 0;
    while let Ok(Some(caps)) = name.captures_from_pos(text, from) {
        let (Some(whole), Some(found)) = (caps.get(0), caps.get(1)) else {
            break;
        };
        if !domains
            .iter()
            .any(|d| found.start() >= d.start && found.end() <= d.end)
        {
            return true;
        }
        // Matches can share the space between two names.
        from = found.end().max(whole.start() + 1);
    }
    false
}

fn build_regex(pattern: &str, case_sensitive: bool) -> Option<Regex> {
    let pattern = if case_sensitive {
        pattern.to_owned()
    } else {
        format!("(?i){pattern}")
    };
    Regex::new(&pattern).ok()
}

impl HighlightController {
    /// `rebuildChecks`. `current_user` is the logged-in login, `None` when
    /// anonymous.
    pub fn new(settings: &HighlightSettings, current_user: Option<&str>) -> Self {
        Self::for_names(settings, current_user.as_slice())
    }

    /// Like [`Self::new`], for someone with more than one name.
    pub fn for_names(settings: &HighlightSettings, names: &[&str]) -> Self {
        let names: Vec<_> = names
            .iter()
            .filter(|name| !name.is_empty())
            .map(|name| fancy_regex::escape(name))
            .collect();
        let names = names.join("|");
        let checks = settings
            .highlights
            .iter()
            .filter(|h| h.is_enabled())
            .filter_map(|h| {
                let (matcher, skip_self) = match &h.kind {
                    Kind::YourUsername => {
                        if names.is_empty() {
                            return None;
                        }
                        match settings.block_domain.as_deref().and_then(domain_regex) {
                            Some(domain) => {
                                // The name alone is group 1: the match around
                                // it holds the space before.
                                let name = build_regex(
                                    &format!(r"(?:\b|\s|^)({names})(?:\b|\s|$)"),
                                    false,
                                )?;
                                (Matcher::OutsideDomain { name, domain }, true)
                            }
                            None => (
                                Matcher::Regex(build_regex(
                                    &format!(r"(?:\b|\s|^)(?:{names})(?:\b|\s|$)"),
                                    false,
                                )?),
                                true,
                            ),
                        }
                    }
                    Kind::Message {
                        pattern,
                        regex,
                        case_sensitive,
                    } => {
                        if pattern.is_empty() {
                            return None;
                        }
                        let cs = case_sensitive.unwrap_or(false);
                        let re = if regex.unwrap_or(false) {
                            build_regex(pattern, cs)?
                        } else {
                            word_regex(pattern, cs)?
                        };
                        (Matcher::Regex(re), true)
                    }
                    Kind::Whispers => (Matcher::Whisper, false),
                    Kind::Announcements {
                        override_colored_announcements,
                    } => (
                        Matcher::Announcement {
                            override_colors: override_colored_announcements.unwrap_or(false),
                        },
                        false,
                    ),
                    Kind::Subscriptions => (Matcher::Subscription, false),
                    Kind::ChannelPoints => (Matcher::ChannelPoints, false),
                    Kind::FirstMessage => (Matcher::FirstMessage, false),
                    Kind::SubscribedThread => (Matcher::SubscribedThread, true),
                    Kind::AutomodCaught => (Matcher::Automod, false),
                    Kind::WatchStreak => (Matcher::WatchStreak, false),
                    Kind::YourMessages => (Matcher::YourMessages, false),
                    Kind::LowTrustUser => (Matcher::LowTrust, false),
                    Kind::UncategorizedNotification => (Matcher::Uncategorized, false),
                    Kind::User { username } => (Matcher::User(username.clone()), false),
                    Kind::Badge { badge_name } => {
                        if badge_name.is_empty() {
                            return None;
                        }
                        // BadgeHighlight::rebuildBadgeCheck: "a,b" matches
                        // either; "name/version" matches that version only.
                        let has_versions = badge_name.contains('/');
                        let ids = badge_name
                            .split(',')
                            .map(|id| match id.split_once('/') {
                                Some((k, v)) if has_versions => (k.to_owned(), Some(v.to_owned())),
                                _ if has_versions => (id.to_owned(), Some(String::new())),
                                _ => (id.to_owned(), None),
                            })
                            .collect();
                        (Matcher::Badge(ids), false)
                    }
                    // FilterHighlight::rebuildFilter: no check for a filter
                    // that doesn't parse.
                    Kind::Filter { filter_text } => (
                        Matcher::Filter(crate::filters::Filter::parse(filter_text).ok()?),
                        false,
                    ),
                };
                Some(Check {
                    highlight: h.clone(),
                    skip_self,
                    matcher,
                })
            })
            .collect();
        Self {
            checks,
            blacklist: settings
                .blacklist
                .iter()
                .map(|b| (b.clone(), b.regex.then(|| b.compiled()).flatten()))
                .collect(),
        }
    }

    /// `Settings::isBlacklistedUser`.
    pub fn is_blacklisted(&self, login: &str) -> bool {
        self.blacklist.iter().any(|(b, regex)| {
            if b.regex {
                regex
                    .as_ref()
                    .is_some_and(|r| r.is_match(login).unwrap_or(false))
            } else {
                b.is_match(login)
            }
        })
    }

    /// `MessageBuilder::parseHighlights` + `HighlightController::check`.
    /// `None` when nothing matched (or the sender is excluded).
    pub fn check(&self, p: &CheckParams<'_>) -> Option<HighlightResult> {
        if self.is_blacklisted(p.sender_login) {
            return None;
        }
        let mut highlighted = false;
        let mut result = HighlightResult::default();
        for check in &self.checks {
            if check.skip_self && p.is_self {
                continue;
            }
            let Some(r) = self.run(check, p) else {
                continue;
            };
            highlighted = true;
            result.alert |= r.alert;
            if result.sound.is_none() {
                result.sound = r.sound;
            }
            if result.color.is_none() {
                result.color = r.color;
            }
            result.show_in_mentions |= r.show_in_mentions;
            if result.full() {
                break;
            }
        }
        highlighted.then_some(result)
    }

    fn run(&self, check: &Check, p: &CheckParams<'_>) -> Option<HighlightResult> {
        let t = &p.traits;
        let h = &check.highlight;
        let matched = match &check.matcher {
            Matcher::Regex(re) => re.is_match(p.text).unwrap_or(false),
            Matcher::OutsideDomain { name, domain } => matches_outside(name, domain, p.text),
            Matcher::Filter(filter) => p
                .filter_context
                .is_some_and(|ctx| filter.execute(ctx).as_bool()),
            Matcher::Whisper => t.received_whisper,
            Matcher::Subscription => {
                return t.subscription.then(|| HighlightResult {
                    color: p.subscription_color.or_else(|| h.background_color()),
                    ..h.simple_result()
                });
            }
            Matcher::ChannelPoints => t.redeemed,
            Matcher::FirstMessage => t.first_message,
            Matcher::SubscribedThread => t.subscribed_thread,
            Matcher::Automod => t.automod,
            Matcher::WatchStreak => t.watch_streak,
            Matcher::YourMessages => p.is_self,
            Matcher::LowTrust => t.low_trust,
            Matcher::Uncategorized => t.uncategorized_notification,
            Matcher::User(name) => name.eq_ignore_ascii_case(p.sender_login),
            Matcher::Badge(ids) => p.badges.iter().any(|badge| {
                ids.iter().any(|(key, version)| {
                    key.eq_ignore_ascii_case(&badge.name)
                        && version
                            .as_ref()
                            .is_none_or(|v| v.eq_ignore_ascii_case(&badge.version))
                })
            }),
            Matcher::Announcement { override_colors } => {
                if !t.announcement {
                    return None;
                }
                let color = if *override_colors {
                    h.background_color()
                } else {
                    match t.announcement_color {
                        AnnouncementColor::Blue => Some(ANNOUNCEMENT_BLUE),
                        AnnouncementColor::Green => Some(ANNOUNCEMENT_GREEN),
                        AnnouncementColor::Orange => Some(ANNOUNCEMENT_ORANGE),
                        AnnouncementColor::Purple => Some(ANNOUNCEMENT_PURPLE),
                        AnnouncementColor::Primary => h.background_color(),
                    }
                };
                return Some(HighlightResult {
                    color,
                    ..h.simple_result()
                });
            }
        };
        matched.then(|| h.simple_result())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params<'a>(login: &'a str, text: &'a str) -> CheckParams<'a> {
        CheckParams {
            sender_login: login,
            text,
            badges: &[],
            traits: MessageTraits::default(),
            is_self: false,
            subscription_color: None,
            filter_context: None,
        }
    }

    fn with(h: Highlight) -> HighlightSettings {
        let mut s = HighlightSettings::default();
        s.highlights.push(h);
        s
    }

    #[test]
    fn your_username_can_be_several() {
        for domain in [None, Some("me.example".to_owned())] {
            let settings = HighlightSettings {
                block_domain: domain,
                ..HighlightSettings::default()
            };
            let c = HighlightController::for_names(&settings, &["me", "", "Mod.Me"]);
            for text in ["hi me", "@mod.me hi", "ME"] {
                assert!(c.check(&params("bob", text)).is_some(), "{text}");
            }
            for text in ["meme", "mod-you", "hi"] {
                assert!(c.check(&params("bob", text)).is_none(), "{text}");
            }
            let nobody = HighlightController::for_names(&settings, &[""]);
            assert!(nobody.check(&params("bob", "hi me")).is_none());
        }
    }

    #[test]
    fn filter_highlights_use_the_message_context() {
        struct Ctx;
        impl crate::filters::Context for Ctx {
            fn identifier(&self, name: &str) -> crate::filters::Value {
                crate::filters::Value::Bool(name == "author.subbed")
            }
        }
        let c = HighlightController::new(
            &with(Highlight::user_defined(Kind::Filter {
                filter_text: "author.subbed && !flags.highlighted".into(),
            })),
            None,
        );
        assert!(
            c.check(&params("a", "hi")).is_none(),
            "no context, no match"
        );
        let mut p = params("a", "hi");
        p.filter_context = Some(&Ctx);
        assert!(c.check(&p).is_some());
        let broken = HighlightController::new(
            &with(Highlight::user_defined(Kind::Filter {
                filter_text: "author.subbed &&".into(),
            })),
            None,
        );
        assert!(broken.check(&p).is_none());
    }

    #[test]
    fn default_list_matches_a_fresh_install() {
        let ids: Vec<_> = HighlightSettings::default()
            .highlights
            .iter()
            .map(|h| h.id.clone())
            .collect();
        assert_eq!(
            ids,
            [
                "firstmessage",
                "watchstreak",
                "subscriptions",
                "whispers",
                "yourusername",
                "yourmessages",
                "subscribedthread",
                "announcements",
                "channelpoints",
                "automodcaught",
                "lowtrustuser",
                "uncategorizednotification"
            ]
        );
    }

    #[test]
    fn your_username_needs_a_login_and_whole_words() {
        let s = HighlightSettings::default();
        assert!(
            HighlightController::new(&s, None)
                .check(&params("a", "hi me"))
                .is_none()
        );
        let c = HighlightController::new(&s, Some("me"));
        let r = c.check(&params("a", "hi ME!")).expect("highlighted");
        assert!(r.alert && r.show_in_mentions);
        assert_eq!(r.color, Some(MENTION_RED));
        assert_eq!(r.sound, Some(Sound::Default(&DEFAULT_SOUNDS[0])));
        assert!(c.check(&params("a", "hi meme")).is_none());
        assert!(c.check(&params("a", "@me hello")).is_some());
        let mut own = params("me", "it's me");
        own.is_self = true;
        assert!(c.check(&own).is_none(), "own messages don't ping");
    }

    #[test]
    fn phrases_escape_unless_regex() {
        let mut h = Highlight::user_defined(Kind::Message {
            pattern: "a.c".into(),
            regex: None,
            case_sensitive: None,
        });
        let c = HighlightController::new(&with(h.clone()), None);
        assert!(c.check(&params("x", "abc")).is_none());
        assert!(c.check(&params("x", "say A.C now")).is_some());

        h.kind = Kind::Message {
            pattern: "a.c".into(),
            regex: Some(true),
            case_sensitive: Some(true),
        };
        let c = HighlightController::new(&with(h), None);
        assert!(c.check(&params("x", "xxabcxx")).is_some());
        assert!(c.check(&params("x", "ABC")).is_none());
    }

    #[test]
    fn user_badge_and_blacklist() {
        let mut s = with(Highlight::user_defined(Kind::User {
            username: "Forsen".into(),
        }));
        s.highlights.push(Highlight::user_defined(Kind::Badge {
            badge_name: "predictions/blue-1,predictions/blue-2".into(),
        }));
        let c = HighlightController::new(&s, None);
        assert!(c.check(&params("forsen", "hi")).is_some());
        let blue = [Badge {
            name: "predictions".into(),
            version: "blue-2".into(),
        }];
        let pink = [Badge {
            name: "predictions".into(),
            version: "pink-1".into(),
        }];
        let mut p = params("x", "hi");
        p.badges = &blue;
        assert!(c.check(&p).is_some());
        p.badges = &pink;
        assert!(c.check(&p).is_none());

        s.blacklist.push(BlacklistUser {
            pattern: "^for".into(),
            regex: true,
        });
        let c = HighlightController::new(&s, None);
        assert!(c.check(&params("forsen", "hi")).is_none());
    }

    #[test]
    fn first_match_wins_per_field() {
        let mut first = Highlight::user_defined(Kind::User {
            username: "a".into(),
        });
        first.outcome.background_color = Some(Background::Color(Rgba::new(1, 2, 3, 4)));
        first.outcome.alert = Some(false);
        first.outcome.show_in_mentions = Some(false);
        let mut s = HighlightSettings {
            highlights: vec![first],
            blacklist: vec![],
            block_domain: None,
        };
        s.highlights.push(Highlight::user_defined(Kind::Message {
            pattern: "hi".into(),
            regex: None,
            case_sensitive: None,
        }));
        let r = HighlightController::new(&s, None)
            .check(&params("a", "hi"))
            .unwrap();
        assert_eq!(r.color, Some(Rgba::new(1, 2, 3, 4)));
        assert!(r.alert && r.show_in_mentions, "later matches fill in");
    }

    #[test]
    fn announcements_use_their_color() {
        let c = HighlightController::new(&HighlightSettings::default(), None);
        let mut p = params("a", "hi");
        p.traits.announcement = true;
        p.traits.announcement_color = AnnouncementColor::Green;
        assert_eq!(c.check(&p).unwrap().color, Some(ANNOUNCEMENT_GREEN));
        p.traits.announcement_color = AnnouncementColor::Primary;
        assert_eq!(c.check(&p).unwrap().color, Some(ANNOUNCEMENT_PURPLE));
    }

    #[test]
    fn reads_and_writes_the_cpp_json() {
        let json = r##"{
          "highlights2": [
            {"id": "whispers", "enabled": false, "backgroundColor": "none"},
            {"id": "6c1f", "type": "message", "pattern": "pog", "regex": true,
             "backgroundColor": "#7f112233", "sound": "file:///C:/ping.wav"},
            {"id": "x", "type": "unknown"},
            {"id": "whispers"}
          ],
          "blacklist": [{"pattern": "nightbot", "regex": false}]
        }"##;
        let s: HighlightSettings = serde_json::from_str(json).unwrap();
        assert_eq!(s.highlights[0].id, "whispers");
        assert!(!s.highlights[0].is_enabled());
        assert_eq!(s.highlights[0].background_color(), None);
        let m = &s.highlights[1];
        assert_eq!(
            m.background_color(),
            Some(Rgba::new(0x11, 0x22, 0x33, 0x7f))
        );
        assert_eq!(m.sound(), Some(Sound::Custom("file:///C:/ping.wav".into())));
        // Invalid and duplicate entries are dropped; missing built-ins come back.
        assert_eq!(s.highlights.len(), 2 + 11);
        assert!(s.blacklist[0].is_match("NightBot"));

        let back = serde_json::to_value(&s).unwrap();
        assert_eq!(
            back["highlights2"][1],
            serde_json::json!({"id": "6c1f", "type": "message", "pattern": "pog",
                "regex": true, "backgroundColor": "#7f112233", "sound": "file:///C:/ping.wav"})
        );
        let again: HighlightSettings = serde_json::from_value(back).unwrap();
        assert_eq!(again, s);
    }

    #[test]
    fn migrates_pre_2_6_settings() {
        let old = serde_json::json!({
            "highlighting": {
                "selfHighlight": {"nameIsHighlightKeyword": false, "enableSound": true},
                "selfHighlightColor": "#ff112233",
                "whisperHighlight": {"enableSound": false},
                "highlights": [{"pattern": "pog", "regex": true, "case": false,
                    "alert": true, "sound": true, "soundUrl": "", "color": "bad"}],
                "users": [{"pattern": "forsen", "sound": false}],
                "badges": [{"name": "vip", "displayName": "VIP"}],
                "announcement": {"coloredAnnouncement": {"enabled": false}}
            }
        });
        let get = |path: &str| old.pointer(path).cloned();
        let list = migrate_legacy(&get);
        let ids: Vec<_> = list
            .iter()
            .map(|h| h.kind.info().builtin_id.unwrap_or("user"))
            .collect();
        assert_eq!(
            ids,
            [
                "firstmessage",
                "watchstreak",
                "subscriptions",
                "whispers",
                "yourusername",
                "user",
                "yourmessages",
                "user",
                "subscribedthread",
                "user",
                "announcements",
                "channelpoints",
                "automodcaught",
                "lowtrustuser",
                "uncategorizednotification"
            ]
        );
        let me = &list[4];
        assert_eq!(me.enabled, Some(false));
        assert_eq!(me.outcome.sound.as_deref(), Some("001-ping2"));
        assert_eq!(
            me.background_color(),
            Some(Rgba::new(0x11, 0x22, 0x33, 0xff))
        );
        assert_eq!(list[3].sound(), None, "whisper sound turned off");
        assert_eq!(
            list[0].outcome,
            Outcome::default(),
            "untouched settings stay default"
        );
        let phrase = &list[5];
        assert_eq!(
            phrase.kind,
            Kind::Message {
                pattern: "pog".into(),
                regex: Some(true),
                case_sensitive: Some(false)
            }
        );
        assert_eq!(phrase.background_color(), Some(MENTION_RED));
        assert_eq!(list[7].sound(), None);
        assert_eq!(
            list[9].kind,
            Kind::Badge {
                badge_name: "vip".into()
            }
        );
        assert_eq!(
            list[10].kind,
            Kind::Announcements {
                override_colored_announcements: Some(true)
            }
        );
    }

    #[test]
    fn missing_list_means_defaults() {
        let s = HighlightSettings::from_values(None, None);
        assert_eq!(s, HighlightSettings::default());
        let empty = serde_json::json!([]);
        let s = HighlightSettings::from_values(Some(&empty), None);
        assert_eq!(s.highlights.len(), 12, "missing built-ins come back");
    }

    #[test]
    fn parses_qt_colors() {
        assert_eq!(Rgba::parse("#fff"), Some(Rgba::new(255, 255, 255, 255)));
        assert_eq!(Rgba::parse("#7f3f49"), Some(Rgba::new(127, 63, 73, 255)));
        assert_eq!(Rgba::parse("none"), None);
        assert_eq!(MENTION_RED.to_hex_argb(), "#7f7f3f49");
    }

    #[test]
    fn your_domain_does_not_highlight_your_name() {
        let settings = HighlightSettings {
            block_domain: Some("https://Wydios.de/about".into()),
            ..HighlightSettings::default()
        };
        let controller = HighlightController::new(&settings, Some("wydios"));
        let plain = HighlightController::new(&HighlightSettings::default(), Some("wydios"));
        let check =
            |c: &HighlightController, text: &str| c.check(&params("someone", text)).is_some();
        assert!(check(&plain, "see wydios.de now"));
        assert!(!check(&controller, "see wydios.de now"));
        assert!(!check(&controller, "see blog.wydios.de/x now"));
        assert!(
            check(&controller, "wydios see wydios.de"),
            "a mention outside it still counts"
        );
        assert!(check(&controller, "hi wydios"));
        assert!(check(&controller, "see notwydios.de wydios"));
    }
}
