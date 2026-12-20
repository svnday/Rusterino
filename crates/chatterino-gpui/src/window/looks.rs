//! GPUI looks (Rusterino's own, GPUI only): whole-window styles picked
//! in Settings > GPUI > Look. Each one brings its own colors (a theme
//! compiled in from `resources/themes/gpui`) and its own shapes for the
//! tabs, splits and input. "Classic" keeps the user's theme and
//! Chatterino's shapes.

use chatterino_core::notebook_layout::TabLocation;
use chatterino_core::theme::Theme;
use gpui::{BoxShadow, Rgba, hsla, point, px};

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
        Theme::from_json_str(key, json)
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

    /// Space around and between splits, in pixels.
    pub(super) fn split_gap(self) -> f32 {
        match self {
            Look::Obsidian | Look::Porcelain | Look::Neon => 8.0,
            Look::Glass => 10.0,
            _ => 1.0,
        }
    }

    /// Corner radius of each split; 0 for square splits.
    pub(super) fn split_radius(self) -> f32 {
        match self {
            Look::Obsidian | Look::Porcelain => 12.0,
            Look::Neon => 10.0,
            Look::Glass => 18.0,
            _ => 0.0,
        }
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

    /// The shadow under a split card.
    pub(super) fn card_shadow(self, accent: Rgba) -> Vec<BoxShadow> {
        let soft = |alpha: f32| BoxShadow {
            color: hsla(0.0, 0.0, 0.0, alpha),
            offset: point(px(0.0), px(6.0)),
            blur_radius: px(18.0),
            spread_radius: px(-4.0),
            inset: false,
        };
        match self {
            // A colored glow all around.
            Look::Neon => vec![BoxShadow {
                color: Rgba { a: 0.35, ..accent }.into(),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(16.0),
                spread_radius: px(0.0),
                inset: false,
            }],
            // A bright inner top edge, like light on glass. No drop
            // shadow: it would show through the see-through card and
            // darken it.
            Look::Glass => vec![BoxShadow {
                color: hsla(0.0, 0.0, 1.0, 0.12),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            }],
            Look::Porcelain => vec![soft(0.10)],
            _ => vec![soft(0.35)],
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
            Look::Terminal if cfg!(windows) => Some("Cascadia Mono"),
            // The font Windows PowerShell's console window uses.
            Look::PowerShell if cfg!(windows) => Some("Consolas"),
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
