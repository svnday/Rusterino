//! The emote picker window, opened with Ctrl+E or the button next to the
//! input box.
//!
//! Ported from `widgets/dialogs/EmotePopup.cpp`; what each tab contains is
//! in `chatterino_core::emote_popup`. Click an emote to insert it,
//! Ctrl+click to add or remove a favourite, Ctrl+Shift+click to do both,
//! or right-click for the "Favourite" checkbox. Escape closes it.

use chatterino_core::Channel;
use chatterino_core::emote_popup::{self, Row, Tab};
use chatterino_core::platform;
use eframe::egui::{self, vec2};

use crate::images::{Animation, ImageStore};

pub struct EmotePopup {
    pub open: bool,
    tab: Tab,
    search: String,
    focus_search: bool,
    window: crate::popup_viewport::DialogWindow,
}

impl Default for EmotePopup {
    fn default() -> Self {
        Self {
            open: false,
            tab: Tab::Subs,
            search: String::new(),
            window: Default::default(),
            focus_search: false,
        }
    }
}

/// What a click in the picker asks for.
enum Click {
    Insert(String),
    ToggleFavourite { name: String, insert: bool },
}

impl EmotePopup {
    /// Opens the picker with the search box focused (`openEmotePopup`).
    pub fn open(&mut self) {
        self.open = true;
        self.focus_search = true;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Draws the window. Returns the text of an emote to insert.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        id: egui::Id,
        channel: &Channel,
        favourites: &mut Vec<String>,
        images: &mut ImageStore,
    ) -> Option<String> {
        if !self.open {
            return None;
        }
        let mut click = None;
        // A window of its own (`EmotePopup` is a `BasePopup`).
        let mut window = std::mem::take(&mut self.window);
        let shown = crate::popup_viewport::show(
            ctx,
            id,
            &format!("Emotes in {}", platform::tag(&channel.name)),
            egui::vec2(300.0, 500.0),
            egui::vec2(200.0, 200.0),
            &mut window,
            |ui| {
                let search = ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Search all emotes...")
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut self.focus_search) {
                    search.request_focus();
                }
                let searching = !self.search.trim().is_empty();
                if !searching {
                    ui.horizontal(|ui| {
                        for tab in Tab::ALL {
                            ui.selectable_value(&mut self.tab, tab, tab.title());
                        }
                    });
                }
                ui.separator();
                let rows = if searching {
                    emote_popup::search(channel, &self.search)
                } else {
                    emote_popup::page(self.tab, channel, favourites)
                };
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        // Animated emotes wake the picker when the next
                        // frame of one on screen is due.
                        let mut animation = images.animation();
                        for row in &rows {
                            if let Some(c) = draw_row(ui, row, favourites, images, &mut animation) {
                                click = Some(c);
                            }
                        }
                        animation.schedule(ui.ctx());
                    });
            },
        );
        self.window = window;
        if shown.close() {
            self.open = false;
        }
        match click? {
            Click::Insert(name) => Some(name),
            Click::ToggleFavourite { name, insert } => {
                emote_popup::toggle_favourite(favourites, channel, &name);
                insert.then_some(name)
            }
        }
    }
}

fn draw_row(
    ui: &mut egui::Ui,
    row: &Row,
    favourites: &[String],
    images: &mut ImageStore,
    animation: &mut Animation,
) -> Option<Click> {
    let mut click = None;
    match row {
        Row::Title(title) => {
            ui.vertical_centered(|ui| ui.label(title));
        }
        Row::Info(text) => {
            ui.vertical_centered(|ui| ui.weak(text));
        }
        Row::Unavailable(names) => {
            centered_wrap(ui, |ui| {
                for name in names {
                    if ui.link(name).clicked() {
                        click = Some(Click::Insert(name.clone()));
                    }
                }
            });
        }
        Row::Emotes(emotes) => {
            let ppp = ui.ctx().pixels_per_point();
            centered_wrap(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                // The emoji page has thousands of emotes: only load the
                // images of the ones on screen.
                let visible_area = ui.clip_rect().expand(40.0);
                for emote in emotes {
                    let size = vec2(emote.images.size[0], emote.images.size[1]);
                    let visible = visible_area
                        .intersects(egui::Rect::from_min_size(ui.next_widget_position(), size));
                    let response = match emote
                        .images
                        .best_for(ppp)
                        .filter(|_| visible)
                        .and_then(|img| images.get(&img.url))
                    {
                        Some(img) => {
                            let aspect = img.size[0] as f32 / img.size[1].max(1) as f32;
                            let size = vec2(size.y * aspect, size.y);
                            ui.add(animation.frame(img).image(size).sense(egui::Sense::click()))
                        }
                        None => {
                            let (rect, response) =
                                ui.allocate_exact_size(size, egui::Sense::click());
                            ui.painter()
                                .rect_filled(rect, 2.0, ui.visuals().faint_bg_color);
                            response
                        }
                    };
                    let response = response.on_hover_text(&emote.tooltip);
                    if response.clicked() {
                        let mods = ui.input(|i| i.modifiers);
                        click = Some(if mods.command {
                            Click::ToggleFavourite {
                                name: emote.name.clone(),
                                insert: mods.shift,
                            }
                        } else {
                            Click::Insert(emote.name.clone())
                        });
                    }
                    response.context_menu(|ui| {
                        let mut favourite = favourites.contains(&emote.name);
                        if ui.checkbox(&mut favourite, "Favourite").clicked() {
                            click = Some(Click::ToggleFavourite {
                                name: emote.name.clone(),
                                insert: false,
                            });
                            ui.close();
                        }
                    });
                }
            });
            ui.add_space(4.0);
        }
    }
    click
}

/// Lays out items left to right, wrapping. (C++ also centers each line,
/// which egui's wrapping layout can't do.)
fn centered_wrap(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_wrapped(add);
}
