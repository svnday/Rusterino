//! The GPUI theme customizer's model (Rusterino's own): colors the user
//! picked for parts of the window, laid over the current look or theme.
//! Saved in `/appearance/gpuiCustomColors` as a JSON object of part id to
//! `#rrggbb`.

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

/// The saved custom colors, part id to color.
pub fn load(settings: &Settings) -> BTreeMap<String, Rgba> {
    let text = settings.get(&keys::GPUI_CUSTOM_COLORS);
    let map: BTreeMap<String, String> = serde_json::from_str(&text).unwrap_or_default();
    map.into_iter()
        .filter(|(id, _)| PARTS.iter().any(|p| p.id == id))
        .filter_map(|(id, hex)| Some((id, parse_color(&hex)?)))
        .collect()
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
    settings.set(
        &keys::GPUI_CUSTOM_COLORS,
        serde_json::to_string(&map).unwrap_or_default(),
    );
}

/// Forgets every custom color.
pub fn reset(settings: &mut Settings) {
    settings.set(&keys::GPUI_CUSTOM_COLORS, String::new());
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
        3 | 6 => parse_color(&format!("#{hex}")),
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
    fn hex_round_trips() {
        assert_eq!(parse_hex("#E5484D"), Some([0xe5, 0x48, 0x4d, 0xff]));
        assert_eq!(parse_hex("fff"), Some([255, 255, 255, 255]));
        assert_eq!(parse_hex("#12345"), None);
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
