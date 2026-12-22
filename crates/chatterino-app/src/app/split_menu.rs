//! The split header's main menu (`SplitHeader::createMainMenu`): drawing
//! the entries from `chatterino_core::split_menu` and running what was
//! picked, plus the "How to..." example windows.

use chatterino_core::layout::{Split, SplitId};
use chatterino_core::split_menu::{MenuAction, MenuEntry};
use chatterino_session::split_menu::SplitCommand;
use eframe::egui;

use super::{ChatterinoApp, split_channel_name};

/// An open "How to..." window (`showTutorialVideo`). The GIF plays like
/// a `QMovie`: one frame decoded at a time, since all of them at once
/// would take tens of MB.
pub struct Tutorial {
    title: &'static str,
    description: &'static str,
    gif: &'static [u8],
    frames: Option<image::Frames<'static>>,
    texture: Option<egui::TextureHandle>,
    next_frame: f64,
}

impl Tutorial {
    fn new(title: &'static str, description: &'static str, gif: &'static [u8]) -> Self {
        Self {
            title,
            description,
            gif,
            frames: None,
            texture: None,
            next_frame: 0.0,
        }
    }

    /// Shows the next frame once the current one's delay is over,
    /// starting again after the last.
    fn advance(&mut self, ctx: &egui::Context, now: f64) {
        use image::AnimationDecoder;
        if self.texture.is_some() && now < self.next_frame {
            return;
        }
        for _ in 0..2 {
            if self.frames.is_none() {
                let Ok(decoder) =
                    image::codecs::gif::GifDecoder::new(std::io::Cursor::new(self.gif))
                else {
                    // Don't retry every frame.
                    self.next_frame = now + 1.0;
                    return;
                };
                self.frames = Some(decoder.into_frames());
            }
            match self.frames.as_mut().and_then(Iterator::next) {
                Some(Ok(frame)) => {
                    let (num, den) = frame.delay().numer_denom_ms();
                    let delay_ms = if den == 0 {
                        100.0
                    } else {
                        f64::from(num) / f64::from(den)
                    };
                    let delay_ms = if delay_ms <= 10.0 { 100.0 } else { delay_ms };
                    let buffer = frame.into_buffer();
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [buffer.width() as usize, buffer.height() as usize],
                        buffer.as_raw(),
                    );
                    match &mut self.texture {
                        Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                        None => {
                            self.texture = Some(ctx.load_texture(
                                "split-tutorial",
                                image,
                                egui::TextureOptions::LINEAR,
                            ))
                        }
                    }
                    self.next_frame = now + delay_ms / 1000.0;
                    return;
                }
                // The end (or a broken frame): start over.
                _ => self.frames = None,
            }
        }
        // Nothing decodes: try again later rather than every frame.
        self.next_frame = now + 1.0;
    }
}

/// Draws menu entries; returns the action picked.
pub fn menu_ui(ui: &mut egui::Ui, entries: &[MenuEntry]) -> Option<MenuAction> {
    let mut picked = None;
    for entry in entries {
        match entry {
            MenuEntry::Separator => {
                ui.separator();
            }
            MenuEntry::Submenu { label, entries } => {
                ui.menu_button(label, |ui| {
                    if let Some(a) = menu_ui(ui, entries) {
                        picked = Some(a);
                    }
                });
            }
            MenuEntry::Item {
                label,
                shortcut,
                action,
                checked: Some(on),
            } => {
                let mut on = *on;
                let response = ui.checkbox(&mut on, label.as_str());
                let response = if shortcut.is_empty() {
                    response
                } else {
                    response.on_hover_text(shortcut.as_str())
                };
                if response.clicked() {
                    picked = Some(*action);
                    ui.close();
                }
            }
            MenuEntry::Item {
                label,
                shortcut,
                action,
                checked: None,
            } => {
                if ui
                    .add(egui::Button::new(label.as_str()).shortcut_text(shortcut.as_str()))
                    .clicked()
                {
                    picked = Some(*action);
                    ui.close();
                }
            }
        }
    }
    picked
}

impl ChatterinoApp {
    /// The entries of a split's main menu, built when it opens.
    pub(super) fn split_menu_entries(&self, split: &Split) -> Vec<MenuEntry> {
        self.session.split_menu_entries(split, &self.hotkeys)
    }

    /// Runs what was picked in a split's main menu.
    pub(super) fn split_menu_action(&mut self, id: SplitId, action: MenuAction) {
        let Some(split) = self.find_split(id).cloned() else {
            return;
        };
        if let Some(command) = self.session.split_menu_action(&split, action) {
            self.split_command(&split, command);
        }
    }

    /// What the session hands back from a menu entry or split hotkey.
    fn split_command(&mut self, split: &Split, command: SplitCommand) {
        let id = split.id;
        match command {
            SplitCommand::ChangeChannel => self.open_channel_dialog(id, "Change channel", false),
            SplitCommand::Close => self.close_split(id),
            SplitCommand::Popup => self.popup_split(id),
            SplitCommand::PopupOverlay => self.show_overlay(id),
            SplitCommand::ToggleOverlayInertia(arg) => {
                self.toggle_overlay_inertia(id, arg.as_deref());
            }
            SplitCommand::Search => self.show_search(Some(id)),
            SplitCommand::SetFilters => {
                self.select_filters = Some((id, split.filters.clone()));
                self.dialogs_window = self.window().uid.0;
            }
            SplitCommand::SetContext(index) => {
                self.change_multichannel_context(id, Some(&index.to_string()));
            }
            SplitCommand::Run { channel, line } => self.run_command(id, &channel, &line),
            SplitCommand::SetModerationMode(on) => self.set_moderation_mode(id, on),
            SplitCommand::FollowedChannels => self.followed_channels.open(),
            SplitCommand::ExplainMoving => {
                self.tutorial = Some(Tutorial::new(
                    "Moving",
                    "Hold <Ctrl+Alt> to move splits.\n\nExample:",
                    include_bytes!("../../../../resources/examples/moving.gif"),
                ));
            }
            SplitCommand::ExplainSplitting => {
                self.tutorial = Some(Tutorial::new(
                    "Splitting",
                    "Hold <Ctrl+Alt> to add new splits.\n\nExample:",
                    include_bytes!("../../../../resources/examples/splitting.gif"),
                ));
            }
            SplitCommand::ChatterList => self.open_chatter_list(id),
            SplitCommand::ClearMessages => {
                let shown = self.multi.of(split).or_else(|| {
                    split_channel_name(split)
                        .as_deref()
                        .and_then(|n| self.session.state.channel(n))
                });
                if let Some(channel) = shown {
                    self.chat_view.clear_messages(id, channel);
                }
            }
        }
    }

    /// The split that split hotkeys act on: the focused one, when it is in
    /// the selected tab, the last click was on the splits, and no text box
    /// other than its input has the keyboard.
    pub(super) fn hotkey_split(&self, ctx: &egui::Context) -> Option<SplitId> {
        let id = self.focused?;
        if !self.splits_have_keyboard
            || self.settings_dialog.is_open()
            || self.notebook_modal_open()
        {
            return None;
        }
        let tab = &self.window().tabs[self.selected_tab_index()];
        if !tab.splits.splits().iter().any(|s| s.id == id) {
            return None;
        }
        let input = self.inputs.get(&id).and_then(|i| i.text_id());
        let focused_widget = ctx.memory(|m| m.focused());
        (focused_widget.is_none() || focused_widget == input).then_some(id)
    }

    /// A split hotkey (`Split::addShortcuts`) for the focused split.
    pub(super) fn split_hotkey(&mut self, id: SplitId, name: &str, args: &[String]) {
        let Some(split) = self.find_split(id).cloned() else {
            return;
        };
        if let Some(command) = self.session.split_hotkey(&split, name, args) {
            self.split_command(&split, command);
        }
    }

    /// `Split::setModerationMode`: buttons appear in front of messages
    /// and the header icon changes.
    pub(super) fn set_moderation_mode(&mut self, id: SplitId, on: bool) {
        if let Some(split) = self.split_mut(id) {
            split.moderation_mode = on;
        }
    }

    /// The open "How to..." window.
    pub(super) fn tutorial_ui(&mut self, ctx: &egui::Context) {
        let Some(tutorial) = &mut self.tutorial else {
            return;
        };
        let now = ctx.input(|i| i.time);
        tutorial.advance(ctx, now);
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
            (tutorial.next_frame - now).max(0.01),
        ));
        let mut open = true;
        egui::Window::new(format!("Rusterino - {}", tutorial.title))
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.label(tutorial.description);
                if let Some(texture) = &tutorial.texture {
                    ui.image((texture.id(), texture.resolution_vec2()));
                }
            });
        if !open {
            self.tutorial = None;
        }
    }
}
