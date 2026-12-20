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
            _ => Look::Classic,
        }
    }

    /// The look's own colors; `None` keeps the user's theme.
    pub(super) fn palette(self) -> Option<Theme> {
        let (key, json) = match self {
            Look::Classic => return None,
            Look::Ember => (
                "Ember",
                include_str!("../../../../resources/themes/gpui/Ember.json"),
            ),
            Look::Obsidian => (
                "Obsidian",
                include_str!("../../../../resources/themes/gpui/Obsidian.json"),
            ),
            Look::Studio => (
                "Studio",
                include_str!("../../../../resources/themes/gpui/Studio.json"),
            ),
        };
        Theme::from_json_str(key, json)
    }

    pub(super) fn tab_shape(self) -> TabShape {
        match self {
            Look::Classic => TabShape::Classic,
            Look::Ember => TabShape::Pill,
            Look::Obsidian => TabShape::Underline,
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
            Look::Obsidian => 8.0,
            _ => 1.0,
        }
    }

    /// Corner radius of each split; 0 for square splits.
    pub(super) fn split_radius(self) -> f32 {
        match self {
            Look::Obsidian => 12.0,
            _ => 0.0,
        }
    }

    /// Corner radius of the message input's field; `None` keeps the
    /// classic full-width input bar.
    pub(super) fn input_radius(self) -> Option<f32> {
        match self {
            Look::Classic => None,
            Look::Ember | Look::Studio => Some(10.0),
            Look::Obsidian => Some(20.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_look_has_a_palette() {
        for look in [Look::Ember, Look::Obsidian, Look::Studio] {
            let theme = look.palette().expect("palette parses");
            assert!(!theme.is_light);
        }
        assert!(Look::Classic.palette().is_none());
        assert_eq!(Look::from_setting("nonsense"), Look::Classic);
    }
}
