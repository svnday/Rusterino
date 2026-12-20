//! The Dev page: tools for tracking down problems. (Rusterino's own.)

use chatterino_settings::keys;

use super::view::{Action, Item, Layout, Widget};

pub fn layout() -> Vec<Item> {
    let mut l = Layout::default();

    l.title("Dev");
    l.description(
        "Tools for tracking down problems. Leave these off unless you were asked to turn one on.",
    );
    l.add(
        Widget::checkbox("Performance log", &keys::PERFORMANCE_LOG)
            .keywords(&["debug", "cpu", "gpu", "memory", "fps"])
            .tooltip("Every 5 seconds, writes CPU and memory use, how often the window was drawn and why, how many chat events arrived, and how many images and textures are loaded. Each start writes a new file, named after the time it started, and the newest 50 are kept. The file starts with the version, renderer, Windows version and the settings that affect performance. It holds numbers only, no chat messages, names or folders. Turn it on, use Rusterino for a while, then send the file."),
    );
    l.add(Widget::buttons(vec![(
        "Show performance log file",
        Action::ShowPerformanceLog,
    )]));

    l.items
}
