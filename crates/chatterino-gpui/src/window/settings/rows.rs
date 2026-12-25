//! Draws a page that is a list of [`view::Item`]s (General, External
//! tools), like `GeneralPageView` and the egui `PageView`: the rows that
//! match the search, and on the General page the list of group titles
//! on the right to jump to.

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use chatterino_session::settings_pages::tabs::Tab;
use chatterino_session::settings_pages::view::{
    self, Action, DropdownArgs, FilledText, Item, Kind, PageContext, Selected, Widget,
    color_to_hex_argb, parse_color,
};
use chatterino_settings::{Settings, image_uploader, keys};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, ElementId, Entity, Focusable, PathPromptOptions,
    PromptLevel, ScrollHandle, SharedString, Subscription, Window, anchored, deferred, div,
    prelude::*, px,
};

use super::SettingsWindow;
use super::widgets::{color, *};
use crate::input::{Cancelled, ChatInput, InputEvent, Submit};

/// A page's state that outlives a frame.
#[derive(Default)]
pub(super) struct PageState {
    /// The text fields of the page's rows, by item index.
    inputs: HashMap<usize, (Entity<ChatInput>, Vec<Subscription>)>,
    /// What each text field was last filled with.
    filled: HashMap<usize, FilledText>,
    scroll: ScrollHandle,
    /// The dropdown whose list is open, by item index.
    menu: Option<usize>,
}

/// What a row shows, read from the settings before drawing.
enum Value {
    Check(bool),
    Dropdown {
        text: String,
        index: Option<usize>,
    },
    /// Text for a field: an int, a line edit, a color or an editable
    /// dropdown.
    Field(String),
    Label(String, String),
    Other,
}

fn value(widget: &Widget, settings: &Settings, ctx: &PageContext) -> Value {
    match &widget.kind {
        Kind::Check { get, .. } => Value::Check(get(settings)),
        Kind::Dropdown {
            items,
            get,
            editable,
            ..
        } => {
            let (text, index) = match get(settings) {
                Selected::Index(i) => (items.get(i).cloned().unwrap_or_default(), Some(i)),
                Selected::Text(t) => {
                    let index = items.iter().position(|i| *i == t);
                    (t, index)
                }
            };
            if *editable {
                Value::Field(text)
            } else {
                Value::Dropdown { text, index }
            }
        }
        Kind::IntInput { setting, .. } => Value::Field(settings.get(setting).to_string()),
        Kind::LineEdit { setting, .. } | Kind::Color { setting } => {
            Value::Field(settings.get(setting))
        }
        Kind::DynamicLabel(text) => {
            let (text, tip) = text(settings, ctx);
            Value::Label(text, tip)
        }
        Kind::Buttons(_) | Kind::Preset { .. } => Value::Other,
    }
}

fn has_field(widget: &Widget) -> bool {
    matches!(
        widget.kind,
        Kind::IntInput { .. }
            | Kind::LineEdit { .. }
            | Kind::Color { .. }
            | Kind::Dropdown { editable: true, .. }
    )
}

fn page_id(tab: Tab) -> SharedString {
    format!("page-{tab:?}").into()
}

impl SettingsWindow {
    fn items(&self, tab: Tab) -> Rc<Vec<Item>> {
        match tab {
            Tab::ExternalTools => self.external.clone(),
            Tab::Gpui => self.gpui_items.clone(),
            Tab::GpuiColors => self.theme_items.clone(),
            Tab::Dev => self.dev.clone(),
            Tab::Ignores => self.ignores_users.clone(),
            Tab::LiveNotifications => self.notify_options.clone(),
            Tab::YouTube => self.youtube_items.clone(),
            _ => self.general.clone(),
        }
    }

    /// Whether a dropdown's list is open (Escape closes it first).
    pub(super) fn rows_menu_open(&self) -> bool {
        self.pages.values().any(|p| p.menu.is_some())
    }

    pub(super) fn close_menus(&mut self) {
        for page in self.pages.values_mut() {
            page.menu = None;
        }
    }

    /// The text field of row `n`, made the first time it is shown.
    fn field(
        &mut self,
        tab: Tab,
        n: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ChatInput> {
        if let Some((input, _)) = self.pages.get(&tab).and_then(|p| p.inputs.get(&n)) {
            return input.clone();
        }
        let colors = crate::input::InputColors {
            text: color(TEXT),
            selection: gpui::rgba(0x4fc3f766),
            cursor: color(TEXT),
        };
        let input = cx.new(|cx| ChatInput::new(colors, cx));
        let focus = input.focus_handle(cx);
        let events = vec![
            cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
                if *event == InputEvent::Edited {
                    let text = input.read(cx).text().to_owned();
                    this.field_changed(tab, n, text, false, cx);
                }
            }),
            // Enter: keep the text (the input clears itself) and apply.
            cx.subscribe(&input, move |this, input, Submit(text), cx| {
                input.update(cx, |input, cx| {
                    input.set_text_and_cursor(text, usize::MAX, cx)
                });
                this.field_changed(tab, n, text.clone(), true, cx);
            }),
            cx.subscribe(&input, |_, _, _: &Cancelled, _| {}),
            cx.on_blur(&focus, window, move |this, _, cx| {
                let text = this
                    .pages
                    .get(&tab)
                    .and_then(|p| p.inputs.get(&n))
                    .map(|(input, _)| input.read(cx).text().to_owned());
                if let Some(text) = text {
                    this.field_changed(tab, n, text, true, cx);
                }
            }),
        ];
        self.pages
            .entry(tab)
            .or_default()
            .inputs
            .insert(n, (input.clone(), events));
        input
    }

    /// A field's text changed (`commit`: Enter or focus left it).
    fn field_changed(
        &mut self,
        tab: Tab,
        n: usize,
        text: String,
        commit: bool,
        cx: &mut Context<Self>,
    ) {
        let items = self.items(tab);
        let Some(Item::Widget(widget)) = items.get(n) else {
            return;
        };
        let enabled = self
            .settings(cx)
            .is_some_and(|s| widget.enabled_if.as_ref().is_none_or(|c| c(s)));
        if !enabled {
            return;
        }
        match &widget.kind {
            Kind::IntInput {
                setting, min, max, ..
            } => {
                if let Ok(value) = text.trim().parse::<i32>() {
                    let value = value.clamp(*min, *max);
                    self.update_settings(cx, |s| s.set(setting, value));
                }
            }
            // `textChanged`: every edit is saved.
            Kind::LineEdit { setting, .. } => self.update_settings(cx, |s| s.set(setting, text)),
            Kind::Color { setting } => {
                if let Some(rgba) = parse_color(text.trim()) {
                    self.update_settings(cx, |s| s.set(setting, color_to_hex_argb(rgba)));
                }
            }
            Kind::Dropdown {
                items: list,
                get,
                set,
                editable: true,
            } if commit => {
                let filled = &mut self.pages.entry(tab).or_default().filled;
                if !filled.entry(n).or_default().entered(&text) {
                    return;
                }
                let current = self.settings(cx).map(|s| match get(s) {
                    Selected::Index(i) => list.get(i).cloned().unwrap_or_default(),
                    Selected::Text(t) => t,
                });
                if current.as_deref() != Some(text.as_str()) {
                    let index = list.iter().position(|i| *i == text);
                    self.update_settings(cx, |s| {
                        set(
                            s,
                            DropdownArgs {
                                value: &text,
                                index,
                            },
                        );
                    });
                }
            }
            _ => {}
        }
    }

    /// Draws a list page.
    pub(super) fn rows(
        &mut self,
        tab: Tab,
        items: &Rc<Vec<Item>>,
        navigation: bool,
        page_ctx: &PageContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(settings) = self.settings(cx) else {
            return div();
        };
        let filtered = view::filter_with(items, &self.query, settings);
        let mut values: Vec<Option<(Value, bool)>> = items
            .iter()
            .enumerate()
            .map(|(n, item)| match item {
                Item::Widget(w) if filtered.visible[n] => Some((
                    value(w, settings, page_ctx),
                    w.enabled_if.as_ref().is_none_or(|c| c(settings)),
                )),
                _ => None,
            })
            .collect();

        // The fields show the setting, except while being typed in.
        for (n, item) in items.iter().enumerate() {
            let (Item::Widget(w), Some((Value::Field(text), _))) = (item, &values[n]) else {
                continue;
            };
            if !has_field(w) {
                continue;
            }
            let input = self.field(tab, n, window, cx);
            let focused = input.focus_handle(cx).is_focused(window);
            let filled = &mut self.pages.entry(tab).or_default().filled;
            let shown = input.read(cx).text();
            if filled.entry(n).or_default().refill(shown, focused, text) {
                input.update(cx, |input, cx| {
                    input.set_text_and_cursor(text, usize::MAX, cx)
                });
            }
        }

        let state = self.pages.entry(tab).or_default();
        let scroll = state.scroll.clone();
        let menu = state.menu;

        let mut list = div()
            .id(page_id(tab))
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .pr(px(8.0));
        // Which child of the list each title is, for the navigation.
        let mut titles: Vec<(usize, String)> = Vec::new();
        let mut child = 0;
        for (n, item) in items.iter().enumerate() {
            if !filtered.visible[n] {
                continue;
            }
            let element: AnyElement = match item {
                Item::Title(text) => {
                    titles.push((child, text.clone()));
                    div()
                        .pt(px(if child == 0 { 0.0 } else { 16.0 }))
                        .text_size(px(20.0))
                        .text_color(color(TITLE))
                        .child(text.clone())
                        .into_any_element()
                }
                Item::Subtitle(text) => div()
                    .pt(px(8.0))
                    .text_size(px(15.0))
                    .child(text.clone())
                    .into_any_element(),
                Item::Description(text) => {
                    rich_text(("description", n), text, DESCRIPTION).into_any_element()
                }
                Item::Separator => div()
                    .my(px(4.0))
                    .h(px(1.0))
                    .bg(color(BORDER))
                    .into_any_element(),
                Item::NavigationSpacing => div().into_any_element(),
                Item::Widget(w) => {
                    let Some((value, enabled)) = values[n].take() else {
                        continue;
                    };
                    let row = self.widget(tab, n, w, value, enabled, menu == Some(n), cx);
                    match &w.description {
                        // `setDescription`: a note above the setting.
                        Some(text) => div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(div().pl(px(10.0)).child(rich_text(
                                ("widget-description", n),
                                text,
                                DESCRIPTION,
                            )))
                            .child(row)
                            .into_any_element(),
                        None => row,
                    }
                }
            };
            list = list.child(element);
            child += 1;
        }
        if !filtered.any && !self.query.is_empty() {
            list = list.child(
                div()
                    .text_color(color(DESCRIPTION))
                    .child("No settings match the search."),
            );
        }

        let mut page = div().size_full().flex().child(list);
        if navigation && !titles.is_empty() {
            let top = scroll.top_item();
            let active = titles.iter().rposition(|(at, _)| *at <= top).unwrap_or(0);
            let mut nav = div()
                .w(px(180.0))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .pl(px(12.0))
                .text_size(px(14.0));
            for (i, (at, title)) in titles.into_iter().enumerate() {
                let scroll = scroll.clone();
                nav = nav.child(
                    div()
                        .id(("nav", i))
                        .cursor_pointer()
                        .text_color(color(if i == active { NAV_ACTIVE } else { NAV }))
                        .hover(|s| s.underline())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            scroll.scroll_to_top_of_item(at);
                            cx.notify();
                        }))
                        .child(title),
                );
            }
            page = page.child(nav);
        }
        page
    }

    /// One setting row.
    #[allow(clippy::too_many_arguments)]
    fn widget(
        &mut self,
        tab: Tab,
        n: usize,
        w: &Widget,
        value: Value,
        enabled: bool,
        menu_open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = |name: &'static str| ElementId::from((name, n));
        let hint_icon = || w.tooltip.as_ref().map(|text| hint(id("hint"), text));
        // Label on the left, control on the right.
        let row = |control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(format!("{}:", w.label))
                .children(hint_icon())
                .child(div().flex_1())
                .child(control)
        };
        let element = match value {
            Value::Check(checked) => {
                let mut check = checkbox(id("check"), w.label.clone(), checked, enabled);
                if enabled {
                    check = check.on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle(tab, n, !checked, cx);
                    }));
                }
                if let Some(text) = &w.tooltip {
                    check = check.tooltip(tip(text.clone()));
                }
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(check)
                    .children(hint_icon())
            }
            Value::Dropdown { text, index } => {
                let Kind::Dropdown { items, .. } = &w.kind else {
                    return div().into_any_element();
                };
                let list = self.menu_list(tab, n, items, index, cx);
                row(self
                    .dropdown_button(tab, n, text, enabled, menu_open, list, cx)
                    .into_any_element())
            }
            Value::Field(_) => {
                let input = self
                    .pages
                    .get(&tab)
                    .and_then(|p| p.inputs.get(&n))
                    .map(|(input, _)| input.clone());
                let Some(input) = input else {
                    return div().into_any_element();
                };
                let (width, suffix, placeholder, swatch) = match &w.kind {
                    Kind::IntInput { suffix, .. } => (px(80.0), *suffix, String::new(), None),
                    Kind::LineEdit { placeholder, .. } => {
                        (px(260.0), "", placeholder.clone(), None)
                    }
                    Kind::Color { .. } => {
                        let rgba = parse_color(input.read(cx).text().trim());
                        (px(110.0), "", String::new(), Some(rgba))
                    }
                    _ => (px(140.0), "", String::new(), None),
                };
                let empty = input.read(cx).text().is_empty();
                // A disabled field shows its text but can't be typed in.
                let shown: AnyElement = if enabled {
                    input.into_any_element()
                } else {
                    div()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(input.read(cx).text().to_owned())
                        .into_any_element()
                };
                let field = field_frame(id("field"), enabled)
                    .w(width)
                    .child(shown)
                    .when(empty && !placeholder.is_empty(), |f| {
                        f.child(
                            div()
                                .absolute()
                                .left(px(6.0))
                                .right(px(6.0))
                                .top(px(2.0))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_color(color(DESCRIPTION))
                                .child(placeholder),
                        )
                    });
                let mut control = div().flex().items_center().gap(px(4.0));
                if let Some(rgba) = swatch {
                    let [r, g, b, a] = rgba.unwrap_or([0, 0, 0, 0]);
                    control = control.child(
                        div()
                            .size(px(18.0))
                            .rounded(px(2.0))
                            .border_1()
                            .border_color(color(BORDER))
                            .bg(gpui::rgba(
                                u32::from(r) << 24
                                    | u32::from(g) << 16
                                    | u32::from(b) << 8
                                    | u32::from(a),
                            )),
                    );
                }
                control = control.child(field);
                if !suffix.is_empty() {
                    control = control.child(suffix);
                }
                if let Kind::Dropdown { items, .. } = &w.kind {
                    let list = self.menu_list(tab, n, items, None, cx);
                    control = control.child(self.dropdown_button(
                        tab,
                        n,
                        String::new(),
                        enabled,
                        menu_open,
                        list,
                        cx,
                    ));
                }
                if matches!(w.kind, Kind::LineEdit { .. }) {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(format!("{}:", w.label))
                        .children(hint_icon())
                        .child(control)
                } else {
                    row(control.into_any_element())
                }
            }
            Value::Label(text, tip_text) => {
                if w.label.is_empty() {
                    let mut label = div()
                        .id(id("label"))
                        .text_color(color(DESCRIPTION))
                        .child(text);
                    if !tip_text.is_empty() {
                        label = label.tooltip(tip(tip_text));
                    }
                    div().child(label)
                } else {
                    row(div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(text)
                        .child(
                            button(id("font"), "✏", true)
                                .tooltip(tip("Change font"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.run(Action::OpenFontDialog, window, cx);
                                })),
                        )
                        .into_any_element())
                }
            }
            Value::Other => match &w.kind {
                Kind::Buttons(buttons) => {
                    let mut out = div().flex().gap(px(6.0));
                    for (i, (label, action)) in buttons.iter().enumerate() {
                        let action = *action;
                        let mut b = button(
                            ElementId::Name(format!("button-{n}-{i}").into()),
                            *label,
                            enabled,
                        );
                        if enabled {
                            b = b.on_click(cx.listener(move |this, _, window, cx| {
                                this.run(action, window, cx);
                            }));
                        }
                        out = out.child(b);
                    }
                    out
                }
                Kind::Preset { items, .. } => {
                    let items: Vec<String> = items.iter().map(|s| (*s).to_owned()).collect();
                    let list = self.menu_list(tab, n, &items, None, cx);
                    row(self
                        .dropdown_button(
                            tab,
                            n,
                            "Select...".to_owned(),
                            enabled,
                            menu_open,
                            list,
                            cx,
                        )
                        .into_any_element())
                }
                _ => div(),
            },
        };
        element.into_any_element()
    }

    /// A dropdown's button, with its list below it while open.
    #[allow(clippy::too_many_arguments)]
    fn dropdown_button(
        &self,
        tab: Tab,
        n: usize,
        text: String,
        enabled: bool,
        open: bool,
        list: Div,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut b = button(("dropdown", n), format!("{text} ▾"), enabled)
            .when(!text.is_empty(), |b| b.min_w(px(120.0)));
        if enabled {
            b = b.on_click(cx.listener(move |this, _, _, cx| {
                let was_open = this.pages.get(&tab).and_then(|p| p.menu) == Some(n)
                    // This click's mouse-down already closed it.
                    || this.menu_closed.is_some_and(|(t, i, at)| {
                        t == tab && i == n && at.elapsed() < std::time::Duration::from_millis(500)
                    });
                this.menu_closed = None;
                this.close_menus();
                if !was_open {
                    this.pages.entry(tab).or_default().menu = Some(n);
                }
                cx.notify();
            }));
        }
        div().flex().flex_col().child(b).when(open, |d| {
            d.child(
                deferred(
                    anchored()
                        .offset(gpui::point(px(0.0), px(28.0)))
                        .snap_to_window()
                        .child(list),
                )
                .with_priority(1),
            )
        })
    }

    /// The open list of a dropdown or preset.
    fn menu_list(
        &self,
        tab: Tab,
        n: usize,
        items: &[String],
        selected: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut list = div()
            .id(("menu", n))
            .min_w(px(120.0))
            .max_h(px(300.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .py(px(2.0));
        for (i, item) in items.iter().enumerate() {
            let hover = color(CONTROL_HOVER);
            list = list.child(
                div()
                    .id(("menu-item", i))
                    .px(px(8.0))
                    .py(px(2.0))
                    .cursor_pointer()
                    .when(selected == Some(i), |r| r.bg(color(0x1e5a75)))
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_menus();
                        this.choose(tab, n, i, cx);
                    }))
                    .child(item.clone()),
            );
        }
        div()
            .mt(px(2.0))
            .rounded(px(3.0))
            .border_1()
            .border_color(color(BORDER))
            .bg(color(0x2b2b2b))
            .shadow_md()
            // Clicks on the list don't reach the rows under it.
            .occlude()
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                this.close_menus();
                this.menu_closed = Some((tab, n, std::time::Instant::now()));
                cx.notify();
            }))
            .child(list)
    }

    fn toggle(&mut self, tab: Tab, n: usize, on: bool, cx: &mut Context<Self>) {
        let items = self.items(tab);
        if let Some(Item::Widget(Widget {
            kind: Kind::Check { set, .. },
            ..
        })) = items.get(n)
        {
            self.update_settings(cx, |s| set(s, on));
        }
    }

    /// Row `i` of the list of item `n` was picked.
    fn choose(&mut self, tab: Tab, n: usize, i: usize, cx: &mut Context<Self>) {
        let items = self.items(tab);
        let Some(Item::Widget(w)) = items.get(n) else {
            return;
        };
        match &w.kind {
            Kind::Dropdown {
                items: list, set, ..
            } => {
                let Some(value) = list.get(i) else { return };
                self.update_settings(cx, |s| {
                    set(
                        s,
                        DropdownArgs {
                            value,
                            index: Some(i),
                        },
                    );
                });
                // An editable dropdown's field shows the new value.
                if let Some((input, _)) = self.pages.get(&tab).and_then(|p| p.inputs.get(&n)) {
                    let value = value.clone();
                    input.update(cx, |input, cx| {
                        input.set_text_and_cursor(&value, usize::MAX, cx)
                    });
                    let filled = &mut self.pages.entry(tab).or_default().filled;
                    filled.entry(n).or_default().entered(&value);
                }
            }
            Kind::Preset { apply, .. } => self.update_settings(cx, |s| apply(s, i)),
            _ => {}
        }
        cx.notify();
    }

    /// Looks for another Chatterino's settings, in `folder` or where they
    /// usually are, says what importing them adds, and does it on a yes.
    fn offer_import(&mut self, folder: Option<&Path>, window: &mut Window, cx: &mut Context<Self>) {
        const TITLE: &str = "Import settings from Chatterino";
        let Some(chat) = self.chat.upgrade() else {
            return;
        };
        let found = {
            let chat = chat.read(cx);
            chat.session.find_import(folder, &chat.commands)
        };
        let (import, report) = match found {
            Ok(found) => found,
            Err(err) => {
                let text = err.to_string();
                drop(window.prompt(PromptLevel::Info, TITLE, Some(&text), &["Ok"], cx));
                return;
            }
        };
        let text = report.text(import.app());
        if report.is_empty() {
            drop(window.prompt(PromptLevel::Info, TITLE, Some(&text), &["Ok"], cx));
            return;
        }
        let title = format!("Import from {}", import.app());
        let answer = window.prompt(
            PromptLevel::Info,
            &title,
            Some(&text),
            &["Import", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                chat.update(cx, |chat, cx| {
                    chat.session.import(&import, &mut chat.commands);
                    chat.tick(cx);
                });
                this.reload(cx);
                let text = format!("Added {}.", report.added_text());
                drop(window.prompt(PromptLevel::Info, &title, Some(&text), &["Ok"], cx));
            });
        })
        .detach();
    }

    /// Shows the settings as they are now, after they changed all over.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat.upgrade() {
            let settings = &chat.read(cx).session.settings;
            self.theme_items = Rc::new(chatterino_session::settings_pages::gpui::theme_layout_for(
                settings,
            ));
        }
        // New themes are in its list.
        self.general = Rc::new(chatterino_session::settings_pages::general::layout());
        self.tables = super::table::Tables::default();
        self.highlights = super::highlights::HighlightsState::default();
        self.hotkeys = super::hotkeys::HotkeysState::default();
        self.moderation = super::moderation::ModerationState::default();
        // The text fields fill in again; the open page keeps its place.
        for page in self.pages.values_mut() {
            page.inputs.clear();
            page.filled.clear();
            page.menu = None;
        }
        cx.notify();
    }

    /// Runs a page button's [`Action`].
    pub(super) fn run(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = match self.chat.upgrade() {
            Some(chat) => chatterino_session::settings_pages::page_context(&chat.read(cx).session),
            None => return,
        };
        match action {
            Action::OpenAppDataDirectory => {
                if let Some(dir) = &ctx.app_data_dir {
                    cx.open_with_system(dir);
                }
            }
            Action::ShowPerformanceLog => {
                // The folder with one file per start, newest last.
                if let Some(dir) = chatterino_session::perf_log::logs_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    cx.open_with_system(&dir);
                }
            }
            Action::ChooseCachePath => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: None,
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = paths.await
                        && let Some(dir) = paths.into_iter().next()
                    {
                        let _ = this.update(cx, |this, cx| {
                            this.update_settings(cx, |s| {
                                s.set(&keys::CACHE_PATH, dir.display().to_string());
                            });
                        });
                    }
                })
                .detach();
            }
            Action::ImportSettings => self.offer_import(None, window, cx),
            Action::ImportSettingsFrom => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: None,
                });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = paths.await
                        && let Some(dir) = paths.into_iter().next()
                    {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.offer_import(Some(&dir), window, cx);
                        });
                    }
                })
                .detach();
            }
            Action::ResetCachePath => {
                self.update_settings(cx, |s| s.set(&keys::CACHE_PATH, String::new()));
            }
            Action::ClearCache => {
                let answer = window.prompt(
                    PromptLevel::Warning,
                    "Clear cache",
                    Some("Are you sure that you want to clear your cache? Emotes may take longer to load next time Rusterino is started."),
                    &["Yes", "No"],
                    cx,
                );
                let dir = ctx.cache_dir.clone();
                cx.spawn_in(window, async move |_, cx| {
                    if answer.await != Ok(0) {
                        return;
                    }
                    let Some(dir) = dir else { return };
                    let _ = std::fs::remove_dir_all(&dir);
                    if let Err(err) = std::fs::create_dir_all(&dir) {
                        let text = format!("Could not recreate the cache folder: {err}");
                        let _ = cx.update(|window, cx| {
                            drop(window.prompt(
                                PromptLevel::Critical,
                                "Error",
                                Some(&text),
                                &["Ok"],
                                cx,
                            ));
                        });
                    }
                })
                .detach();
            }
            Action::ImportImageUploader => {
                // `importImageUploaderSettings`
                let text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                match image_uploader::validate_import_json(text.trim()) {
                    Ok(obj) => {
                        let answer = window.prompt(
                            PromptLevel::Warning,
                            "Import Settings",
                            Some("This will overwrite your current image uploader settings. Continue?"),
                            &["Yes", "No"],
                            cx,
                        );
                        cx.spawn_in(window, async move |this, cx| {
                            if answer.await != Ok(0) {
                                return;
                            }
                            let _ = this.update_in(cx, |this, window, cx| {
                                let mut imported = false;
                                this.update_settings(cx, |s| {
                                    imported = image_uploader::import_settings(&obj, s);
                                });
                                let (title, text) = if imported {
                                    (
                                        "Import Successful",
                                        "Image uploader settings have been imported successfully!",
                                    )
                                } else {
                                    (
                                        "Import Failed",
                                        "No valid image uploader settings found in the JSON.",
                                    )
                                };
                                drop(window.prompt(
                                    PromptLevel::Info,
                                    title,
                                    Some(text),
                                    &["Ok"],
                                    cx,
                                ));
                            });
                        })
                        .detach();
                    }
                    Err(err) => {
                        let text = format!("Error validating image uploader import: {err}.");
                        drop(window.prompt(
                            PromptLevel::Warning,
                            "Import Failed",
                            Some(&text),
                            &["Ok"],
                            cx,
                        ));
                    }
                }
            }
            Action::ExportImageUploader => {
                // `exportImageUploaderSettings`
                if let Some(json) = self.settings(cx).map(image_uploader::export_json) {
                    cx.write_to_clipboard(ClipboardItem::new_string(json));
                }
                drop(window.prompt(
                    PromptLevel::Info,
                    "Settings Exported",
                    Some("Image uploader settings have been copied to clipboard as JSON."),
                    &["Ok"],
                    cx,
                ));
            }
            Action::OpenFontDialog => self.open_font_dialog(window, cx),
        }
    }
}
