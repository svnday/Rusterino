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

/// The GPUI page.
pub fn layout() -> Vec<Item> {
    let mut l = Layout::default();

    l.title("GPUI");
    l.description("Renderer picks which UI draws Rusterino. GPUI is the default; egui is the older renderer, kept as a legacy option.");
    l.add(
        Widget::enum_dropdown(
            "Renderer",
            &keys::RENDERER,
            Renderer::ALL,
            |r| match r {
                Renderer::Egui => "egui (legacy)",
                Renderer::Gpui => "GPUI",
            },
        )
        .tooltip("GPUI is the default renderer. egui (legacy) is the older one, kept as a fallback. Changing it restarts Rusterino."),
    );
    l.description(
        "The options below only change the GPUI renderer. They have no effect while egui (legacy) is selected.",
    );
    #[cfg(windows)]
    l.add(
        Widget::checkbox("Mica backdrop (requires restart)", &keys::WINDOW_MICA).tooltip(
            "Windows 11 only. The tab bar and title bar show a blurred copy of your wallpaper.",
        ),
    );
    l.add(
        Widget::checkbox("Reduce motion", &keys::REDUCE_MOTION)
            .tooltip("Menus and dialogs appear at once instead of fading in, and the wheel scrolls without gliding. Also on while Windows' \"Animation effects\" is off (Settings > Accessibility > Visual effects)."),
    );
    l.add(
        Widget::checkbox("Rounded popup windows (new popups)", &keys::ROUNDED_POPUPS)
            .tooltip("User cards, search and chatter lists open without the Windows frame: rounded corners, a soft shadow and their own header. Drag the header to move, drag an edge to resize, Esc or the x closes. Off by default. Windows Snap does not work on them."),
    );
    l.add(
        Widget::checkbox("Smooth wheel scrolling", &keys::SMOOTH_WHEEL)
            .tooltip("The mouse wheel glides to where it points, at your monitor's refresh rate. New messages are not animated by this."),
    );
    l.add(
        Widget::string_dropdown(
            "Message density",
            &keys::GPUI_DENSITY,
            vec![
                ("Compact".to_owned(), "compact".to_owned()),
                ("Normal".to_owned(), "normal".to_owned()),
                ("Comfortable".to_owned(), "comfortable".to_owned()),
            ],
        )
        .tooltip("How much space chat lines get. Compact packs them like Chatterino; Comfortable adds air between messages."),
    );
    l.add(
        Widget::checkbox("Use Windows emoji in chat", &keys::GPUI_SYSTEM_EMOJI)
            .tooltip("Emoji in messages are drawn with Windows' own color emoji font (Segoe UI Emoji) instead of the images picked under General > Emoji style. Nothing is downloaded for them. The emote picker still shows the images."),
    );
    l.add(
        Widget::checkbox("Animate emotes at their full frame rate", &keys::EMOTES_FULL_FRAME_RATE)
            .tooltip("Animated emotes play every frame their file has (most run at 20 to 50 fps) instead of at most 30 frames a second, like Chatterino. Smoother, but uses a little more CPU in busy chats."),
    );

    l.items
}

/// The Theme dropdown at the top of the GPUI Customization page: the
/// built-in looks, then the user's saved themes with a ★.
pub fn theme_layout_for(settings: &chatterino_settings::Settings) -> Vec<Item> {
    let saved_names: Vec<String> = crate::theme_colors::saved_looks(settings)
        .into_keys()
        .collect();
    let mut l = Layout::default();
    l.add(
        Widget::string_dropdown(
            "Theme",
            &keys::GPUI_LOOK,
            LOOKS
                .into_iter()
                .map(|(value, label)| (label.to_owned(), value.to_owned()))
                .chain(saved_names.iter().map(|name| {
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
             Each theme brings its own colors; Classic keeps the theme from Appearance. ★ marks themes you saved below.",
        ),
    );
    l.items
}
