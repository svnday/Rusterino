//! The "Rusterino Settings" window for the GPUI renderer, like
//! `SettingsDialog.cpp` and the egui `settings_dialog`.
//!
//! A search box on top, the page tabs on the left, the page on the right,
//! Save (C++'s Ok) and Cancel at the bottom. Opening it snapshots the
//! settings; Cancel restores the snapshot, Save saves `settings.json`, and closing the window
//! keeps the changes unsaved, as in C++. The pages are the shared
//! [`chatterino_session::settings_pages`]; the settings themselves live in
//! the main window's session, reached through [`SettingsWindow::chat`].

mod about;
mod accounts;
mod choice;
mod colors;
mod fonts;
mod preview;
mod saved_looks;
mod transparency;
pub(crate) use fonts::load_imported as load_imported_fonts;
mod commands;
mod font;
mod highlights;
mod hotkeys;
mod kick;
mod lists;
mod moderation;
mod rows;
mod site_page;
mod table;
mod widgets;
mod youtube;

use std::collections::HashMap;
use std::rc::Rc;

use chatterino_session::settings_pages::table::filter_search_results;
use chatterino_session::settings_pages::tabs::{self, Gap, Preference, TABS, Tab};
use chatterino_session::settings_pages::view::{self, Item, PageContext};
use chatterino_session::settings_pages::{
    commands as commands_model, dev, external_tools, filters, general, gpui as gpui_page, ignores,
    kick as kick_model, moderation as moderation_model, nicknames, notifications, page_context,
    plugins as plugins_model, youtube as youtube_model,
};
use chatterino_settings::enums::Renderer;
use chatterino_settings::{Settings, keys};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, Focusable, KeyDownEvent, Pixels, Subscription,
    WeakEntity, Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, size,
};

use self::widgets::{color, *};
use super::ChatWindow;
use crate::input::{ChatInput, InputColors, InputEvent};

/// How the window was closed (`onOkClicked`, `onCancelClicked`, or its
/// close button).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closed {
    Ok,
    Cancel,
    Window,
}

pub(super) struct SettingsWindow {
    /// The main window, whose session holds the settings.
    chat: WeakEntity<ChatWindow>,
    selected: Tab,
    last_selected_by_user: Option<Tab>,
    search: Entity<ChatInput>,
    /// The search box's text as last seen.
    query: String,
    focus_search: bool,
    general: Rc<Vec<Item>>,
    external: Rc<Vec<Item>>,
    gpui_items: Rc<Vec<Item>>,
    /// The Theme dropdown atop the GPUI Customization page.
    theme_items: Rc<Vec<Item>>,
    dev: Rc<Vec<Item>>,
    /// The Ignores page's "Users" tab and the Live Notifications
    /// "Options" tab, as setting rows.
    ignores_users: Rc<Vec<Item>>,
    notify_options: Rc<Vec<Item>>,
    /// The setting rows at the end of the YouTube page.
    youtube_items: Rc<Vec<Item>>,
    /// The table pages' selections and edited cells.
    tables: table::Tables,
    /// Chatterino 1's commands file, when there is one to import.
    c1_commands: Option<std::path::PathBuf>,
    /// The open filter creator (Filters page, Add).
    filter_creator: Option<commands::FilterCreator>,
    /// The Highlights page's selection and open dialog.
    highlights: highlights::HighlightsState,
    /// The Hotkeys page's list, selection and open dialog.
    hotkeys: hotkeys::HotkeysState,
    /// The GPUI Customization page's color and font pickers.
    colors: colors::ColorsPage,
    transparency: transparency::TransparencyRow,
    /// The GPUI Customization page's font list.
    fonts: fonts::FontPicker,
    /// The GPUI Customization page's "save as theme" field.
    saved_looks: saved_looks::SavedLooksRow,
    /// The Moderation and Plugins pages' state.
    moderation: moderation::ModerationState,
    /// The license shown over the About page.
    license: Option<usize>,
    /// The open dropdown of a page control.
    choice: choice::ChoiceState,
    /// The open tab of the pages with two.
    sub_tabs: HashMap<Tab, lists::SubTab>,
    /// Per page: its text fields, scroll position and open dropdown.
    pages: HashMap<Tab, rows::PageState>,
    accounts: accounts::AccountsPage,
    youtube: youtube::YouTubePage,
    kick: kick_model::PageState,
    /// Which dropdown a click outside last closed, and when.
    menu_closed: Option<(Tab, usize, std::time::Instant)>,
    /// The open font picker.
    font: Option<font::FontDialog>,
    /// The renderer as last seen, to ask when it changes to egui.
    renderer: Renderer,
    /// The renderer was just set to egui: ask at the next draw.
    ask_egui: bool,
    /// The settings' generation when last drawn for a change.
    generation: u64,
    /// Ok, Cancel or the close button was handled.
    closed: bool,
    /// Takes the keys (Escape, Ctrl+F) when no field has them.
    focus: gpui::FocusHandle,
    _events: Vec<Subscription>,
}

impl ChatWindow {
    /// `SettingsDialog::showDialog`: opens the settings window, or brings
    /// the open one to the front on the preferred page.
    pub(super) fn open_settings(&mut self, preference: Preference, cx: &mut Context<Self>) {
        self.account_popup = false;
        if let Some(handle) = self.settings_window {
            let shown = handle.update(cx, |settings, window, cx| {
                settings.prefer(preference, cx);
                window.activate_window();
            });
            if shown.is_ok() {
                return;
            }
        }
        self.session.settings.save_snapshot();
        // GPUI look, color and font edits show in the Customization
        // page's sample until Save.
        self.hold_look(true);
        let chat = cx.entity().downgrade();
        let colors = self.input_colors();
        let bounds = Bounds::centered(None, size(px(915.0), px(600.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(500.0), px(300.0))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Rusterino Settings".into()),
                ..Default::default()
            }),
            app_id: Some("chatterino".to_owned()),
            ..Default::default()
        };
        let renderer = self.session.settings.get(&keys::RENDERER);
        if std::mem::replace(&mut self.settings_opening, true) {
            return;
        }
        let chat_entity = cx.entity();
        let opened = cx.open_window(options, move |window, cx| {
            window.activate_window();
            cx.new(|cx| {
                let mut settings =
                    SettingsWindow::new(chat, &chat_entity, colors, renderer, window, cx);
                settings.prefer(preference, cx);
                settings
            })
        });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |this, _| {
                this.settings_opening = false;
                match opened {
                    Ok(handle) => this.settings_window = Some(handle),
                    Err(err) => tracing::error!("could not open the settings window: {err:#}"),
                }
            });
        })
        .detach();
    }

    /// The settings button in the tab bar.
    pub(super) fn settings_button(
        &self,
        padding: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tabs = &self.theme.tabs;
        let hover = crate::message::theme_color(tabs.regular.backgrounds.hover);
        div()
            .id("settings-button")
            .flex_none()
            .h_full()
            .flex()
            .items_center()
            .px(padding)
            .text_color(crate::message::theme_color(tabs.regular.text))
            .hover(move |style| style.bg(hover))
            .cursor_pointer()
            .tooltip(tip("Settings"))
            .on_click(cx.listener(|this, _, _, cx| this.open_settings(Preference::None, cx)))
            .child("⚙")
    }

    /// The settings window closed.
    fn settings_closed(&mut self, how: Closed, cx: &mut Context<Self>) {
        self.settings_window = None;
        self.hold_look(false);
        match how {
            Closed::Ok => {
                self.session.settings.save();
                // The Commands page edited them live; Ok writes the file.
                chatterino_session::commands::save(&self.commands);
            }
            Closed::Cancel => {
                self.session.settings.restore_snapshot();
                // An import may have written the undone changes too.
                self.session.settings.save();
            }
            Closed::Window => {}
        }
        self.tick(cx);
    }
}

impl SettingsWindow {
    fn new(
        chat: WeakEntity<ChatWindow>,
        chat_entity: &Entity<ChatWindow>,
        colors: InputColors,
        renderer: Renderer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| ChatInput::new(colors, cx));
        let events = vec![
            // Nothing is left to set once the main window is gone.
            cx.observe_release_in(chat_entity, window, |this, _, window, _| {
                this.closed = true;
                window.remove_window();
            }),
            // The account list changes from the main window too, and the
            // sign-ins and pictures of other sites arrive there. So do
            // settings (zooming).
            cx.observe(chat_entity, |this, chat, cx| {
                let generation = chat.read(cx).session.settings.generation();
                let changed = std::mem::replace(&mut this.generation, generation) != generation;
                if changed || matches!(this.selected, Tab::Accounts | Tab::YouTube | Tab::Kick) {
                    cx.notify();
                }
            }),
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if *event == InputEvent::Edited {
                    this.query = search.read(cx).text().to_owned();
                    cx.notify();
                }
            }),
            // The search box takes Escape: it closes the dialog, as Cancel.
            cx.subscribe_in(
                &search,
                window,
                |this, _, _: &crate::input::Cancelled, window, cx| this.escape(window, cx),
            ),
            cx.subscribe(&search, |_, search, crate::input::Submit(text), cx| {
                search.update(cx, |search, cx| {
                    search.set_text_and_cursor(text, usize::MAX, cx);
                });
            }),
        ];
        // The close button keeps the changes without saving.
        cx.on_release(|this: &mut Self, cx| {
            let how = if this.closed {
                None
            } else {
                Some(Closed::Window)
            };
            if let Some(how) = how
                && let Some(chat) = this.chat.upgrade()
            {
                chat.update(cx, |chat, cx| chat.settings_closed(how, cx));
            }
        })
        .detach();
        Self {
            chat,
            selected: Tab::General,
            last_selected_by_user: None,
            search,
            query: String::new(),
            focus_search: true,
            general: Rc::new(general::layout()),
            external: Rc::new(external_tools::layout()),
            gpui_items: Rc::new(gpui_page::layout()),
            theme_items: Rc::new(gpui_page::theme_layout_for(
                &chat_entity.read(cx).session.settings,
            )),
            dev: Rc::new(dev::layout()),
            ignores_users: Rc::new(ignores::users_layout()),
            notify_options: Rc::new(notifications::options_layout()),
            youtube_items: Rc::new(youtube_model::items(true)),
            tables: table::Tables::default(),
            sub_tabs: HashMap::new(),
            // "TODO: asyncronously check path" in C++ too.
            c1_commands: chatterino_session::settings_pages::commands::c1_settings_path()
                .filter(|p| p.exists()),
            filter_creator: None,
            highlights: highlights::HighlightsState::default(),
            hotkeys: hotkeys::HotkeysState::default(),
            colors: colors::ColorsPage::default(),
            transparency: transparency::TransparencyRow::default(),
            fonts: fonts::FontPicker::default(),
            saved_looks: saved_looks::SavedLooksRow::default(),
            moderation: moderation::ModerationState::default(),
            choice: choice::ChoiceState::default(),
            license: None,
            pages: HashMap::new(),
            accounts: accounts::AccountsPage::default(),
            youtube: youtube::YouTubePage::default(),
            kick: kick_model::PageState::default(),
            font: None,
            menu_closed: None,
            renderer,
            ask_egui: false,
            generation: 0,
            closed: false,
            focus: cx.focus_handle(),
            _events: events,
        }
    }

    /// Picks the page (and search) a [`Preference`] asks for.
    fn prefer(&mut self, preference: Preference, cx: &mut Context<Self>) {
        let search = match tabs::preferred(preference) {
            Some((tab, search)) => {
                self.selected = tab;
                self.last_selected_by_user = None;
                search
            }
            None => "",
        };
        if preference == Preference::ModerationActions {
            // `ModerationPage::selectModerationActions`
            self.sub_tabs.insert(Tab::Moderation, lists::SubTab::Second);
        }
        self.query = search.to_owned();
        self.search.update(cx, |input, cx| {
            input.set_text_and_cursor(search, usize::MAX, cx);
        });
        cx.notify();
    }

    /// Reads the settings, if the main window is still there.
    fn settings<'a>(&self, cx: &'a App) -> Option<&'a Settings> {
        Some(&self.chat.upgrade()?.read(cx).session.settings)
    }

    /// Changes the settings; the main window applies them right away.
    fn update_settings(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Settings)) {
        let Some(chat) = self.chat.upgrade() else {
            return;
        };
        let before = self.renderer;
        self.renderer = chat.update(cx, |chat, cx| {
            let settings = &mut chat.session.settings;
            change(settings);
            let renderer = settings.get(&keys::RENDERER);
            if renderer == Renderer::Egui && before != renderer {
                // Asked at the next draw, which has the window. Back until
                // the answer is yes: the settings are saved when the app
                // closes.
                self.ask_egui = true;
                settings.set(&keys::RENDERER, before);
            }
            chat.tick(cx);
            chat.session.settings.get(&keys::RENDERER)
        });
        cx.notify();
    }

    /// "Renderer" was set to egui: that needs a restart, so ask first.
    fn ask_switch_to_egui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            gpui::PromptLevel::Info,
            "Switch to the legacy egui renderer?",
            Some("Rusterino will save your settings and restart automatically."),
            &["Switch and restart", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.closed = true;
                if let Some(chat) = this.chat.upgrade() {
                    // Saves every setting, as Ok does, and restarts.
                    chat.update(cx, |chat, cx| {
                        // The Commands page's edits too.
                        chatterino_session::commands::save(&chat.commands);
                        chat.switch_to_egui(cx);
                    });
                }
            });
        })
        .detach();
    }

    fn close(&mut self, how: Closed, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(how, Closed::Ok) && !self.save_typed_client(cx) {
            self.prefer(Preference::YouTube, cx);
            return;
        }
        self.closed = true;
        if let Some(chat) = self.chat.upgrade() {
            chat.update(cx, |chat, cx| chat.settings_closed(how, cx));
        }
        window.remove_window();
    }

    /// Escape closes the innermost open thing: a list, a dialog over
    /// the settings, or the settings (as Cancel).
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_choice(cx)
            || self.close_highlight_dialog(cx)
            || self.close_hotkeys_dialog(cx)
            || self.close_filter_creator_layer(cx)
        {
        } else if self.license.is_some() {
            self.license = None;
            cx.notify();
        } else if self.font.is_some() {
            self.font = None;
            cx.notify();
        } else if self.rows_menu_open() {
            self.close_menus();
            cx.notify();
        } else {
            self.close(Closed::Cancel, window, cx);
        }
    }

    /// `filterElements`: whether a page matches the search.
    fn page_matches(&self, tab: Tab, chat: &ChatWindow) -> bool {
        let settings = &chat.session.settings;
        let query = &self.query;
        match tab {
            Tab::General => query.is_empty() || view::filter(&self.general, query).any,
            Tab::ExternalTools => query.is_empty() || view::filter(&self.external, query).any,
            Tab::Gpui => query.is_empty() || view::filter(&self.gpui_items, query).any,
            Tab::Dev => query.is_empty() || view::filter(&self.dev, query).any,
            Tab::GpuiColors => colors_match(query),
            Tab::Accounts => query.is_empty() || accounts::matches(settings, query),
            Tab::Nicknames => nicknames::filter(settings, query),
            Tab::Filters => filters::filter(settings, query),
            Tab::Moderation => moderation_model::filter(query),
            Tab::YouTube => youtube_model::matches(query),
            Tab::Kick => kick_model::matches(query),
            Tab::Plugins => plugins_model::filter(query),
            Tab::Commands => filter_search_results(
                &commands_model::rows(chat.commands.custom_commands()),
                query,
                &commands_model::SEARCHED,
            ),
            Tab::LiveNotifications => notifications::filter(query),
            Tab::Hotkeys => self.hotkeys_match(query),
            Tab::About => query.is_empty(),
            // Matched by name only.
            Tab::Highlights | Tab::Ignores => false,
        }
    }

    fn tab_list(&self, visible: &[bool], cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .w_full()
            .min_h_full()
            .flex()
            .flex_col()
            .pt(px(20.0))
            .text_size(px(14.0));
        let mut show_space = false;
        for (i, (entry, shown)) in TABS.iter().zip(visible).enumerate() {
            match entry.gap {
                Gap::Bottom => list = list.child(div().flex_1()),
                Gap::Section if show_space => {
                    list = list.child(div().h(px(16.0)).flex_none());
                    show_space = false;
                }
                _ => {}
            }
            if !*shown {
                continue;
            }
            show_space = true;
            let selected = self.selected == entry.tab;
            let tab = entry.tab;
            list = list.child(
                div()
                    .id(("settings-tab", i))
                    .h(px(30.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(15.0))
                    .cursor_pointer()
                    .when(selected, |t| t.bg(color(PAGE_BG)).text_color(color(TITLE)))
                    .when(!selected, |t| t.hover(|s| s.bg(color(0x2c2c2c))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = tab;
                        this.last_selected_by_user = Some(tab);
                        cx.notify();
                    }))
                    .child(entry.name),
            );
        }
        // Scrolls on its own when the window is too short for every page.
        div()
            .id("settings-tab-list")
            .w(px(170.0))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .child(list.child(div().h(px(20.0)).flex_none()))
    }

    fn page(
        &mut self,
        page_ctx: &PageContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match self.selected {
            Tab::General => {
                let items = self.general.clone();
                self.rows(Tab::General, &items, true, page_ctx, window, cx)
                    .into_any_element()
            }
            Tab::ExternalTools => {
                let items = self.external.clone();
                self.rows(Tab::ExternalTools, &items, false, page_ctx, window, cx)
                    .into_any_element()
            }
            Tab::Gpui => {
                let items = self.gpui_items.clone();
                self.rows(Tab::Gpui, &items, false, page_ctx, window, cx)
                    .into_any_element()
            }
            Tab::Dev => {
                let items = self.dev.clone();
                self.rows(Tab::Dev, &items, false, page_ctx, window, cx)
                    .into_any_element()
            }
            Tab::Accounts => self.accounts_page(cx).into_any_element(),
            Tab::Nicknames => self.nicknames_page(cx),
            Tab::Commands => self.commands_page(cx),
            Tab::Filters => self.filters_page(cx),
            Tab::Highlights => self.highlights_page(cx),
            Tab::GpuiColors => self.colors_page(page_ctx, window, cx),
            Tab::Hotkeys => self.hotkeys_page(cx),
            Tab::Moderation => self.moderation_page(window, cx),
            Tab::YouTube => self.youtube_page(page_ctx, window, cx),
            Tab::Kick => self.kick_page(cx),
            Tab::Plugins => self.plugins_page(cx),
            Tab::About => self.about_page(page_ctx, cx),
            Tab::Ignores => self.ignores_page(page_ctx, window, cx),
            Tab::LiveNotifications => self.notifications_page(page_ctx, window, cx),
        }
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_search) {
            window.focus(&self.search.focus_handle(cx), cx);
        }
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        if std::mem::take(&mut self.ask_egui) {
            self.ask_switch_to_egui(window, cx);
        }
        let Some(chat) = self.chat.upgrade() else {
            // The main window closed: nothing left to set.
            window.remove_window();
            return div();
        };
        self.ensure_hotkeys(cx);
        let (visible, page_ctx) = {
            let chat = chat.read(cx);
            let visible: Vec<bool> = TABS
                .iter()
                .map(|t| {
                    self.page_matches(t.tab, chat)
                        || t.name.to_lowercase().contains(&self.query.to_lowercase())
                })
                .collect();
            (visible, page_context(&chat.session))
        };
        self.selected = tabs::select_visible(self.selected, self.last_selected_by_user, &visible);
        let search_empty = self.query.is_empty();
        let page = self.page(&page_ctx, window, cx);
        let zoom_wheel = chat.update(cx, |_, cx| ChatWindow::zoom_wheel(None, cx));
        div()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .bg(color(WINDOW_BG))
            .text_color(color(TEXT))
            .text_size(px(13.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let keys = &event.keystroke;
                // Ctrl+F: the PopupWindow "search" hotkey.
                if keys.modifiers.control
                    && keys.key == "f"
                    && this.filter_creator.is_none()
                    && this.font.is_none()
                    && this.license.is_none()
                {
                    this.focus_search = true;
                    cx.notify();
                } else if keys.key == "escape" {
                    this.escape(window, cx);
                }
            }))
            .child(zoom_wheel)
            // TOP: the search box.
            .child(
                div().p(px(9.0)).child(
                    field_frame("settings-search", true)
                        .child(self.search.clone())
                        .when(search_empty, |f| {
                            f.child(
                                div()
                                    .absolute()
                                    .left(px(6.0))
                                    .top(px(2.0))
                                    .text_color(color(DESCRIPTION))
                                    .child("Find in settings... (Ctrl+F)"),
                            )
                        }),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.tab_list(&visible, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .bg(color(PAGE_BG))
                            .p(px(9.0))
                            .child(page),
                    ),
            )
            // BOTTOM: Ok / Cancel.
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.0))
                    .p(px(8.0))
                    .child(button("settings-ok", "Save", true).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.close(Closed::Ok, window, cx);
                        },
                    )))
                    .child(
                        button("settings-cancel", "Cancel", true).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.close(Closed::Cancel, window, cx);
                            },
                        )),
                    ),
            )
            .children(self.font_overlay(cx))
            .children(self.filter_creator_overlay(cx))
            .children(self.highlight_dialog_overlay(cx))
            .children(self.hotkeys_overlay(cx))
            .children(self.license_overlay(cx))
    }
}

/// The settings window, so the main window can find it again.
pub(super) type Handle = WindowHandle<SettingsWindow>;

/// The GPUI Customization page matches its title, its parts' names and fonts.
fn colors_match(query: &str) -> bool {
    let query = query.to_lowercase();
    query.is_empty()
        || [
            "gpui customization",
            "customize",
            "color",
            "colour",
            "theme",
            "hex",
            "font",
            "import",
        ]
        .iter()
        .any(|w| w.contains(&query) || query.contains(w))
        || chatterino_session::theme_colors::PARTS
            .iter()
            .any(|p| p.label.to_lowercase().contains(&query))
}
