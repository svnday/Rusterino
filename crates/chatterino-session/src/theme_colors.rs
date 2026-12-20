//! The GPUI theme customizer's model (Rusterino's own): colors the user
//! picked for parts of the window, laid over the current look or theme.
//! Saved in `/appearance/gpuiCustomColors` as a JSON object of part id to
//! `#rrggbb`.
//!
//! Saved themes: a look, its colors and a font under a name, kept in
//! `/appearance/gpuiSavedLooks` and picked in the Look dropdown as
//! `saved:<name>`. While one is picked, the colors and the font the
//! customizer edits are that theme's.

use std::collections::BTreeMap;

use chatterino_core::theme::{Rgba, Theme, parse_color};
use chatterino_settings::{Settings, keys};

/// One part of the window the user can recolor.
pub struct Part {
    pub id: &'static str,
    pub label: &'static str,
    /// What it changes, for the page.
    pub hint: &'static str,
    apply: fn(&mut Theme, Rgba),
    read: fn(&Theme) -> Rgba,
}

pub const PARTS: &[Part] = &[
    Part {
        id: "accent",
        label: "Accent",
        hint: "Selected tab line, mention marks, live dots",
        apply: |t, c| {
            t.accent = c;
            t.tabs.selected.line = all(c);
            t.tabs.highlighted.line = all(c);
            t.tabs.live_indicator = c;
        },
        read: |t| t.accent,
    },
    Part {
        id: "window",
        label: "Window and tab bar",
        hint: "Behind the tabs and between splits",
        apply: |t, c| {
            t.window.background = c;
            t.splits.background = c;
            t.tabs.divider_line = c;
            for tab in [
                &mut t.tabs.regular,
                &mut t.tabs.new_message,
                &mut t.tabs.highlighted,
            ] {
                tab.backgrounds.regular = c;
                tab.backgrounds.unfocused = c;
            }
            t.tabs.regular.line = all(c);
            t.tabs.new_message.line = all(c);
        },
        read: |t| t.window.background,
    },
    Part {
        id: "selected_tab",
        label: "Selected tab",
        hint: "The open tab's background",
        apply: |t, c| t.tabs.selected.backgrounds = all(c),
        read: |t| t.tabs.selected.backgrounds.regular,
    },
    Part {
        id: "tab_text",
        label: "Tab text",
        hint: "Names of the tabs that aren't open",
        apply: |t, c| t.tabs.regular.text = c,
        read: |t| t.tabs.regular.text,
    },
    Part {
        id: "header",
        label: "Split header",
        hint: "The bar with the channel name",
        apply: |t, c| {
            t.splits.header.background = c;
            t.splits.header.focused_background = c;
        },
        read: |t| t.splits.header.background,
    },
    Part {
        id: "header_text",
        label: "Split header text",
        hint: "Channel names in the headers",
        apply: |t, c| {
            t.splits.header.text = c;
            t.splits.header.focused_text = c;
        },
        read: |t| t.splits.header.focused_text,
    },
    Part {
        id: "chat",
        label: "Chat background",
        hint: "Behind the messages",
        apply: |t, c| t.messages.backgrounds.regular = c,
        read: |t| t.messages.backgrounds.regular,
    },
    Part {
        id: "alternate",
        label: "Alternate rows",
        hint: "Every other message, when alternating is on",
        apply: |t, c| t.messages.backgrounds.alternate = c,
        read: |t| t.messages.backgrounds.alternate,
    },
    Part {
        id: "text",
        label: "Message text",
        hint: "What people write",
        apply: |t, c| t.messages.text_colors.regular = c,
        read: |t| t.messages.text_colors.regular,
    },
    Part {
        id: "system",
        label: "System text",
        hint: "Timestamps, timeouts and notices",
        apply: |t, c| t.messages.text_colors.system = c,
        read: |t| t.messages.text_colors.system,
    },
    Part {
        id: "link",
        label: "Links",
        hint: "Links in messages",
        apply: |t, c| t.messages.text_colors.link = c,
        read: |t| t.messages.text_colors.link,
    },
    Part {
        id: "input",
        label: "Message box",
        hint: "Where you type",
        apply: |t, c| t.splits.input.background = c,
        read: |t| t.splits.input.background,
    },
    Part {
        id: "input_text",
        label: "Message box text",
        hint: "What you type",
        apply: |t, c| {
            t.splits.input.text = c;
            t.messages.text_colors.caret = c;
        },
        read: |t| t.splits.input.text,
    },
    Part {
        id: "border",
        label: "Borders",
        hint: "Lines around headers, cards and the message box",
        apply: |t, c| {
            t.splits.header.border = c;
            t.splits.header.focused_border = c;
            t.splits.message_seperator = c;
        },
        read: |t| t.splits.header.border,
    },
    Part {
        id: "scrollbar",
        label: "Scrollbar",
        hint: "The scrollbar's handle",
        apply: |t, c| {
            t.scrollbars.thumb = c;
            t.scrollbars.thumb_selected = c;
        },
        read: |t| t.scrollbars.thumb,
    },
];

fn all(c: Rgba) -> chatterino_core::theme::TabBackgrounds {
    chatterino_core::theme::TabBackgrounds {
        regular: c,
        hover: c,
        unfocused: c,
    }
}

impl Part {
    /// The part's color in `theme`, before any custom color.
    pub fn color_in(&self, theme: &Theme) -> Rgba {
        (self.read)(theme)
    }
}

/// What the Look setting stores for a saved theme: this, then its name.
pub const SAVED_PREFIX: &str = "saved:";

/// A theme the user saved under a name.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SavedLook {
    /// The built-in look it starts from (`classic`, `ember`, ...).
    pub look: String,
    /// Part id to `#rrggbb`.
    #[serde(default)]
    pub colors: BTreeMap<String, String>,
    /// The chat font; `None` keeps the font setting.
    #[serde(default)]
    pub font: Option<String>,
    /// See-through window; `None` keeps the transparency settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transparency: Option<Transparency>,
}

/// The see-through window options (GPUI on Windows).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Transparency {
    /// On for any look (Prism is see-through either way).
    pub on: bool,
    /// How see-through the panels are, 0 (solid) to [`MAX_TRANSPARENCY`] %.
    pub amount: i32,
    /// What shows behind: one of [`BACKDROPS`].
    pub backdrop: String,
}

/// The highest transparency, in percent: past it text gets hard to read.
pub const MAX_TRANSPARENCY: i32 = 85;
/// The backdrop values and their labels.
pub const BACKDROPS: [(&str, &str); 3] = [
    ("blur", "Blurred desktop"),
    ("frosted", "Frosted (acrylic)"),
    ("clear", "Clear desktop"),
];

impl Transparency {
    /// In range, with a known backdrop.
    fn checked(mut self) -> Self {
        self.amount = self.amount.clamp(0, MAX_TRANSPARENCY);
        if !BACKDROPS.iter().any(|(id, _)| *id == self.backdrop) {
            self.backdrop = "blur".to_owned();
        }
        self
    }
}

/// The transparency in use: the picked saved theme's, else the settings.
pub fn transparency(settings: &Settings) -> Transparency {
    active_saved(settings)
        .and_then(|(_, saved)| saved.transparency)
        .unwrap_or_else(|| Transparency {
            on: settings.get(&keys::GPUI_TRANSPARENT),
            amount: settings.get(&keys::GLASS_TRANSPARENCY),
            backdrop: settings.get(&keys::GLASS_BACKDROP),
        })
        .checked()
}

/// Changes the transparency, in the picked saved theme if there is one.
pub fn set_transparency(settings: &mut Settings, t: Transparency) {
    let t = t.checked();
    if let Some((name, mut saved)) = active_saved(settings) {
        saved.transparency = Some(t);
        let mut looks = saved_looks(settings);
        looks.insert(name, saved);
        store_saved(settings, &looks);
    } else {
        settings.set(&keys::GPUI_TRANSPARENT, t.on);
        settings.set(&keys::GLASS_TRANSPARENCY, t.amount);
        settings.set(&keys::GLASS_BACKDROP, t.backdrop);
    }
}

/// Every saved theme, by name.
pub fn saved_looks(settings: &Settings) -> BTreeMap<String, SavedLook> {
    serde_json::from_str(&settings.get(&keys::GPUI_SAVED_LOOKS)).unwrap_or_default()
}

fn store_saved(settings: &mut Settings, looks: &BTreeMap<String, SavedLook>) {
    settings.set(
        &keys::GPUI_SAVED_LOOKS,
        serde_json::to_string(looks).unwrap_or_default(),
    );
}

/// The saved theme picked in the Look dropdown, if one is.
pub fn active_saved(settings: &Settings) -> Option<(String, SavedLook)> {
    let value = settings.get(&keys::GPUI_LOOK);
    let name = value.strip_prefix(SAVED_PREFIX)?;
    let look = saved_looks(settings).remove(name)?;
    Some((name.to_owned(), look))
}

/// The built-in look in use: the picked one, or the one a picked saved
/// theme starts from.
pub fn base_look(settings: &Settings) -> String {
    match active_saved(settings) {
        Some((_, saved)) => saved.look,
        None => settings.get(&keys::GPUI_LOOK),
    }
}

/// The chat font: a picked saved theme's, else the font setting.
pub fn font(settings: &Settings) -> String {
    active_saved(settings)
        .and_then(|(_, saved)| saved.font)
        .unwrap_or_else(|| settings.get(&keys::CHAT_FONT_FAMILY))
}

/// Changes the chat font, in the picked saved theme if there is one.
pub fn set_font(settings: &mut Settings, family: String) {
    if let Some((name, mut saved)) = active_saved(settings) {
        saved.font = Some(family);
        let mut looks = saved_looks(settings);
        looks.insert(name, saved);
        store_saved(settings, &looks);
    } else {
        settings.set(&keys::CHAT_FONT_FAMILY, family);
    }
}

fn parse_map(map: BTreeMap<String, String>) -> BTreeMap<String, Rgba> {
    map.into_iter()
        .filter(|(id, _)| PARTS.iter().any(|p| p.id == id))
        .filter_map(|(id, hex)| Some((id, parse_color(&hex)?)))
        .collect()
}

/// The custom colors in use, part id to color: the picked saved theme's,
/// else the unsaved ones.
pub fn load(settings: &Settings) -> BTreeMap<String, Rgba> {
    if let Some((_, saved)) = active_saved(settings) {
        return parse_map(saved.colors);
    }
    let text = settings.get(&keys::GPUI_CUSTOM_COLORS);
    parse_map(serde_json::from_str(&text).unwrap_or_default())
}

/// Stores the colors in use, where [`load`] reads them.
fn store(settings: &mut Settings, map: BTreeMap<String, String>) {
    if let Some((name, mut saved)) = active_saved(settings) {
        saved.colors = map;
        let mut looks = saved_looks(settings);
        looks.insert(name, saved);
        store_saved(settings, &looks);
    } else if map.is_empty() {
        settings.set(&keys::GPUI_CUSTOM_COLORS, String::new());
    } else {
        settings.set(
            &keys::GPUI_CUSTOM_COLORS,
            serde_json::to_string(&map).unwrap_or_default(),
        );
    }
}

/// Sets one part's custom color, or clears it with `None`.
pub fn set(settings: &mut Settings, id: &str, color: Option<Rgba>) {
    let mut map: BTreeMap<String, String> = load(settings)
        .into_iter()
        .map(|(id, c)| (id, to_hex(c)))
        .collect();
    match color {
        Some(c) => map.insert(id.to_owned(), to_hex(c)),
        None => map.remove(id),
    };
    store(settings, map);
}

/// Forgets every custom color (of the picked saved theme, if any).
pub fn reset(settings: &mut Settings) {
    store(settings, BTreeMap::new());
}

/// Saves the look, colors and font in use as `name` (replacing a theme
/// of that name) and picks it. `false` for an empty name.
pub fn save_as(settings: &mut Settings, name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return false;
    }
    let saved = SavedLook {
        look: base_look(settings),
        colors: load(settings)
            .into_iter()
            .map(|(id, c)| (id, to_hex(c)))
            .collect(),
        font: Some(font(settings)),
        transparency: Some(transparency(settings)),
    };
    let mut looks = saved_looks(settings);
    looks.insert(name.to_owned(), saved);
    store_saved(settings, &looks);
    settings.set(&keys::GPUI_LOOK, format!("{SAVED_PREFIX}{name}"));
    true
}

/// Deletes the saved theme `name`; if it was picked, its base look is
/// picked instead.
pub fn delete_saved(settings: &mut Settings, name: &str) {
    let mut looks = saved_looks(settings);
    let Some(saved) = looks.remove(name) else {
        return;
    };
    store_saved(settings, &looks);
    if settings.get(&keys::GPUI_LOOK) == format!("{SAVED_PREFIX}{name}") {
        settings.set(&keys::GPUI_LOOK, saved.look);
    }
}

/// Renames the saved theme `old` to `new`, keeping it picked if it was.
/// `false` when `new` is empty or another theme already has that name.
pub fn rename_saved(settings: &mut Settings, old: &str, new: &str) -> bool {
    let new = new.trim();
    let mut looks = saved_looks(settings);
    if new.is_empty() || looks.contains_key(new) {
        return false;
    }
    let Some(saved) = looks.remove(old) else {
        return false;
    };
    looks.insert(new.to_owned(), saved);
    store_saved(settings, &looks);
    if settings.get(&keys::GPUI_LOOK) == format!("{SAVED_PREFIX}{old}") {
        settings.set(&keys::GPUI_LOOK, format!("{SAVED_PREFIX}{new}"));
    }
    true
}

/// What starts a theme share code.
pub const SHARE_PREFIX: &str = "RUSTERINO-THEME-1:";

#[derive(serde::Serialize, serde::Deserialize)]
struct Shared {
    name: String,
    #[serde(flatten)]
    look: SavedLook,
}

/// A text code for the theme in use (look, colors, font), for others to
/// import: [`SHARE_PREFIX`] then base64url JSON. Named after the picked
/// saved theme, else "Shared theme".
pub fn share_code(settings: &Settings) -> String {
    let name = active_saved(settings).map_or_else(|| "Shared theme".to_owned(), |(n, _)| n);
    let shared = Shared {
        name,
        look: SavedLook {
            look: base_look(settings),
            colors: load(settings)
                .into_iter()
                .map(|(id, c)| (id, to_hex(c)))
                .collect(),
            font: Some(font(settings)),
            transparency: Some(transparency(settings)),
        },
    };
    let json = serde_json::to_string(&shared).unwrap_or_default();
    format!("{SHARE_PREFIX}{}", base64url::encode(json.as_bytes()))
}

/// Adds the theme in a share code as a saved theme and picks it. Returns
/// its name (a number is added when a different theme has the name).
pub fn import_code(settings: &mut Settings, code: &str) -> Result<String, &'static str> {
    let body = code
        .trim()
        .strip_prefix(SHARE_PREFIX)
        .ok_or("That isn't a Rusterino theme code.")?;
    let bytes = base64url::decode(body.trim()).ok_or("The theme code is damaged.")?;
    let shared: Shared =
        serde_json::from_slice(&bytes).map_err(|_| "The theme code is damaged.")?;
    let mut look = shared.look;
    if !crate::settings_pages::gpui::LOOKS
        .iter()
        .any(|(id, _)| *id == look.look)
    {
        look.look = "classic".to_owned();
    }
    look.transparency = look.transparency.map(Transparency::checked);
    look.colors
        .retain(|id, hex| PARTS.iter().any(|p| p.id == id) && parse_color(hex).is_some());
    let base: String = shared.name.trim().chars().take(40).collect();
    let base = if base.is_empty() {
        "Shared theme".to_owned()
    } else {
        base
    };
    let mut looks = saved_looks(settings);
    let mut name = base.clone();
    let mut n = 2;
    while looks.get(&name).is_some_and(|existing| *existing != look) {
        name = format!("{base} ({n})");
        n += 1;
    }
    looks.insert(name.clone(), look);
    store_saved(settings, &looks);
    settings.set(&keys::GPUI_LOOK, format!("{SAVED_PREFIX}{name}"));
    Ok(name)
}

/// Unpadded URL-safe base64, for share codes.
mod base64url {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

    pub fn encode(data: &[u8]) -> String {
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for chunk in data.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..=chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            }
        }
        out
    }

    pub fn decode(text: &str) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(text.len() * 3 / 4);
        let (mut acc, mut bits) = (0u32, 0u32);
        for c in text.bytes().filter(|c| !c.is_ascii_whitespace()) {
            let v = ALPHABET.iter().position(|&a| a == c)? as u32;
            acc = (acc << 6) | v;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
                acc &= (1 << bits) - 1;
            }
        }
        Some(out)
    }
}

/// Lays the custom colors over `theme`.
pub fn apply(theme: &mut Theme, custom: &BTreeMap<String, Rgba>) {
    for part in PARTS {
        if let Some(c) = custom.get(part.id) {
            (part.apply)(theme, *c);
        }
    }
}

/// `#rrggbb` (alpha is dropped; the customizer picks opaque colors).
pub fn to_hex([r, g, b, _]: Rgba) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// A typed hex code: `#rgb`, `#rrggbb`, with or without `#`.
pub fn parse_hex(text: &str) -> Option<Rgba> {
    let hex = text.trim().trim_start_matches('#');
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        // 8: `#AARRGGBB` as in Chatterino themes; the alpha is dropped,
        // as custom colors are solid.
        3 | 6 | 8 => parse_color(&format!("#{hex}")).map(|[r, g, b, _]| [r, g, b, 255]),
        _ => None,
    }
}

/// Hue (0..360), saturation and value (0..1) to a color.
pub fn from_hsv(h: f32, s: f32, v: f32) -> Rgba {
    let h = h.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let byte = |f: f32| ((f + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [byte(r), byte(g), byte(b), 255]
}

/// A color to hue (0..360), saturation and value (0..1).
pub fn to_hsv([r, g, b, _]: Rgba) -> (f32, f32, f32) {
    let (r, g, b) = (
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_themes_keep_their_own_colors_and_font() {
        let mut s = Settings::in_memory();
        s.set(&keys::GPUI_LOOK, "ember".to_owned());
        set(&mut s, "accent", Some([1, 2, 3, 255]));
        assert!(save_as(&mut s, "Mine"));
        assert_eq!(s.get(&keys::GPUI_LOOK), "saved:Mine");
        assert_eq!(base_look(&s), "ember");
        // Edits now go to the saved theme, not the unsaved colors.
        set(&mut s, "accent", Some([9, 9, 9, 255]));
        set_font(&mut s, "Consolas".to_owned());
        assert_eq!(load(&s)["accent"], [9, 9, 9, 255]);
        assert_eq!(font(&s), "Consolas");
        delete_saved(&mut s, "Mine");
        assert_eq!(s.get(&keys::GPUI_LOOK), "ember");
        assert_eq!(load(&s)["accent"], [1, 2, 3, 255]);
        assert!(saved_looks(&s).is_empty());
    }

    #[test]
    fn rename_keeps_the_theme_picked() {
        let mut s = Settings::in_memory();
        assert!(save_as(&mut s, "Mine"));
        assert!(save_as(&mut s, "Other"));
        s.set(&keys::GPUI_LOOK, format!("{SAVED_PREFIX}Mine"));
        assert!(!rename_saved(&mut s, "Mine", "Other"));
        assert!(!rename_saved(&mut s, "Mine", "  "));
        assert!(rename_saved(&mut s, "Mine", "Renamed"));
        assert_eq!(active_saved(&s).map(|(n, _)| n).as_deref(), Some("Renamed"));
        assert!(!saved_looks(&s).contains_key("Mine"));
    }

    #[test]
    fn share_codes_round_trip() {
        let mut a = Settings::in_memory();
        a.set(&keys::GPUI_LOOK, "neon".to_owned());
        set(&mut a, "accent", Some([1, 2, 3, 255]));
        set_transparency(
            &mut a,
            Transparency {
                on: true,
                amount: 99,
                backdrop: "clear".to_owned(),
            },
        );
        assert_eq!(transparency(&a).amount, MAX_TRANSPARENCY);
        assert!(save_as(&mut a, "Mine"));
        let code = share_code(&a);
        assert!(code.starts_with(SHARE_PREFIX));

        let mut b = Settings::in_memory();
        assert_eq!(import_code(&mut b, &code), Ok("Mine".to_owned()));
        assert_eq!(base_look(&b), "neon");
        assert_eq!(load(&b)["accent"], [1, 2, 3, 255]);
        assert_eq!(transparency(&b), transparency(&a));
        // The same theme again is not duplicated; a different one is renamed.
        assert_eq!(import_code(&mut b, &code), Ok("Mine".to_owned()));
        set(&mut b, "accent", Some([7, 7, 7, 255]));
        assert_eq!(import_code(&mut b, &code), Ok("Mine (2)".to_owned()));
        assert!(import_code(&mut b, "hello").is_err());
        assert!(import_code(&mut b, &format!("{SHARE_PREFIX}!!")).is_err());
        for len in 0..8 {
            let data: Vec<u8> = (0..len).map(|i| i * 37 + 5).collect();
            assert_eq!(base64url::decode(&base64url::encode(&data)), Some(data));
        }
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(parse_hex("#E5484D"), Some([0xe5, 0x48, 0x4d, 0xff]));
        assert_eq!(parse_hex("fff"), Some([255, 255, 255, 255]));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#80E5484D"), Some([0xe5, 0x48, 0x4d, 0xff]));
        assert_eq!(parse_hex(" E5484D "), Some([0xe5, 0x48, 0x4d, 0xff]));
        assert_eq!(parse_hex("zzzzzz"), None);
        assert_eq!(to_hex([0xe5, 0x48, 0x4d, 0xff]), "#e5484d");
    }

    #[test]
    fn hsv_round_trips() {
        for c in [
            [229, 72, 77, 255],
            [0, 0, 0, 255],
            [255, 255, 255, 255],
            [18, 200, 90, 255],
        ] {
            let (h, s, v) = to_hsv(c);
            assert_eq!(from_hsv(h, s, v), c);
        }
    }

    #[test]
    fn custom_colors_are_saved_and_applied() {
        let mut settings = Settings::in_memory();
        set(&mut settings, "chat", Some([1, 2, 3, 255]));
        set(&mut settings, "accent", Some([9, 9, 9, 255]));
        set(&mut settings, "accent", None);
        let custom = load(&settings);
        assert_eq!(custom.len(), 1);
        let mut theme = Theme::default();
        apply(&mut theme, &custom);
        assert_eq!(theme.messages.backgrounds.regular, [1, 2, 3, 255]);
        reset(&mut settings);
        assert!(load(&settings).is_empty());
    }
}
