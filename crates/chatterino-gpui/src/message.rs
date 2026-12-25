//! One chat message as GPUI elements: a wrapping row of words.
//!
//! The same elements, in the same order, as the egui renderer's
//! `MessageLayout::layout` (and `MessageBuilder` in the C++), minus what
//! isn't ported yet: text selection, moderation buttons.
//!
//! Links, names and mentions are clickable, emotes and badges have
//! tooltips, and a right click anywhere asks for the context menu
//! (`ChannelView::handleLinkClick`, `addContextMenuItems`).

use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use chatterino_core::client_detection::Client;
use chatterino_core::moderation_actions::{self, ActionImage, ModerationAction};
use chatterino_core::multi_channel::Marks;
use chatterino_core::platform::{self, Platform};
use chatterino_core::theme::Theme;
use chatterino_core::threads::{Reply, site_has_replies};
use chatterino_core::words::WordAction;
use chatterino_core::{HeaderKind, Message, MessageKind, Word};
use chatterino_providers::badges::{BadgeSource, ExternalBadge};
use chatterino_providers::paints::{
    Paint, PaintKind, Samples, SoftShadow, overlay, soft_shadow_rects,
};
use chatterino_providers::{Emote, ImageSet};
use chatterino_session::emotes::Badges;
use chatterino_session::message_menu::ImageMenu;
use chatterino_session::people::Sender;
use chatterino_session::{BadgeOptions, link_info};
use chatterino_settings::enums::{KeyboardModifier, UsernameRightClickBehavior};
use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, Modifiers, MouseButton, Pixels, Rgba, SharedString,
    Stateful, Window, div, img, prelude::*, px,
};

use crate::images::{Images, Loaded, Lookup, PaintSamples};

/// The colors and sizes messages are drawn with.
#[derive(Clone)]
pub struct Style {
    /// Rusterino's GPUI "Message density": space around and between
    /// lines.
    pub density: Density,
    /// Rusterino's GPUI "Use Windows emoji": emoji drawn as text with the
    /// system's color emoji font instead of downloaded images.
    pub system_emoji: bool,
    pub text: Rgba,
    pub system: Rgba,
    pub link: Rgba,
    /// Behind selected text.
    pub selection: Rgba,
    pub font: SharedString,
    pub font_size: Pixels,
    /// The "show header" settings for announcements, subs and watch
    /// streaks.
    pub announcement_header: bool,
    pub subscription_header: bool,
    pub watch_streak_header: bool,
    /// `showHeaderTimestamps`.
    pub header_timestamps: bool,
    /// `MessageElementFlag::Timestamp`: `showTimestamps`, turned off for
    /// a live channel's rows with `hideMessageTimestampsWhenLive` (see
    /// [`Style::for_channel`]).
    pub timestamps: bool,
    /// `hideMessageTimestampsWhenLive`.
    pub hide_timestamps_when_live: bool,
    /// `timestampFormat`, a Qt time format like `h:mm`.
    pub timestamp_format: SharedString,
    /// Messages drawn as nothing (`MessageLayout::actuallyLayout`):
    /// timed out or deleted ones, moderation lines, restricted users'.
    pub hide_moderated: bool,
    pub hide_moderation_actions: bool,
    pub hide_restricted: bool,
    /// `showBlockedTermAutomodMessages` set to Never.
    pub hide_blocked_term_automod: bool,
    pub name_right_click: NameRightClick,
    /// Replies show who they answer (not `hideReplyContext`).
    pub reply_context: bool,
    /// The split is in moderation mode: its messages get these buttons.
    pub moderation: Option<Moderation>,
    /// "Visible badges".
    pub badges: BadgeOptions,
    /// The window's scale, which picks 1x, 2x or 4x images.
    pub pixels_per_point: f32,
    /// `messages.disabled`: covers disabled messages and, with
    /// [`Style::fade_history`], ones loaded from history.
    pub disabled: Rgba,
    /// `fadeMessageHistory`.
    pub fade_history: bool,
    /// `emoteScale`.
    pub emote_scale: f32,
    /// `enableEmoteImages`: without it emotes are their names.
    pub emote_images: bool,
    /// `enableZeroWidthEmotes`: zero-width emotes stack on the emote
    /// before them, else they are emotes of their own.
    pub zero_width: bool,
    /// `gigantifiedEmoteScale`.
    pub gigantified_scale: f32,
    /// The zoom (`uiScale`, Ctrl +/-): images are this much bigger; the
    /// font size already has it.
    pub zoom: f32,
    /// `lowercaseDomains`: links show their domain in lowercase.
    pub lowercase_links: bool,
    /// `showReplyButton`: a ↩ after each message that can be answered.
    pub reply_button: bool,
    /// `removeSpacesBetweenEmotes`.
    pub remove_emote_spaces: bool,
    /// `showTwitchGifs` and `twitchGifScale`.
    pub twitch_gifs: bool,
    pub twitch_gif_scale: f32,
    /// Drawn as a drop shadow: all text in this color, no images or
    /// backgrounds (`QGraphicsDropShadowEffect` on overlays).
    pub shadow: Option<Rgba>,
    /// Technorino's client detection: webchat, Android, iOS and new
    /// mobile colors, and the icons.
    pub client_colors: Option<[Rgba; 4]>,
    pub client_icons: bool,
    /// `wrapAsciiArt`.
    pub wrap_ascii_art: bool,
    /// `currentFontWeight`: the weight of normal chat text.
    pub font_weight: FontWeight,
    /// `boldScale`: the weight of names and other bold text.
    pub bold_weight: FontWeight,
    /// `colorUsernames` and `boldUsernames`, for @mentions.
    pub color_usernames: bool,
    pub bold_usernames: bool,
    /// `usernameDisplayMode` and the nicknames: how chat names show.
    pub names: chatterino_session::names::Names,
}

/// The moderation buttons of a split in moderation mode
/// (`TwitchModerationElement`).
#[derive(Clone)]
pub struct Moderation {
    pub actions: Arc<[ModerationAction]>,
    /// Our login: only the broadcaster gets buttons on moderators.
    pub me: Option<Arc<str>>,
}

/// The built-in ban and delete icons.
fn builtin_button(image: ActionImage<'_>) -> Option<Loaded> {
    static BAN: LazyLock<Option<Loaded>> = LazyLock::new(|| {
        crate::images::load(include_bytes!("../../../resources/buttons/ban.png").to_vec()).ok()
    });
    static TRASH_CAN: LazyLock<Option<Loaded>> = LazyLock::new(|| {
        crate::images::load(include_bytes!("../../../resources/buttons/trashCan.png").to_vec()).ok()
    });
    match image {
        ActionImage::Ban => BAN.clone(),
        ActionImage::TrashCan => TRASH_CAN.clone(),
        ActionImage::Url(_) => None,
    }
}

/// What a click in a message asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatAction {
    /// A click on a cut message opens it (`handleMouseClick`).
    Expand(u64),
    /// `Link::Url`.
    OpenLink(String),
    /// A moderation button (`Link::UserAction`): run its command with
    /// this message's sender, id and text filled in, in the chat the
    /// message is from.
    Moderate {
        channel: String,
        action: String,
        sender: Sender,
        message_id: String,
        text: String,
    },
    /// AutoMod's Allow or Deny on a held message.
    AutoMod { allow: bool, id: String },
    /// `Link::CopyToClipboard`.
    CopyText(String),
    /// A `#channel` word: show that channel's split, or open it in a
    /// new tab (`Link::JumpToChannel`).
    JumpToChannel(String),
    /// Left click on a name or mention (`Link::UserInfo`), in the chat
    /// the message is from.
    UserCard { login: String, channel: String },
    /// Right click on a name: `@name` goes to the input.
    Mention(String),
    /// Right click on a whisper's sender: `/w name ` goes to the input.
    Whisper(String),
    /// Start replying to the message with this id
    /// (`ChannelView::setInputReply`).
    Reply { message_id: String },
    /// `Link::ViewThread`: the reply thread with this root.
    ViewThread { root_id: String },
    /// Right click: the context menu for message `seq`, and the link
    /// under the pointer if there is one.
    Menu {
        seq: u64,
        link: Option<String>,
        /// The emote's or badge's images under the pointer, for "Open"
        /// and "Copy".
        images: Vec<ImageMenu>,
    },
    /// `Link::JumpToMessage`: scroll to the message with this id in the
    /// split's channel.
    GoToMessage { message_id: String },
}

/// What a right click on a name does: `usernameRightClickBehavior`, or
/// `usernameRightClickBehaviorWithModifier` while exactly
/// `usernameRightClickModifier` is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NameRightClick {
    pub plain: UsernameRightClickBehavior,
    pub modified: UsernameRightClickBehavior,
    pub modifier: KeyboardModifier,
}

impl Default for NameRightClick {
    fn default() -> Self {
        Self {
            plain: UsernameRightClickBehavior::Mention,
            modified: UsernameRightClickBehavior::Reply,
            modifier: KeyboardModifier::Shift,
        }
    }
}

/// Whether `modifier` and no other modifier key is held.
pub(crate) fn only_modifier_held(modifier: KeyboardModifier, m: Modifiers) -> bool {
    match modifier {
        KeyboardModifier::None => false,
        KeyboardModifier::Shift => m.shift && !m.control && !m.alt && !m.platform,
        KeyboardModifier::Control => m.control && !m.shift && !m.alt && !m.platform,
        KeyboardModifier::Alt => m.alt && !m.shift && !m.control && !m.platform,
        KeyboardModifier::Meta => m.platform && !m.shift && !m.control && !m.alt,
    }
}

/// What a right click on a word does in place of the context menu.
#[derive(Clone)]
enum RightClick {
    Always(ChatAction),
    /// The message's own sender: by the settings. `None` does nothing.
    Sender {
        plain: Option<ChatAction>,
        modified: Option<ChatAction>,
        modifier: KeyboardModifier,
    },
}

/// Where a row was drawn.
#[derive(Clone, Debug, Default)]
pub struct RowLayout {
    /// One box per item, in the order they were added.
    pub items: Vec<Bounds<Pixels>>,
    /// How many of them come before the message itself: the timestamp,
    /// the badges, the name (`getFirstMessageCharacterIndex`).
    pub lead: usize,
}

/// Where a row reports its layout once it has one: message `seq`, then
/// where its items are.
pub type OnLayout = Rc<dyn Fn(u64, RowLayout)>;

/// Where a row's clicks go.
pub type OnAction = Rc<dyn Fn(ChatAction, &mut Window, &mut App)>;

/// The text shown while the pointer rests on an emote or a badge, with
/// its image.
struct Tip {
    lines: Vec<TipLine>,
    /// A link's preview (`ChannelView::setLinkInfoTooltip`): wrapped
    /// text under a thumbnail fitted to the "thumbnail size" setting.
    /// Read from the resolver each time it draws, so an answer that
    /// arrives while it shows replaces "Loading...".
    link: Option<String>,
}

/// One entry of a tooltip: an image (its URL and how much to enlarge
/// it, [`chatterino_session::tooltip_image`]) over a text.
pub type TipLine = (Option<(String, f32)>, SharedString);

/// Where tooltip images and link preview thumbnails come from: the
/// window's image cache, asked only while the tooltip shows, so hovering
/// is what loads them (like egui).
pub type Thumbnails = Rc<dyn Fn(&str, &mut App) -> Option<Loaded>>;

thread_local! {
    static THUMBNAILS: std::cell::RefCell<Option<Thumbnails>> =
        const { std::cell::RefCell::new(None) };
}

/// Sets where link previews get their thumbnails (UI thread only).
pub fn set_thumbnails(source: Thumbnails) {
    THUMBNAILS.with(|slot| *slot.borrow_mut() = Some(source));
}

/// How long the pointer rests on an emote or badge before its tooltip
/// shows. gpui waits 500 ms by default, which feels slow on emotes.
const TIP_DELAY: std::time::Duration = std::time::Duration::from_millis(100);

/// The widest a link preview's text gets before it wraps.
const LINK_TIP_WIDTH: f32 = 400.0;

impl Render for Tip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let options = link_info::options();
        if let Some(url) = &self.link {
            // An empty tooltip hides it.
            let Some(info) = link_info::lookup(url).filter(|info| !info.tooltip.is_empty()) else {
                return div().into_any_element();
            };
            // Streamer mode shows no thumbnails.
            let thumbnail = info
                .thumbnail
                .filter(|_| options.thumbnail_size > 0 && !options.hide_thumbnails);
            self.lines = vec![(thumbnail.map(|url| (url, 1.0)), info.tooltip.into())];
        }
        let link = self.link.is_some();
        // `emotesTooltipPreview`: emote and badge images can be off, or
        // shown only while Shift alone is held.
        let held = window.modifiers();
        let only_shift = held.shift && !held.control && !held.alt && !held.platform;
        let images = link || options.show_thumbnail(only_shift);
        let mut tip = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(3.0))
            // TooltipWidget: always white on black.
            .bg(gpui::rgb(0x00_0000))
            .text_color(gpui::rgb(0xff_ffff))
            .text_size(px(13.0));
        if link {
            tip = tip.max_w(px(LINK_TIP_WIDTH));
        }
        let source = THUMBNAILS.with(|slot| slot.borrow().clone());
        let pixels_per_point = window.scale_factor().max(f32::EPSILON);
        for (i, (image, text)) in self.lines.iter().enumerate() {
            let loaded = image
                .as_ref()
                .filter(|_| images)
                .and_then(|(url, zoom)| Some((source.as_ref()?(url, cx)?, *zoom)));
            if let Some((loaded, zoom)) = loaded {
                let scale = if link {
                    // Fitted into the thumbnail box, keeping its shape.
                    let side = options.thumbnail_size as f32;
                    side / loaded.size[0].max(loaded.size[1]).max(1.0)
                } else {
                    // Its own pixel size, enlarged as large as the
                    // largest image, times `emoteTooltipScale`.
                    zoom / pixels_per_point * options.scale
                };
                tip = tip.child(
                    div()
                        .id(i)
                        .flex_none()
                        .w(px(loaded.size[0] * scale))
                        .h(px(loaded.size[1] * scale))
                        .child(crate::animation::image(loaded.image)),
                );
            }
            for line in text.lines() {
                let line = SharedString::from(line.to_owned());
                tip = if link {
                    // Long previews wrap.
                    tip.child(div().max_w(px(LINK_TIP_WIDTH - 16.0)).child(line))
                } else {
                    tip.child(line)
                };
            }
        }
        tip.into_any_element()
    }
}

/// A tooltip of images over their texts.
pub fn tooltip(lines: Vec<TipLine>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    move |_, cx| {
        cx.new(|_| Tip {
            lines: lines.clone(),
            link: None,
        })
        .into()
    }
}

/// A link's preview: its thumbnail, if any, over what the link resolver
/// said about it.
fn link_tooltip(url: String) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    move |_, cx| {
        cx.new(|_| Tip {
            lines: Vec::new(),
            link: Some(url.clone()),
        })
        .into()
    }
}

/// Where a row's images come from, and where its clicks go.
pub struct Assets<'a> {
    pub on_action: &'a OnAction,
    /// Told where the row's items ended up, for the text selection.
    pub on_layout: Option<&'a OnLayout>,
    /// The row's selected items, by their place in the row.
    pub selection: Option<std::ops::Range<usize>>,
    /// `ChannelView::canReplyToMessages`: not in special channels.
    pub can_reply: bool,
    pub images: &'a mut Images,
    pub badges: &'a Badges,
    /// The split's channel, whose badges its messages use.
    pub channel: &'a str,
    /// How a merged chat says where its messages are from.
    pub marks: Option<Marks>,
    /// A message cut to its first lines: how many of its items are on
    /// them. The others keep their room but aren't drawn.
    pub shown_items: Option<usize>,
}

/// Half of `COMPACT_EMOTES_OFFSET`: how far an emote reaches past its
/// line, above and below.
const EMOTE_OVERHANG: f32 = 2.0;

/// How tightly chat rows are packed (Settings > GPUI > Message density).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Density {
    /// Chatterino-like: little space between lines and messages.
    Compact,
    #[default]
    Normal,
    /// More air between messages and lines.
    Comfortable,
}

impl Density {
    /// From the stored setting; unknown values are `Normal`.
    pub fn from_setting(value: &str) -> Self {
        match value {
            "compact" => Self::Compact,
            "comfortable" => Self::Comfortable,
            _ => Self::Normal,
        }
    }

    /// Space above and below a message.
    pub fn row_padding(self) -> f32 {
        match self {
            Self::Compact => 1.0,
            Self::Normal => 3.0,
            Self::Comfortable => 6.0,
        }
    }

    /// A line's height, in font sizes.
    pub fn line_factor(self) -> f32 {
        match self {
            Self::Compact => 1.2,
            Self::Normal => 1.3,
            Self::Comfortable => 1.45,
        }
    }
}

impl Style {
    pub fn new(theme: &Theme, font: &str, font_size: f32) -> Self {
        let colors = &theme.messages.text_colors;
        Self {
            density: Density::Normal,
            system_emoji: false,
            text: theme_color(colors.regular),
            system: theme_color(colors.system),
            link: theme_color(colors.link),
            selection: theme_color(theme.messages.selection),
            font: SharedString::from(font.to_owned()),
            font_size: px(font_size),
            announcement_header: true,
            subscription_header: true,
            watch_streak_header: true,
            header_timestamps: false,
            timestamps: true,
            hide_timestamps_when_live: false,
            timestamp_format: SharedString::from("h:mm"),
            hide_moderated: false,
            hide_moderation_actions: false,
            hide_restricted: false,
            hide_blocked_term_automod: false,
            reply_context: true,
            moderation: None,
            name_right_click: NameRightClick::default(),
            badges: BadgeOptions::default(),
            pixels_per_point: 1.0,
            disabled: theme_color(theme.messages.disabled),
            fade_history: false,
            emote_scale: 1.0,
            zoom: 1.0,
            lowercase_links: true,
            reply_button: false,
            remove_emote_spaces: false,
            wrap_ascii_art: false,
            shadow: None,
            client_colors: None,
            client_icons: false,
            twitch_gifs: true,
            twitch_gif_scale: 1.0,
            font_weight: FontWeight::NORMAL,
            bold_weight: FontWeight::SEMIBOLD,
            emote_images: true,
            zero_width: true,
            gigantified_scale: 4.0,
            color_usernames: true,
            bold_usernames: true,
            names: Default::default(),
        }
    }

    /// A text line's height.
    pub fn line_height(&self) -> Pixels {
        self.font_size * self.density.line_factor()
    }

    /// How far an emote reaches past its line, above and below, so that
    /// it doesn't push lines and messages apart (as `isCompactEmote`).
    /// Not past the message's padding: the next message would cover it.
    fn emote_overhang(&self) -> Pixels {
        px((EMOTE_OVERHANG * self.zoom).min(self.density.row_padding()))
    }

    /// This style for a channel's rows: without timestamps while the
    /// channel is live and `hideMessageTimestampsWhenLive` is on
    /// (`ChannelView::getFlags`). Borrows unless that changes anything.
    pub fn for_channel(&self, live: bool) -> std::borrow::Cow<'_, Style> {
        if live && self.timestamps && self.hide_timestamps_when_live {
            std::borrow::Cow::Owned(Style {
                timestamps: false,
                ..self.clone()
            })
        } else {
            std::borrow::Cow::Borrowed(self)
        }
    }

    /// A text color, or the shadow's.
    fn ink(&self, color: Rgba) -> Rgba {
        self.shadow.unwrap_or(color)
    }

    /// `TimestampElement::formatTime`.
    fn timestamp(&self, time: chrono::DateTime<chrono::Local>) -> String {
        chatterino_core::logging::format_qt_time(time, &self.timestamp_format)
    }

    fn hides(&self, msg: &Message) -> bool {
        (self.hide_moderated && msg.disabled)
            || (self.hide_moderation_actions && msg.moderation_action)
            || (self.hide_restricted && msg.traits.restricted)
            || (self.hide_blocked_term_automod && msg.traits.automod_blocked_term)
    }

    fn shows_header(&self, kind: HeaderKind) -> bool {
        match kind {
            HeaderKind::Announcement => self.announcement_header,
            HeaderKind::Subscription => self.subscription_header,
            HeaderKind::WatchStreak => self.watch_streak_header,
            HeaderKind::AbnormalNonce | HeaderKind::ChannelPointReward => true,
        }
    }
}

pub fn theme_color([r, g, b, a]: chatterino_core::theme::Rgba) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: f32::from(a) / 255.0,
    }
}

fn rgb([r, g, b]: chatterino_core::Rgb) -> Rgba {
    theme_color([r, g, b, 255])
}

/// A name filled with a 7TV paint (`Paint::getPixmap`). GPUI can't fill
/// text with a brush, so the name is laid out invisible and drawn again
/// on top cell by cell: each cell shows the letters under it clipped to
/// the cell, in the paint's color at the cell's center, like Qt's brush
/// colors pixels. Cells are as small as a screen pixel for narrow
/// stripes and bigger for smooth gradients ([`Paint::cell_size`]). A drop shadow
/// is a copy of the name in the shadow's color behind it, with fainter
/// ones around it for its blur. The colon keeps the text color.
fn painted_name(
    text: &str,
    color: Rgba,
    paint: Arc<Paint>,
    samples: Option<Arc<PaintSamples>>,
    style: &Style,
) -> Div {
    let user = [color.r, color.g, color.b].map(|c| (c * 255.0).round() as u8);
    let name = text.strip_suffix(':').unwrap_or(text);
    let invisible = Rgba { a: 0.0, ..color };
    let mut highlights = vec![(
        0..name.len(),
        gpui::HighlightStyle {
            color: Some(invisible.into()),
            ..Default::default()
        },
    )];
    if name.len() < text.len() {
        highlights.push((
            name.len()..text.len(),
            gpui::HighlightStyle {
                color: Some(style.text.into()),
                ..Default::default()
            },
        ));
    }
    let label = SharedString::from(text.to_owned());
    let name = SharedString::from(name.to_owned());
    let mut word = div()
        .flex_none()
        .max_w_full()
        .relative()
        .overflow_hidden()
        .text_color(color)
        .font_weight(style.bold_weight);
    // Wide blurs, drawn in the canvas below as soft bands.
    let mut soft = Vec::new();
    if style.badges.paint_shadows {
        // Each shadow lies under the name and the shadows before it;
        // narrow ones inside the name's box (the word clips them), soft
        // bands fading out around it.
        for shadow in paint.shadows.iter().rev().filter(|s| s.is_valid()) {
            let [r, g, b, a] = shadow.color;
            if let Some(band) = shadow.soft(style.badges.large_paint_shadows) {
                let alpha = f32::from(a) / 255.0 * band.alpha;
                soft.push((
                    band,
                    Rgba {
                        a: alpha,
                        ..theme_color([r, g, b, 255])
                    },
                ));
                continue;
            }
            for ([x, y], share) in shadow.blur_copies(style.badges.large_paint_shadows) {
                let alpha = (f32::from(a) * share).round() as u8;
                if alpha == 0 {
                    continue;
                }
                word = word.child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .text_color(theme_color([r, g, b, alpha]))
                        .child(name.clone()),
                );
            }
        }
    }
    let soft_name = name.clone();
    let word = word
        .child(
            div()
                .relative()
                .child(gpui::StyledText::new(label).with_highlights(highlights)),
        )
        .child(
            gpui::canvas(
                |_, _, _| {},
                move |bounds, (), window, cx| {
                    let samples = samples.as_deref().map(|s| s.now(window, cx));
                    paint_cells(bounds, &name, &paint, samples, user, window);
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
    if soft.is_empty() {
        return word;
    }
    // Soft bands fade out past the name's box, so they are drawn outside
    // the word (which clips): clipped to the box, a band filled it with a
    // hard-edged rectangle (Lewwy's "elis" paint).
    div()
        .flex_none()
        .max_w_full()
        .relative()
        .child(
            gpui::canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let rects = soft_shadow_boxes(bounds, &soft_name, window);
                    for (band, color) in &soft {
                        paint_soft_shadow(&rects, band, *color, window);
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .child(word)
}

/// The rectangles a soft shadow of `name`, drawn at the top left of
/// `bounds`, blurs ([`soft_shadow_rects`]).
fn soft_shadow_boxes(
    bounds: Bounds<Pixels>,
    name: &SharedString,
    window: &mut Window,
) -> Vec<Bounds<Pixels>> {
    let text_style = window.text_style();
    let rem = window.rem_size();
    let font_size = text_style.font_size.to_pixels(rem);
    let line_height = text_style.line_height_in_pixels(rem);
    let line = window.text_system().shape_line(
        name.clone(),
        font_size,
        &[text_style.to_run(name.len())],
        None,
    );
    let baseline = (line_height - line.ascent - line.descent) / 2.0 + line.ascent;
    let starts: Vec<(usize, f32)> = line
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter())
        .map(|g| (g.index, f32::from(g.position.x)))
        .collect();
    let width = f32::from(line.width);
    let letters = starts.iter().enumerate().filter_map(|(i, &(index, x))| {
        let c = name.get(index..)?.chars().next()?;
        let next = starts.get(i + 1).map_or(width, |&(_, x)| x);
        Some((c, x, next.max(x)))
    });
    soft_shadow_rects(letters, f32::from(baseline), f32::from(font_size))
        .into_iter()
        .map(|[l, t, r, b]| {
            Bounds::new(
                bounds.origin + gpui::point(px(l), px(t)),
                gpui::size(px(r - l), px(b - t)),
            )
        })
        .collect()
}

/// A wide-blurred drop shadow ([`SoftShadow`]) as blurred rectangles
/// over the letters' ink.
fn paint_soft_shadow(
    rects: &[Bounds<Pixels>],
    band: &SoftShadow,
    color: Rgba,
    window: &mut Window,
) {
    let shadow = gpui::BoxShadow {
        color: color.into(),
        offset: gpui::point(px(band.offset[0]), px(band.offset[1])),
        blur_radius: px(band.sigma * 2.0),
        spread_radius: px(0.0),
        inset: false,
    };
    for rect in rects {
        let radius = rect.size.width.min(rect.size.height) * 0.25;
        window.paint_drop_shadows(
            *rect,
            gpui::Corners::all(radius),
            std::slice::from_ref(&shadow),
        );
    }
}

/// The most cells a name is cut into (each draws the letters under it
/// again); bigger cells past that.
const MAX_PAINT_CELLS: f32 = 1200.0;

/// Draws `name` at the top left of `bounds` in `paint`, cell by cell
/// (see [`painted_name`]).
fn paint_cells(
    bounds: Bounds<Pixels>,
    name: &SharedString,
    paint: &Paint,
    samples: Option<&Samples>,
    user: [u8; 3],
    window: &mut Window,
) {
    let text_style = window.text_style();
    let rem = window.rem_size();
    let font_size = text_style.font_size.to_pixels(rem);
    let line_height = text_style.line_height_in_pixels(rem);
    let line = window.text_system().shape_line(
        name.clone(),
        font_size,
        &[text_style.to_run(name.len())],
        None,
    );
    let (w, h) = (f32::from(line.width), f32::from(line_height));
    let baseline = bounds.origin.y + (line_height - line.ascent - line.descent) / 2.0 + line.ascent;
    let color_at = |x: f32, y: f32| -> [u8; 3] {
        if let Some(samples) = samples {
            return overlay(user, samples.at(x / w.max(1.0), y / h.max(1.0)));
        }
        paint.color_at(x, y, w, h, user).unwrap_or(user)
    };
    // Letters reach a little past their advance (bold, italics).
    let overhang = f32::from(font_size) * 0.25;
    struct Glyph {
        from: f32,
        to: f32,
        x: f32,
        font: gpui::FontId,
        id: gpui::GlyphId,
        emoji: bool,
    }
    let mut glyphs = Vec::new();
    for run in &line.runs {
        for glyph in &run.glyphs {
            glyphs.push(Glyph {
                from: f32::from(glyph.position.x),
                to: f32::from(glyph.position.x),
                x: f32::from(glyph.position.x),
                font: run.font_id,
                id: glyph.id,
                emoji: glyph.is_emoji,
            });
        }
    }
    // Each letter runs to the next one.
    for i in 0..glyphs.len() {
        let next = glyphs.get(i + 1).map_or(w, |g| g.x);
        glyphs[i].to = next.max(glyphs[i].x) + overhang;
        glyphs[i].from -= overhang;
    }
    let pixel = 1.0 / window.scale_factor();
    let (left, right) = (-overhang, w + overhang);
    let mut cell = paint.cell_size(w, h, pixel);
    if !paint.varies().0 {
        cell[0] = right - left;
    }
    let count = |cell: [f32; 2]| ((right - left) / cell[0]).ceil() * (h / cell[1]).ceil();
    if count(cell) > MAX_PAINT_CELLS {
        let grow = (count(cell) / MAX_PAINT_CELLS).sqrt();
        cell = cell.map(|c| c * grow);
    }
    let origin_x = bounds.origin.x;
    for glyph in glyphs.iter().filter(|g| g.emoji) {
        let at = gpui::point(origin_x + px(glyph.x), baseline);
        let _ = window.paint_emoji(at, glyph.font, glyph.id, font_size);
    }
    let mut y = 0.0;
    while y < h {
        let cell_h = cell[1].min(h - y);
        let mut x = left;
        while x < right {
            let cell_w = cell[0].min(right - x);
            let [r, g, b] = color_at(x + cell_w / 2.0, y + cell_h / 2.0);
            let fill: gpui::Hsla = gpui::rgb(u32::from_be_bytes([0, r, g, b])).into();
            let mask = gpui::ContentMask {
                bounds: Bounds::new(
                    gpui::point(origin_x + px(x), bounds.origin.y + px(y)),
                    gpui::size(px(cell_w), px(cell_h)),
                ),
            };
            window.with_content_mask(Some(mask), |window| {
                for glyph in glyphs
                    .iter()
                    .filter(|g| !g.emoji && g.from < x + cell_w && g.to > x)
                {
                    let at = gpui::point(origin_x + px(glyph.x), baseline);
                    let _ = window.paint_glyph(at, glyph.font, glyph.id, font_size, fill);
                }
            });
            x += cell_w;
        }
        y += cell_h;
    }
}

/// The words of a message, in the order they are laid out.
struct Row<'a, 'b> {
    row: Div,
    /// Numbers the row's images and clickable words: an animation needs
    /// an id to keep its place between frames, a click or tooltip one to
    /// be told apart.
    next_image: usize,
    /// The link a right click landed on, for the row's menu.
    link_hit: Rc<std::cell::RefCell<Option<String>>>,
    /// The images a right click landed on, for the row's menu.
    image_hit: Rc<std::cell::RefCell<Vec<ImageMenu>>>,
    /// How many items the row has so far.
    count: usize,
    /// See [`RowLayout::lead`], once the message itself starts.
    lead: Option<usize>,
    /// The next item shapes the row (a line break, the reply line): it
    /// is never drawn as selected.
    structural: bool,
    /// What the next item says when copied; images say nothing.
    next_text: Option<String>,
    /// Each item's copy text, kept only when asked for.
    texts: Option<Vec<Option<String>>>,
    /// The message, for its moderation buttons.
    msg: Option<&'a Message>,
    /// The word being added is a gigantified emote.
    giant: bool,
    /// The last item is an emote image (not emoji), for
    /// `removeSpacesBetweenEmotes`.
    after_emote: bool,
    /// The next item sticks to the last one, with no space between
    /// (`@name,`: the comma after a mention).
    hug_next: bool,
    style: &'a Style,
    assets: &'a mut Assets<'b>,
}

/// An image, or the space kept for it while it loads.
fn image_box(id: usize, loaded: Option<Loaded>, [width, height]: [f32; 2]) -> Div {
    let holder = div().flex_none().w(px(width)).h(px(height));
    match loaded {
        Some(loaded) => holder.child(
            div()
                .id(id)
                .size_full()
                .child(crate::animation::image(loaded.image)),
        ),
        None => holder,
    }
}

impl Row<'_, '_> {
    /// The image of `set` that fits the window's scale, if it has
    /// loaded, and its size on screen. `None` when there is none or it
    /// can't be had.
    fn image(&mut self, set: &ImageSet) -> Option<(Option<Loaded>, [f32; 2])> {
        let zoom = self.style.zoom;
        // A bigger image that failed falls back to a smaller one.
        let images = &*self.assets.images;
        let image =
            set.best_usable(self.style.pixels_per_point * zoom, |url| images.failed(url))?;
        let loaded = match self.assets.images.get(&image.url) {
            Lookup::Ready(loaded) => Some(loaded),
            Lookup::Loading => None,
            Lookup::Failed => return None,
        };
        let size = match &loaded {
            Some(loaded) => set.drawn_size(image, loaded.size),
            None => set.size,
        };
        Some((loaded, [size[0] * zoom, size[1] * zoom]))
    }

    /// `EmoteElement::addToContainer`: an emote's image for the scale
    /// times `emoteScale` (and `gigantifiedEmoteScale`), sized by it;
    /// `None` without emote images.
    fn emote_image(&mut self, set: &ImageSet) -> Option<(Option<Loaded>, [f32; 2])> {
        if !self.style.emote_images {
            return None;
        }
        let mut scale = self.style.emote_scale;
        if self.giant {
            scale *= self.style.gigantified_scale;
        }
        self.scaled_image(set, scale)
    }

    /// The image of `set` for `scale` (times the zoom), sized by it.
    fn scaled_image(&mut self, set: &ImageSet, scale: f32) -> Option<(Option<Loaded>, [f32; 2])> {
        let scale = scale * self.style.zoom;
        let images = &*self.assets.images;
        let image = set.best_usable(self.style.pixels_per_point * scale, |url| {
            images.failed(url)
        })?;
        let loaded = match self.assets.images.get(&image.url) {
            Lookup::Ready(loaded) => Some(loaded),
            Lookup::Loading => None,
            Lookup::Failed => return None,
        };
        let size = match &loaded {
            Some(loaded) => set.drawn_size(image, loaded.size),
            None => set.size,
        };
        Some((loaded, [size[0] * scale, size[1] * scale]))
    }

    /// `addTwitchGif`: the GIF on a line of its own, scaled by
    /// `twitchGifScale`, or a link to it without `showTwitchGifs`.
    fn twitch_gif(&mut self, id: &str, original: &str, link_color: Rgba) {
        let url = chatterino_core::words::twitch_gif_link(id);
        if !self.style.twitch_gifs {
            self.link(original, link_color, false, ChatAction::OpenLink(url));
            return;
        }
        let set = chatterino_core::words::twitch_gif_images(id);
        let Some((loaded, size)) = self.scaled_image(&set, self.style.twitch_gif_scale) else {
            return;
        };
        self.line_break();
        if self.texts.is_some() {
            self.next_text = Some(original.to_owned());
        }
        let image = self.image_box(loaded, size);
        let tip = tooltip(vec![(None, SharedString::from(original.to_owned()))]);
        let image = self
            .clickable(
                div().flex_none().child(image),
                ChatAction::OpenLink(url),
                None,
            )
            .tooltip(tip);
        self.push_any(image.into_any_element());
    }

    /// The chat the message is from: its own in a multi-channel split and
    /// in the special channels (mentions, activity), else the split's.
    fn source(&self) -> &str {
        let from = self
            .msg
            .map_or("", |msg| msg.channel.trim_start_matches('#'));
        if self.assets.channel.starts_with('/') && !from.is_empty() && !from.starts_with('/') {
            from
        } else {
            self.assets.channel
        }
    }

    /// Where the message is from, in the splits several chats meet in: the
    /// site's logo, or `#channel` (`MessageBuilder::appendChannelName`).
    fn origin(&mut self, msg: &Message) {
        let marks = self.assets.marks;
        if let Some(site) = marks.and_then(|marks| marks.logo(msg)) {
            self.site_logo(site);
        }
        if (shows_channel_name(self.assets.channel) || marks.is_some_and(Marks::names))
            && !msg.channel.is_empty()
            && !msg.channel.starts_with('/')
        {
            self.message_starts();
            self.text(&platform::tag(&msg.channel), self.style.system);
        }
    }

    /// A triple click selects from the next item on, unless it already
    /// does from an earlier one.
    fn message_starts(&mut self) {
        self.lead.get_or_insert(self.count);
    }

    /// `getTwitchBadge`: a site's logo, for multi-channel splits.
    fn site_logo(&mut self, site: Platform) {
        let Some((loaded, size)) = self.image(&site.logo_image()) else {
            self.placeholder();
            return;
        };
        let holder = self.image_box(loaded, size);
        self.push_tip(holder, vec![(None, site.name().into())], Vec::new());
    }

    /// `appendTwitchBadges` and the third-party badges after them.
    fn badges(&mut self, msg: &Message) {
        let opts = self.style.badges;
        // `BadgeSharedChannel`: the shared chat source comes first.
        for b in &msg.rare.external_badges {
            if b.source == BadgeSource::SharedChat {
                self.external_badge(b);
            }
        }
        for badge in msg.twitch_badges() {
            if !opts.shows_twitch(&badge.name) {
                continue;
            }
            // appendBadges: a channel's custom FFZ moderator and VIP
            // badges replace Twitch's.
            let custom = match badge.name.as_str() {
                "moderator" if opts.custom_ffz_moderator => Some(BadgeSource::FfzModerator),
                "vip" if opts.custom_ffz_vip => Some(BadgeSource::FfzVip),
                _ => None,
            };
            if let Some(source) = custom
                && let Some(b) = msg.rare.external_badges.iter().find(|b| b.source == source)
            {
                self.external_badge(b);
                continue;
            }
            let channel = self.source();
            let Some(image) = self.assets.badges.get(channel, &badge.name, &badge.version) else {
                self.placeholder();
                continue;
            };
            let image = image.clone();
            if let Some((loaded, size)) = self.image(&image.images) {
                let tip = chatterino_session::badge_tooltip(&image.title, badge, msg);
                let holder = self.image_box(loaded, size);
                let menu = vec![ImageMenu::new(None, "badge", &image.images, None)];
                let large = chatterino_session::tooltip_image(&image.images);
                self.push_tip(holder, vec![(large, tip.into())], menu);
            } else {
                self.placeholder();
            }
        }
        for b in &msg.rare.external_badges {
            if opts.shows_external(b.source) {
                self.external_badge(b);
            }
        }
    }

    fn external_badge(&mut self, badge: &ExternalBadge) {
        let images = match &badge.static_images {
            Some(still) if !self.style.badges.animate_seventv => still,
            _ => &badge.images,
        };
        let Some((loaded, size)) = self.image(images) else {
            self.placeholder();
            return;
        };
        let mut holder = self.image_box(loaded, size);
        if let Some(color) = badge.background.filter(|_| self.style.shadow.is_none()) {
            holder = holder.bg(theme_color(color));
        }
        let menu = vec![ImageMenu::new(None, "badge", images, None)];
        let large = chatterino_session::tooltip_image(images);
        self.push_tip(holder, vec![(large, badge.tooltip.clone().into())], menu);
    }

    /// An emote with its zero-width layers drawn over it, or its name
    /// when it has no images.
    fn emote<'e>(
        &mut self,
        emote: &'e Emote,
        layers: impl Iterator<Item = &'e Emote>,
        color: Rgba,
    ) {
        let mut drawn = Vec::new();
        let mut tip = Vec::new();
        let mut menu = Vec::new();
        let mut size = [0.0_f32; 2];
        let mut layers = layers.peekable();
        if self.style.system_emoji
            && emote.provider == chatterino_providers::Provider::Emoji
            && layers.peek().is_none()
        {
            // The emoji itself, which the system font draws in color.
            self.text(&emote.name, color);
            self.after_emote = false;
            return;
        }
        if !self.style.emote_images {
            // `EmoteText`: the names.
            for emote in std::iter::once(emote).chain(layers) {
                self.text(&emote.name, color);
            }
            return;
        }
        for (i, emote) in std::iter::once(emote).chain(layers).enumerate() {
            let image = self.emote_image(&emote.images);
            // Only the gigantified emote itself, not what is on it.
            self.giant = false;
            menu.push(ImageMenu::emote(Some(emote.name.clone()), emote));
            if let Some((loaded, s)) = image {
                size = [size[0].max(s[0]), size[1].max(s[1])];
                // The emote says everything about itself, a layer over
                // it only its name.
                let text = if i == 0 { &emote.tooltip } else { &emote.name };
                if !text.is_empty() {
                    // The emote's large image, a layer's own size.
                    let image = if i == 0 {
                        chatterino_session::tooltip_image(&emote.images)
                    } else {
                        emote.images.best_for(1.0).map(|i| (i.url.clone(), 1.0))
                    };
                    tip.push((image, text.clone().into()));
                }
                drawn.push((loaded, s));
            }
        }
        if drawn.is_empty() {
            self.text(&emote.name, color);
            return;
        }
        if self.texts.is_some() {
            self.next_text = Some(emote.name.clone());
        }
        let mut holder = div()
            .flex_none()
            .relative()
            .w(px(size[0]))
            .h(px(size[1]))
            .my(-self.style.emote_overhang());
        // `removeSpacesBetweenEmotes`: hug the emote image before.
        let emoji = emote.provider == chatterino_providers::Provider::Emoji;
        if self.style.remove_emote_spaces && self.after_emote && !emoji {
            holder = holder.ml(-(self.style.font_size * 0.28));
        }
        for (loaded, s) in drawn {
            holder = holder.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.image_box(loaded, s)),
            );
        }
        // One emote's entries need no name; layered ones get a submenu
        // each.
        if let [single] = menu.as_mut_slice() {
            single.name = None;
        }
        self.push_tip(holder, tip, menu);
        self.after_emote = !emoji;
    }

    /// Adds an image that says `tip` while the pointer rests on it; a
    /// right click on it adds `menu` to the row's menu.
    fn push_tip(&mut self, holder: Div, tip: Vec<TipLine>, menu: Vec<ImageMenu>) {
        let holder = if menu.is_empty() {
            holder
        } else {
            let hit = self.image_hit.clone();
            holder.on_mouse_down(MouseButton::Right, move |_, _, _| {
                *hit.borrow_mut() = menu.clone();
            })
        };
        if tip.is_empty() {
            self.push(holder);
            return;
        }
        self.next_image += 1;
        let holder = holder
            .id(self.next_image)
            .tooltip(tooltip(tip))
            .tooltip_show_delay(TIP_DELAY);
        self.push_any(holder.into_any_element());
    }

    /// A word that does something when clicked. A right click runs
    /// `right` in place of the context menu; on a link it adds the link
    /// to the menu.
    fn clickable(
        &mut self,
        word: Div,
        action: ChatAction,
        right: Option<RightClick>,
    ) -> Stateful<Div> {
        self.next_image += 1;
        let on = self.assets.on_action.clone();
        let mut word = word.id(self.next_image).cursor_pointer();
        if let Some(right) = right {
            let on = on.clone();
            word = word.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                let action = match &right {
                    RightClick::Always(action) => Some(action),
                    RightClick::Sender {
                        plain,
                        modified,
                        modifier,
                    } => {
                        if only_modifier_held(*modifier, event.modifiers) {
                            modified.as_ref()
                        } else {
                            plain.as_ref()
                        }
                    }
                };
                if let Some(action) = action {
                    on(action.clone(), window, cx);
                }
            });
        } else if let ChatAction::OpenLink(url) = &action {
            let hit = self.link_hit.clone();
            let url = url.clone();
            word = word.on_mouse_down(MouseButton::Right, move |_, _, _| {
                *hit.borrow_mut() = Some(url.clone());
            });
        }
        // `linksDoubleClickOnly`: only a double click opens links
        // (`ChannelView::mouseDoubleClickEvent`).
        let double = link_info::options().double_click_only;
        word.on_click(move |event, window, cx| {
            if !double || event.click_count() == 2 {
                on(action.clone(), window, cx);
            }
        })
    }

    /// A right click on the sender's name
    /// (`ChannelView::handleMouseClick`): what the settings say where
    /// replying is possible, a mention elsewhere.
    fn sender_right_click(&self, msg: &Message, user: &str) -> Option<RightClick> {
        if user.is_empty() {
            return None;
        }
        let mention = ChatAction::Mention(user.to_owned());
        let options = self.style.name_right_click;
        // Only the message's own sender follows the settings.
        if !self.assets.can_reply || !site_has_replies(msg) || msg.sender.login.is_none() {
            return Some(RightClick::Always(mention));
        }
        let action = |behavior| match behavior {
            UsernameRightClickBehavior::Mention => Some(mention.clone()),
            UsernameRightClickBehavior::Reply => msg.id.as_ref().map(|id| ChatAction::Reply {
                message_id: id.to_string(),
            }),
            UsernameRightClickBehavior::Ignore => None,
        };
        // No modifier chosen: the right click does nothing.
        if options.modifier == KeyboardModifier::None {
            return Some(RightClick::Sender {
                plain: None,
                modified: None,
                modifier: KeyboardModifier::None,
            });
        }
        Some(RightClick::Sender {
            plain: action(options.plain),
            modified: action(options.modified),
            modifier: options.modifier,
        })
    }

    /// A name: a click opens its user card, a right click mentions it.
    fn name(
        &mut self,
        text: &str,
        color: Rgba,
        login: &str,
        right: Option<RightClick>,
        bold: bool,
    ) {
        let mut word = self.word_div(text, color, bold);
        if self.style.shadow.is_none()
            && let Some(paint) = self.paint(login, color)
        {
            // An image paint stays plain until its image is read.
            let samples = match &paint.kind {
                PaintKind::Url { url } => self.assets.images.samples(url).map(Some),
                _ => Some(None),
            };
            if let Some(samples) = samples {
                word = painted_name(text, color, paint, samples, self.style);
            }
        }
        let card = ChatAction::UserCard {
            login: login.to_owned(),
            channel: self.source().to_owned(),
        };
        let word = self.clickable(word, card, right);
        self.push_any(word.into_any_element());
    }

    /// The 7TV paint that colors `login`'s name, when paints are on.
    /// System-colored names stay plain (`paintable` in egui), and so do
    /// other sites': paints are known by Twitch login.
    fn paint(&self, login: &str, color: Rgba) -> Option<Arc<Paint>> {
        let twitch = self
            .msg
            .is_none_or(|m| m.platform() == platform::Platform::Twitch);
        if !self.style.badges.paints || color == self.style.system || !twitch {
            return None;
        }
        let paints = self.assets.badges.paints.read().ok()?;
        paints.get(&login.to_lowercase()).cloned()
    }

    fn word_div(&mut self, text: &str, color: Rgba, bold: bool) -> Div {
        if self.texts.is_some() {
            self.next_text = Some(text.to_owned());
        }
        let mut word = div()
            .flex_none()
            .max_w_full()
            .overflow_hidden()
            .text_color(self.style.ink(color))
            .child(SharedString::from(text.to_owned()));
        if bold {
            word = word.font_weight(self.style.bold_weight);
        }
        word
    }

    /// `TwitchModerationElement::addToContainer`: a button per moderation
    /// action of a split in moderation mode, 16×16 at zoom 1.
    fn moderation_buttons(&mut self, msg: &Message) {
        let Some(moderation) = &self.style.moderation else {
            return;
        };
        let style = self.style;
        let size = px(16.0 * style.zoom);
        for (i, action) in moderation.actions.iter().enumerate() {
            let image = action.image().and_then(|image| match image {
                ActionImage::Url(url) => match self.assets.images.get(url) {
                    Lookup::Ready(loaded) => Some(loaded),
                    Lookup::Loading | Lookup::Failed => None,
                },
                builtin => builtin_button(builtin),
            });
            let mut button = div()
                .flex_none()
                .size(size)
                // Centered on the text line.
                .mb((style.line_height() - size).max(px(0.0)) / 2.0);
            button = match image {
                Some(loaded) => button.child(img(loaded.image).id(("moderation", i)).size_full()),
                // No icon: two short lines, such as "10" over "m".
                None => button
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .text_size(size / 2.0)
                    .line_height(size / 2.0)
                    .text_color(style.ink(style.system))
                    .child(SharedString::from(action.line1.clone()))
                    .child(SharedString::from(action.line2.clone())),
            };
            let click = ChatAction::Moderate {
                channel: self.source().to_owned(),
                action: action.action.clone(),
                sender: Sender::of(msg),
                message_id: msg.id.as_ref().map(ToString::to_string).unwrap_or_default(),
                text: msg.text.to_string(),
            };
            let button = self.clickable(button, click, None);
            self.push_any(button.into_any_element());
        }
    }

    /// Text that runs `action` when clicked.
    fn link(&mut self, text: &str, color: Rgba, bold: bool, action: ChatAction) {
        if text.is_empty() {
            return;
        }
        let word = self.word_div(text, color, bold);
        // Every link shown asks the resolver about itself
        // (`MessageBuilder::addLink`); the answer shows on hover.
        let preview = match &action {
            ChatAction::OpenLink(url) if link_info::options().link_info => {
                link_info::prefetch(url);
                Some(url.clone())
            }
            _ => None,
        };
        let mut word = self.clickable(word, action, None);
        if let Some(url) = preview {
            word = word.tooltip(link_tooltip(url));
        }
        self.push_any(word.into_any_element());
    }

    fn text(&mut self, text: &str, color: Rgba) {
        self.styled(text, color, false);
    }

    fn bold(&mut self, text: &str, color: Rgba) {
        self.styled(text, color, true);
    }

    fn styled(&mut self, text: &str, color: Rgba, bold: bool) {
        if text.is_empty() {
            return;
        }
        let word = self.word_div(text, color, bold);
        self.push(word);
    }

    /// The "Replying to @name: text" line above a reply
    /// (`MessageBuilder::parseThread`), on one line of its own.
    fn reply_context(&mut self, msg: &Message, reply: &Reply) {
        let style = self.style;
        let small = style.font_size * 0.85;
        let mut line = div()
            .w_full()
            .flex()
            .gap_x(style.font_size * 0.28)
            .text_size(small)
            .line_height(small * 1.3)
            .overflow_hidden();
        line = line.child(reply_curve(style.ink(style.system), small * 1.3));
        let lead = div()
            .flex_none()
            .text_color(style.ink(style.system))
            .child("Replying to");
        let view = reply.thread.as_ref().map(|root| ChatAction::ViewThread {
            root_id: root.clone(),
        });
        line = match view.clone() {
            Some(view) => line.child(self.clickable(lead, view, None)),
            None => line.child(lead),
        };
        if !reply.name.is_empty() {
            let name = style.names.replied_to(msg, reply);
            let name = format!("@{name}{}", if reply.is_action { "" } else { ":" });
            let color = reply.color.map_or(style.text, rgb);
            let word = div()
                .flex_none()
                .text_color(style.ink(color))
                .font_weight(style.bold_weight)
                .child(name);
            let action = ChatAction::UserCard {
                login: reply.login.clone(),
                channel: self.source().to_owned(),
            };
            let right = Some(RightClick::Always(ChatAction::Mention(reply.login.clone())));
            line = line.child(self.clickable(word, action, right));
        }
        let color = match reply.color {
            Some(color) if reply.is_action => rgb(color),
            _ => style.text,
        };
        // SingleLineTextElement: cut to what is left of the line.
        let text = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(style.ink(color))
            .child(SharedString::from(reply.text.clone()));
        line = match view {
            Some(view) => line.child(self.clickable(text, view, None)),
            None => line.child(text),
        };
        self.structural = true;
        self.push(line);
    }

    /// Stands in for an image that can't be shown, taking no room: a
    /// row has the same items whatever has loaded, so that places in it
    /// stay put.
    fn placeholder(&mut self) {
        self.structural = true;
        let gap = self.style.font_size * 0.28;
        self.push(div().flex_none().w_0().h_0().ml(-gap));
    }

    /// `LinebreakElement`: what follows starts a new line.
    fn line_break(&mut self) {
        self.structural = true;
        self.push(div().w_full().h_0());
    }

    fn image_box(&mut self, loaded: Option<Loaded>, size: [f32; 2]) -> Div {
        self.next_image += 1;
        // A shadow copy keeps the images' room and draws only text.
        let loaded = loaded.filter(|_| self.style.shadow.is_none());
        image_box(self.next_image, loaded, size)
    }

    fn push(&mut self, element: Div) {
        self.push_any(element.into_any_element());
    }

    fn push_any(&mut self, element: AnyElement) {
        let text = self.next_text.take();
        if let Some(texts) = &mut self.texts {
            texts.push(text);
        }
        let selected = !std::mem::take(&mut self.structural)
            && self
                .assets
                .selection
                .as_ref()
                .is_some_and(|range| range.contains(&self.count));
        let hidden = self
            .assets
            .shown_items
            .is_some_and(|shown| self.count >= shown);
        self.count += 1;
        self.after_emote = false;
        let element = if std::mem::take(&mut self.hug_next) {
            div()
                .flex_none()
                .max_w_full()
                .ml(-(self.style.font_size * 0.28))
                .child(element)
                .into_any_element()
        } else {
            element
        };
        let element = if hidden {
            div()
                .flex_none()
                .max_w_full()
                .invisible()
                .child(element)
                .into_any_element()
        } else {
            element
        };
        let row = std::mem::replace(&mut self.row, div());
        self.row = if selected {
            row.child(
                div()
                    .flex_none()
                    .max_w_full()
                    .bg(self.style.selection)
                    // Cover the space to the next word, so a selected run
                    // reads as one block instead of boxes with gaps.
                    .pr(self.style.font_size * 0.28)
                    .mr(-(self.style.font_size * 0.28))
                    .child(element),
            )
        } else {
            row.child(element)
        };
    }

    fn words(&mut self, msg: &Message, color: Rgba, link: Rgba) {
        // `addTwitchEmote(.., gigantified)`: a gigantified emote power-up
        // makes the message's last Twitch emote bigger.
        let giant = if msg.traits.gigantified_emote {
            msg.words.iter().rposition(|w| {
                matches!(w, Word::Emote { emote, .. }
                    if emote.provider == chatterino_providers::Provider::Twitch)
            })
        } else {
            None
        };
        for (n, word) in msg.words.iter().enumerate() {
            self.giant = giant == Some(n);
            self.word(word, &msg.text, color, link);
        }
        self.giant = false;
    }

    /// One word; `text` is what `Span`-like words are ranges of.
    fn word(&mut self, word: &Word, text: &str, color: Rgba, link_color: Rgba) {
        let style = self.style;
        match word {
            Word::Span { .. } | Word::Text(_) => {
                for text in word.plain_words(text) {
                    self.text(text, color);
                }
            }
            Word::Styled { start, end, .. } => {
                let text = text.get(*start as usize..*end as usize).unwrap_or("");
                for text in text.split_whitespace() {
                    self.text(text, color);
                }
            }
            Word::Link(_) | Word::LinkSpan { .. } => {
                if let Some(link) = word.link(text) {
                    let shown = if style.lowercase_links {
                        &link.lowercase
                    } else {
                        &link.original
                    };
                    let text = format!("{}{shown}{}", link.prefix, link.suffix);
                    self.link(
                        &text,
                        link_color,
                        false,
                        ChatAction::OpenLink(link.url.clone()),
                    );
                }
            }
            Word::TwitchGif(gif) => {
                let text = text.get(gif.start as usize..gif.end as usize);
                self.twitch_gif(&gif.id, text.unwrap_or(""), link_color);
            }
            Word::ChannelLink { .. } => {
                if let Some((text, name)) = word.channel_link(text) {
                    self.link(text, link_color, false, ChatAction::JumpToChannel(name));
                }
            }
            Word::Emote { emote, layers, .. } => {
                if style.zero_width || layers.is_empty() {
                    self.emote(emote, layers.iter().map(|layer| &**layer), color);
                } else {
                    // `MessageBuilder`: without `enableZeroWidthEmotes`
                    // zero-width emotes are ordinary emotes.
                    for emote in std::iter::once(emote).chain(layers) {
                        self.emote(emote, std::iter::empty(), color);
                    }
                }
            }
            Word::Cheer(cheer) => {
                let emote = if style.badges.animate_emotes {
                    &cheer.tier.animated
                } else {
                    &cheer.tier.still
                };
                // The image says the whole cheer when copied, e.g.
                // `Cheer100`; the amount after it nothing more.
                if self.texts.is_some() {
                    self.next_text = Some(format!("{}{}", cheer.tier.prefix, cheer.amount));
                }
                if !style.emote_images {
                    self.next_text = None;
                    self.text(&cheer.tier.prefix, color);
                } else if let Some((loaded, size)) = self.emote_image(&emote.images) {
                    let image = self.image_box(loaded, size);
                    self.push(image);
                } else {
                    self.placeholder();
                }
                let color = cheer.tier.color.map_or(color, rgb);
                let amount = self.word_div(&cheer.amount.to_string(), color, false);
                self.next_text = None;
                self.push(amount);
            }
            Word::Mention(mention) => {
                let color = match mention.color {
                    Some(color) if style.color_usernames => rgb(color),
                    _ if mention.text_fallback => style.text,
                    _ => style.system,
                };
                let right = Some(RightClick::Always(ChatAction::Mention(
                    mention.name_to_mention().to_owned(),
                )));
                self.name(
                    &mention.text,
                    color,
                    mention.card_user(),
                    right,
                    style.bold_usernames,
                );
                self.hug_next = !mention.trailing_space;
            }
            Word::Button(button) => match &button.action {
                WordAction::AutoModAllow(id) | WordAction::AutoModDeny(id) => {
                    let allow = matches!(button.action, WordAction::AutoModAllow(_));
                    let action = ChatAction::AutoMod {
                        allow,
                        id: id.clone(),
                    };
                    self.link(&button.text, rgb(button.color), true, action);
                }
                // Link-colored text (`MessageColor::Link`), not bold.
                WordAction::CopyToClipboard(text) => {
                    self.link(
                        &button.text,
                        link_color,
                        false,
                        ChatAction::CopyText(text.clone()),
                    );
                }
                WordAction::Url(url) => {
                    self.link(
                        &button.text,
                        link_color,
                        false,
                        ChatAction::OpenLink(url.clone()),
                    );
                }
                // `Link::JumpToMessage`: regular text that scrolls to the
                // message.
                WordAction::JumpToMessage(id) => {
                    self.link(
                        &button.text,
                        style.text,
                        false,
                        ChatAction::GoToMessage {
                            message_id: id.clone(),
                        },
                    );
                }
            },
            Word::LineBreak => self.line_break(),
            // Only shown where several channels meet, such as /mentions.
            Word::ChannelName(_) => {}
            Word::Timestamp(time) => {
                if style.timestamps {
                    self.text(&style.timestamp(*time), style.system);
                }
                // AutoMod and suspicious user lines: the buttons act on
                // the user named next (`eventsub/MessageBuilder.cpp`).
                if let Some(msg) = self.msg {
                    self.moderation_buttons(msg);
                }
            }
        }
    }
}

/// What each item of a message's row says when copied, in the order
/// [`message_row`] lays them out; images and badges say nothing.
pub fn row_texts(msg: &Message, style: &Style, assets: &mut Assets<'_>) -> Vec<Option<String>> {
    if style.hides(msg) {
        return Vec::new();
    }
    build(msg, style, assets, true).texts.unwrap_or_default()
}

/// A message as one row that wraps at the width it is given.
/// `MessageElementFlag::ChannelName` in `ChannelView::getFlags`: the
/// special channels that gather messages from other channels.
fn shows_channel_name(split_channel: &str) -> bool {
    split_channel == chatterino_core::MENTIONS_CHANNEL
        || split_channel == chatterino_core::AUTOMOD_CHANNEL
        || split_channel == chatterino_core::ACTIVITY_CHANNEL
}

pub fn message_row(seq: u64, msg: &Message, style: &Style, assets: &mut Assets<'_>) -> AnyElement {
    // Every element skipped: the message takes no space.
    if style.hides(msg) {
        return div().into_any_element();
    }
    let mut out = build(msg, style, assets, false);
    let mut row = std::mem::replace(&mut out.row, div());
    if style.shadow.is_some() {
        // A shadow copy is only the text.
    } else if out.assets.channel.starts_with('/') && !out.assets.channel.starts_with("/multi:") {
        // `Channel::shouldIgnoreHighlights`: special channels such as
        // /mentions don't paint highlights (the message already is one).
    } else if msg.highlighted
        && let Some(color) = msg.rare.highlight_color
    {
        row = row.bg(theme_color([color.r, color.g, color.b, color.a]));
    } else if !msg.highlighted
        && let Some(color) = client_color(style, msg.client)
    {
        // Technorino's client detection color; a highlighted message
        // never gets it.
        row = row.bg(color);
    }
    // `MessageFlag::AsciiArt`: art wraps where it does on Twitch.
    if style.wrap_ascii_art
        && msg.kind == MessageKind::Chat
        && chatterino_core::ascii_art::is_ascii_art(&msg.text)
    {
        row = row.max_w(px(
            chatterino_core::ascii_art::ASCII_ART_WIDTH * style.zoom + 16.0
        ));
    }
    if let Some(on_layout) = out.assets.on_layout.cloned() {
        let lead = out.lead.unwrap_or(0);
        row = row.on_children_prepainted(move |items, _, _| {
            on_layout(seq, RowLayout { items, lead });
        });
    }
    let on = out.assets.on_action.clone();
    let hit = out.link_hit.clone();
    let image_hit = out.image_hit.clone();
    // A right click on a chat message's text mentions its sender, and
    // with the name's modifier (Shift) replies; Ctrl or Alt keeps the
    // context menu, and links and images always get it.
    let sender = (msg.kind == MessageKind::Chat && style.shadow.is_none())
        .then(|| out.sender_right_click(msg, msg.name_to_mention()))
        .flatten();
    let row =
        row.id(("message", seq))
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                let link = hit.borrow_mut().take();
                let images = std::mem::take(&mut *image_hit.borrow_mut());
                if link.is_none()
                    && images.is_empty()
                    && !event.modifiers.control
                    && !event.modifiers.alt
                    && let Some(right) = &sender
                {
                    let action = match right {
                        RightClick::Always(action) => Some(action),
                        RightClick::Sender {
                            plain,
                            modified,
                            modifier,
                        } => {
                            if only_modifier_held(*modifier, event.modifiers) {
                                modified.as_ref()
                            } else {
                                plain.as_ref()
                            }
                        }
                    };
                    if let Some(action) = action {
                        on(action.clone(), window, cx);
                    }
                    return;
                }
                on(ChatAction::Menu { seq, link, images }, window, cx);
            });
    // `MessageLayout::paint`: the client icon, 16 px at zoom 1, at the
    // right edge, left of the scrollbar padding.
    let icon = client_icon(style, msg.client).filter(|_| style.shadow.is_none());
    let row: AnyElement = match icon {
        Some(icon) => div()
            .relative()
            .child(row)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(20.0))
                    .flex()
                    .items_center()
                    .child(gpui::img(icon).size(px(16.0 * style.zoom))),
            )
            .into_any_element(),
        None => row.into_any_element(),
    };
    // `MessageLayout::paint`: disabled messages (timed out and similar)
    // and, with `fadeMessageHistory`, ones from history are covered with
    // `messages.disabled`.
    if style.shadow.is_none() && (msg.disabled || (msg.history && style.fade_history)) {
        div()
            .relative()
            .child(row)
            .child(div().absolute().inset_0().bg(style.disabled))
            .into_any_element()
    } else {
        row
    }
}

/// About how tall the tallest line of a message's row is: of text and
/// badges, or of its tallest emote.
pub fn tallest_line(msg: &Message, style: &Style) -> Pixels {
    let badge = px(chatterino_providers::twitch::BADGE_SIZE[1] * style.zoom);
    let mut height = style.line_height().max(badge);
    if style.emote_images {
        for word in &msg.words {
            if let Word::Emote { emote, layers, .. } = word {
                for emote in std::iter::once(emote).chain(layers) {
                    let emote = px(emote.images.size[1] * style.emote_scale * style.zoom);
                    height = height.max(emote - style.emote_overhang() * 2.0);
                }
            }
        }
    }
    height
}

/// Technorino's client detection color for a sender's client.
fn client_color(style: &Style, client: Client) -> Option<Rgba> {
    let [webchat, android, ios, mobile] = style.client_colors?;
    match client {
        Client::Webchat => Some(webchat),
        Client::Android => Some(android),
        Client::Ios => Some(ios),
        Client::MobileNew => Some(mobile),
        Client::Unknown | Client::Abnormal => None,
    }
}

/// Technorino's client detection icon (`clientDetectionIcon`).
fn client_icon(style: &Style, client: Client) -> Option<Arc<gpui::Image>> {
    fn png(bytes: &'static [u8]) -> Arc<gpui::Image> {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            bytes.to_vec(),
        ))
    }
    static WEBCHAT: LazyLock<Arc<gpui::Image>> =
        LazyLock::new(|| png(include_bytes!("../../../resources/chat/twitch.png")));
    static ANDROID: LazyLock<Arc<gpui::Image>> =
        LazyLock::new(|| png(include_bytes!("../../../resources/chat/android.png")));
    static IOS: LazyLock<Arc<gpui::Image>> =
        LazyLock::new(|| png(include_bytes!("../../../resources/chat/ios.png")));
    static MOBILE: LazyLock<Arc<gpui::Image>> =
        LazyLock::new(|| png(include_bytes!("../../../resources/chat/mobile.png")));
    if !style.client_icons {
        return None;
    }
    let icon = match client {
        Client::Webchat => &WEBCHAT,
        Client::Android => &ANDROID,
        Client::Ios => &IOS,
        Client::MobileNew => &MOBILE,
        Client::Unknown | Client::Abnormal => return None,
    };
    Some(Arc::clone(icon))
}

/// The row's items, in order.
fn build<'a, 'b>(
    msg: &'a Message,
    style: &'a Style,
    assets: &'a mut Assets<'b>,
    texts: bool,
) -> Row<'a, 'b> {
    let space = style.font_size * 0.28;
    let mut out = Row {
        row: div()
            .w_full()
            .flex()
            .flex_wrap()
            // Text sits at the bottom of a line an emote makes taller.
            .items_end()
            .gap_x(space)
            .px(px(8.0))
            .py(px(style.density.row_padding()))
            .font_family(style.font.clone())
            .font_weight(style.font_weight)
            .text_size(style.font_size)
            .line_height(style.line_height()),
        next_image: 0,
        link_hit: Rc::default(),
        image_hit: Rc::default(),
        count: 0,
        lead: None,
        structural: false,
        next_text: None,
        texts: texts.then(Vec::new),
        msg: Some(msg),
        giant: false,
        after_emote: false,
        hug_next: false,
        style,
        assets,
    };
    let reply = msg
        .reply
        .as_ref()
        .filter(|_| style.reply_context && msg.kind == MessageKind::Chat);
    // Beside the message, not alone above the line of what it replies to.
    if reply.is_none() {
        out.origin(msg);
    }
    // The sub, announcement or watch streak header and its line break.
    if let Some(header) = &msg.rare.header
        && style.shows_header(header.kind)
    {
        let reward = header.kind == HeaderKind::ChannelPointReward;
        let abnormal = header.kind == HeaderKind::AbnormalNonce;
        if style.timestamps && (style.header_timestamps || reward || abnormal) {
            out.text(&style.timestamp(msg.time), style.system);
        }
        for (i, word) in header.words.iter().enumerate() {
            // A redemption is text-colored, as is an abnormal nonce
            // after its "Abnormal nonce:" label.
            let color = if reward || (abnormal && i > 0) {
                style.text
            } else {
                style.system
            };
            match word {
                // A reward's image; its title is the next word.
                Word::Emote { emote, .. } if reward => out.emote(emote, std::iter::empty(), color),
                // Any other header says the emote in words already.
                Word::Emote { .. } => {}
                Word::Mention(mention) if reward => out.bold(&mention.text, color),
                _ => out.word(word, "", color, style.link),
            }
        }
        // A redemption without a chat message is just its header.
        if !msg.is_redemption_line() {
            out.line_break();
        }
    }
    if let Some(reply) = reply {
        out.reply_context(msg, reply);
        out.origin(msg);
    }
    if !msg.is_redemption_line() && style.timestamps {
        out.text(&style.timestamp(msg.time), style.system);
    }
    if msg.kind == MessageKind::System {
        out.message_starts();
        // System lines are one color, links included, and have no emotes.
        for word in &msg.words {
            if !matches!(word, Word::Emote { .. }) {
                out.word(word, &msg.text, style.system, style.system);
            }
        }
    } else {
        // Held messages get theirs on their second line instead.
        let inner_timestamp = msg.words.iter().any(|w| matches!(w, Word::Timestamp(_)));
        if let Some(moderation) = &style.moderation
            && !inner_timestamp
            && moderation_actions::has_buttons(msg, moderation.me.as_deref())
        {
            out.moderation_buttons(msg);
        }
        out.badges(msg);
        let name_color = rgb(msg.name_color);
        let user = &msg.card_user();
        let shown = style.names.shown(msg);
        let mention = out.sender_right_click(msg, msg.name_to_mention());
        if let Some(to) = &msg.rare.whisper_to {
            let whisper =
                RightClick::Always(ChatAction::Whisper(msg.sender.display_name.to_string()));
            out.name(&shown, name_color, user, Some(whisper), true);
            out.text("->", style.system);
            out.bold(&format!("{to}:"), style.text);
        } else if msg.is_action {
            out.name(&shown, name_color, user, mention, true);
        } else {
            let name = format!("{shown}:");
            out.name(&name, name_color, user, mention, true);
        }
        out.message_starts();
        if msg.deleted {
            out.text("<message deleted>", style.text);
        } else {
            let color = if msg.is_action {
                name_color
            } else {
                style.text
            };
            out.words(msg, color, style.link);
            // The reply button, not on whispers, announcements or subs.
            if style.reply_button
                && out.assets.can_reply
                && site_has_replies(msg)
                && msg.rare.whisper_to.is_none()
                && !msg.traits.announcement
                && !msg.traits.subscription
                && let Some(id) = &msg.id
            {
                let action = match msg.reply.as_ref().and_then(|r| r.thread.clone()) {
                    Some(root) => ChatAction::ViewThread {
                        root_id: root.to_string(),
                    },
                    None => ChatAction::Reply {
                        message_id: id.to_string(),
                    },
                };
                out.link("\u{21a9}", style.system, false, action);
            }
        }
    }
    out
}

/// `ReplyCurveLayoutElement::paint`: a line rising from the bottom that
/// bends right toward the reply's context (width 18, pen 1.5, corner
/// radius 6 and margin 2, as in the C++).
fn reply_curve(color: Rgba, height: Pixels) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let (radius, margin) = (6.0_f32, 2.0_f32);
            let left = bounds.left() + px(margin + 4.0);
            let mid = bounds.top() + bounds.size.height * 0.5;
            let bottom = bounds.bottom() + px(margin);
            let mut path = gpui::PathBuilder::stroke(px(1.5));
            path.move_to(gpui::point(left, bottom));
            path.line_to(gpui::point(left, mid + px(radius)));
            for i in 1..=6 {
                let a = std::f32::consts::FRAC_PI_2 * i as f32 / 6.0;
                path.line_to(gpui::point(
                    left + px(radius - radius * a.cos()),
                    mid + px(radius - radius * a.sin()),
                ));
            }
            path.line_to(gpui::point(bounds.left() + px(18.0 - margin), mid));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .flex_none()
    .w(px(18.0))
    .h(height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(density: Density, zoom: f32) -> Style {
        let mut style = Style::new(&Theme::default(), "", 13.0 * zoom);
        style.density = density;
        style.zoom = zoom;
        style
    }

    #[test]
    fn emotes_reach_past_their_line_as_in_chatterino() {
        // `COMPACT_EMOTES_OFFSET`: 4 px less line height, half on each side.
        assert_eq!(style(Density::Normal, 1.0).emote_overhang(), px(2.0));
        assert_eq!(style(Density::Comfortable, 1.0).emote_overhang(), px(2.0));
        assert_eq!(style(Density::Comfortable, 1.5).emote_overhang(), px(3.0));
    }

    #[test]
    fn emotes_stay_within_their_message() {
        for density in [Density::Compact, Density::Normal, Density::Comfortable] {
            for zoom in [0.5, 1.0, 2.0, 4.0] {
                let overhang = style(density, zoom).emote_overhang();
                assert!(overhang <= px(density.row_padding()), "{density:?} {zoom}");
            }
        }
    }
}
