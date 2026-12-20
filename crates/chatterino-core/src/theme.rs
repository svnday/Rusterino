//! Color themes: the built-in Dark, Light, Black and White themes and
//! custom JSON themes from the `Themes` folder.
//!
//! Ported from `singletons/Theme.cpp`/`Theme.hpp` and
//! `resources/themes/*.json` (schema: `docs/ChatterinoTheme.schema.json`).
//! A theme is read from JSON key by key; a key a custom theme leaves out
//! comes from its fallback theme (`metadata.fallbackTheme`, else Light or
//! Dark by `metadata.iconTheme`). Built-in themes have no fallback.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// A color with alpha, as `QColor` holds it: `[r, g, b, a]`.
pub type Rgba = [u8; 4];

/// `ThemeDescriptor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeDescriptor {
    /// The value stored in `/appearance/theme/name`: the built-in name, or
    /// a custom theme's file name (`Mine.json`).
    pub key: String,
    /// Shown in the settings dialog.
    pub name: String,
    /// `None` for built-in themes.
    pub path: Option<PathBuf>,
}

impl ThemeDescriptor {
    pub fn custom(&self) -> bool {
        self.path.is_some()
    }

    /// `Theme::availableThemes`: custom themes show as "Custom: name".
    pub fn display_name(&self) -> String {
        if self.custom() {
            format!("Custom: {}", self.name)
        } else {
            self.name.clone()
        }
    }
}

/// `Theme::builtInThemes`, in the C++ order.
pub const BUILT_IN: [(&str, &str); 4] = [
    (
        "White",
        include_str!("../../../resources/themes/White.json"),
    ),
    (
        "Light",
        include_str!("../../../resources/themes/Light.json"),
    ),
    ("Dark", include_str!("../../../resources/themes/Dark.json")),
    (
        "Black",
        include_str!("../../../resources/themes/Black.json"),
    ),
];

/// `Theme::fallbackTheme`: Dark.
pub const FALLBACK: &str = "Dark";

/// `Theme::AUTO_RELOAD_INTERVAL_MS`.
pub const AUTO_RELOAD_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TabBackgrounds {
    pub regular: Rgba,
    pub hover: Rgba,
    pub unfocused: Rgba,
}

/// `Theme::TabColors`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TabColors {
    pub text: Rgba,
    pub backgrounds: TabBackgrounds,
    pub line: TabBackgrounds,
}

impl TabColors {
    /// The background of an unselected tab under the mouse. C++ paints
    /// no hover background, and the built-in dark themes give the hover
    /// line the regular color, so nothing showed which tab the mouse is
    /// on; Julian asked for that (2026-12-19). The tab gets a little
    /// lighter (darker on a light theme).
    pub fn hover_background(&self, is_light: bool) -> Rgba {
        let [r, g, b, a] = self.backgrounds.regular;
        let shift = |c: u8| {
            if is_light {
                c.saturating_sub(18)
            } else {
                c.saturating_add(24)
            }
        };
        [shift(r), shift(g), shift(b), a]
    }
}

/// `Theme::TextColors`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextColors {
    pub regular: Rgba,
    pub caret: Rgba,
    pub link: Rgba,
    pub system: Rgba,
    pub chat_placeholder: Rgba,
}

/// `Theme::MessageBackgrounds`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MessageBackgrounds {
    pub regular: Rgba,
    pub alternate: Rgba,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowColors {
    pub background: Rgba,
    pub text: Rgba,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tabs {
    pub regular: TabColors,
    pub new_message: TabColors,
    pub highlighted: TabColors,
    pub selected: TabColors,
    pub divider_line: Rgba,
    pub live_indicator: Rgba,
    pub rerun_indicator: Rgba,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Messages {
    pub text_colors: TextColors,
    pub backgrounds: MessageBackgrounds,
    pub disabled: Rgba,
    pub selection: Rgba,
    pub highlight_animation_start: Rgba,
    pub highlight_animation_end: Rgba,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OverlayMessages {
    pub text_colors: TextColors,
    pub backgrounds: MessageBackgrounds,
    pub disabled: Rgba,
    pub selection: Rgba,
    pub background: Rgba,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scrollbars {
    pub background: Rgba,
    pub thumb: Rgba,
    pub thumb_selected: Rgba,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SplitHeader {
    pub border: Rgba,
    pub focused_border: Rgba,
    pub background: Rgba,
    pub focused_background: Rgba,
    pub text: Rgba,
    pub focused_text: Rgba,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SplitInput {
    pub background: Rgba,
    pub background_pulse: Rgba,
    pub search_highlight_background: Rgba,
    pub search_fail_text: Rgba,
    pub text: Rgba,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Splits {
    pub message_seperator: Rgba,
    pub background: Rgba,
    pub drop_preview: Rgba,
    pub drop_preview_border: Rgba,
    pub drop_target_rect: Rgba,
    pub drop_target_rect_border: Rgba,
    pub resize_handle: Rgba,
    pub resize_handle_background: Rgba,
    pub header: SplitHeader,
    pub input: SplitInput,
}

/// Every color of a theme (`class Theme`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// The key it was loaded for, after falling back.
    pub key: String,
    /// `isLightTheme`: `metadata.iconTheme` is "dark" (dark icons on a
    /// light background).
    pub is_light: bool,
    pub accent: Rgba,
    pub window: WindowColors,
    pub tabs: Tabs,
    pub messages: Messages,
    pub overlay_messages: OverlayMessages,
    pub scrollbars: Scrollbars,
    pub splits: Splits,
}

impl Default for Theme {
    fn default() -> Self {
        Theme::built_in(FALLBACK).expect("Dark is built in")
    }
}

/// `Theme::loadAvailableThemes`: the built-in themes, then every `.json`
/// file in `themes_dir` that parses, sorted by name.
pub fn available_themes(themes_dir: Option<&Path>) -> Vec<ThemeDescriptor> {
    let mut themes: Vec<_> = BUILT_IN
        .iter()
        .map(|(name, _)| ThemeDescriptor {
            key: (*name).to_owned(),
            name: (*name).to_owned(),
            path: None,
        })
        .collect();
    let Some(dir) = themes_dir else {
        return themes;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return themes;
    };
    let mut custom: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "json"))
        .collect();
    custom.sort();
    for path in custom {
        if read_json(&path).is_none() {
            tracing::warn!(path = %path.display(), "Failed to parse theme");
            continue;
        }
        let file_name = path.file_name().unwrap_or_default().to_string_lossy();
        // `QFileInfo::baseName`: up to the first dot.
        let name = file_name.split('.').next().unwrap_or_default().to_owned();
        themes.push(ThemeDescriptor {
            key: file_name.into_owned(),
            name,
            path: Some(path),
        });
    }
    themes
}

/// Which theme key to use (`Theme::update`'s `currentTheme`): with the
/// "System" theme, the light or dark system theme by the OS setting
/// (`None`, unknown, counts as dark).
pub fn current_key<'a>(
    name: &'a str,
    light_system: &'a str,
    dark_system: &'a str,
    os_prefers_light: Option<bool>,
) -> &'a str {
    if name == "System" {
        if os_prefers_light == Some(true) {
            light_system
        } else {
            dark_system
        }
    } else {
        name
    }
}

impl Theme {
    /// One of the built-in themes by key.
    pub fn built_in(key: &str) -> Option<Theme> {
        let (_, json) = BUILT_IN.iter().find(|(name, _)| *name == key)?;
        let root: Value = serde_json::from_str(json).ok()?;
        Some(Theme::parse(key, &root, None))
    }

    /// A theme from JSON text, such as one compiled in. `None` when it
    /// doesn't parse.
    pub fn from_json_str(key: &str, json: &str) -> Option<Theme> {
        let root: Value = serde_json::from_str(json).ok()?;
        Some(Theme::parse(key, &root, None))
    }

    /// `Theme::update`: the theme `key` from `available`; an unknown or
    /// unreadable theme falls back to Dark.
    pub fn load(key: &str, available: &[ThemeDescriptor]) -> Theme {
        Self::load_json(key, available).0
    }

    /// Like [`Theme::load`], also returning the JSON it was parsed from, so
    /// auto-reload can tell whether the file changed.
    pub fn load_json(key: &str, available: &[ThemeDescriptor]) -> (Theme, Value) {
        let found = available.iter().find(|t| t.key == key);
        if found.is_none() {
            tracing::warn!(key, "Theme not found, falling back to the fallback theme");
        }
        if let Some(desc) = found {
            let json = match &desc.path {
                Some(path) => read_json(path),
                None => built_in_json(&desc.key),
            };
            match json {
                Some(root) => {
                    let fallback = desc.custom().then(|| custom_fallback(&root)).flatten();
                    return (Theme::parse(&desc.key, &root, fallback.as_ref()), root);
                }
                None => {
                    tracing::warn!(key, "Theme not valid, falling back to the fallback theme");
                }
            }
        }
        let root = built_in_json(FALLBACK).expect("Dark is built in");
        (Theme::parse(FALLBACK, &root, None), root)
    }

    /// `Theme::parseFrom` / `parseColors`.
    fn parse(key: &str, root: &Value, fallback: Option<&Value>) -> Theme {
        let null = Value::Null;
        let colors = &root["colors"];
        let fb = fallback.map_or(&null, |f| &f["colors"]);
        let p = Parser;
        let tab = |json: &Value, fb: &Value| TabColors {
            text: p.color(json, fb, "text"),
            backgrounds: p.backgrounds(&json["backgrounds"], &fb["backgrounds"]),
            line: p.backgrounds(&json["line"], &fb["line"]),
        };
        let (t, tf) = (&colors["tabs"], &fb["tabs"]);
        let (m, mf) = (&colors["messages"], &fb["messages"]);
        let (o, of) = (&colors["overlayMessages"], &fb["overlayMessages"]);
        let (s, sf) = (&colors["scrollbars"], &fb["scrollbars"]);
        let (sp, spf) = (&colors["splits"], &fb["splits"]);
        let (h, hf) = (&sp["header"], &spf["header"]);
        let (i, inf) = (&sp["input"], &spf["input"]);
        Theme {
            key: key.to_owned(),
            is_light: root["metadata"]["iconTheme"].as_str() == Some("dark"),
            accent: {
                let mut accent = parse_color("#00aeef").expect("valid");
                p.parse_into(colors, fb, "accent", &mut accent);
                accent
            },
            window: WindowColors {
                background: p.color(&colors["window"], &fb["window"], "background"),
                text: p.color(&colors["window"], &fb["window"], "text"),
            },
            tabs: Tabs {
                divider_line: p.color(t, tf, "dividerLine"),
                live_indicator: p.color(t, tf, "liveIndicator"),
                rerun_indicator: p.color(t, tf, "rerunIndicator"),
                regular: tab(&t["regular"], &tf["regular"]),
                new_message: tab(&t["newMessage"], &tf["newMessage"]),
                highlighted: tab(&t["highlighted"], &tf["highlighted"]),
                selected: tab(&t["selected"], &tf["selected"]),
            },
            messages: Messages {
                text_colors: p.text_colors(&m["textColors"], &mf["textColors"]),
                backgrounds: p.message_backgrounds(&m["backgrounds"], &mf["backgrounds"]),
                disabled: p.color(m, mf, "disabled"),
                selection: p.color(m, mf, "selection"),
                highlight_animation_start: p.color(m, mf, "highlightAnimationStart"),
                highlight_animation_end: p.color(m, mf, "highlightAnimationEnd"),
            },
            overlay_messages: OverlayMessages {
                text_colors: p.text_colors(&o["textColors"], &of["textColors"]),
                backgrounds: p.message_backgrounds(&o["backgrounds"], &of["backgrounds"]),
                disabled: p.color(o, of, "disabled"),
                selection: p.color(o, of, "selection"),
                background: p.color(o, of, "background"),
            },
            scrollbars: Scrollbars {
                background: p.color(s, sf, "background"),
                thumb: p.color(s, sf, "thumb"),
                thumb_selected: p.color(s, sf, "thumbSelected"),
            },
            splits: Splits {
                message_seperator: p.color(sp, spf, "messageSeperator"),
                background: p.color(sp, spf, "background"),
                drop_preview: p.color(sp, spf, "dropPreview"),
                drop_preview_border: p.color(sp, spf, "dropPreviewBorder"),
                drop_target_rect: p.color(sp, spf, "dropTargetRect"),
                drop_target_rect_border: p.color(sp, spf, "dropTargetRectBorder"),
                resize_handle: p.color(sp, spf, "resizeHandle"),
                resize_handle_background: p.color(sp, spf, "resizeHandleBackground"),
                header: SplitHeader {
                    border: p.color(h, hf, "border"),
                    focused_border: p.color(h, hf, "focusedBorder"),
                    background: p.color(h, hf, "background"),
                    focused_background: p.color(h, hf, "focusedBackground"),
                    text: p.color(h, hf, "text"),
                    focused_text: p.color(h, hf, "focusedText"),
                },
                input: SplitInput {
                    background: p.color(i, inf, "background"),
                    background_pulse: p.color(i, inf, "backgroundPulse"),
                    search_highlight_background: p.color(i, inf, "searchHighlightBackground"),
                    search_fail_text: p.color(i, inf, "searchFailText"),
                    text: p.color(i, inf, "text"),
                },
            },
        }
    }
}

/// `parseInto`, plus the small helpers built on it.
struct Parser;

impl Parser {
    /// `parseInto`: the color at `key` in `obj`, else in `fallback`; a
    /// missing or invalid color leaves `color` as it was.
    fn parse_into(&self, obj: &Value, fallback: &Value, key: &str, color: &mut Rgba) {
        let from = |o: &Value| {
            let text = o[key].as_str()?;
            let parsed = parse_color(text);
            if parsed.is_none() {
                tracing::warn!("While parsing {key}: '{text}' isn't a valid color.");
            }
            parsed
        };
        match from(obj).or_else(|| from(fallback)) {
            Some(c) => *color = c,
            None => tracing::warn!(
                "{key} was expected but not found in the current theme, and no fallback value found."
            ),
        }
    }

    /// A default-constructed `QColor` is invalid; it draws as transparent
    /// black, which is what an unset color here is.
    fn color(&self, obj: &Value, fallback: &Value, key: &str) -> Rgba {
        let mut color = [0, 0, 0, 0];
        self.parse_into(obj, fallback, key, &mut color);
        color
    }

    fn backgrounds(&self, obj: &Value, fb: &Value) -> TabBackgrounds {
        TabBackgrounds {
            regular: self.color(obj, fb, "regular"),
            hover: self.color(obj, fb, "hover"),
            unfocused: self.color(obj, fb, "unfocused"),
        }
    }

    fn text_colors(&self, obj: &Value, fb: &Value) -> TextColors {
        TextColors {
            regular: self.color(obj, fb, "regular"),
            caret: self.color(obj, fb, "caret"),
            link: self.color(obj, fb, "link"),
            system: self.color(obj, fb, "system"),
            chat_placeholder: self.color(obj, fb, "chatPlaceholder"),
        }
    }

    fn message_backgrounds(&self, obj: &Value, fb: &Value) -> MessageBackgrounds {
        MessageBackgrounds {
            regular: self.color(obj, fb, "regular"),
            alternate: self.color(obj, fb, "alternate"),
        }
    }
}

fn built_in_json(key: &str) -> Option<Value> {
    let (_, json) = BUILT_IN.iter().find(|(name, _)| *name == key)?;
    serde_json::from_str(json).ok()
}

/// `loadThemeFromPath`: the file's JSON if it is an object.
fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<Value>(&text) {
        Ok(v) if v.is_object() => Some(v),
        Ok(_) => None,
        Err(err) => {
            tracing::warn!(path = %path.display(), %err, "Failed to parse theme");
            None
        }
    }
}

/// A custom theme's fallback: `metadata.fallbackTheme` (any case), else
/// Light for light themes and Dark otherwise.
fn custom_fallback(root: &Value) -> Option<Value> {
    let is_light = root["metadata"]["iconTheme"].as_str() == Some("dark");
    let name = root["metadata"]["fallbackTheme"]
        .as_str()
        .unwrap_or(if is_light { "Light" } else { "Dark" });
    let key = BUILT_IN
        .iter()
        .map(|(k, _)| *k)
        .find(|k| k.eq_ignore_ascii_case(name))?;
    built_in_json(key)
}

/// Reads a color the way `QColor(QString)` does: `#rgb`, `#rrggbb`,
/// `#aarrggbb`, `#rrrgggbbb`, `#rrrrggggbbbb`, or an SVG color name.
pub fn parse_color(text: &str) -> Option<Rgba> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let n = |s: &str| u32::from_str_radix(s, 16).ok();
        // Scales an `bits`-wide channel to 8 bits like Qt (keeps the top bits).
        let ch = |s: &str| -> Option<u8> {
            let v = n(s)?;
            Some(match s.len() {
                1 => (v * 0x11) as u8,
                2 => v as u8,
                3 => (v >> 4) as u8,
                _ => (v >> 8) as u8,
            })
        };
        return match hex.len() {
            3 | 6 | 9 | 12 => {
                let w = hex.len() / 3;
                Some([ch(&hex[..w])?, ch(&hex[w..2 * w])?, ch(&hex[2 * w..])?, 255])
            }
            8 => Some([
                ch(&hex[2..4])?,
                ch(&hex[4..6])?,
                ch(&hex[6..8])?,
                ch(&hex[..2])?,
            ]),
            _ => None,
        };
    }
    let lower = text.to_ascii_lowercase();
    if lower == "transparent" {
        return Some([0, 0, 0, 0]);
    }
    let (_, rgb) = SVG_COLORS.iter().find(|(name, _)| *name == lower)?;
    Some([(rgb >> 16) as u8, (rgb >> 8) as u8, *rgb as u8, 255])
}

/// The SVG 1.0 color names `QColor` accepts.
#[rustfmt::skip]
const SVG_COLORS: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff),
    ("aquamarine", 0x7fffd4), ("azure", 0xf0ffff), ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4), ("black", 0x000000), ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff), ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887), ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e), ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c), ("cyan", 0x00ffff),
    ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9), ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9),
    ("darkkhaki", 0xbdb76b), ("darkmagenta", 0x8b008b), ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc), ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f), ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f), ("darkslategrey", 0x2f4f4f), ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3), ("deeppink", 0xff1493), ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969), ("dimgrey", 0x696969), ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff), ("gainsboro", 0xdcdcdc), ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700), ("goldenrod", 0xdaa520), ("gray", 0x808080),
    ("grey", 0x808080), ("green", 0x008000), ("greenyellow", 0xadff2f),
    ("honeydew", 0xf0fff0), ("hotpink", 0xff69b4), ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082), ("ivory", 0xfffff0), ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa), ("lavenderblush", 0xfff0f5), ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6), ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff), ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3), ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a), ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899), ("lightslategrey", 0x778899), ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0), ("lime", 0x00ff00), ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6), ("magenta", 0xff00ff), ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd), ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db), ("mediumseagreen", 0x3cb371), ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a), ("mediumturquoise", 0x48d1cc), ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970), ("mintcream", 0xf5fffa), ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5), ("navajowhite", 0xffdead), ("navy", 0x000080),
    ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500), ("orangered", 0xff4500), ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98), ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5), ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f), ("pink", 0xffc0cb), ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6), ("purple", 0x800080), ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f), ("royalblue", 0x4169e1), ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072), ("sandybrown", 0xf4a460), ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee), ("sienna", 0xa0522d), ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb), ("slateblue", 0x6a5acd), ("slategray", 0x708090),
    ("slategrey", 0x708090), ("snow", 0xfffafa), ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4), ("tan", 0xd2b48c), ("teal", 0x008080),
    ("thistle", 0xd8bfd8), ("tomato", 0xff6347), ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee), ("wheat", 0xf5deb3), ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5), ("yellow", 0xffff00), ("yellowgreen", 0x9acd32),
];

/// Auto-reload (`Theme::setAutoReload`, `/c2-theme-autoreload`): re-reads
/// the current theme every [`AUTO_RELOAD_INTERVAL`] and reports a new
/// theme only when its JSON changed.
#[derive(Debug, Default)]
pub struct AutoReload {
    last: Option<Value>,
    last_check: Option<std::time::Instant>,
}

impl AutoReload {
    /// A changed theme, or `None` if it's too soon to check or nothing
    /// changed.
    pub fn poll(
        &mut self,
        key: &str,
        available: &[ThemeDescriptor],
        now: std::time::Instant,
    ) -> Option<Theme> {
        if self
            .last_check
            .is_some_and(|t| now.duration_since(t) < AUTO_RELOAD_INTERVAL)
        {
            return None;
        }
        self.last_check = Some(now);
        let (theme, json) = Theme::load_json(key, available);
        if self.last.as_ref() == Some(&json) {
            return None;
        }
        self.last = Some(json);
        Some(theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qcolor_strings() {
        assert_eq!(parse_color("#00aeef"), Some([0x00, 0xae, 0xef, 255]));
        assert_eq!(parse_color("#000"), Some([0, 0, 0, 255]));
        assert_eq!(parse_color("#fa3"), Some([0xff, 0xaa, 0x33, 255]));
        assert_eq!(parse_color("#99191919"), Some([0x19, 0x19, 0x19, 0x99]));
        assert_eq!(parse_color("transparent"), Some([0, 0, 0, 0]));
        assert_eq!(parse_color("Red"), Some([255, 0, 0, 255]));
        assert_eq!(parse_color("#12"), None);
        assert_eq!(parse_color("nope"), None);
    }

    #[test]
    fn built_in_themes_have_every_color() {
        for (key, _) in BUILT_IN {
            let theme = Theme::built_in(key).unwrap();
            assert_eq!(theme.key, key);
            // Every built-in theme sets these; none is left unset.
            assert_ne!(theme.window.background, [0; 4], "{key}");
            assert_ne!(theme.messages.text_colors.regular, [0; 4], "{key}");
            assert_ne!(theme.splits.header.focused_text, [0; 4], "{key}");
            assert_ne!(theme.tabs.selected.line.regular, [0; 4], "{key}");
        }
        let dark = Theme::built_in("Dark").unwrap();
        assert!(!dark.is_light);
        assert_eq!(dark.messages.backgrounds.regular, [0x19, 0x19, 0x19, 255]);
        assert_eq!(dark.window.background, [0x11, 0x11, 0x11, 255]);
        assert_eq!(dark.overlay_messages.background, [0, 0, 0, 255]);
        assert!(Theme::built_in("White").unwrap().is_light);
        assert!(Theme::built_in("Light").unwrap().is_light);
        assert!(!Theme::built_in("Black").unwrap().is_light);
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("c2-theme-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn custom_themes_fall_back_key_by_key() {
        let dir = temp("custom");
        std::fs::write(
            dir.join("Mine.json"),
            r##"{"metadata":{"iconTheme":"dark","fallbackTheme":"white"},
                "colors":{"window":{"background":"#123456"}}}"##,
        )
        .unwrap();
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        std::fs::write(dir.join("notes.txt"), "{}").unwrap();
        let available = available_themes(Some(&dir));
        let keys: Vec<_> = available.iter().map(|t| t.display_name()).collect();
        assert_eq!(keys, ["White", "Light", "Dark", "Black", "Custom: Mine"]);

        let theme = Theme::load("Mine.json", &available);
        let white = Theme::built_in("White").unwrap();
        assert_eq!(theme.window.background, [0x12, 0x34, 0x56, 255]);
        assert_eq!(theme.messages, white.messages);
        assert!(theme.is_light);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_theme_falls_back_to_dark() {
        let available = available_themes(None);
        assert_eq!(Theme::load("Nope", &available).key, "Dark");
        assert_eq!(Theme::load("Black", &available).key, "Black");
    }

    #[test]
    fn system_theme_follows_os() {
        assert_eq!(current_key("System", "White", "Black", Some(true)), "White");
        assert_eq!(
            current_key("System", "White", "Black", Some(false)),
            "Black"
        );
        assert_eq!(current_key("System", "White", "Black", None), "Black");
        assert_eq!(current_key("Light", "White", "Black", Some(false)), "Light");
    }

    #[test]
    fn auto_reload_reports_changes_only() {
        let dir = temp("reload");
        let file = dir.join("R.json");
        std::fs::write(&file, r##"{"colors":{"accent":"#111111"}}"##).unwrap();
        let available = available_themes(Some(&dir));
        let mut reload = AutoReload::default();
        let t0 = std::time::Instant::now();
        assert!(reload.poll("R.json", &available, t0).is_some());
        assert!(
            reload
                .poll("R.json", &available, t0 + AUTO_RELOAD_INTERVAL)
                .is_none()
        );
        std::fs::write(&file, r##"{"colors":{"accent":"#222222"}}"##).unwrap();
        // Too soon.
        assert!(
            reload
                .poll("R.json", &available, t0 + AUTO_RELOAD_INTERVAL)
                .is_none()
        );
        let theme = reload
            .poll("R.json", &available, t0 + AUTO_RELOAD_INTERVAL * 2)
            .unwrap();
        assert_eq!(theme.accent, [0x22, 0x22, 0x22, 255]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
