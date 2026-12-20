//! The GPUI page: settings only the GPUI renderer uses. (Rusterino's own;
//! the C++ has no such page.)

use chatterino_settings::keys;

use super::view::{Item, Layout, Widget};

pub fn layout() -> Vec<Item> {
    let mut l = Layout::default();

    l.title("GPUI");
    l.description(
        "These only change the GPUI renderer. They have no effect while egui is selected.",
    );
    l.add(
        Widget::string_dropdown(
            "Look",
            &keys::GPUI_LOOK,
            [
                ("Classic (uses your theme)", "classic"),
                ("Ember", "ember"),
                ("Obsidian Cards", "obsidian"),
                ("Studio Rail", "studio"),
            ]
            .into_iter()
            .map(|(label, value)| (label.to_owned(), value.to_owned()))
            .collect(),
        )
        .tooltip(
            "Ember: warm dark with rounded tabs. Obsidian Cards: near-black with each split as a floating card. \
             Studio Rail: channels in a sidebar on the left. Each look brings its own colors; Classic keeps the theme from Appearance.",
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
