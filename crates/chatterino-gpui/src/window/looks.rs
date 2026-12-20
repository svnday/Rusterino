//! GPUI looks (Rusterino's own, GPUI only): whole-window styles picked
//! in Settings > GPUI > Look. Each one brings its own colors (a theme
//! compiled in from `resources/themes/gpui`) and its own shapes for the
//! tabs, splits and input. "Classic" keeps the user's theme and
//! Chatterino's shapes.

use chatterino_core::notebook_layout::TabLocation;
use chatterino_core::theme::Theme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Look {
    #[default]
    Classic,
    /// Warm dark, rounded pill tabs, a rounded input.
    Ember,
    /// Near-black, each split a floating rounded card, underlined tabs.
    Obsidian,
    /// Cool graphite, the tabs as a sidebar on the left.
    Studio,
    /// See-through chrome over a blurred desktop (Acrylic on Windows),
    /// glassy cards with a bright edge, floating pills.
    Glass,
    /// A modern light look.
    Porcelain,
    /// True black with thin outlines.
    Oled,
    /// Dark with glowing colored edges.
    Neon,
    /// Monospace text, square corners, terminal green.
    Terminal,
    PowerShell,
    /// Black and white with bold yellow accents.
    HighContrast,
}

/// How a tab is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TabShape {
    /// Chatterino's: a filled box with a line on the page side.
    Classic,
    /// A rounded pill inside the tab's box; no line.
    Pill,
    /// No box; the selected tab gets an accent underline.
    Underline,
    /// A rounded row in a sidebar, with an accent bar on the left.
    Rail,
}

impl Look {
    pub(super) fn from_setting(value: &str) -> Self {
        match value {
            "ember" => Look::Ember,
            "obsidian" => Look::Obsidian,
            "studio" => Look::Studio,
            "glass" => Look::Glass,
            "porcelain" => Look::Porcelain,
            "oled" => Look::Oled,
            "neon" => Look::Neon,
            "terminal" => Look::Terminal,
            "powershell" => Look::PowerShell,
            "contrast" => Look::HighContrast,
            _ => Look::Classic,
        }
    }

    /// The look's own colors; `None` keeps the user's theme.
    pub(super) fn palette(self) -> Option<Theme> {
        macro_rules! palette {
            ($name:literal) => {
                (
                    $name,
                    include_str!(concat!(
                        "../../../../resources/themes/gpui/",
                        $name,
                        ".json"
                    )),
                )
            };
        }
        let (key, json) = match self {
            Look::Classic => return None,
            Look::Ember => palette!("Ember"),
            Look::Obsidian => palette!("Obsidian"),
            Look::Studio => palette!("Studio"),
            Look::Glass => palette!("Glass"),
            Look::Porcelain => palette!("Porcelain"),
            Look::Oled => palette!("Oled"),
            Look::Neon => palette!("Neon"),
            Look::Terminal => palette!("Terminal"),
            Look::PowerShell => palette!("PowerShell"),
            Look::HighContrast => palette!("HighContrast"),
        };
        let mut theme = Theme::from_json_str(key, json)?;
        if self == Look::Glass {
            // Julian's Prism colors (his share code, 2026-12-20).
            let colors = PRISM_COLORS
                .iter()
                .filter_map(|(id, hex)| {
                    Some(((*id).to_owned(), chatterino_core::theme::parse_color(hex)?))
                })
                .collect();
            chatterino_session::theme_colors::apply(&mut theme, &colors);
        }
        Some(theme)
    }

    pub(super) fn tab_shape(self) -> TabShape {
        match self {
            Look::Classic | Look::Terminal | Look::PowerShell => TabShape::Classic,
            Look::Ember | Look::Glass | Look::Neon => TabShape::Pill,
            Look::Obsidian | Look::Porcelain | Look::Oled | Look::HighContrast => {
                TabShape::Underline
            }
            Look::Studio => TabShape::Rail,
        }
    }

    /// Where the tabs go, over the tab direction setting.
    pub(super) fn tab_location(self) -> Option<TabLocation> {
        (self == Look::Studio).then_some(TabLocation::Left)
    }

    /// Space around and between splits, in pixels: every look fills the
    /// window edge to edge like Classic (Julian: no "window inside a
    /// window" cards).
    pub(super) fn split_gap(self) -> f32 {
        1.0
    }

    /// Corner radius of the message input's field; `None` keeps the
    /// classic full-width input bar.
    pub(super) fn input_radius(self) -> Option<f32> {
        match self {
            Look::Classic => None,
            Look::Terminal | Look::PowerShell => Some(0.0),
            Look::HighContrast => Some(4.0),
            Look::Oled => Some(8.0),
            Look::Ember | Look::Studio | Look::Porcelain | Look::Neon => Some(10.0),
            Look::Obsidian => Some(20.0),
            Look::Glass => Some(22.0),
        }
    }

    /// How much a split card lightens toward its top edge (0 = flat):
    /// the light sheen on a glass panel, a hint of depth elsewhere.
    pub(super) fn card_sheen(self) -> f32 {
        match self {
            Look::Glass => 0.10,
            Look::Neon => 0.05,
            Look::Ember | Look::Obsidian | Look::Studio => 0.035,
            _ => 0.0,
        }
    }

    /// Whether the window asks for the blurred (Acrylic) backdrop.
    pub(super) fn blurred_backdrop(self) -> bool {
        self == Look::Glass
    }

    /// A chat font family the look uses instead of the chat font setting.
    pub(super) fn font(self) -> Option<&'static str> {
        match self {
            // Windows Terminal's font.
            Look::Terminal | Look::PowerShell if cfg!(windows) => Some("Cascadia Mono"),
            Look::Terminal | Look::PowerShell => Some("DejaVu Sans Mono"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_look_has_a_palette() {
        for (value, _) in chatterino_session::settings_pages::gpui::LOOKS {
            let look = Look::from_setting(value);
            if look == Look::Classic {
                assert!(look.palette().is_none());
                continue;
            }
            let theme = look.palette().expect("palette parses");
            assert_eq!(theme.is_light, look == Look::Porcelain, "{value}");
        }
        assert_eq!(Look::from_setting("nonsense"), Look::Classic);
    }
}

/// Prism's colors over its palette, per customization part.
const PRISM_COLORS: [(&str, &str); 13] = [
    ("accent", "#ff0303"),
    ("alternate", "#212121"),
    ("border", "#fcfaff"),
    ("chat", "#232323"),
    ("header", "#343434"),
    ("header_text", "#747474"),
    ("input", "#353737"),
    ("link", "#0b0c75"),
    ("scrollbar", "#3e4658"),
    ("selected_tab", "#393939"),
    ("system", "#ffe500"),
    ("text", "#f0f3f9"),
    ("window", "#292a2c"),
];
