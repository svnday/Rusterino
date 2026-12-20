//! The GPUI page: settings only the GPUI renderer uses. (Rusterino's own;
//! the C++ has no such page.)

use chatterino_settings::enums::Renderer;
use chatterino_settings::keys;

use super::view::{Item, Layout, Widget};

/// The values Settings > GPUI > Look stores, with their labels.
pub const LOOKS: [(&str, &str); 11] = [
    ("classic", "Classic (uses your theme)"),
    ("ember", "Ember"),
    ("obsidian", "Obsidian Cards"),
    ("studio", "Studio Rail"),
    ("glass", "Prism"),
    ("porcelain", "Porcelain (light)"),
    ("oled", "OLED Black"),
    ("neon", "Neon"),
    ("terminal", "Mono Terminal"),
    ("powershell", "PowerShell"),
    ("contrast", "High Contrast"),
];

/// The page with only the built-in looks.
pub fn layout() -> Vec<Item> {
    layout_with(&[])
}

/// The page, with the user's saved themes after the built-in looks.
pub fn layout_for(settings: &chatterino_settings::Settings) -> Vec<Item> {
    let saved: Vec<String> = crate::theme_colors::saved_looks(settings)
        .into_keys()
        .collect();
    layout_with(&saved)
}

fn layout_with(saved: &[String]) -> Vec<Item> {
    let mut l = Layout::default();

    l.title("GPUI");
    l.description("Renderer picks which UI draws Rusterino. Keep it on egui: GPUI is unfinished and misses some features.");
    l.add(
        Widget::enum_dropdown(
            "Renderer",
            &keys::RENDERER,
            Renderer::ALL,
            |r| match r {
                Renderer::Egui => "egui",
                Renderer::Gpui => "GPUI (experimental, incomplete)",
            },
        )
        .tooltip("GPUI is an experimental second renderer. Not everything is ported to it yet; egui has the rest. Changing it restarts Rusterino."),
    );
    l.description(
        "The options below only change the GPUI renderer. They have no effect while egui is selected.",
    );
    l.add(
        Widget::string_dropdown(
            "Look",
            &keys::GPUI_LOOK,
            LOOKS
                .into_iter()
                .map(|(value, label)| (label.to_owned(), value.to_owned()))
                .chain(saved.iter().map(|name| {
                    (
                        format!("★ {name}"),
                        format!("{}{name}", crate::theme_colors::SAVED_PREFIX),
                    )
                }))
                .collect(),
        )
        .tooltip(
            "Ember: warm dark with rounded tabs. Obsidian Cards: near-black with each split as a floating card. \
             Studio Rail: channels in a sidebar on the left. Prism: a see-through glass look (Windows; see Transparency on the GPUI Customization page). PowerShell: a Windows Terminal style console (3024 Night colors). \
             Each look brings its own colors; Classic keeps the theme from Appearance. ★ marks themes you saved on the GPUI Customization page.",
        ),
    );
    #[cfg(windows)]
    l.add(
        Widget::checkbox("Mica backdrop (requires restart)", &keys::WINDOW_MICA).tooltip(
            "Windows 11 only. The tab bar and title bar show a blurred copy of your wallpaper.",
        ),
    );
    l.add(
        Widget::checkbox("Reduce motion", &keys::REDUCE_MOTION)
            .tooltip("Menus and dialogs appear at once instead of fading in."),
    );
    l.add(
        Widget::checkbox("Smooth wheel scrolling", &keys::SMOOTH_WHEEL)
            .tooltip("The mouse wheel glides to where it points, at your monitor's refresh rate. New messages are not animated by this."),
    );

    l.items
}
