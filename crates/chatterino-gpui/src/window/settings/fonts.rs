//! The font part of the "GPUI Customization" page: pick the chat font from
//! the installed fonts, or import a font file (.ttf/.otf) that is copied
//! into the app-data `Fonts` folder and loaded at every start. Model:
//! `chatterino_session::custom_fonts`.

use std::borrow::Cow;
use std::path::PathBuf;

use chatterino_session::custom_fonts;
use chatterino_settings::keys;
use gpui::{App, Context, Div, Entity, PathPromptOptions, Subscription, div, prelude::*, px, rgba};

use super::SettingsWindow;
use super::widgets::{color, *};
use crate::input::{ChatInput, InputColors, InputEvent};

/// Rows the list shows before it scrolls.
const LIST_H: f32 = 150.0;
/// The most names the list builds at once; typing narrows it.
const MAX_ROWS: usize = 300;

#[derive(Default)]
pub(super) struct FontPicker {
    filter: Option<Entity<ChatInput>>,
    /// Every font the renderer can use, read once per settings window.
    names: Option<Vec<String>>,
    /// Families that came from imported files.
    imported: Vec<String>,
    /// The last import's outcome.
    note: Option<String>,
    _events: Vec<Subscription>,
}

/// Loads every imported font file, once at start.
pub(crate) fn load_imported(cx: &mut App) {
    let Some(dir) = custom_fonts::fonts_dir() else {
        return;
    };
    let families = custom_fonts::font_files(&dir)
        .into_iter()
        .flat_map(|file| load_file(cx, file))
        .collect();
    cx.set_global(ImportedFonts(families));
}

/// Registers one font file with the renderer; returns the new families.
fn load_file(cx: &App, file: PathBuf) -> Vec<String> {
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::warn!("could not read font {}: {err}", file.display());
            return Vec::new();
        }
    };
    let text = cx.text_system();
    let before = text.all_font_names();
    if let Err(err) = text.add_fonts(vec![Cow::Owned(bytes)]) {
        tracing::warn!("could not load font {}: {err:#}", file.display());
        return Vec::new();
    }
    let mut added: Vec<String> = text
        .all_font_names()
        .into_iter()
        .filter(|n| !before.contains(n))
        .collect();
    added.sort();
    added.dedup();
    added
}

impl SettingsWindow {
    fn ensure_font_filter(&mut self, cx: &mut Context<Self>) -> Entity<ChatInput> {
        if let Some(field) = &self.fonts.filter {
            return field.clone();
        }
        let colors = InputColors {
            text: color(TEXT),
            selection: rgba(0x4fc3f766),
            cursor: color(TEXT),
        };
        let field = cx.new(|cx| ChatInput::new(colors, cx));
        self.fonts._events = vec![cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
            if *event == InputEvent::Edited {
                cx.notify();
            }
        })];
        self.fonts.filter = Some(field.clone());
        field
    }

    fn set_chat_font(&mut self, family: String, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            chatterino_session::theme_colors::set_font(s, family)
        });
    }

    /// Asks for font files, copies them into the `Fonts` folder, loads
    /// them and picks the first new family.
    fn import_fonts(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import font".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let Some(dir) = custom_fonts::fonts_dir() else {
                    this.fonts.note = Some("Could not find the app-data folder.".into());
                    cx.notify();
                    return;
                };
                let mut added = Vec::new();
                let mut failed = Vec::new();
                for path in paths {
                    let name = path.file_name().map_or_else(
                        || path.display().to_string(),
                        |n| n.to_string_lossy().into_owned(),
                    );
                    match custom_fonts::import(&path, &dir) {
                        Ok(copy) => {
                            let families = load_file(cx, copy);
                            if families.is_empty() {
                                failed.push(name);
                            }
                            added.extend(families);
                        }
                        Err(err) => failed.push(format!("{name} ({err})")),
                    }
                }
                let mut note = String::new();
                if !added.is_empty() {
                    note = format!("Imported {}.", added.join(", "));
                }
                if !failed.is_empty() {
                    note = format!("{note} Could not load {}.", failed.join(", "));
                }
                this.fonts.note = Some(note.trim().to_owned());
                // Read the list again so the new families show.
                this.fonts.names = None;
                for family in &added {
                    if !this.fonts.imported.contains(family) {
                        this.fonts.imported.push(family.clone());
                    }
                }
                if let Some(first) = added.into_iter().next() {
                    this.set_chat_font(first, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The font section: the current font, a filter, the list and import.
    pub(super) fn font_section(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(current) = self
            .settings(cx)
            .map(chatterino_session::theme_colors::font)
        else {
            return div();
        };
        let look_font = self
            .chat
            .upgrade()
            .and_then(|chat| chat.read(cx).look.font())
            .map(str::to_owned);
        if self.fonts.names.is_none() {
            let mut names = cx.text_system().all_font_names();
            names.retain(|n| !n.starts_with('.'));
            names.sort_by_key(|n| n.to_lowercase());
            names.dedup();
            self.fonts.names = Some(names);
            for family in imported_families(cx) {
                if !self.fonts.imported.contains(&family) {
                    self.fonts.imported.push(family);
                }
            }
        }
        let filter = self.ensure_font_filter(cx);
        let query = filter.read(cx).text().trim().to_lowercase();
        let names = self.fonts.names.as_deref().unwrap_or_default();

        let mut list = div().flex().flex_col();
        let mut shown = 0;
        for (i, name) in names
            .iter()
            .filter(|n| query.is_empty() || n.to_lowercase().contains(&query))
            .take(MAX_ROWS)
            .enumerate()
        {
            shown += 1;
            let selected = *name == current;
            let imported = self.fonts.imported.contains(name);
            let family = name.clone();
            list = list.child(
                div()
                    .id(("font-row", i))
                    .px(px(6.0))
                    .py(px(2.0))
                    .flex()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .when(selected, |r| r.bg(color(0x1e5a75)))
                    .when(!selected, |r| r.hover(|s| s.bg(color(CONTROL_HOVER))))
                    .child(div().font_family(name.clone()).child(name.clone()))
                    .when(imported, |r| {
                        r.child(div().text_color(color(DESCRIPTION)).child("imported"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_chat_font(family.clone(), cx);
                    })),
            );
        }
        if shown == 0 {
            list = list.child(
                div()
                    .px(px(6.0))
                    .text_color(color(DESCRIPTION))
                    .child("No font matches."),
            );
        }

        // The label, then a sample in the font on its own line: two
        // fonts side by side never share a baseline.
        let is_default = current == keys::DEFAULT_FONT_FAMILY;
        let header = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().text_color(color(TITLE)).child("Font:"))
                    .child(current.clone())
                    .when(is_default, |d| {
                        d.child(div().text_color(color(DESCRIPTION)).child("(default)"))
                    }),
            )
            .child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(color(BORDER))
                    .font_family(current.clone())
                    .child("The quick brown fox jumps over the lazy dog. Kappa 0123456789"),
            );
        let controls = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                field_frame("font-filter", true)
                    .w(px(220.0))
                    .child(filter)
                    .when(query.is_empty(), |f| {
                        f.child(
                            div()
                                .absolute()
                                .left(px(6.0))
                                .top(px(2.0))
                                .text_color(color(DESCRIPTION))
                                .child("Search fonts"),
                        )
                    }),
            )
            .child(
                button("font-import", "Import font…", true)
                    .tooltip(tip(
                        "Load a .ttf or .otf file. It is copied into Rusterino's Fonts folder, \
                         so it stays available without installing it in Windows.",
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.import_fonts(cx))),
            )
            .child(
                button(
                    "font-reset",
                    format!("Reset font to default ({})", keys::DEFAULT_FONT_FAMILY),
                    !is_default,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !is_default {
                        this.set_chat_font(keys::DEFAULT_FONT_FAMILY.to_owned(), cx);
                    }
                })),
            )
            .child(
                button("font-folder", "Open fonts folder", true).on_click(cx.listener(
                    |_, _, _, cx| {
                        if let Some(dir) = custom_fonts::fonts_dir() {
                            let _ = std::fs::create_dir_all(&dir);
                            cx.open_with_system(&dir);
                        }
                    },
                )),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(header)
            .when_some(look_font, |d, font| {
                d.child(div().text_color(color(DESCRIPTION)).child(format!(
                    "The Terminal look uses {font}; this font shows with every other look."
                )))
            })
            .child(controls)
            .when_some(self.fonts.note.clone(), |d, note| {
                d.child(div().text_color(color(DESCRIPTION)).child(note))
            })
            .child(
                // The list scrolls itself; the wheel over it must not also
                // scroll the page (the list handles it first, this stops it).
                div()
                    .id("font-list-wrap")
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .id("font-list")
                            .h(px(LIST_H))
                            .overflow_y_scroll()
                            .border_1()
                            .border_color(color(BORDER))
                            .rounded(px(3.0))
                            .child(list),
                    ),
            )
    }
}

/// The families loaded from the `Fonts` folder at start.
struct ImportedFonts(Vec<String>);

impl gpui::Global for ImportedFonts {}

fn imported_families(cx: &App) -> Vec<String> {
    cx.try_global::<ImportedFonts>()
        .map(|f| f.0.clone())
        .unwrap_or_default()
}
