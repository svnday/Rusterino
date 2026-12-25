//! Chat and UI fonts, and zoom.
//!
//! Ported from `singletons/Fonts.cpp` (`FontStyle`, `fontSize`,
//! `fontWeight`, `fontFamily`, `getUsernameBoldness`) and the `zoom`
//! hotkey in `widgets/Window.cpp` with `Settings::setClampedUiScale`.
//! The chat font is looked up among the system's fonts by family, weight
//! and style, like `QFont`; a family that isn't installed falls back to
//! egui's built-in font, as Qt substitutes the closest available one.

use std::sync::Arc;

use chatterino_settings::{ZOOM_STEP, wheel_zoom_step};
use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId};

/// `DEFAULT_FONT_FAMILY` / `DEFAULT_FONT_SIZE` from `Settings.hpp`.
#[cfg(windows)]
pub const DEFAULT_FAMILY: &str = "Segoe UI";
#[cfg(windows)]
pub const DEFAULT_SIZE: i32 = 10;
#[cfg(target_os = "macos")]
pub const DEFAULT_FAMILY: &str = "Helvetica Neue";
#[cfg(target_os = "macos")]
pub const DEFAULT_SIZE: i32 = 16;
#[cfg(not(any(windows, target_os = "macos")))]
pub const DEFAULT_FAMILY: &str = "Arial";
#[cfg(not(any(windows, target_os = "macos")))]
pub const DEFAULT_SIZE: i32 = 11;

/// `QFont::Normal`, the `/appearance/currentFontWeight` default.
pub const DEFAULT_WEIGHT: i32 = 400;
/// `/appearance/boldScale` default.
pub const DEFAULT_BOLD_SCALE: f32 = 63.0;

/// Qt point sizes are drawn at 96 dpi: one point is 4/3 logical pixels.
const PX_PER_PT: f32 = 96.0 / 72.0;

/// The settings `Fonts` listens to.
#[derive(Debug, Clone, PartialEq)]
pub struct FontSettings {
    /// `/appearance/currentFontFamily`.
    pub family: String,
    /// `/appearance/currentFontSize`, in points.
    pub size: i32,
    /// `/appearance/currentFontWeight`, a `QFont::Weight` (100-900).
    pub weight: i32,
    /// `/appearance/boldScale`, a legacy Qt 5 weight (0-99).
    pub bold_scale: f32,
}

impl Default for FontSettings {
    fn default() -> Self {
        Self {
            family: DEFAULT_FAMILY.to_owned(),
            size: DEFAULT_SIZE,
            weight: DEFAULT_WEIGHT,
            bold_scale: DEFAULT_BOLD_SCALE,
        }
    }
}

/// `FontStyle`. Every style is listed; the chat view uses some so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum FontStyle {
    Tiny,
    ChatSmall,
    ChatMediumSmall,
    ChatMedium,
    ChatMediumBold,
    ChatMediumItalic,
    ChatLarge,
    ChatVeryLarge,
    TimestampMedium,
    UiMedium,
    UiMediumBold,
    UiTabs,
}

/// `fontSize`, in points, before `createFontData` truncates it to an int.
fn font_size(style: FontStyle, chat_size: i32) -> f32 {
    let chat = chat_size as f32;
    match style {
        FontStyle::ChatSmall => 0.6 * chat,
        FontStyle::ChatMediumSmall => 0.8 * chat,
        FontStyle::ChatMedium
        | FontStyle::ChatMediumBold
        | FontStyle::ChatMediumItalic
        | FontStyle::TimestampMedium => chat,
        FontStyle::ChatLarge => 1.2 * chat,
        FontStyle::ChatVeryLarge => 1.4 * chat,
        FontStyle::Tiny => 8.0,
        FontStyle::UiMedium | FontStyle::UiMediumBold | FontStyle::UiTabs => 9.0,
    }
}

pub use chatterino_settings::username_boldness;

/// Which loaded face a style uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Face {
    Chat,
    ChatBold,
    ChatItalic,
    Ui,
    UiBold,
    Mono,
}

fn face(style: FontStyle) -> Face {
    match style {
        FontStyle::Tiny => Face::Mono,
        FontStyle::ChatMediumBold => Face::ChatBold,
        FontStyle::ChatMediumItalic => Face::ChatItalic,
        FontStyle::UiMediumBold => Face::UiBold,
        FontStyle::UiMedium | FontStyle::UiTabs => Face::Ui,
        _ => Face::Chat,
    }
}

impl Face {
    fn family_name(self) -> &'static str {
        match self {
            Face::Chat => "c2-chat",
            Face::ChatBold => "c2-chat-bold",
            Face::ChatItalic => "c2-chat-italic",
            Face::Ui => "c2-ui",
            Face::UiBold => "c2-ui-bold",
            Face::Mono => "c2-mono",
        }
    }
}

/// The fonts in use, for laying out text.
#[derive(Debug, Clone)]
pub struct Fonts {
    pub settings: FontSettings,
}

impl Fonts {
    /// `Fonts::getFont` for a style, at zoom 1 (egui applies zoom itself).
    pub fn font(&self, style: FontStyle) -> FontId {
        // `static_cast<int>(fontSize(type) * scale)`.
        let points = font_size(style, self.settings.size).trunc().max(1.0);
        FontId::new(
            points * PX_PER_PT,
            FontFamily::Name(face(style).family_name().into()),
        )
    }
}

/// Loads the chat and UI faces from the system and installs them in egui.
/// UI text (`UiMedium`, 9 pt) becomes egui's default size.
pub fn install(ctx: &egui::Context, settings: FontSettings) -> Fonts {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let mut defs = FontDefinitions::default();
    let fallback = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_fallback = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let bold = username_boldness(settings.bold_scale);
    let wanted = [
        (Face::Chat, settings.family.as_str(), settings.weight, false),
        (Face::ChatBold, settings.family.as_str(), bold, false),
        (
            Face::ChatItalic,
            settings.family.as_str(),
            settings.weight,
            true,
        ),
        (Face::Ui, DEFAULT_FAMILY, 400, false),
        (Face::UiBold, DEFAULT_FAMILY, 700, false),
        (Face::Mono, "Monospace", 400, false),
    ];
    for (face, family, weight, italic) in wanted {
        let mut list = Vec::new();
        if let Some(data) = load_face(&db, family, weight, italic) {
            let name = format!("{}-face", face.family_name());
            defs.font_data.insert(name.clone(), Arc::new(data));
            list.push(name);
        } else {
            tracing::debug!(
                family,
                weight,
                italic,
                "font not installed; using the built-in font"
            );
        }
        list.extend(if face == Face::Mono {
            mono_fallback.clone()
        } else {
            fallback.clone()
        });
        defs.families
            .insert(FontFamily::Name(face.family_name().into()), list);
    }
    // egui's own widgets (buttons, menus, text boxes) use the UI face.
    let ui = defs
        .families
        .get(&FontFamily::Name(Face::Ui.family_name().into()))
        .cloned()
        .unwrap_or_default();
    defs.families.insert(FontFamily::Proportional, ui);
    ctx.set_fonts(defs);

    let fonts = Fonts { settings };
    let ui_size = fonts.font(FontStyle::UiMedium).size;
    ctx.all_styles_mut(|style| {
        for (text_style, font) in style.text_styles.iter_mut() {
            match text_style {
                egui::TextStyle::Body | egui::TextStyle::Button => font.size = ui_size,
                egui::TextStyle::Small => font.size = fonts.font(FontStyle::Tiny).size,
                _ => {}
            }
        }
    });
    fonts
}

/// `QFont(family, size, weight, italic)` resolved against installed fonts:
/// the face of that family closest to the weight and style.
fn load_face(db: &fontdb::Database, family: &str, weight: i32, italic: bool) -> Option<FontData> {
    let families = [match family {
        "Monospace" => fontdb::Family::Monospace,
        name => fontdb::Family::Name(name),
    }];
    let query = fontdb::Query {
        families: &families,
        weight: fontdb::Weight(weight.clamp(1, 1000) as u16),
        stretch: fontdb::Stretch::Normal,
        style: if italic {
            fontdb::Style::Italic
        } else {
            fontdb::Style::Normal
        },
    };
    let id = db.query(&query)?;
    db.with_face_data(id, |data, index| {
        let mut font = FontData::from_owned(data.to_vec());
        font.index = index;
        font
    })
}

/// `Settings::getClampedUiScale` bounds.
pub const MIN_ZOOM: f32 = 0.2;
pub const MAX_ZOOM: f32 = 10.0;

/// The `zoom` hotkey (`Ctrl++`, `Ctrl+-`, `Ctrl+0`): the new `uiScale`, or
/// `None` if no zoom key was pressed. Steps are 0.1, clamped.
pub fn zoom_hotkeys(ctx: &egui::Context, current: f32) -> Option<f32> {
    use egui::{Key, KeyboardShortcut, Modifiers};
    let pressed = |key| {
        ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, key)))
    };
    if pressed(Key::Num0) {
        return Some(1.0);
    }
    let change = if pressed(Key::Plus) || pressed(Key::Equals) {
        ZOOM_STEP
    } else if pressed(Key::Minus) {
        -ZOOM_STEP
    } else {
        return None;
    };
    Some((current + change).clamp(MIN_ZOOM, MAX_ZOOM))
}

/// How the frame's Ctrl+wheel `events` change a scale.
pub fn wheel_zoom(events: &[egui::Event], held: egui::Modifiers) -> f32 {
    let step = |event: &egui::Event| match event {
        egui::Event::MouseWheel {
            delta, modifiers, ..
        } if modifiers.ctrl || held.ctrl => wheel_zoom_step(delta.x, delta.y),
        _ => None,
    };
    events.iter().filter_map(step).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_ctrl_wheel_event_is_one_zoom_step() {
        let wheel = |x: f32, y: f32, modifiers| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(x, y),
            phase: egui::TouchPhase::Move,
            modifiers,
            source: egui::MouseWheelSource::Unknown,
        };
        let (none, ctrl) = (egui::Modifiers::NONE, egui::Modifiers::CTRL);
        assert_eq!(wheel_zoom(&[wheel(0.0, 3.0, ctrl)], none), ZOOM_STEP);
        assert_eq!(wheel_zoom(&[wheel(0.0, -1.0, none)], ctrl), -ZOOM_STEP);
        assert_eq!(wheel_zoom(&[wheel(0.0, 1.0, none)], none), 0.0);
        assert_eq!(wheel_zoom(&[wheel(1.0, 0.0, ctrl)], ctrl), 0.0);
    }

    #[test]
    fn bold_scale_maps_like_qt() {
        assert_eq!(username_boldness(63.0), 600);
        assert_eq!(username_boldness(50.0), 400);
        assert_eq!(username_boldness(99.0), 900);
        assert_eq!(username_boldness(0.0), 100);
        assert_eq!(username_boldness(70.0), 700);
    }

    #[test]
    fn sizes_follow_chat_size() {
        let fonts = Fonts {
            settings: FontSettings {
                size: 10,
                ..FontSettings::default()
            },
        };
        let px = |s| fonts.font(s).size;
        assert!((px(FontStyle::ChatMedium) - 10.0 * PX_PER_PT).abs() < 1e-4);
        // 0.6 * 10 = 6 pt; 1.4 * 10 = 14 pt; truncated like the C++ int.
        assert!((px(FontStyle::ChatSmall) - 6.0 * PX_PER_PT).abs() < 1e-4);
        assert!((px(FontStyle::ChatVeryLarge) - 14.0 * PX_PER_PT).abs() < 1e-4);
        assert!((px(FontStyle::UiMedium) - 9.0 * PX_PER_PT).abs() < 1e-4);
        assert_eq!(
            fonts.font(FontStyle::ChatMediumBold).family,
            FontFamily::Name("c2-chat-bold".into())
        );
    }
}
