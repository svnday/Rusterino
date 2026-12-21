//! The quick switcher popup (Ctrl+K), `QuickSwitcherPopup`.

use chatterino_core::layout::SplitId;
use chatterino_core::quick_switcher::{Item, TabEntry, suggestions};
use eframe::egui::{self, Align2, vec2};

/// What the user picked.
pub enum Choice {
    Switch { tab: u64, split: Option<SplitId> },
    NewTab(String),
    NewPopup(String),
    MoveToGroup { tab: u64, group: String },
}

#[derive(Default)]
pub struct QuickSwitcher {
    open: bool,
    text: String,
    selected: usize,
    /// Frames shown: the first few ask for focus, as the window's first
    /// frame is an invisible sizing pass.
    frames: u8,
}

impl QuickSwitcher {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    /// Draws the popup. `tabs` and `history` are the main window's tabs and
    /// its visit history, most recent first.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        tabs: &[TabEntry],
        history: &[u64],
        current: Option<u64>,
    ) -> Option<Choice> {
        if !self.open {
            return None;
        }
        let mut items = suggestions(tabs, history, current, &self.text);
        let (down, up, enter, escape, tab, backtab) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Tab),
                i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab),
            )
        });
        let n = items.len().max(1);
        if down || tab {
            self.selected = (self.selected + 1) % n;
        }
        if up || backtab {
            self.selected = (self.selected + n - 1) % n;
        }
        self.selected = self.selected.min(n - 1);
        let mut chosen = enter.then_some(self.selected);
        let before = self.text.clone();
        let response = egui::Window::new("Quick switcher")
            .id(egui::Id::unique("quick-switcher"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_TOP, vec2(0.0, 80.0))
            .fixed_size(vec2(420.0, 0.0))
            .show(ctx, |ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.text)
                        .hint_text("Jump to a channel or open a new one")
                        .desired_width(f32::INFINITY),
                );
                if self.frames < 3 {
                    field.request_focus();
                    self.frames += 1;
                }
                // The list follows the text.
                if self.text != before {
                    items = suggestions(tabs, history, current, &self.text);
                    self.selected = 0;
                }
                for (i, item) in items.iter().enumerate() {
                    let label = item.label(tabs);
                    let row = ui.selectable_label(i == self.selected, label);
                    if row.clicked() {
                        chosen = Some(i);
                    }
                }
            });
        let outside = ctx.input(|i| i.pointer.any_pressed())
            && response.is_some_and(|r| {
                ctx.input(|i| i.pointer.interact_pos())
                    .is_some_and(|p| !r.response.rect.contains(p))
            });
        if escape || outside {
            self.open = false;
            return None;
        }
        let item = chosen.and_then(|i| items.get(i).cloned())?;
        self.open = false;
        Some(match item {
            Item::Switch { tab, split } => Choice::Switch { tab, split },
            Item::NewTab(name) => Choice::NewTab(name),
            Item::NewPopup(name) => Choice::NewPopup(name),
            Item::MoveToGroup { tab, group } => Choice::MoveToGroup { tab, group },
        })
    }
}
