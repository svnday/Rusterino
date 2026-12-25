//! The "Chatterino Settings" window, ported from
//! `widgets/dialogs/SettingsDialog.cpp` and
//! `widgets/helper/SettingsDialogTab.cpp`.
//!
//! A search box on top, the page tabs on the left, the selected page on the
//! right, Ok and Cancel at the bottom. Opening the dialog snapshots every
//! setting; Cancel restores the snapshot, Ok saves `settings.json`. Closing
//! the window keeps the changes without saving, like the C++ dialog.

pub mod about;
pub mod accounts;
pub mod commands;
pub mod filters;
pub mod highlights;
pub mod hotkeys;
pub mod ignores;
pub mod kick;
pub mod moderation;
pub mod nicknames;
pub mod notifications;
pub mod plugins;
pub mod site_page;
pub mod table;
pub mod view;
pub mod youtube;

pub use chatterino_session::settings_pages::{dev, external_tools, general, gpui};

use std::path::{Path, PathBuf};

use chatterino_settings::enums::Renderer;
use chatterino_settings::{Settings, image_uploader, keys};
use eframe::egui;

use view::{Action, Item, PageContext, PageView};

use crate::images::ImageStore;
use chatterino_session::import::{Import, OpenError, Report};
use chatterino_session::kick_account::KickAccount;
use chatterino_session::settings_pages::tabs::{Gap, TABS, TabEntry};
pub use chatterino_session::settings_pages::tabs::{Preference, Tab};
use chatterino_session::youtube_account::YouTubeAccount;

macro_rules! icon {
    ($name:literal) => {
        egui::include_image!(concat!("../../../../resources/settings/", $name))
    };
}

/// A tab's icon, by its file name in `resources/settings/`.
fn icon(file: &str) -> egui::ImageSource<'static> {
    match file {
        "accounts.svg" => icon!("accounts.svg"),
        "commands.svg" => icon!("commands.svg"),
        "notifications.svg" => icon!("notifications.svg"),
        "ignore.svg" => icon!("ignore.svg"),
        "filters.svg" => icon!("filters.svg"),
        "keybinds.svg" => icon!("keybinds.svg"),
        "moderation.svg" => icon!("moderation.svg"),
        "notification2.svg" => icon!("notification2.svg"),
        "externaltools.svg" => icon!("externaltools.svg"),
        "youtube.svg" => icon!("youtube.svg"),
        "kick.svg" => icon!("kick.svg"),
        "plugins.svg" => icon!("plugins.svg"),
        _ => icon!("about.svg"),
    }
}

/// `SettingsDialog::addTabs`, in the same order and sections.
fn tabs() -> Vec<TabEntry> {
    TABS.to_vec()
}

/// What happened when the dialog closed this frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Closed {
    Ok,
    Cancel,
    /// Closed with the window's close button: changes stay, unsaved.
    Window,
}

#[derive(Default)]
struct FontDialog {
    open: bool,
    family: String,
    size: i32,
    weight: i32,
}

pub struct SettingsDialog {
    open: bool,
    tabs: Vec<TabEntry>,
    selected: Tab,
    last_selected_by_user: Option<Tab>,
    search: String,
    focus_search: bool,
    /// Built when the General page is first shown (`std::function` lazy
    /// pages in C++).
    general: Option<Vec<Item>>,
    general_view: PageView,
    nicknames_table: table::EditableTable,
    highlights: highlights::HighlightsPage,
    ignores: ignores::IgnoresPage,
    filters: filters::FiltersPage,
    confirm_clear_cache: bool,
    font: FontDialog,
    /// A message box: title and text (`QMessageBox::information/warning`).
    message: Option<(String, String)>,
    /// Image uploader settings waiting for "Continue?" before import.
    confirm_import: Option<serde_json::Map<String, serde_json::Value>>,
    /// An import from another Chatterino was asked for, from this folder
    /// or from the usual one.
    import_from: Option<Option<PathBuf>>,
    /// The import that was found, waiting for a yes.
    offered_import: Option<(Import, Report)>,
    /// The import that got one.
    accepted_import: Option<(Import, Report)>,
    external: Vec<view::Item>,
    external_view: PageView,
    gpui: Vec<view::Item>,
    gpui_view: PageView,
    dev: Vec<view::Item>,
    dev_view: PageView,
    about: about::AboutPage,
    notifications: notifications::NotificationsPage,
    moderation: moderation::ModerationPage,
    hotkeys: hotkeys::HotkeysPage,
    commands: commands::CommandsPage,
    youtube: youtube::YouTubePage,
    kick: kick::PageState,
    plugins: plugins::PluginsPage,
    accounts_table: table::EditableTable,
    /// The Accounts page's Add was clicked: open the login dialog.
    login_requested: bool,
    /// "Renderer" was set to GPUI: ask, since that restarts the app.
    confirm_renderer: bool,
    /// The answer was yes.
    restart_requested: bool,
}

impl Default for SettingsDialog {
    fn default() -> Self {
        Self {
            open: false,
            tabs: tabs(),
            selected: Tab::General,
            last_selected_by_user: None,
            search: String::new(),
            focus_search: false,
            general: None,
            general_view: PageView::default(),
            nicknames_table: table::EditableTable::default(),
            highlights: highlights::HighlightsPage::default(),
            ignores: ignores::IgnoresPage::default(),
            filters: filters::FiltersPage::default(),
            confirm_clear_cache: false,
            font: FontDialog::default(),
            message: None,
            confirm_import: None,
            import_from: None,
            offered_import: None,
            accepted_import: None,
            external: external_tools::layout(),
            external_view: PageView::default(),
            gpui: gpui::layout(),
            gpui_view: PageView::default(),
            dev: dev::layout(),
            dev_view: PageView::default(),
            about: about::AboutPage::default(),
            notifications: notifications::NotificationsPage::default(),
            moderation: moderation::ModerationPage::default(),
            hotkeys: hotkeys::HotkeysPage::default(),
            commands: commands::CommandsPage::default(),
            youtube: youtube::YouTubePage::default(),
            kick: kick::PageState::default(),
            plugins: plugins::PluginsPage::default(),
            accounts_table: table::EditableTable::default(),
            login_requested: false,
            confirm_renderer: false,
            restart_requested: false,
        }
    }
}

impl SettingsDialog {
    /// Whether the Accounts page asked for the login dialog since the last
    /// call.
    pub fn take_login_request(&mut self) -> bool {
        std::mem::take(&mut self.login_requested)
    }

    /// Whether switching to the GPUI renderer was confirmed since the last
    /// call: the settings are saved and the app should restart.
    pub fn take_restart_request(&mut self) -> bool {
        std::mem::take(&mut self.restart_requested)
    }

    /// The folder to look in for another Chatterino's settings, or `None`
    /// for the usual one, once after that was asked for.
    pub fn take_import_request(&mut self) -> Option<Option<PathBuf>> {
        self.import_from.take()
    }

    /// Asks whether to import what was found, or says why nothing was.
    pub fn offer_import(&mut self, found: Result<(Import, Report), OpenError>) {
        let text = match found {
            Ok((import, report)) if report.is_empty() => report.text(import.app()),
            Ok(found) => {
                self.offered_import = Some(found);
                return;
            }
            Err(err) => err.to_string(),
        };
        self.message = Some(("Import settings from Chatterino".to_owned(), text));
    }

    /// The import the user agreed to, once.
    pub fn take_accepted_import(&mut self) -> Option<(Import, Report)> {
        self.accepted_import.take()
    }

    /// Shows the settings as they are now, after an import changed them.
    pub fn imported(&mut self, app: &str, report: &Report) {
        self.general = None;
        // It shows the font from before.
        self.font.open = false;
        self.nicknames_table = table::EditableTable::default();
        self.highlights = highlights::HighlightsPage::default();
        self.ignores = ignores::IgnoresPage::default();
        self.filters = filters::FiltersPage::default();
        self.notifications = notifications::NotificationsPage::default();
        self.moderation = moderation::ModerationPage::default();
        self.hotkeys = hotkeys::HotkeysPage::default();
        self.message = Some((
            format!("Import from {app}"),
            format!("Added {}.", report.added_text()),
        ));
    }

    /// Gives the Commands page the app's custom commands; call when the
    /// dialog opens.
    pub fn set_commands(&mut self, commands: Vec<chatterino_core::commands::Command>) {
        self.commands.set_commands(commands);
    }

    /// The custom commands edited on the Commands page, once per change.
    pub fn take_changed_commands(&mut self) -> Option<Vec<chatterino_core::commands::Command>> {
        self.commands.take_changed()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `SettingsDialog::showDialog`: snapshots the settings (so Cancel can
    /// undo), picks the preferred page and clears the search.
    pub fn show_dialog(&mut self, settings: &mut Settings, preference: Preference) {
        settings.save_snapshot();
        self.open = true;
        self.search.clear();
        match preference {
            Preference::Accounts => self.selected = Tab::Accounts,
            Preference::Highlights => self.selected = Tab::Highlights,
            Preference::ModerationActions => {
                // `ModerationPage::selectModerationActions`
                self.selected = Tab::Moderation;
                self.moderation.tab = moderation::PageTab::ModerationButtons;
            }
            Preference::StreamerMode => {
                self.selected = Tab::General;
                self.search = "Streamer Mode".to_owned();
            }
            Preference::YouTube => self.selected = Tab::YouTube,
            Preference::Kick => self.selected = Tab::Kick,
            Preference::About => self.selected = Tab::About,
            Preference::None => return,
        }
        // Else the tab clicked last, maybe an earlier time, would win.
        self.last_selected_by_user = Some(self.selected);
    }

    /// Draws the dialog in its own window. Returns how it was closed, if it
    /// closed this frame. `youtube`, `kick` and `images` are for the pages of
    /// those sites, whose changes take effect at once, whatever button
    /// closes the dialog.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        settings: &mut Settings,
        youtube: &mut YouTubeAccount,
        kick: &mut KickAccount,
        images: &mut ImageStore,
        page_ctx: &PageContext,
    ) -> Option<Closed> {
        if !self.open {
            return None;
        }
        let mut closed = None;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("chatterino.settings"),
            egui::ViewportBuilder::default()
                .with_title("Rusterino Settings")
                .with_inner_size([915.0, 600.0])
                .with_min_inner_size([500.0, 300.0]),
            |ctx, class| {
                if class == egui::ViewportClass::EmbeddedWindow {
                    // Backends without multiple windows: an inner window.
                    egui::Window::new("Rusterino Settings")
                        .default_size([915.0, 600.0])
                        .collapsible(false)
                        .show(ctx, |ui| {
                            closed = self.contents(ui, settings, youtube, kick, images, page_ctx)
                        });
                } else {
                    crate::popup_viewport::add_wheel_zoom(ctx);
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::central_panel(ctx.style())
                                .fill(egui::Color32::from_gray(0x22)),
                        )
                        .show(ctx, |ui| {
                            closed = self.contents(ui, settings, youtube, kick, images, page_ctx)
                        });
                    if ctx.input(|i| i.viewport().close_requested()) {
                        closed = Some(Closed::Window);
                    }
                }
            },
        );
        if matches!(closed, Some(Closed::Ok)) && !self.youtube.save_typed(youtube) {
            self.search.clear();
            self.selected = Tab::YouTube;
            self.last_selected_by_user = Some(Tab::YouTube);
            closed = None;
        }
        if let Some(how) = &closed {
            self.close(settings, how);
            self.youtube.close(ctx);
        }
        closed
    }

    /// `onOkClicked` / `onCancelClicked`.
    fn close(&mut self, settings: &mut Settings, how: &Closed) {
        // Closing with the question open is a no.
        self.confirm_renderer = false;
        match how {
            Closed::Ok => {
                settings.save();
            }
            Closed::Cancel => settings.restore_snapshot(),
            Closed::Window => {}
        }
        self.open = false;
        self.font.open = false;
        self.confirm_clear_cache = false;
        self.offered_import = None;
        self.message = None;
    }

    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        youtube: &mut YouTubeAccount,
        kick: &mut KickAccount,
        images: &mut ImageStore,
        page_ctx: &PageContext,
    ) -> Option<Closed> {
        let mut closed = None;
        let renderer = settings.get(&keys::RENDERER);

        // Ctrl+F: the PopupWindow "search" hotkey.
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            self.focus_search = true;
        }

        // TOP: the search box.
        let r = ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Find in settings... (Ctrl+F)")
                .desired_width(f32::INFINITY),
        );
        if self.focus_search {
            r.request_focus();
            self.focus_search = false;
        }
        ui.add_space(12.0);

        let general = self.general.take().unwrap_or_else(general::layout);
        let query = self.search.clone();
        let hotkeys_match = self.hotkeys.filter(settings, &query);
        let commands_match = self.commands.filter(&query);
        // `filterElements`: a tab stays if its page matches or its name does.
        let visible: Vec<bool> = self
            .tabs
            .iter()
            .map(|t| {
                let page_matches = match t.tab {
                    Tab::General => view::filter(&general, &query).any || query.is_empty(),
                    Tab::ExternalTools => {
                        view::filter(&self.external, &query).any || query.is_empty()
                    }
                    Tab::Gpui => view::filter(&self.gpui, &query).any || query.is_empty(),
                    Tab::Dev => view::filter(&self.dev, &query).any || query.is_empty(),
                    Tab::GpuiColors => query.is_empty(),
                    Tab::Nicknames => nicknames::filter(settings, &query),
                    Tab::Filters => filters::filter(settings, &query),
                    // Pages without their own `filterElements` match only
                    // through `filterItemsRec`, which sees no `S*` widgets
                    // on these pages.
                    Tab::About | Tab::Accounts => query.is_empty(),
                    Tab::LiveNotifications => notifications::filter(&query),
                    Tab::Moderation => moderation::filter(&query),
                    Tab::Hotkeys => hotkeys_match,
                    Tab::Commands => commands_match,
                    Tab::YouTube => youtube::matches(&query),
                    Tab::Kick => kick::matches(&query),
                    Tab::Plugins => plugins::filter(&query),
                    _ => false,
                };
                page_matches || contains_ci(t.name, &query)
            })
            .collect();
        // Find the next visible page.
        let is_visible = |tab: Tab, tabs: &[TabEntry]| {
            tabs.iter().zip(&visible).any(|(t, v)| t.tab == tab && *v)
        };
        if let Some(last) = self.last_selected_by_user
            && is_visible(last, &self.tabs)
        {
            self.selected = last;
        } else if !is_visible(self.selected, &self.tabs)
            && let Some(first) = self.tabs.iter().zip(&visible).find(|(_, v)| **v)
        {
            self.selected = first.0.tab;
        }

        // BOTTOM: Ok / Cancel.
        egui::Panel::bottom("settings-buttons")
            .show_separator_line(false)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 8)))
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        closed = Some(Closed::Cancel);
                    }
                    if ui.button("Save").clicked() {
                        closed = Some(Closed::Ok);
                    }
                });
            });

        // LEFT: tabs.
        egui::Panel::left("settings-tabs")
            .exact_size(150.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                // Scrolls on its own when the window is too short for every page.
                egui::ScrollArea::vertical()
                    .id_salt("settings-tab-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(20.0);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let mut show_space = false;
                        for (n, (entry, shown)) in self.tabs.iter().zip(&visible).enumerate() {
                            if entry.gap == Gap::Bottom {
                                // Push the bottom group down, leaving room for all of it.
                                let below = visible[n..].iter().filter(|v| **v).count() as f32;
                                let rest = ui.available_height() - below * 30.0 - 20.0;
                                if rest > 0.0 {
                                    ui.add_space(rest);
                                }
                            } else if entry.gap == Gap::Section && show_space {
                                // Gaps between sections only where both sides show.
                                ui.add_space(16.0);
                                show_space = false;
                            }
                            if !*shown {
                                continue;
                            }
                            show_space = true;
                            if tab_button(ui, entry, self.selected == entry.tab) {
                                self.selected = entry.tab;
                                self.last_selected_by_user = Some(entry.tab);
                            }
                        }
                        ui.add_space(20.0);
                    });
            });

        // RIGHT: the page.
        let mut pending = Vec::new();
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(egui::Color32::from_gray(0x22))
                    .inner_margin(9),
            )
            .show(ui, |ui| match self.selected {
                Tab::General => {
                    let actions = self
                        .general_view
                        .show(ui, &general, &query, settings, page_ctx, true);
                    pending.extend(actions);
                }
                Tab::ExternalTools => {
                    let actions = self.external_view.show(
                        ui,
                        &self.external,
                        &query,
                        settings,
                        page_ctx,
                        false,
                    );
                    pending.extend(actions);
                }
                Tab::Gpui => {
                    let actions = self
                        .gpui_view
                        .show(ui, &self.gpui, &query, settings, page_ctx, false);
                    pending.extend(actions);
                }
                Tab::Dev => {
                    let actions = self
                        .dev_view
                        .show(ui, &self.dev, &query, settings, page_ctx, false);
                    pending.extend(actions);
                }
                Tab::GpuiColors => {
                    ui.label("GPUI Customization (colors and fonts) only changes the GPUI renderer. Switch to it under General > Advanced > Renderer to use it.");
                }
                Tab::About => self.about.show(ui, page_ctx),
                Tab::LiveNotifications => self.notifications.show(ui, settings),
                Tab::Moderation => self.moderation.show(ui, settings),
                Tab::Accounts => {
                    if accounts::show(ui, &mut self.accounts_table, settings) {
                        self.login_requested = true;
                    }
                }
                Tab::Nicknames => {
                    nicknames::show(ui, &mut self.nicknames_table, settings, &query);
                }
                Tab::Highlights => self.highlights.show(ui, settings),
                Tab::Ignores => self.ignores.show(ui, settings, &page_ctx.blocked_users),
                Tab::Filters => self.filters.show(ui, settings, &query),
                Tab::Hotkeys => self.hotkeys.show(ui, settings, &query),
                Tab::Commands => self.commands.show(ui, &query),
                Tab::YouTube => {
                    let actions = self.youtube.show(ui, settings, youtube, images, page_ctx);
                    pending.extend(actions);
                }
                Tab::Kick => kick::show(ui, &mut self.kick, kick, images),
                Tab::Plugins => self.plugins.show(ui, settings),
            });

        for action in pending {
            self.run(action, settings, page_ctx);
        }
        self.general = Some(general);
        self.watch_renderer(renderer, settings);
        self.modals(ui.ctx(), settings, page_ctx);
        closed
    }

    /// Runs a page button's action.
    fn run(&mut self, action: Action, settings: &mut Settings, page_ctx: &PageContext) {
        self.message = None;
        match action {
            Action::OpenAppDataDirectory => {
                if let Some(dir) = &page_ctx.app_data_dir {
                    open_folder(dir);
                }
            }
            Action::ShowPerformanceLog => {
                // The newest file selected, else the (maybe empty) folder.
                if let Some(file) = chatterino_session::perf_log::newest() {
                    show_file(&file);
                } else if let Some(dir) = chatterino_session::perf_log::logs_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    open_folder(&dir);
                }
            }
            Action::ChooseCachePath => {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    settings.set(&keys::CACHE_PATH, dir.display().to_string());
                }
            }
            Action::ImportSettings => self.import_from = Some(None),
            Action::ImportSettingsFrom => {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.import_from = Some(Some(dir));
                }
            }
            Action::ResetCachePath => settings.set(&keys::CACHE_PATH, String::new()),
            Action::ClearCache => self.confirm_clear_cache = true,
            Action::ImportImageUploader => {
                // `importImageUploaderSettings`
                let text = arboard::Clipboard::new()
                    .and_then(|mut c| c.get_text())
                    .unwrap_or_default();
                match image_uploader::validate_import_json(text.trim()) {
                    Ok(obj) => self.confirm_import = Some(obj),
                    Err(err) => {
                        self.message = Some((
                            "Import Failed".to_owned(),
                            format!("Error validating image uploader import: {err}."),
                        ));
                    }
                }
            }
            Action::ExportImageUploader => {
                // `exportImageUploaderSettings`
                let json = image_uploader::export_json(settings);
                if let Ok(mut clipboard) = arboard::Clipboard::new() {
                    let _ = clipboard.set_text(json);
                }
                self.message = Some((
                    "Settings Exported".to_owned(),
                    "Image uploader settings have been copied to clipboard as JSON.".to_owned(),
                ));
            }
            Action::OpenFontDialog => {
                self.font = FontDialog {
                    open: true,
                    family: settings.get(&keys::CHAT_FONT_FAMILY),
                    size: settings.get(&keys::CHAT_FONT_SIZE),
                    weight: settings.get(&keys::CHAT_FONT_WEIGHT),
                };
            }
        }
    }

    /// Asks when a page changed the setting to GPUI. `before` is what it said
    /// before the pages were drawn: the title bar's switch changes it too,
    /// and that needs no question.
    fn watch_renderer(&mut self, before: Renderer, settings: &mut Settings) {
        if before == Renderer::Egui && settings.get(&keys::RENDERER) == Renderer::Gpui {
            self.confirm_renderer = true;
            // Back until the answer is yes: the settings are saved every few
            // seconds, and when the app closes.
            settings.set(&keys::RENDERER, Renderer::Egui);
        }
    }

    fn modals(&mut self, ctx: &egui::Context, settings: &mut Settings, page_ctx: &PageContext) {
        if self.confirm_renderer {
            let mut answer = None;
            let modal = egui::Modal::new(egui::Id::unique("confirm-renderer")).show(ctx, |ui| {
                ui.set_max_width(360.0);
                ui.heading("Switch to the GPUI renderer?");
                ui.label("GPUI is the default renderer. \"Switch to egui\" in the GPUI settings brings you back to the legacy one.");
                ui.label("Rusterino will save your settings and restart automatically.");
                ui.horizontal(|ui| {
                    if ui.button("Switch and restart").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(false);
                    }
                });
            });
            if modal.should_close() {
                answer = answer.or(Some(false));
            }
            match answer {
                Some(true) => {
                    self.confirm_renderer = false;
                    settings.set(&keys::RENDERER, Renderer::Gpui);
                    // The other changes made in the dialog are kept too,
                    // as with OK.
                    if settings.save() != chatterino_settings::SaveResult::Success {
                        settings.set(&keys::RENDERER, Renderer::Egui);
                        self.message = Some((
                            "Error".to_owned(),
                            "Could not save the settings, so the renderer was not changed."
                                .to_owned(),
                        ));
                    } else {
                        self.restart_requested = true;
                    }
                }
                Some(false) => self.confirm_renderer = false,
                None => {}
            }
        }

        if self.confirm_clear_cache {
            let modal = egui::Modal::new(egui::Id::unique("clear-cache")).show(ctx, |ui| {
                ui.heading("Clear cache");
                ui.label("Are you sure that you want to clear your cache? Emotes may take longer to load next time Rusterino is started.");
                ui.horizontal(|ui| {
                    if ui.button("Yes").clicked() {
                        let custom = settings.get(&keys::CACHE_PATH);
                        let dir = if custom.is_empty() {
                            page_ctx.cache_dir.clone()
                        } else {
                            Some(custom.into())
                        };
                        if let Some(dir) = dir {
                            let _ = std::fs::remove_dir_all(&dir);
                            if let Err(err) = std::fs::create_dir_all(&dir) {
                                self.message = Some(("Error".to_owned(), format!("Could not recreate the cache folder: {err}")));
                            }
                        }
                        self.confirm_clear_cache = false;
                    }
                    if ui.button("No").clicked() {
                        self.confirm_clear_cache = false;
                    }
                });
            });
            if modal.should_close() {
                self.confirm_clear_cache = false;
            }
        }

        if self.font.open {
            let mut open = true;
            let mut apply = false;
            egui::Window::new("Font")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    egui::Grid::new("font-grid").num_columns(2).show(ui, |ui| {
                        ui.label("Family:");
                        ui.text_edit_singleline(&mut self.font.family);
                        ui.end_row();
                        ui.label("Size:");
                        ui.add(
                            egui::DragValue::new(&mut self.font.size)
                                .range(1..=99)
                                .suffix("pt"),
                        );
                        ui.end_row();
                        ui.label("Weight:");
                        egui::ComboBox::from_id_salt("font-weight")
                            .selected_text(font_weight_name(self.font.weight))
                            .show_ui(ui, |ui| {
                                for w in [100, 200, 300, 400, 500, 600, 700, 800, 900] {
                                    ui.selectable_value(
                                        &mut self.font.weight,
                                        w,
                                        font_weight_name(w),
                                    );
                                }
                            });
                        ui.end_row();
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Ok").clicked() {
                            apply = true;
                        }
                        if ui.button("Cancel").clicked() {
                            self.font.open = false;
                        }
                    });
                });
            if apply {
                general::set_font(
                    settings,
                    &self.font.family,
                    self.font.size,
                    self.font.weight,
                );
                self.font.open = false;
            }
            if !open {
                self.font.open = false;
            }
        }

        if self.confirm_import.is_some() {
            let mut answer = None;
            let modal = egui::Modal::new(egui::Id::unique("import-uploader")).show(ctx, |ui| {
                ui.heading("Import Settings");
                ui.label("This will overwrite your current image uploader settings. Continue?");
                ui.horizontal(|ui| {
                    if ui.button("Yes").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("No").clicked() {
                        answer = Some(false);
                    }
                });
            });
            if modal.should_close() {
                answer = answer.or(Some(false));
            }
            if let Some(yes) = answer
                && let Some(obj) = self.confirm_import.take()
                && yes
            {
                self.message = Some(if image_uploader::import_settings(&obj, settings) {
                    (
                        "Import Successful".to_owned(),
                        "Image uploader settings have been imported successfully!".to_owned(),
                    )
                } else {
                    (
                        "Import Failed".to_owned(),
                        "No valid image uploader settings found in the JSON.".to_owned(),
                    )
                });
            }
        }

        if let Some((import, report)) = &self.offered_import {
            let mut answer = None;
            let modal = egui::Modal::new(egui::Id::unique("import-settings")).show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.heading(format!("Import from {}", import.app()));
                ui.label(report.text(import.app()));
                ui.horizontal(|ui| {
                    if ui.button("Import").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(false);
                    }
                });
            });
            if modal.should_close() {
                answer = answer.or(Some(false));
            }
            if let Some(yes) = answer {
                self.accepted_import = self.offered_import.take().filter(|_| yes);
            }
        }

        if let Some((title, text)) = self.message.clone() {
            let modal = egui::Modal::new(egui::Id::unique("settings-message")).show(ctx, |ui| {
                ui.heading(&title);
                ui.label(&text);
                if ui.button("Ok").clicked() {
                    self.message = None;
                }
            });
            if modal.should_close() {
                self.message = None;
            }
        }
    }
}

/// `QFont::Weight` names, as the font dialog lists them.
fn font_weight_name(weight: i32) -> &'static str {
    match weight {
        100 => "Thin",
        200 => "Extra Light",
        300 => "Light",
        400 => "Normal",
        500 => "Medium",
        600 => "Demi Bold",
        700 => "Bold",
        800 => "Extra Bold",
        900 => "Black",
        _ => "Custom",
    }
}

/// A tab: 30px tall, 20px icon, name. The selected tab gets the `#222`
/// background and `#4FC3F7` text (`SettingsDialog::selectTab`).
fn tab_button(ui: &mut egui::Ui, entry: &TabEntry, selected: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(150.0, 30.0), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        ui.painter()
            .rect_filled(rect, 0.0, egui::Color32::from_gray(0x22));
    }
    let icon_size = 20.0;
    let pad = (30.0 - icon_size) / 2.0;
    let icon_rect = egui::Rect::from_min_size(
        rect.min + egui::vec2(pad, pad),
        egui::vec2(icon_size, icon_size),
    );
    egui::Image::new(icon(entry.icon)).paint_at(ui, icon_rect);
    let color = if selected {
        view::TITLE_COLOR
    } else {
        egui::Color32::WHITE
    };
    ui.painter().text(
        egui::pos2(rect.min.x + 3.0 * pad + icon_size, rect.center().y),
        egui::Align2::LEFT_CENTER,
        entry.name,
        egui::FontId::proportional(14.0),
        color,
    );
    response.clicked()
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Opens a folder in the system file manager (`QDesktopServices::openUrl`).
fn open_folder(dir: &Path) {
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let program = "xdg-open";
    if let Err(err) = std::process::Command::new(program).arg(dir).spawn() {
        tracing::warn!("could not open {}: {err}", dir.display());
    }
}

/// Shows `file` selected in Explorer; elsewhere, or if it doesn't exist
/// yet, opens its folder.
fn show_file(file: &Path) {
    #[cfg(windows)]
    if file.exists() {
        // Explorer wants the quotes around the path only, which `arg`
        // can't write.
        use std::os::windows::process::CommandExt as _;
        let select = format!("/select,\"{}\"", file.display());
        if let Err(err) = std::process::Command::new("explorer")
            .raw_arg(select)
            .spawn()
        {
            tracing::warn!("could not show {}: {err}", file.display());
        }
        return;
    }
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
        open_folder(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_match_cpp_order() {
        let names: Vec<&str> = tabs().iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            [
                "General",
                "Accounts",
                "Nicknames",
                "Commands",
                "Highlights",
                "Ignores",
                "Filters",
                "Hotkeys",
                "Moderation",
                "Live Notifications",
                "External tools",
                "YouTube",
                "Kick",
                "Plugins",
                "GPUI",
                "GPUI Customization",
                "Dev",
                "About"
            ]
        );
    }

    #[test]
    fn cancel_restores_and_ok_saves() {
        let mut settings = Settings::in_memory();
        let mut dialog = SettingsDialog::default();
        dialog.show_dialog(&mut settings, Preference::None);
        settings.set(&keys::SHOW_JOINS, true);
        dialog.close(&mut settings, &Closed::Cancel);
        assert!(!settings.get(&keys::SHOW_JOINS));
        assert!(!dialog.is_open());

        dialog.show_dialog(&mut settings, Preference::None);
        settings.set(&keys::SHOW_JOINS, true);
        dialog.close(&mut settings, &Closed::Ok);
        assert!(settings.get(&keys::SHOW_JOINS));
    }

    #[test]
    fn the_renderer_changes_only_when_the_answer_is_yes() {
        let mut settings = Settings::in_memory();
        settings.set(&keys::RENDERER, Renderer::Egui);
        let mut dialog = SettingsDialog::default();
        dialog.show_dialog(&mut settings, Preference::None);
        // A frame, in which a page may change the setting.
        let frame = |dialog: &mut SettingsDialog, settings: &mut Settings, to| {
            let before = settings.get(&keys::RENDERER);
            settings.set(&keys::RENDERER, to);
            dialog.watch_renderer(before, settings);
        };
        frame(&mut dialog, &mut settings, Renderer::Egui);
        assert!(!dialog.confirm_renderer);

        frame(&mut dialog, &mut settings, Renderer::Gpui);
        assert!(dialog.confirm_renderer);
        // What a save would write now, with the question still open.
        assert_eq!(settings.get(&keys::RENDERER), Renderer::Egui);

        frame(&mut dialog, &mut settings, Renderer::Egui);
        assert!(dialog.confirm_renderer);
        dialog.close(&mut settings, &Closed::Ok);
        assert!(!dialog.confirm_renderer);
        assert_eq!(settings.get(&keys::RENDERER), Renderer::Egui);

        // The title bar's switch changes it between two frames. The app
        // draws once more before it closes, and saves then.
        dialog.show_dialog(&mut settings, Preference::None);
        settings.set(&keys::RENDERER, Renderer::Gpui);
        frame(&mut dialog, &mut settings, Renderer::Gpui);
        assert!(!dialog.confirm_renderer);
        assert_eq!(settings.get(&keys::RENDERER), Renderer::Gpui);
    }

    #[test]
    fn streamer_mode_preference_searches() {
        let mut settings = Settings::in_memory();
        let mut dialog = SettingsDialog {
            search: "old".into(),
            ..Default::default()
        };
        dialog.show_dialog(&mut settings, Preference::StreamerMode);
        assert_eq!(dialog.search, "Streamer Mode");
        assert_eq!(dialog.selected, Tab::General);
        dialog.show_dialog(&mut settings, Preference::About);
        assert_eq!(dialog.search, "");
        assert_eq!(dialog.selected, Tab::About);
        dialog.show_dialog(&mut settings, Preference::YouTube);
        assert_eq!(dialog.selected, Tab::YouTube);
        assert_eq!(dialog.last_selected_by_user, Some(Tab::YouTube));
    }
}
