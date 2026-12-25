//! The searchable list of settings used by the General page and others,
//! ported from `widgets/settingspages/GeneralPageView.cpp` and
//! `SettingWidget.cpp`.
//!
//! A page is a list of [`Item`]s. Titles start groups; every other item
//! belongs to the group above it. [`filter`] decides which items stay
//! visible for a search query with the same rules as
//! `GeneralPageView::filterElements`. Each renderer draws them (egui:
//! `settings_dialog::view::PageView`) with the navigation list of group
//! titles on the right.

use chatterino_settings::{Setting, SettingValue, Settings};

type Getter<T> = Box<dyn Fn(&Settings) -> T>;
type Setter<T> = Box<dyn Fn(&mut Settings, T)>;
type Condition = Box<dyn Fn(&Settings) -> bool>;
type DropdownSetter = Box<dyn Fn(&mut Settings, DropdownArgs<'_>)>;
type PresetApply = Box<dyn Fn(&mut Settings, usize)>;
type LabelText = Box<dyn Fn(&Settings, &PageContext) -> (String, String)>;

/// What a dropdown shows as selected: a row, or text (which, for an
/// editable dropdown, can be anything the user typed).
pub enum Selected {
    Index(usize),
    Text(String),
}

/// `DropdownArgs`: the chosen row's text and index. The index is `None`
/// when the user typed text into an editable dropdown.
pub struct DropdownArgs<'a> {
    pub value: &'a str,
    pub index: Option<usize>,
}

/// What an editable dropdown's text box was last filled with. It tells
/// text the user typed from a setting that changed elsewhere meanwhile
/// (Ctrl+wheel zooms): the box follows that, and leaving it must not
/// write the old value back.
#[derive(Default)]
pub struct FilledText(String);

impl FilledText {
    pub fn new(text: &str) -> Self {
        Self(text.to_owned())
    }

    /// Whether the box with `text` in it should show the setting's
    /// `current` value instead: always, but not while the user types.
    pub fn refill(&mut self, text: &str, focused: bool, current: &str) -> bool {
        let follows = !focused || text == self.0;
        if follows {
            current.clone_into(&mut self.0);
        }
        follows && text != current
    }

    /// Enter was pressed or the box left: whether `text` was typed since
    /// the box was filled, so that it sets the setting.
    pub fn entered(&mut self, text: &str) -> bool {
        let typed = text != self.0;
        text.clone_into(&mut self.0);
        typed
    }
}

/// Something a button asks the dialog to do, since pages don't own the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    OpenAppDataDirectory,
    ChooseCachePath,
    ResetCachePath,
    ClearCache,
    OpenFontDialog,
    ImportImageUploader,
    ExportImageUploader,
    /// Adds what's set up in another Chatterino and not here.
    ImportSettings,
    /// The same, from a folder the user picks.
    ImportSettingsFrom,
    /// Shows the performance log file in the file manager.
    ShowPerformanceLog,
}

pub enum Kind {
    Check {
        get: Getter<bool>,
        set: Setter<bool>,
    },
    Dropdown {
        items: Vec<String>,
        get: Getter<Selected>,
        set: DropdownSetter,
        editable: bool,
    },
    IntInput {
        setting: &'static Setting<i32>,
        min: i32,
        max: i32,
        step: i32,
        suffix: &'static str,
    },
    LineEdit {
        setting: &'static Setting<String>,
        placeholder: String,
    },
    Color {
        setting: &'static Setting<String>,
    },
    /// A row of buttons, each sending an [`Action`].
    Buttons(Vec<(&'static str, Action)>),
    /// A dropdown that applies a preset and goes back to "Select...", like
    /// the search engine presets.
    Preset {
        items: Vec<&'static str>,
        apply: PresetApply,
    },
    /// A label whose text depends on settings or app state.
    DynamicLabel(LabelText),
}

/// A setting row: label, optional tooltip (shown with a hint icon) and
/// the control.
pub struct Widget {
    pub label: String,
    pub tooltip: Option<String>,
    /// `SettingWidget::setDescription`: text above the control.
    pub description: Option<String>,
    /// Searched for the query: the label, tooltip, description and extras.
    pub keywords: Vec<String>,
    pub kind: Kind,
    /// `conditionallyEnabledBy`.
    pub enabled_if: Option<Condition>,
    /// Shown only while this holds (Rusterino's own: hides options that
    /// belong to a choice not made, e.g. Prism's while another look is on).
    pub visible_if: Option<Condition>,
}

impl Widget {
    fn new(label: impl Into<String>, kind: Kind) -> Self {
        let label = label.into();
        Self {
            keywords: vec![label.clone()],
            label,
            tooltip: None,
            description: None,
            kind,
            enabled_if: None,
            visible_if: None,
        }
    }

    /// `SettingWidget::checkbox`.
    pub fn checkbox(label: impl Into<String>, setting: &'static Setting<bool>) -> Self {
        Self::new(
            label,
            Kind::Check {
                get: Box::new(move |s| s.get(setting)),
                set: Box::new(move |s, v| s.set(setting, v)),
            },
        )
    }

    /// `SettingWidget::customCheckbox`: a value kept outside the settings.
    pub fn custom_checkbox(
        label: impl Into<String>,
        get: impl Fn() -> bool + 'static,
        set: impl Fn(bool) + 'static,
    ) -> Self {
        Self::new(
            label,
            Kind::Check {
                get: Box::new(move |_| get()),
                set: Box::new(move |_, v| set(v)),
            },
        )
    }

    /// `SettingWidget::inverseCheckbox`: checked when the setting is off.
    pub fn inverse_checkbox(label: impl Into<String>, setting: &'static Setting<bool>) -> Self {
        Self::new(
            label,
            Kind::Check {
                get: Box::new(move |s| !s.get(setting)),
                set: Box::new(move |s, v| s.set(setting, !v)),
            },
        )
    }

    /// `SettingWidget::intInput`.
    pub fn int_input(
        label: impl Into<String>,
        setting: &'static Setting<i32>,
        min: i32,
        max: i32,
        step: i32,
        suffix: &'static str,
    ) -> Self {
        Self::new(
            label,
            Kind::IntInput {
                setting,
                min,
                max,
                step,
                suffix,
            },
        )
    }

    /// `SettingWidget::lineEdit`.
    pub fn line_edit(
        label: impl Into<String>,
        setting: &'static Setting<String>,
        placeholder: impl Into<String>,
    ) -> Self {
        Self::new(
            label,
            Kind::LineEdit {
                setting,
                placeholder: placeholder.into(),
            },
        )
    }

    /// `SettingWidget::colorButton`.
    pub fn color(label: impl Into<String>, setting: &'static Setting<String>) -> Self {
        Self::new(label, Kind::Color { setting })
    }

    /// `SettingWidget::dropdown` for an enum setting: one row per variant,
    /// labelled with its display name.
    pub fn enum_dropdown<T: SettingValue + Copy + 'static>(
        label: impl Into<String>,
        setting: &'static Setting<T>,
        variants: &'static [T],
        display: fn(T) -> &'static str,
    ) -> Self {
        Self::new(
            label,
            Kind::Dropdown {
                items: variants.iter().map(|v| display(*v).to_owned()).collect(),
                get: Box::new(move |s| {
                    let value = s.get(setting);
                    Selected::Index(variants.iter().position(|v| *v == value).unwrap_or(0))
                }),
                set: Box::new(move |s, args| {
                    if let Some(v) = args.index.and_then(|i| variants.get(i)) {
                        s.set(setting, *v);
                    }
                }),
                editable: false,
            },
        )
    }

    /// `SettingWidget::dropdown` for a string setting with fixed
    /// `(label, value)` rows.
    pub fn string_dropdown(
        label: impl Into<String>,
        setting: &'static Setting<String>,
        rows: Vec<(String, String)>,
    ) -> Self {
        let values: Vec<String> = rows.iter().map(|(_, v)| v.clone()).collect();
        let values2 = values.clone();
        Self::new(
            label,
            Kind::Dropdown {
                items: rows.into_iter().map(|(l, _)| l).collect(),
                get: Box::new(move |s| {
                    let value = s.get(setting);
                    match values.iter().position(|v| *v == value) {
                        Some(i) => Selected::Index(i),
                        None => Selected::Text(value),
                    }
                }),
                set: Box::new(move |s, args| {
                    if let Some(v) = args.index.and_then(|i| values2.get(i)) {
                        s.set(setting, v.clone());
                    }
                }),
                editable: false,
            },
        )
    }

    /// `GeneralPageView::addDropdown<T>`: the getter turns the setting
    /// into a row or text, the setter turns the chosen row back into a
    /// value.
    pub fn dropdown(
        label: impl Into<String>,
        items: &[&str],
        editable: bool,
        get: impl Fn(&Settings) -> Selected + 'static,
        set: impl Fn(&mut Settings, DropdownArgs<'_>) + 'static,
    ) -> Self {
        Self::new(
            label,
            Kind::Dropdown {
                items: items.iter().map(|s| (*s).to_owned()).collect(),
                get: Box::new(get),
                set: Box::new(set),
                editable,
            },
        )
    }

    pub fn buttons(buttons: Vec<(&'static str, Action)>) -> Self {
        let mut w = Self::new(String::new(), Kind::Buttons(buttons.clone()));
        w.keywords = buttons.iter().map(|(t, _)| (*t).to_owned()).collect();
        w
    }

    pub fn preset(
        label: impl Into<String>,
        items: Vec<&'static str>,
        apply: impl Fn(&mut Settings, usize) + 'static,
    ) -> Self {
        Self::new(
            label,
            Kind::Preset {
                items,
                apply: Box::new(apply),
            },
        )
    }

    pub fn dynamic_label(
        label: impl Into<String>,
        text: impl Fn(&Settings, &PageContext) -> (String, String) + 'static,
    ) -> Self {
        Self::new(label, Kind::DynamicLabel(Box::new(text)))
    }

    /// `setTooltip`: also searchable.
    pub fn tooltip(mut self, text: impl Into<String>) -> Self {
        let text = text.into();
        self.keywords.push(text.clone());
        self.tooltip = Some(text);
        self
    }

    /// `setDescription`.
    pub fn description(mut self, text: impl Into<String>) -> Self {
        let text = text.into();
        self.keywords.push(text.clone());
        self.description = Some(text);
        self
    }

    /// `addKeywords`.
    pub fn keywords(mut self, extra: &[&str]) -> Self {
        self.keywords.extend(extra.iter().map(|s| (*s).to_owned()));
        self
    }

    /// `conditionallyEnabledBy`.
    pub fn enabled_if(mut self, condition: impl Fn(&Settings) -> bool + 'static) -> Self {
        self.enabled_if = Some(Box::new(condition));
        self
    }

    /// Hides the widget unless `condition` holds.
    pub fn visible_if(mut self, condition: impl Fn(&Settings) -> bool + 'static) -> Self {
        self.visible_if = Some(Box::new(condition));
        self
    }
}

pub enum Item {
    Title(String),
    /// `addNavigationSpacing`: a gap in the navigation list.
    NavigationSpacing,
    Subtitle(String),
    /// Text with optional `<a href="...">links</a>`, like the C++ rich
    /// text labels.
    Description(String),
    Separator,
    Widget(Widget),
}

/// App state the pages show but don't own.
#[derive(Default)]
pub struct PageContext {
    /// `Paths::settingsDirectory`, shown on the About page.
    pub settings_dir: Option<std::path::PathBuf>,
    pub app_data_dir: Option<std::path::PathBuf>,
    pub cache_dir: Option<std::path::PathBuf>,
    /// The chat font's current family and size, for the font row.
    pub font_label: String,
    /// The current account's blocked users (Ignores page).
    pub blocked_users: Vec<String>,
}

/// Builder for an item list, mirroring the `GeneralPageView` calls.
#[derive(Default)]
pub struct Layout {
    pub items: Vec<Item>,
}

impl Layout {
    pub fn title(&mut self, text: &str) {
        self.items.push(Item::Title(text.to_owned()));
    }
    pub fn subtitle(&mut self, text: &str) {
        self.items.push(Item::Subtitle(text.to_owned()));
    }
    pub fn description(&mut self, text: impl Into<String>) {
        self.items.push(Item::Description(text.into()));
    }
    pub fn separator(&mut self) {
        self.items.push(Item::Separator);
    }
    pub fn navigation_spacing(&mut self) {
        self.items.push(Item::NavigationSpacing);
    }
    pub fn add(&mut self, widget: Widget) {
        self.items.push(Item::Widget(widget));
    }
}

/// Strips `<a href="url">text</a>` tags, keeping the text.
#[cfg(test)]
pub fn plain_text(rich: &str) -> String {
    rich_segments(rich)
        .into_iter()
        .map(|(text, _)| text)
        .collect()
}

/// Splits rich text into `(text, link)` pieces.
pub fn rich_segments(rich: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut rest = rich;
    while let Some(start) = rest.find("<a href=") {
        if start > 0 {
            out.push((rest[..start].to_owned(), None));
        }
        let after = &rest[start + "<a href=".len()..];
        let quote = after.chars().next().unwrap_or('"');
        let after = &after[quote.len_utf8()..];
        let Some(url_end) = after.find(quote) else {
            break;
        };
        let url = after[..url_end].to_owned();
        let after = &after[url_end + quote.len_utf8()..];
        let Some(gt) = after.find('>') else { break };
        let after = &after[gt + 1..];
        let Some(close) = after.find("</a>") else {
            break;
        };
        out.push((after[..close].to_owned(), Some(url)));
        rest = &after[close + "</a>".len()..];
    }
    if !rest.is_empty() {
        out.push((rest.to_owned(), None));
    }
    out
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// The result of filtering a page: which items are shown and whether
/// anything matched.
pub struct Filtered {
    pub visible: Vec<bool>,
    pub any: bool,
}

/// Like [`filter`], and also hides the widgets whose
/// [`Widget::visible_if`] fails.
pub fn filter_with(items: &[Item], query: &str, settings: &Settings) -> Filtered {
    let mut filtered = filter(items, query);
    for (n, item) in items.iter().enumerate() {
        if let Item::Widget(w) = item
            && w.visible_if.as_ref().is_some_and(|c| !c(settings))
        {
            filtered.visible[n] = false;
        }
    }
    filtered
}

/// `GeneralPageView::filterElements`.
///
/// - If a group's title or any of its descriptions contains the query,
///   the whole group is shown.
/// - Otherwise a widget is shown if one of its keywords contains the
///   query, or the subtitle it's under does. A subtitle is shown if
///   anything under it is; separators are hidden; the title is shown if
///   anything in the group is.
pub fn filter(items: &[Item], query: &str) -> Filtered {
    let mut visible = vec![true; items.len()];
    let mut any = false;

    // Group boundaries: each title and the items after it.
    let mut starts: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, i)| matches!(i, Item::Title(_)))
        .map(|(n, _)| n)
        .collect();
    starts.push(items.len());

    for pair in starts.windows(2) {
        let (title_at, end) = (pair[0], pair[1]);
        let Item::Title(name) = &items[title_at] else {
            unreachable!()
        };
        let group = title_at + 1..end;
        let description_matches = items[group.clone()]
            .iter()
            .any(|i| matches!(i, Item::Description(d) if contains_ci(d, query)));

        if contains_ci(name, query) || description_matches {
            any = true;
            continue; // everything stays visible
        }

        let mut group_any = false;
        let mut subtitle: Option<(usize, bool)> = None; // (index, visible)
        let mut subtitle_searched = false;
        for n in group {
            let shown = match &items[n] {
                Item::Subtitle(text) => {
                    if let Some((at, v)) = subtitle {
                        visible[at] = v;
                    }
                    subtitle = Some((n, false));
                    subtitle_searched = contains_ci(text, query);
                    continue;
                }
                Item::Separator => false,
                Item::NavigationSpacing => true,
                Item::Description(text) => subtitle_searched || contains_ci(text, query),
                Item::Widget(w) => {
                    subtitle_searched || w.keywords.iter().any(|k| contains_ci(k, query))
                }
                Item::Title(_) => unreachable!(),
            };
            visible[n] = shown;
            if shown && !matches!(items[n], Item::NavigationSpacing | Item::Separator) {
                group_any = true;
                if let Some((_, v)) = subtitle.as_mut() {
                    *v = true;
                }
            }
        }
        if let Some((at, v)) = subtitle {
            visible[at] = v;
        }
        visible[title_at] = group_any;
        any |= group_any;
    }

    Filtered { visible, any }
}

/// Parses `#rgb`, `#rrggbb` and `#aarrggbb` (Qt's `QColor(QString)`)
/// into unmultiplied `[r, g, b, a]`.
pub fn parse_color(text: &str) -> Option<[u8; 4]> {
    let hex = text.strip_prefix('#')?;
    let digit = |i: usize, len: usize| u8::from_str_radix(hex.get(i..i + len)?, 16).ok();
    match hex.len() {
        3 => Some([digit(0, 1)? * 17, digit(1, 1)? * 17, digit(2, 1)? * 17, 255]),
        6 => Some([digit(0, 2)?, digit(2, 2)?, digit(4, 2)?, 255]),
        8 => Some([digit(2, 2)?, digit(4, 2)?, digit(6, 2)?, digit(0, 2)?]),
        _ => None,
    }
}

/// `QColor::name(QColor::HexArgb)`: `#aarrggbb`.
pub fn color_to_hex_argb([r, g, b, a]: [u8; 4]) -> String {
    format!("#{a:02x}{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_settings::keys;

    #[test]
    fn a_text_box_follows_the_setting_and_only_typed_text_sets_it() {
        let mut filled = FilledText::new("1.2x");
        // Clicked, then the setting changed in another window: left
        // before the box was drawn again, or drawn with the focus in it.
        assert!(!filled.entered("1.2x"));
        assert!(filled.refill("1.2x", true, "1.3x"));
        assert!(!filled.entered("1.3x"));
        // Text being typed stays, and counts once.
        assert!(!filled.refill("1.", true, "1.3x"));
        assert!(!filled.refill("1.5", true, "1.4x"));
        assert!(filled.entered("1.5"));
        assert!(!filled.entered("1.5"));
        assert!(filled.refill("1.5", true, "1.6x"));
        // Without the focus it always follows.
        assert!(filled.refill("x", false, "1.6x"));
        assert!(!filled.refill("1.6x", false, "1.6x"));
    }

    fn sample() -> Vec<Item> {
        let mut l = Layout::default();
        l.title("Interface");
        l.add(Widget::checkbox("Always on top", &keys::WINDOW_TOP_MOST).tooltip("Keep it on top"));
        l.add(Widget::checkbox(
            "Smooth scrolling",
            &keys::ENABLE_SMOOTH_SCROLLING,
        ));
        l.title("Streamer Mode");
        l.description("Chatterino can change behavior while streaming");
        l.add(Widget::checkbox(
            "Hide avatars",
            &keys::STREAMER_MODE_HIDE_USERCARD_AVATARS,
        ));
        l.title("Advanced");
        l.subtitle("Chat title");
        l.description("In live channels show:");
        l.add(Widget::checkbox("Uptime", &keys::HEADER_UPTIME));
        l.subtitle("Visible badges");
        l.add(Widget::checkbox("Vanity", &keys::SHOW_BADGES_VANITY).keywords(&["prime"]));
        l.separator();
        l.add(Widget::checkbox(
            "Use custom FFZ badges",
            &keys::USE_CUSTOM_FFZ_VIP_BADGES,
        ));
        l.items
    }

    fn shown(items: &[Item], query: &str) -> Vec<String> {
        let f = filter(items, query);
        items
            .iter()
            .zip(f.visible)
            .filter(|(_, v)| *v)
            .map(|(i, _)| match i {
                Item::Title(t) => format!("T:{t}"),
                Item::Subtitle(t) => format!("S:{t}"),
                Item::Description(t) => format!("D:{t}"),
                Item::Separator => "-".into(),
                Item::NavigationSpacing => "_".into(),
                Item::Widget(w) => w.label.clone(),
            })
            .collect()
    }

    #[test]
    fn empty_query_shows_everything() {
        let items = sample();
        let f = filter(&items, "");
        assert!(f.any);
        assert!(f.visible.iter().all(|v| *v));
    }

    #[test]
    fn group_title_match_shows_whole_group() {
        let items = sample();
        assert_eq!(
            shown(&items, "streamer"),
            vec![
                "T:Streamer Mode",
                "D:Chatterino can change behavior while streaming",
                "Hide avatars"
            ]
        );
    }

    #[test]
    fn description_match_shows_whole_group() {
        let items = sample();
        assert!(shown(&items, "in live channels").contains(&"Uptime".to_owned()));
        assert!(shown(&items, "in live channels").contains(&"Vanity".to_owned()));
    }

    #[test]
    fn widget_match_shows_title_and_subtitle_only() {
        let items = sample();
        assert_eq!(
            shown(&items, "PRIME"),
            vec!["T:Advanced", "S:Visible badges", "Vanity"]
        );
        // Tooltips are searched too.
        assert_eq!(
            shown(&items, "keep it"),
            vec!["T:Interface", "Always on top"]
        );
    }

    #[test]
    fn subtitle_match_shows_its_widgets_and_hides_separators() {
        let items = sample();
        assert_eq!(
            shown(&items, "visible badges"),
            vec![
                "T:Advanced",
                "S:Visible badges",
                "Vanity",
                "Use custom FFZ badges"
            ]
        );
    }

    #[test]
    fn no_match() {
        let items = sample();
        let f = filter(&items, "zzzz");
        assert!(!f.any);
        assert!(f.visible.iter().all(|v| !*v));
    }

    #[test]
    fn rich_text() {
        assert_eq!(
            plain_text(r#"Report issues <a href='https://x.y/i'>here</a>."#),
            "Report issues here."
        );
        assert_eq!(
            rich_segments(r#"a <a href="u">b</a> c"#),
            vec![
                ("a ".to_owned(), None),
                ("b".to_owned(), Some("u".to_owned())),
                (" c".to_owned(), None)
            ]
        );
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#000"), Some([0, 0, 0, 255]));
        assert_eq!(parse_color("#7f2026"), Some([0x7f, 0x20, 0x26, 255]));
        assert_eq!(parse_color("nope"), None);
        let c = parse_color("#807f2026").unwrap();
        assert_eq!(color_to_hex_argb(c), "#807f2026");
    }
}
