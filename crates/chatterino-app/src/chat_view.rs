//! Draws a channel's messages with emote and badge images.
//!
//! Ported from `messages/layouts/MessageLayoutContainer.cpp`: elements flow
//! left to right and wrap; each line is as tall as its tallest element and
//! elements sit on the line's bottom; emotes count 4 px less toward the
//! line height ("compact emotes") and hang 2 px lower; messages have 8 px
//! side and 4 px top/bottom margins.
//!
//! Only messages in view are laid out and painted
//! (`ChannelView::layoutVisibleMessages`); the rest keep just a height in a
//! [`MessageIndex`]. Layouts are cached per message while near the view and
//! redone when the width, the screen scale, or a loaded image changes.
//!
//! Clicks follow `ChannelView::handleMouseClick` and `handleLinkClick`:
//! left or middle click opens a link or a user's card; right click on a
//! username mentions them or replies (`usernameRightClickBehavior`),
//! anywhere else opens the message context menu
//! (`ChannelView::addContextMenuItems`).
//!
//! Replies get a "Replying to @user: ..." line above them
//! (`MessageBuilder::parseThread`, `ReplyCurveElement`,
//! `SingleLineTextElement`) and, with `showReplyButton`, a reply button.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chatterino_core::client_detection::Client;
use chatterino_core::commands::Command;
use chatterino_core::highlights::Rgba;
use chatterino_core::message_view::{self, MessageIndex, TextMeasure, ViewMemory};
use chatterino_core::moderation_actions::{self, ActionImage, ModerationAction};
use chatterino_core::multi_channel::Marks;
use chatterino_core::pause::{self, PauseReason, Pauses};
use chatterino_core::platform::{self, Platform};
use chatterino_core::selection::{EndRows, follow_ends};
use chatterino_core::theme::{Rgba as ThemeRgba, Theme};
use chatterino_core::threads::{self, Reply};
use chatterino_core::{
    ACTIVITY_CHANNEL, AUTOMOD_CHANNEL, Channel, HeaderKind, MENTIONS_CHANNEL, Message, MessageKind,
    Rgb, Word, WordAction,
};
use chatterino_providers::badges::{BadgeSource, ExternalBadge};
use chatterino_providers::{Emote, ImageSet};
use chatterino_session::names::Names;
use chatterino_session::people::Sender;
use chatterino_settings::enums::{KeyboardModifier, UsernameRightClickBehavior};
use chatterino_settings::{Settings, keys};
use eframe::egui::{self, Color32, FontId, Galley, Pos2, Rect, Sense, Vec2, pos2, vec2};

use crate::emotes::Badges;
use crate::fonts::{FontStyle, Fonts};
use crate::images::{self, Animation, ImageStore};
use crate::link_info;
use crate::selection::{self, CopyMode, Part, Sel, Selection, SelectionItem, add_selection_text};

const MARGIN_X: f32 = 8.0;
const MARGIN_Y: f32 = 4.0;
const COMPACT_EMOTES_OFFSET: f32 = 4.0;
/// Layouts kept for messages this many entries above and below the view,
/// so small scrolls don't lay them out again.
const KEEP_AROUND_VIEW: usize = 20;
enum Item {
    Text {
        pos: Pos2,
        galley: Arc<Galley>,
        link: Option<ElementLink>,
        /// A username not drawn in the system color, which a 7TV paint
        /// may color (`TextLayoutElement::paint`'s `isNametag`).
        paintable: bool,
    },
    /// `ReplyCurveLayoutElement`: the curve in front of a reply's context.
    Curve { rect: Rect },
    /// An emote or badge; several URLs for zero-width layers.
    Image {
        rect: Rect,
        layers: Vec<(String, Vec2)>,
        tooltip: Tooltip,
        dim: bool,
        /// Filled behind the image (`ImageWithBackgroundLayoutElement`):
        /// FFZ badge colors.
        background: Option<Color32>,
        /// Its images and page, for the context menu; one per emote of a
        /// layered emote.
        menu: Vec<ImageMenu>,
        /// What clicking it does: Twitch GIFs open their page.
        link: Option<ElementLink>,
    },
    /// A moderation button (`TwitchModerationElement`): an icon, or two
    /// short lines of text (`TextIconLayoutElement`), that runs a command.
    Button {
        rect: Rect,
        image: Option<String>,
        lines: Box<(String, String)>,
        link: ElementLink,
    },
}

impl Item {
    fn rect(&self) -> Rect {
        match self {
            Item::Text { pos, galley, .. } => Rect::from_min_size(*pos, galley.size()),
            Item::Image { rect, .. } | Item::Curve { rect } | Item::Button { rect, .. } => *rect,
        }
    }
}

/// What clicking an element does (`Link` in `MessageElement.hpp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementLink {
    Url(String),
    /// Opens the user's card; the value is their name.
    UserInfo(String),
    /// A whisper's sender: opens their card, right click starts `/w name `.
    UserWhisper(String),
    /// `Link::AutoModAllow` / `Link::AutoModDeny` with the message ID.
    AutoMod {
        allow: bool,
        id: String,
    },
    /// `Link::ViewThread` with the thread's root message id.
    ViewThread(String),
    /// `Link::ReplyToMessage` with the message id.
    ReplyToMessage(String),
    /// `Link::CopyToClipboard` with the text to copy.
    CopyToClipboard(String),
    /// `Link::UserAction`: a moderation button's command.
    UserAction(String),
    /// `Link::JumpToOrCreateChannel` (Technorino's `#channel` links).
    JumpToChannel(String),
    /// `Link::JumpToMessage` with the message id.
    JumpToMessage(String),
}

use chatterino_session::message_menu::ImageMenu;
use chatterino_session::tooltip_image;

/// Something the chat view asks the rest of the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatAction {
    /// Open a user's card (`ChannelView::showUserInfoPopup`).
    OpenUserCard { user: String, channel: String },
    /// Right click on a username: add `@user` to the input.
    Mention(String),
    /// Right click on a whisper's sender: add `/w user ` to the input.
    Whisper(String),
    /// "Open in new split" / "Open in new tab" on a Twitch channel link.
    OpenChannel { name: String, new_tab: bool },
    /// AutoMod's Allow or Deny (`TwitchAccount::autoModAllow/Deny`).
    AutoMod {
        allow: bool,
        id: String,
        channel: String,
    },
    /// "Hide alerts from …" or "Hide all …" on an activity feed line.
    HideActivity(chatterino_session::activity::Hide),
    /// "Execute command" (`addCommandExecutionContextMenuItems`): run the
    /// custom command `name` on a message in `channel`, with `words` as its
    /// input (the command, then the selection or the message text).
    ExecuteCommand {
        name: String,
        channel: String,
        words: Vec<String>,
        sender: Sender,
        message_id: String,
        text: String,
        element_text: String,
        /// Shown in a split (not a popup): `{input.text}` is its input.
        in_split: bool,
    },
    /// Start replying to a message (`ChannelView::setInputReply`), by id;
    /// it may be a thread root that is only kept by its thread.
    Reply { message_id: String },
    /// Open a reply thread (`ChannelView::showReplyThreadPopup`).
    ViewThread { root_id: String },
    /// `Link::JumpToOrCreateChannel`: select the split showing the
    /// channel, or open it in a new tab.
    JumpToChannel(String),
    /// "Go to message" (`WindowManager::scrollToMessage`, or the view's
    /// own split): scroll a split showing the message's channel to it.
    /// `seq` is the message's number, unless a link says only its ID.
    GoToMessage {
        message_id: String,
        seq: Option<u64>,
    },
    /// A moderation button was clicked (`Link::UserAction`): run its
    /// command with the message's `{user.name}`, `{msg.id}` and
    /// `{msg.text}`.
    ModerationAction {
        action: String,
        channel: String,
        sender: Sender,
        message_id: String,
        text: String,
    },
}

/// How a view shows replies, from the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplyViewOptions {
    /// `/appearance/hideReplyContext`.
    pub hide_reply_context: bool,
    /// `/appearance/showReplyButton`.
    pub show_reply_button: bool,
    /// `usernameRightClickBehavior`, `usernameRightClickBehaviorWithModifier`
    /// and `usernameRightClickModifier`.
    pub right_click: UsernameRightClickBehavior,
    pub right_click_with_modifier: UsernameRightClickBehavior,
    pub right_click_modifier: KeyboardModifier,
}

impl Default for ReplyViewOptions {
    fn default() -> Self {
        Self {
            hide_reply_context: false,
            show_reply_button: false,
            right_click: UsernameRightClickBehavior::Mention,
            right_click_with_modifier: UsernameRightClickBehavior::Reply,
            right_click_modifier: KeyboardModifier::Shift,
        }
    }
}

/// Messages laid out as nothing (`MessageLayout::actuallyLayout`):
/// `hideModerated` (timed out or deleted), `hideModerationActions` or
/// streamer mode's "Hide moderation actions" (timeout, ban, deletion and
/// clear lines) and streamer mode's "Hide restricted users' messages".
/// Every view (splits, search, user cards, reply threads) uses them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HiddenMessages {
    pub moderated: bool,
    pub moderation_actions: bool,
    /// `MessageFlag::RestrictedMessage`.
    pub restricted: bool,
    /// `MessageFlag::AutoModBlockedTerm` with
    /// `showBlockedTermAutomodMessages` set to Never.
    pub blocked_term_automod: bool,
}

impl HiddenMessages {
    fn hides(self, msg: &Message) -> bool {
        (self.moderated && msg.disabled)
            || (self.blocked_term_automod && msg.traits.automod_blocked_term)
            || (self.moderation_actions && msg.moderation_action)
            || (self.restricted && msg.traits.restricted)
    }
}

/// Which notice headers show (`showAnnouncementHeader`,
/// `showSubscriptionHeader`, `showWatchStreakHeader`,
/// `showHeaderTimestamps`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderOptions {
    pub announcement: bool,
    pub subscription: bool,
    pub watch_streak: bool,
    pub timestamps: bool,
}

impl Default for HeaderOptions {
    fn default() -> Self {
        Self {
            announcement: true,
            subscription: true,
            watch_streak: true,
            timestamps: false,
        }
    }
}

impl HeaderOptions {
    fn shows(self, kind: HeaderKind) -> bool {
        match kind {
            HeaderKind::Announcement => self.announcement,
            HeaderKind::Subscription => self.subscription,
            HeaderKind::WatchStreak => self.watch_streak,
            // Only made while abnormal nonce detection is on.
            HeaderKind::AbnormalNonce => true,
            HeaderKind::ChannelPointReward => true,
        }
    }
}

/// How message timestamps show (`showTimestamps`, `timestampFormat` and
/// `hideMessageTimestampsWhenLive`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimestampOptions {
    pub show: bool,
    /// A Qt time format (`QLocale::toString`), like `h:mm`.
    pub format: String,
    pub hide_when_live: bool,
}

impl Default for TimestampOptions {
    fn default() -> Self {
        Self {
            show: true,
            format: "h:mm".to_owned(),
            hide_when_live: false,
        }
    }
}

impl TimestampOptions {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            show: settings.get(&keys::SHOW_TIMESTAMPS),
            format: settings.get(&keys::TIMESTAMP_FORMAT),
            hide_when_live: settings.get(&keys::HIDE_MESSAGE_TIMESTAMPS_WHEN_LIVE),
        }
    }

    /// Whether a channel's messages show timestamps:
    /// `MessageElementFlag::Timestamp` is only set with `showTimestamps`
    /// (`WindowManager::updateWordTypeMask`), and `ChannelView::getFlags`
    /// unsets it in a live channel with `hideMessageTimestampsWhenLive`.
    pub fn shown_in(&self, channel_live: bool) -> bool {
        self.show && !(self.hide_when_live && channel_live)
    }
}

/// `TimestampElement::formatTime`.
fn format_timestamp(time: chrono::DateTime<chrono::Local>, format: &str) -> String {
    chatterino_core::logging::format_qt_time(time, format)
}

/// Settings that change how a view is drawn and scrolled, without laying
/// anything out again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaintOptions {
    /// Every other message gets `messages.backgrounds.alternate`
    /// (`MessageLayoutFlag::AlternateBackground`).
    pub alternate: bool,
    /// A 1 px `splits.messageSeperator` line above each message.
    pub separate: bool,
    /// `hideScrollbarThumb`.
    pub hide_scrollbar: bool,
    /// `mouseScrollMultiplier`.
    pub scroll_multiplier: f32,
    /// `showLastMessageIndicator`: the line under the last message read,
    /// in `lastMessageColor`, dotted for `LastMessageLineStyle::Dotted`.
    pub last_read_line: Option<(Color32, bool)>,
    /// `hideScrollbarHighlights`.
    pub hide_scrollbar_highlights: bool,
    /// `enableSmoothScrollingNewMessages` (with `enableSmoothScrolling`):
    /// new messages slide in instead of jumping.
    pub smooth_new_messages: bool,
}

impl Default for PaintOptions {
    fn default() -> Self {
        Self {
            alternate: false,
            separate: false,
            hide_scrollbar: false,
            scroll_multiplier: 1.0,
            last_read_line: None,
            hide_scrollbar_highlights: false,
            smooth_new_messages: false,
        }
    }
}

impl PaintOptions {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            alternate: settings.get(&keys::ALTERNATE_MESSAGES),
            separate: settings.get(&keys::SEPARATE_MESSAGES),
            hide_scrollbar: settings.get(&keys::HIDE_SCROLLBAR_THUMB),
            scroll_multiplier: settings.get(&keys::MOUSE_SCROLL_MULTIPLIER),
            // `lastMessageColor.isValid()`: no line for an empty or bad
            // color.
            last_read_line: settings
                .get(&keys::SHOW_LAST_MESSAGE_INDICATOR)
                .then(|| {
                    chatterino_core::theme::parse_color(&settings.get(&keys::LAST_MESSAGE_COLOR))
                })
                .flatten()
                .map(|c| {
                    let dotted = settings.get(&keys::LAST_MESSAGE_PATTERN)
                        == chatterino_settings::enums::LastMessageLineStyle::Dotted;
                    let [r, g, b, a] = c;
                    (Color32::from_rgba_unmultiplied(r, g, b, a), dotted)
                }),
            hide_scrollbar_highlights: settings.get(&keys::HIDE_SCROLLBAR_HIGHLIGHTS),
            smooth_new_messages: settings.get(&keys::ENABLE_SMOOTH_SCROLLING)
                && settings.get(&keys::ENABLE_SMOOTH_SCROLLING_NEW_MESSAGES),
        }
    }
}

/// Settings that change how emotes and links are laid out
/// (`emoteScale`, `enableEmoteImages`, `lowercaseDomains`).
#[derive(Debug, Clone, PartialEq)]
pub struct ElementOptions {
    pub emote_scale: f32,
    /// `MessageElementFlag::EmoteImages`: without it emotes are their names.
    pub emote_images: bool,
    /// `MessageElementFlag::LowercaseLinks`.
    pub lowercase_links: bool,
    /// `enableZeroWidthEmotes`: zero-width emotes stack on the emote
    /// before them.
    pub zero_width: bool,
    /// `removeSpacesBetweenEmotes`.
    pub remove_emote_spaces: bool,
    /// `gigantifiedEmoteScale`.
    pub gigantified_scale: f32,
    /// `showTwitchGifs`: Twitch GIFs as images, else as links.
    pub twitch_gifs: bool,
    /// `twitchGifScale`.
    pub twitch_gif_scale: f32,
    /// `wrapAsciiArt`: ASCII art wraps at Twitch's chat width.
    pub wrap_ascii_art: bool,
    /// `collpseMessagesMinLines`: chat messages longer than this many
    /// lines are cut off; 0 never.
    pub collapse_lines: i32,
    /// `usernameDisplayMode` and the nicknames: how chat names show.
    pub names: Names,
}

impl Default for ElementOptions {
    fn default() -> Self {
        Self {
            emote_scale: 1.0,
            emote_images: true,
            lowercase_links: true,
            zero_width: true,
            remove_emote_spaces: false,
            gigantified_scale: 4.0,
            twitch_gifs: true,
            twitch_gif_scale: 1.0,
            wrap_ascii_art: false,
            collapse_lines: 0,
            names: Names::default(),
        }
    }
}

impl ElementOptions {
    pub fn new(settings: &Settings, names: &Names) -> Self {
        Self {
            emote_scale: settings.get(&keys::EMOTE_SCALE),
            emote_images: settings.get(&keys::ENABLE_EMOTE_IMAGES),
            lowercase_links: settings.get(&keys::LOWERCASE_DOMAINS),
            zero_width: settings.get(&keys::ENABLE_ZERO_WIDTH_EMOTES),
            remove_emote_spaces: settings.get(&keys::REMOVE_SPACES_BETWEEN_EMOTES),
            gigantified_scale: settings.get(&keys::GIGANTIFIED_EMOTE_SCALE),
            twitch_gifs: settings.get(&keys::SHOW_TWITCH_GIFS),
            twitch_gif_scale: settings.get(&keys::TWITCH_GIF_SCALE),
            wrap_ascii_art: settings.get(&keys::WRAP_ASCII_ART),
            collapse_lines: settings.get(&keys::COLLPSE_MESSAGES_MIN_LINES),
            names: names.clone(),
        }
    }
}

pub use chatterino_session::BadgeOptions;

/// The element a context menu was opened on.
#[derive(Debug, Clone)]
struct MenuTarget {
    /// The split it is in: every split shares one [`ChatView`].
    split: u64,
    seq: u64,
    link: Option<ElementLink>,
    images: Vec<ImageMenu>,
    /// Shift was held: also offer "Copy message ID".
    shift: bool,
    /// "Copy selection"'s text, taken when the menu opened.
    selection: Option<String>,
    /// The clicked element's text (`{element.copytext}` for commands).
    element_text: String,
}

/// A split's shown messages and scroll anchor.
#[derive(Default)]
struct SplitView {
    index: MessageIndex,
    /// `ChannelView::pauses_`.
    pauses: Pauses,
    /// `getMessagesSnapshot`: the channel as it was when the pause began,
    /// shown until it ends.
    frozen: Option<Box<Channel>>,
    /// The frame this view was last shown in, to notice it was hidden.
    last_frame: u64,
    memory: ViewMemory,
    /// The reply target being brought into view, and frames left to try
    /// (heights of messages laid out on the way can change).
    revealing: Option<(String, u8)>,
    /// The reply target last revealed, so it's revealed once.
    revealed: Option<String>,
    /// Whether the view followed new messages when reply navigation
    /// started (`returnToLatestMessagesAfterReplyNavigation_`).
    return_to_latest: bool,
    /// Where this view's scroll position should be next frame; a
    /// different one means the user scrolled.
    expected_start: Option<f32>,
    /// "Go to message" (`scrollToMessageLayout`): the message to scroll
    /// to the top of the view, its number, if known, and frames left to
    /// try.
    jump: Option<(String, Option<u64>, u8)>,
    /// The message flashing after "Go to message" (`highlightedMessage_`)
    /// and when the flash began, set once it's drawn.
    flash: Option<(String, Option<f64>)>,
    /// Collapsed messages clicked open, by seq.
    expanded: HashSet<u64>,
    /// Scrollbar highlights.
    bar: BarMarks,
    /// `lastReadMessage_`: the newest message shown when the split was
    /// last left (its tab unselected or its window deactivated).
    last_read: Option<u64>,
    /// Sliding down to new messages: where it started and when.
    smooth: Option<(f32, f64)>,
    /// Last frame, if it showed the bottom: the largest offset and the
    /// newest message.
    at_bottom: Option<(f32, Option<u64>)>,
    /// Last frame's largest offset and offset.
    last_max: f32,
    last_offset: f32,
    /// When "More messages below" was clicked.
    go_bottom: Option<f64>,
    /// After a jump or slide to the bottom: when it started. The offset
    /// is set to the largest one every frame until the bottom is really
    /// shown, since the content keeps growing (new messages, rows
    /// measured late) and a single jump lands short.
    pin_bottom: Option<f64>,
    /// [`Self::pin_bottom`] from when the view is shown first.
    start_at_bottom: bool,
}

/// `Scrollbar::currentValueAnimation_`: 150 ms.
const SMOOTH_SCROLL_SECS: f64 = 0.15;

/// `goToBottom_`'s click scrolls after 180 ms (`QTimer::singleShot`).
const GO_BOTTOM_DELAY_SECS: f64 = 0.18;

/// `goToBottom_`'s height, `scale() * 26`.
const GO_BOTTOM_HEIGHT: f32 = 26.0;

/// `QEasingCurve::OutCubic`.
fn out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// `highlightAnimation_`'s duration in seconds.
const FLASH_SECS: f64 = 1.5;

/// `highlightEasingFunction`: progress from the start color (0) to the
/// end color (1): from the end color to the start in the first tenth,
/// then slowly back.
fn flash_easing(progress: f64) -> f64 {
    if progress <= 0.1 {
        1.0 - (10.0 * progress).powi(3)
    } else {
        1.0 + ((20.0 / 9.0) * (0.5 * progress - 0.5)).powi(3)
    }
}

/// Measures with the chat font for height estimates: an average character
/// width, which is close enough until a message is laid out.
struct FontMeasure {
    line: f32,
    char_width: f32,
}

impl TextMeasure for FontMeasure {
    fn line_height(&self) -> f32 {
        self.line
    }

    fn text_width(&self, text: &str) -> f32 {
        text.chars().count() as f32 * self.char_width
    }
}

/// What hovering an emote or badge shows: for each entry, an image (URL)
/// and text, like Chatterino's `TooltipWidget` entries.
/// Each entry: an image (its URL and how much to enlarge it) over a text.
type Tooltip = Vec<(Option<(String, f32)>, String)>;

struct Layout {
    /// What it was laid out for; redone when this changes.
    key: (u32, u64),
    /// The message's `disabled` and `deleted` flags, which can change
    /// after it arrives (timeouts, deletions).
    state: (bool, bool),
    height: f32,
    /// The highlight color blended over the background, if any.
    highlight: Option<Color32>,
    items: Vec<Item>,
    /// Per item: what selecting and copying it gives.
    sels: Vec<Sel>,
    /// Per item: the line it is on.
    item_lines: Vec<usize>,
    /// Top and bottom of each line.
    line_spans: Vec<(f32, f32)>,
    /// The width of a space, which trailing spaces take up.
    space: f32,
    /// Some of it is cut off (`MessageLayoutFlag::Collapsed`); a click
    /// expands it.
    collapsed: bool,
}

impl Layout {
    /// `MessageLayoutContainer::getElementAt`, relative to the message.
    fn item_at(&self, p: Pos2) -> Option<usize> {
        self.items.iter().position(|i| i.rect().contains(p))
    }

    /// The first item on `line`, or the item count past the last line.
    fn line_start(&self, line: usize) -> usize {
        self.item_lines
            .iter()
            .position(|&l| l >= line)
            .unwrap_or(self.items.len())
    }

    /// `getSelectionIndex`: the selection index under `p`, relative to the
    /// message. Lines span the whole width; below or above every line, the
    /// last line is used.
    fn selection_index(&self, p: Pos2) -> usize {
        let Some(last_line) = self.line_spans.len().checked_sub(1) else {
            return 0;
        };
        let line = self
            .line_spans
            .iter()
            .position(|&(top, bottom)| p.y >= top && p.y < bottom);
        let start = self.line_start(line.unwrap_or(last_line));
        let end = match line {
            Some(l) if l < last_line => self.line_start(l + 1),
            _ => self.items.len(),
        };
        let mut index = 0;
        for k in 0..end {
            let sel = &self.sels[k];
            if k >= start {
                let margin = if sel.trailing_space { self.space } else { 0.0 };
                if p.x <= self.items[k].rect().right() + margin {
                    return index + self.mouse_over_index(k, p);
                }
            }
            index += sel.count();
        }
        index
    }

    /// `getMouseOverIndex`: text goes to the nearest character boundary,
    /// images to their start or end by which half `p` is on.
    fn mouse_over_index(&self, k: usize, p: Pos2) -> usize {
        let rect = self.items[k].rect();
        match &self.items[k] {
            Item::Text { galley, .. } => {
                if p.x < rect.left() {
                    return 0;
                }
                let cursor = galley.cursor_from_pos(vec2(p.x - rect.left(), rect.height() / 2.0));
                cursor.index.0.min(self.sels[k].len())
            }
            _ if p.x >= rect.center().x => self.sels[k].count(),
            _ => 0,
        }
    }

    /// `getXFromIndex`, extended over a selected trailing space so that
    /// selected words join up like Chatterino's per-line selection.
    fn x_from_index(&self, k: usize, index: usize) -> f32 {
        let rect = self.items[k].rect();
        let len = self.sels[k].len();
        if index == 0 {
            rect.left()
        } else if index > len {
            rect.right() + self.space
        } else if let Item::Text { galley, .. } = &self.items[k]
            && index < len
        {
            rect.left()
                + galley
                    .pos_from_cursor(egui::text::CCursor::new(index))
                    .min
                    .x
        } else {
            rect.right()
        }
    }

    /// `paintSelection`: the selected indexes `from..to` of this message,
    /// as rectangles relative to it, one per element and as tall as its
    /// line.
    fn selection_rects(&self, from: usize, to: usize) -> Vec<Rect> {
        let mut rects = Vec::new();
        let mut index = 0;
        for (k, sel) in self.sels.iter().enumerate() {
            let count = sel.count();
            let a = from.saturating_sub(index).min(count);
            let b = to.saturating_sub(index).min(count);
            if a < b {
                let (top, bottom) = self.line_spans[self.item_lines[k]];
                rects.push(Rect::from_x_y_ranges(
                    self.x_from_index(k, a)..=self.x_from_index(k, b),
                    top..=bottom,
                ));
            }
            index += count;
        }
        rects
    }

    /// `getWordBounds` of the element under `p`, or an empty selection at
    /// the index under `p` when there is none.
    fn word_at(&self, p: Pos2) -> Option<(usize, usize)> {
        self.item_at(p)
            .map(|k| selection::word_bounds(&self.sels, k))
    }

    /// `addSelectionText`.
    fn text(&self, from: usize, to: usize, mode: CopyMode) -> String {
        let mut out = String::new();
        add_selection_text(&mut out, &self.sels, from, to, mode);
        out
    }
}

/// `ChannelView`'s mouse state for selecting text.
#[derive(Default)]
struct SelectState {
    selection: Selection,
    /// The rows of its ends in the list as it is.
    rows: EndRows,
    /// How many rows at the top never leave the list.
    fixed: usize,
    /// `isLeftMouseDown_`: dragging selects characters.
    left_down: bool,
    /// `isDoubleClick_`: dragging selects whole words.
    double_click: bool,
    /// `doubleClickSelection_`: the word the double click selected.
    double_click_selection: Selection,
    /// `lastLeftPressPosition_`.
    last_press: Pos2,
    /// When the last press was, for double clicks.
    last_press_time: Option<f64>,
    /// `lastDoubleClickPosition_` and when `clickTimer_` (500 ms) started;
    /// a click there within that time selects the whole message.
    last_double_click: Option<(f64, Pos2)>,
    /// A double click on a message happened this frame
    /// (`mouseDoubleClickEvent`), for "Double click to open links".
    double_clicked: bool,
    /// A left press on a message happened this frame (`mousePressEvent`).
    pressed: bool,
    /// The message the last left or middle press was on.
    pressed_on: Option<u64>,
    /// A left press set the selection anew; [`ChatView::take_new_selection`].
    renewed: bool,
}

impl SelectState {
    /// Finds the selection again after the list changed. One that is over
    /// ends the drag that made it, too. The first `fixed` rows never leave.
    fn follow(&mut self, channel: &Channel, index: &MessageIndex, fixed: usize) {
        self.fixed = fixed;
        let dragging = self.left_down || self.double_click;
        if self.selection.is_empty() && !dragging {
            return;
        }
        let Selection { start, end } = &mut self.selection;
        let mut ends = [start.seq, end.seq];
        let row = |seq| index.find(seq);
        match follow_ends(&mut ends, self.rows, row, Some(channel), fixed) {
            Some(rows) => {
                [start.seq, end.seq] = ends;
                self.rows = rows;
            }
            None => {
                self.selection = Selection::default();
                self.left_down = false;
                self.double_click = false;
            }
        }
        let word = &mut self.double_click_selection;
        if self.double_click
            && index.find(word.start.seq).is_none()
            && let Some(now) = channel.replacement_of(word.start.seq)
        {
            word.start.seq = now;
            word.end.seq = now;
        }
    }
}

/// Where a pointer is in a view: a message, its layout and the position
/// relative to it.
struct HitMessage<'a> {
    seq: u64,
    layout: &'a Layout,
    pos: Pos2,
}

/// `clickTimer_` in `ChannelView`: a triple click must follow the double
/// click within this time.
const TRIPLE_CLICK_SECS: f64 = 0.5;

/// The theme's message colors (`MessageColors::applyTheme`).
#[derive(Clone, Copy, PartialEq)]
struct Colors {
    text: Color32,
    system: Color32,
    link: Color32,
    /// Drawn over disabled (timed out) messages (`MessageLayout::paint`).
    disabled: Color32,
    background: Color32,
    /// `messages.backgrounds.alternate`.
    alternate: Color32,
    /// `splits.messageSeperator`.
    separator: Color32,
    /// `messages.selection`, drawn over selected text.
    selection: Color32,
    /// `theme.accent`, the outline of the reply target.
    accent: Color32,
    /// `messages.highlightAnimationStart`/`End`: the "Go to message"
    /// flash.
    flash_start: ThemeRgba,
    flash_end: ThemeRgba,
}

impl Colors {
    fn from_theme(theme: &Theme) -> Self {
        let rgba = theme_color;
        let m = &theme.messages;
        Self {
            text: rgba(m.text_colors.regular),
            system: rgba(m.text_colors.system),
            link: rgba(m.text_colors.link),
            disabled: rgba(m.disabled),
            background: rgba(m.backgrounds.regular),
            alternate: rgba(m.backgrounds.alternate),
            separator: rgba(theme.splits.message_seperator),
            selection: rgba(m.selection),
            accent: rgba(theme.accent),
            flash_start: m.highlight_animation_start,
            flash_end: m.highlight_animation_end,
        }
    }

    /// The flash's color `t` seconds in (`QVariantAnimation` with the
    /// easing curve as progress from start to end).
    fn flash(&self, t: f64) -> Color32 {
        let k = flash_easing((t / FLASH_SECS).clamp(0.0, 1.0)) as f32;
        let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * k).round() as u8;
        let (a, b) = (self.flash_start, self.flash_end);
        Color32::from_rgba_unmultiplied(
            mix(a[0], b[0]),
            mix(a[1], b[1]),
            mix(a[2], b[2]),
            mix(a[3], b[3]),
        )
    }
}

/// Which messages a view shows, and a hash that changes when the answer
/// may change (`ChannelView::shouldIncludeMessage`).
pub type MessageFilter<'a> = (&'a dyn Fn(&Message) -> bool, u64);

/// Per-channel layout caches.
pub struct ChatView {
    /// Laid-out messages near the view, by split, then by the key the
    /// split's index gives the message (its seq, mostly).
    splits: HashMap<u64, HashMap<u64, Layout>>,
    /// Per split, which messages show and their heights.
    views: HashMap<u64, SplitView>,
    menu: Option<MenuTarget>,
    /// Per split, the text selection and the mouse state making it.
    selections: HashMap<u64, SelectState>,
    /// The rows at the top that stay when messages leave there: the start
    /// of a reply thread.
    pub fixed_rows: usize,
    /// `fadeMessageHistory`: draw history from recent-messages faded.
    pub fade_history: bool,
    pub paint: PaintOptions,
    /// `colorUsernames` and `boldUsernames`.
    pub color_usernames: bool,
    pub bold_usernames: bool,
    /// A search popup's view (`ChannelView::Context::Search`): its channel
    /// never ignores highlights, and with several channels (`Some(true)`)
    /// messages show their channel name.
    pub search: Option<bool>,
    /// A reply thread popup's view (`ChannelView::Context::ReplyThread`):
    /// no reply context lines, reply buttons or reply menu entries.
    pub thread_view: bool,
    /// A user card's view (`ChannelView::Context::UserCard`), which offers
    /// "Go to message".
    pub card_view: bool,
    /// Set while drawing a multi-channel split: how its
    /// messages are marked (`ChannelView::getMultiChannelInfo`).
    pub multi: Option<Marks>,
    /// Set while drawing a split: whether its chat is live, which the
    /// channel of a merged or filtered split doesn't know.
    pub chat_live: bool,
    /// The message the input is replying to (`replyNavigationTarget_`);
    /// drawn with an outline. Set before each `show`.
    pub reply_target: Option<String>,
    /// The split is in moderation mode (`MessageElementFlag::ModeratorTools`).
    /// Set before each `show`.
    pub moderation_mode: bool,
    /// Our login, for which messages get moderation buttons.
    my_login: Option<String>,
    /// `moderationActions`: the buttons moderation mode shows.
    moderation_actions: Arc<[ModerationAction]>,
    /// `ChannelView::pausable_`: only splits pause.
    pausable: bool,
    /// An overlay window's view (`setIsOverlay`): no scrollbar.
    overlay: bool,
    /// `pauseOnHoverDuration` and `pauseChatModifier`.
    pub pause_on_hover: f32,
    pub pause_modifier: KeyboardModifier,
    replies: ReplyViewOptions,
    headers: HeaderOptions,
    timestamps: TimestampOptions,
    elements: ElementOptions,
    hidden: HiddenMessages,
    badge_options: BadgeOptions,
    colors: Colors,
    fonts: ChatFonts,
}

/// The fonts messages use (`FontStyle::ChatMedium` and friends).
#[derive(Clone, PartialEq)]
struct ChatFonts {
    medium: FontId,
    /// `ChatMediumSmall`, for reply contexts.
    small: FontId,
    bold: FontId,
    timestamp: FontId,
    /// `FontStyle::Tiny`, for moderation buttons without an icon.
    tiny: FontId,
    /// `FontStyle::UiMedium`, for "More messages below".
    ui: FontId,
}

impl ChatFonts {
    fn new(fonts: &Fonts) -> Self {
        Self {
            medium: fonts.font(FontStyle::ChatMedium),
            small: fonts.font(FontStyle::ChatMediumSmall),
            bold: fonts.font(FontStyle::ChatMediumBold),
            timestamp: fonts.font(FontStyle::TimestampMedium),
            tiny: fonts.font(FontStyle::Tiny),
            ui: fonts.font(FontStyle::UiMedium),
        }
    }
}

impl Default for ChatView {
    fn default() -> Self {
        Self {
            splits: HashMap::new(),
            views: HashMap::new(),
            search: None,
            thread_view: false,
            card_view: false,
            multi: None,
            chat_live: false,
            reply_target: None,
            moderation_mode: false,
            my_login: None,
            moderation_actions: Arc::from([]),
            pausable: false,
            overlay: false,
            pause_on_hover: 0.0,
            pause_modifier: KeyboardModifier::None,
            replies: ReplyViewOptions::default(),
            headers: HeaderOptions::default(),
            timestamps: TimestampOptions::default(),
            elements: ElementOptions::default(),
            hidden: HiddenMessages::default(),
            badge_options: BadgeOptions::default(),
            menu: None,
            selections: HashMap::new(),
            fixed_rows: 0,
            fade_history: false,
            paint: PaintOptions::default(),
            color_usernames: true,
            bold_usernames: true,
            colors: Colors::from_theme(&Theme::default()),
            fonts: ChatFonts {
                medium: FontId::proportional(13.0),
                small: FontId::proportional(10.4),
                bold: FontId::proportional(13.0),
                timestamp: FontId::proportional(13.0),
                tiny: FontId::monospace(8.0),
                ui: FontId::proportional(12.0),
            },
        }
    }
}

impl ChatView {
    /// A split's view, which pauses (`Split` calls `setPausable(true)`).
    pub fn pausable() -> Self {
        Self {
            pausable: true,
            ..Self::default()
        }
    }

    /// `mouseMoveEvent`/`leaveEvent`'s hover pause and `Split`'s modifier
    /// pause; a window losing focus lifts the click pause
    /// (`Split::unpause`).
    fn update_pauses(&mut self, ui: &egui::Ui, split: u64) {
        let (now, moving, modifiers, focused) =
            ui.input(|i| (i.time, i.pointer.is_moving(), i.modifiers, i.focused));
        let over = ui.ui_contains_pointer();
        let frame = ui.ctx().cumulative_frame_nr();
        let view = self.views.entry(split).or_default();
        // A view that wasn't shown last frame got `leaveEvent`.
        if view.last_frame + 1 < frame {
            view.pauses.unpause(PauseReason::Mouse);
        }
        view.last_frame = frame;
        let pauses = &mut view.pauses;
        if over {
            if moving {
                pauses.hover(self.pause_on_hover, now);
            }
        } else {
            pauses.unpause(PauseReason::Mouse);
        }
        if focused && only_modifier_held(self.pause_modifier, modifiers) {
            pauses.pause(PauseReason::KeyboardModifier, None);
        } else {
            pauses.unpause(PauseReason::KeyboardModifier);
        }
        if !focused {
            pauses.unpause(PauseReason::DoubleClick);
        }
    }

    /// Uses a new theme's colors, laying every message out again.
    /// Uses new fonts, laying every message out again.
    pub fn set_fonts(&mut self, fonts: Fonts) {
        self.fonts = ChatFonts::new(&fonts);
        self.splits.clear();
    }

    /// Uses new reply settings, laying messages out again if they change
    /// how messages look.
    pub fn set_reply_options(&mut self, options: ReplyViewOptions) {
        let relayout = (options.hide_reply_context, options.show_reply_button)
            != (
                self.replies.hide_reply_context,
                self.replies.show_reply_button,
            );
        self.replies = options;
        if relayout {
            self.splits.clear();
        }
    }

    /// Uses new notice header settings, laying messages out again if they
    /// changed.
    pub fn set_header_options(&mut self, options: HeaderOptions) {
        if options != self.headers {
            self.headers = options;
            self.splits.clear();
        }
    }

    /// Uses new timestamp settings, laying messages out again if they
    /// changed (`updateWordTypeMask`, `forceLayoutChannelViews`).
    pub fn set_timestamp_options(&mut self, options: &TimestampOptions) {
        if *options != self.timestamps {
            self.timestamps = options.clone();
            self.splits.clear();
        }
    }

    /// Uses new emote and link settings, laying messages out again if they
    /// changed.
    pub fn set_element_options(&mut self, options: &ElementOptions) {
        if *options != self.elements {
            self.elements = options.clone();
            self.splits.clear();
        }
    }

    /// Uses new `hideModerated`/`hideModerationActions` settings, laying
    /// messages out again if they changed.
    pub fn set_hidden_messages(&mut self, hidden: HiddenMessages) {
        if hidden != self.hidden {
            self.hidden = hidden;
            self.splits.clear();
            // Hidden messages have height 0 in the indexes, which would
            // keep some of them from being laid out again.
            for view in self.views.values_mut() {
                view.index.forget_heights();
            }
        }
    }

    /// Uses new "Visible badges" settings, laying messages out again if
    /// they changed.
    pub fn set_badge_options(&mut self, options: BadgeOptions) {
        if options != self.badge_options {
            self.badge_options = options;
            self.splits.clear();
        }
    }

    /// `ChannelView::canReplyToMessages`: not in reply thread or search
    /// popups, nor in `/whispers`, `/mentions` and other special channels.
    fn can_reply(&self, channel: &Channel) -> bool {
        !self.thread_view
            && self.search.is_none()
            && (self.multi.is_some() || !channel.is_special())
    }

    /// `ChannelView::scrollToMessageId`: scrolls `split` to the message
    /// and flashes it. Whether the split's channel has it is for the
    /// caller to know (`Channel::find_message`). One that is only on disk
    /// is found by its number.
    pub fn scroll_to_message(&mut self, split: u64, id: &str, seq: Option<u64>) {
        let view = self.views.entry(split).or_default();
        view.jump = Some((id.to_owned(), seq, 4));
        view.flash = Some((id.to_owned(), None));
    }

    /// Uses new moderation buttons, laying messages out again if they
    /// changed.
    pub fn set_moderation_actions(&mut self, actions: Vec<ModerationAction>) {
        if *self.moderation_actions != *actions {
            self.moderation_actions = actions.into();
            self.splits.clear();
        }
    }

    /// Uses our new login (the broadcaster also gets buttons on mods'
    /// messages), laying messages out again if it changed.
    pub fn set_my_login(&mut self, login: Option<&str>) {
        if self.my_login.as_deref() != login {
            self.my_login = login.map(str::to_owned);
            self.splits.clear();
        }
    }

    /// There are moderation buttons to show.
    pub fn has_moderation_actions(&self) -> bool {
        !self.moderation_actions.is_empty()
    }

    pub fn set_theme(&mut self, theme: &Theme) {
        self.colors = Colors::from_theme(theme);
        self.splits.clear();
    }

    /// An overlay window's view: the theme's `overlayMessages` colors
    /// (`MessageColors::applyTheme` with `isOverlay`) and no scrollbar
    /// (`setHideThumb`, `setHideHighlights`).
    pub fn overlay(theme: &Theme) -> Self {
        let mut view = Self {
            overlay: true,
            ..Self::default()
        };
        view.set_overlay_theme(theme);
        view
    }

    /// Uses a new theme's overlay colors.
    pub fn set_overlay_theme(&mut self, theme: &Theme) {
        let rgba = theme_color;
        let o = &theme.overlay_messages;
        let colors = Colors {
            text: rgba(o.text_colors.regular),
            system: rgba(o.text_colors.system),
            link: rgba(o.text_colors.link),
            disabled: rgba(o.disabled),
            background: rgba(o.backgrounds.regular),
            alternate: rgba(o.backgrounds.alternate),
            separator: rgba(theme.splits.message_seperator),
            selection: rgba(o.selection),
            accent: rgba(theme.accent),
            flash_start: theme.messages.highlight_animation_start,
            flash_end: theme.messages.highlight_animation_end,
        };
        if colors != self.colors {
            self.colors = colors;
            self.splits.clear();
        }
    }

    /// Takes the settings another view draws with (fonts, badges, reply,
    /// header and hidden-message options), laying messages out again only
    /// if they changed.
    pub fn follow(&mut self, main: &ChatView) {
        if self.fonts != main.fonts {
            self.fonts = main.fonts.clone();
            self.splits.clear();
        }
        self.set_reply_options(main.replies);
        self.set_header_options(main.headers);
        self.set_timestamp_options(&main.timestamps);
        self.set_element_options(&main.elements);
        self.set_hidden_messages(main.hidden);
        self.set_badge_options(main.badge_options);
        self.set_my_login(main.my_login.as_deref());
        self.fade_history = main.fade_history;
        self.paint = main.paint;
        if (self.color_usernames, self.bold_usernames)
            != (main.color_usernames, main.bold_usernames)
        {
            self.color_usernames = main.color_usernames;
            self.bold_usernames = main.bold_usernames;
            self.splits.clear();
        }
    }

    /// Forgets the layouts of splits that were closed.
    pub fn retain(&mut self, splits: &std::collections::HashSet<u64>) {
        self.splits.retain(|id, _| splits.contains(id));
        self.views.retain(|id, _| splits.contains(id));
        self.selections.retain(|id, _| splits.contains(id));
    }

    /// Whether a left press in `split`'s messages began a new selection
    /// since the last call (`ChannelView::selectionChanged`).
    pub fn take_new_selection(&mut self, split: u64) -> bool {
        self.selections
            .get_mut(&split)
            .is_some_and(|s| std::mem::take(&mut s.renewed))
    }

    /// Ends the selection in `split`, which shows other messages now.
    pub fn clear_selection(&mut self, split: u64) {
        self.selections.remove(&split);
    }

    /// Hides the messages a split shows now; new ones still appear
    /// (`ChannelView::clearMessages`).
    pub fn clear_messages(&mut self, split: u64) {
        let index = &mut self.views.entry(split).or_default().index;
        index.hide_before(chatterino_core::number_after_all());
        if let Some(cache) = self.splits.get_mut(&split) {
            cache.clear();
        }
    }

    /// Starts a split's view over, at the bottom: it shows another channel
    /// now.
    pub fn start_over(&mut self, split: u64) {
        self.splits.remove(&split);
        self.selections.remove(&split);
        // egui still knows how far the old one was scrolled.
        let view = SplitView {
            start_at_bottom: true,
            ..SplitView::default()
        };
        self.views.insert(split, view);
    }

    /// `ChannelView::updateLastReadMessage`: the newest message the split
    /// shows becomes its last read message.
    pub fn mark_read(&mut self, split: u64) {
        if let Some(view) = self.views.get_mut(&split) {
            let len = view.index.len();
            if len > 0 {
                view.last_read = Some(view.index.seq(len - 1));
            }
        }
    }

    /// Draws the channel and returns what the user asked for by clicking.
    /// `filter` is the split's channel filters
    /// (`ChannelView::shouldIncludeMessage`) and a generation that changes
    /// whenever the filters do.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        split: u64,
        channel: &Channel,
        images: &mut ImageStore,
        badges: &Badges,
        badge_generation: u64,
        filter: Option<MessageFilter<'_>>,
    ) -> Vec<ChatAction> {
        let pausable = self.pausable;
        let now = ui.input(|i| i.time);
        if pausable {
            self.update_pauses(ui, split);
        }
        // While paused, show the channel as it was when the pause began
        // (`getMessagesSnapshot`); new messages wait.
        let paused = {
            let view = self.views.entry(split).or_default();
            let paused = pausable && view.pauses.update(now);
            if paused {
                if view.frozen.is_none() {
                    view.frozen = Some(Box::new(channel.clone()));
                }
                if let Some(end) = view.pauses.next_end() {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs_f64(
                            (end - now).max(0.0),
                        ));
                }
            } else {
                view.frozen = None;
            }
            paused
        };
        let mut actions = Vec::new();
        let can_reply = self.can_reply(channel);
        // `addMessageContextMenuItems`: search, mentions, AutoMod, reply
        // thread and user card views can go to a message in its split.
        let offers_go_to = self.search.is_some()
            || self.thread_view
            || self.card_view
            || channel.name == MENTIONS_CHANNEL
            || channel.name == AUTOMOD_CHANNEL
            || channel.name == ACTIVITY_CHANNEL;
        let is_multi = self.multi.is_some();
        let replies = self.replies;
        let menu = &mut self.menu;
        let colors = self.colors;
        let cosmetics = self.badge_options;
        let fonts = self.fonts.clone();
        let tiny = fonts.tiny.clone();
        let ui_font = fonts.ui.clone();
        let cache = self.splits.entry(split).or_default();
        let select = self.selections.entry(split).or_default();
        let view = self.views.entry(split).or_default();
        // A search in several channels shows their messages sorted by
        // time, which isn't the order of their seqs.
        view.index.key_by_position(self.search == Some(true));
        let channel: &Channel = view.frozen.as_deref().unwrap_or(channel);
        let reply_target = self.reply_target.as_deref();

        // "More messages below" was clicked: `scrollToBottom` once its
        // delay is over, sliding with `enableSmoothScrollingNewMessages`.
        let mut jump_to_bottom = false;
        if let Some(clicked) = view.go_bottom {
            let left = GO_BOTTOM_DELAY_SECS - (now - clicked);
            if left > 0.0 {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(left));
            } else {
                view.go_bottom = None;
                if self.paint.smooth_new_messages {
                    view.smooth = Some((view.last_offset, now));
                } else {
                    jump_to_bottom = true;
                }
                view.pin_bottom = Some(now);
            }
        }
        if std::mem::take(&mut view.start_at_bottom) {
            view.pin_bottom = Some(now);
        }
        // `scrollToBottom(animated)`: while sliding to the bottom the
        // offset is set every frame, and egui's sticking waits.
        let smooth_offset = view.smooth.and_then(|(from, start)| {
            let target = view.last_max;
            let t = ((now - start) / SMOOTH_SCROLL_SECS) as f32;
            (t < 1.0).then(|| from + (target - from) * out_cubic(t.max(0.0)))
        });
        let mut scroll = egui::ScrollArea::vertical();
        match smooth_offset {
            Some(offset) => {
                scroll = scroll.vertical_scroll_offset(offset);
                ui.ctx().request_repaint();
            }
            None if view.smooth.take().is_some() => {
                // Done: exactly at the bottom, so egui sticks there again.
                scroll = scroll.vertical_scroll_offset(view.last_max);
                view.pin_bottom.get_or_insert(now);
            }
            // At the bottom, egui sticks there again.
            None if jump_to_bottom => scroll = scroll.vertical_scroll_offset(view.last_max),
            // Still pinned: the content grew since last frame.
            None if view.pin_bottom.is_some() => {
                scroll = scroll.vertical_scroll_offset(view.last_max);
            }
            None => {}
        }
        // The user scrolling ends the pin.
        if view.pin_bottom.is_some() && ui.input(|i| i.smooth_scroll_delta != Vec2::ZERO) {
            view.pin_bottom = None;
        }

        let output = scroll
            .id_salt(("chat", split))
            .wheel_scroll_multiplier(vec2(1.0, self.paint.scroll_multiplier))
            .scroll_bar_visibility(if self.overlay || self.paint.hide_scrollbar {
                egui::scroll_area::ScrollBarVisibility::AlwaysHidden
            } else {
                egui::scroll_area::ScrollBarVisibility::default()
            })
            .auto_shrink(false)
            .stick_to_bottom(smooth_offset.is_none())
            // Keeping the view still while heights change moves the
            // scroll position at once.
            .animated(false)
            .show_viewport(ui, |ui, viewport| {
                let width = ui.available_width();
                let ppp = ui.ctx().pixels_per_point();
                // The marks change what's drawn.
                let marks = self.multi.map_or(0, Marks::key);
                let moderation = self.moderation_mode && !self.moderation_actions.is_empty();
                let show_timestamps = self
                    .timestamps
                    .shown_in(channel.live.status.live || self.chat_live);
                let key = (
                    (width * 4.0) as u32
                        ^ (((ppp * 100.0) as u32) << 20)
                        ^ (u32::from(moderation) << 31),
                    images
                        .generation
                        .wrapping_add(badge_generation << 32)
                        .wrapping_add(marks << 60)
                        // Going live can hide the timestamps.
                        ^ (u64::from(show_timestamps) << 63),
                );
                let mut ctx = LayoutCtx {
                    ui,
                    images,
                    badges,
                    badge_options: self.badge_options,
                    channel: &channel.name,
                    // Channel::shouldIgnoreHighlights
                    // (a multi-channel split asks its context channel).
                    ignore_highlights: self.search.is_none()
                        && self.multi.is_none()
                        && channel.is_special(),
                    // ChannelView: MessageElementFlag::ChannelName
                    show_channel_name: self.search.unwrap_or(
                        channel.name == MENTIONS_CHANNEL
                            || channel.name == AUTOMOD_CHANNEL
                            || channel.name == ACTIVITY_CHANNEL,
                    ) || self.multi.is_some_and(Marks::names),
                    marks: self.multi,
                    color_usernames: self.color_usernames,
                    bold_usernames: self.bold_usernames,
                    // ChannelView::getFlags: no RepliedMessage in reply
                    // threads or with hideReplyContext; no ReplyButton
                    // where replying isn't possible.
                    reply_context: !self.thread_view && !self.replies.hide_reply_context,
                    reply_button: self.replies.show_reply_button && can_reply,
                    headers: self.headers,
                    show_timestamps,
                    timestamp_format: &self.timestamps.format,
                    elements: &self.elements,
                    hidden: self.hidden,
                    moderation_actions: if moderation {
                        &self.moderation_actions
                    } else {
                        &[]
                    },
                    my_login: self.my_login.as_deref(),
                    colors,
                    fonts,
                    width,
                    ppp,
                    style: std::cell::Cell::new(0),
                    giant: false,
                    expand: false,
                };

                // Follow the channel, guessing heights for new messages.
                let sample = ctx.galley(
                    "The quick brown fox jumps over the lazy dog".into(),
                    colors.text,
                );
                let measure = FontMeasure {
                    line: sample.size().y,
                    char_width: sample.size().x / 43.0,
                };
                let removed = view.index.sync(channel, filter, &mut |m| {
                    message_view::estimate_height(m, width, &measure)
                });
                // Lay out what's in view, keeping it still while real
                // heights replace guesses.
                // The bottom is where it was last frame: a view that got
                // smaller since then still starts there.
                let follow = viewport.max.y >= view.memory.total - 1.0
                    || viewport.min.y >= view.last_max - 1.0;
                let expanded = &view.expanded;
                let settled = message_view::settle(
                    &mut view.index,
                    channel,
                    &mut view.memory,
                    (viewport.min.y, viewport.height()),
                    follow,
                    removed,
                    &mut |seq, msg| {
                        let redo = cache.get(&seq).is_none_or(|l| {
                            // A timeout or deletion changes how it looks.
                            l.key != key || l.state != (msg.disabled, msg.deleted)
                        });
                        if redo {
                            ctx.expand = expanded.contains(&seq);
                            cache.insert(seq, ctx.layout(msg, key));
                        }
                        cache.get(&seq).map(|l| l.height)
                    },
                );
                // Reply navigation: bring a newly picked target into view,
                // and go back to the newest messages once it's cleared if
                // the view followed them before (`setReplyNavigationTarget`).
                let mut reveal = 0.0;
                // `updateReplyNavigationScrollState`: scrolling by hand
                // while a target is picked decides again whether to go
                // back to the newest messages.
                if reply_target.is_some()
                    && view.revealing.is_none()
                    && view
                        .expected_start
                        .is_some_and(|e| (e - viewport.min.y).abs() > 0.5)
                {
                    view.return_to_latest = follow;
                }
                if reply_target != view.revealed.as_deref() {
                    match reply_target {
                        Some(id) => {
                            if view.revealed.is_none() {
                                view.return_to_latest = follow;
                            }
                            view.revealing = Some((id.to_owned(), 4));
                        }
                        None => {
                            view.revealing = None;
                            if std::mem::take(&mut view.return_to_latest) {
                                reveal = (view.index.total_height() - viewport.height()).max(0.0)
                                    - settled.start;
                            }
                        }
                    }
                    view.revealed = reply_target.map(str::to_owned);
                }
                if let Some((id, tries)) = &mut view.revealing {
                    let target = view
                        .index
                        .key_of_id(channel, id)
                        .and_then(|key| view.index.find(key));
                    let goal = target.and_then(|i| {
                        message_view::reveal_start(
                            view.index.top(i),
                            view.index.height(i),
                            settled.start,
                            viewport.height(),
                        )
                    });
                    *tries = tries.saturating_sub(1);
                    let done = goal.is_none() || *tries == 0;
                    if let Some(goal) = goal {
                        reveal = goal - settled.start;
                    }
                    if done {
                        view.revealing = None;
                    }
                }
                // "Go to message": the message at the top of the view, or
                // as far down as the view goes.
                if let Some((id, seq, tries)) = &mut view.jump {
                    let target = view
                        .index
                        .key_of_id(channel, id)
                        .or(*seq)
                        .and_then(|key| view.index.find(key));
                    if let Some(i) = target {
                        let bottom = (view.index.total_height() - viewport.height()).max(0.0);
                        reveal = view.index.top(i).min(bottom) - settled.start;
                    }
                    *tries = tries.saturating_sub(1);
                    if target.is_none() || *tries == 0 {
                        view.jump = None;
                    }
                }
                let delta = settled.shift + reveal;
                view.expected_start = Some(viewport.min.y + delta);
                if delta != 0.0 {
                    ctx.ui.scroll_with_delta_animation(
                        vec2(0.0, -delta),
                        egui::style::ScrollAnimation::none(),
                    );
                }
                let index = &view.index;
                let total = index.total_height();

                // Messages in view by seq with their tops, for finding the
                // one under the pointer.
                let mut order: Vec<(u64, f32)> = Vec::with_capacity(settled.visible.len());
                let mut top = index.top(settled.visible.start);
                for i in settled.visible.clone() {
                    order.push((index.seq(i), top));
                    top += index.height(i);
                }
                // At least as tall as the view: pressing below the last
                // message starts a selection at its end.
                let (alloc, response) = ctx.ui.allocate_exact_size(
                    vec2(width, total.max(viewport.height())),
                    Sense::click_and_drag(),
                );
                // This frame shows `settled.start` where the scroll area
                // put `viewport.min`; the scroll position catches up next
                // frame.
                let rect = alloc.translate(vec2(0.0, viewport.min.y - settled.start));
                // egui only draws the bar when the messages don't fit.
                let scrollbar =
                    !self.overlay && !self.paint.hide_scrollbar && total > viewport.height();
                select.follow(channel, index, self.fixed_rows);
                let copy =
                    handle_selection(ctx.ui, rect, &order, index, cache, select, split, scrollbar);
                let double_clicked = std::mem::take(&mut select.double_clicked);
                // `mousePressEvent`: with "Double click to open links" a
                // press pauses the chat briefly.
                if std::mem::take(&mut select.pressed)
                    && pausable
                    && link_info::options().double_click_only
                {
                    view.pauses.pause(
                        PauseReason::DoubleClick,
                        Some(now + pause::DOUBLE_CLICK_PAUSE),
                    );
                }
                if copy {
                    let text =
                        full_selection_text(select, index, channel, cache, &mut ctx, key, expanded);
                    ctx.ui.ctx().copy_text(text);
                }
                let painter = ctx.ui.painter_at(ctx.ui.clip_rect());
                painter.rect_filled(ctx.ui.clip_rect(), 0.0, colors.background);
                // Animated images wake the view when the next frame of
                // one that's on screen is due, and not before.
                let mut animation = ctx.images.animation();
                let clip = ctx.ui.clip_rect();
                let hover = response.hover_pos();
                let mut tooltip = None;
                // The message and element under the pointer.
                let mut hovered: Option<(u64, Option<&Item>)> = None;
                let mut expanded_now: Option<u64> = None;

                let fade_history = self.fade_history;
                let backgrounds = self.paint;
                let last_read = view.last_read;
                let selected = select.selection.span(select.rows, select.fixed);
                let clients = client_view();
                // Channel::shouldIgnoreHighlights, as in the layout.
                let ignore_highlights =
                    self.search.is_none() && self.multi.is_none() && channel.is_special();
                let reply_target = self.reply_target.as_deref();
                for (i, &(seq, msg_top)) in settled.visible.clone().zip(&order) {
                    let (Some(msg), Some(layout)) = (index.message(channel, i), cache.get(&seq))
                    else {
                        continue;
                    };
                    let origin = rect.min + vec2(0.0, msg_top);
                    if let Some(p) = hover
                        && p.y >= origin.y
                        && p.y < origin.y + layout.height
                    {
                        let item = layout
                            .items
                            .iter()
                            .find(|i| i.rect().translate(origin.to_vec2()).contains(p));
                        hovered = Some((seq, item));
                    }
                    let msg_rect = Rect::from_min_size(origin, vec2(width, layout.height));
                    // `updateBuffer`: the alternate background, which a
                    // highlight is blended over.
                    if backgrounds.alternate && index.ordinal(i) % 2 == 1 {
                        painter.rect_filled(msg_rect, 0.0, colors.alternate);
                    }
                    // blendColors: the highlight's alpha over the background;
                    // without one, Technorino's client detection color.
                    // A highlighted message never gets the client color, even
                    // without a highlight color of its own.
                    let client_color = || {
                        (!msg.highlighted || ignore_highlights)
                            .then(|| clients.color(msg.client))
                            .flatten()
                    };
                    if let Some(color) = layout.highlight.or_else(client_color) {
                        painter.rect_filled(msg_rect, 0.0, color);
                    }
                    if let Some((id, start)) = &mut view.flash
                        && msg.has_id(id)
                    {
                        let start = *start.get_or_insert(now);
                        painter.rect_filled(msg_rect, 0.0, colors.flash(now - start));
                    }
                    if let Some(url) = clients.icon(msg.client)
                        && let Some(img) = ctx.images.get(url)
                    {
                        // MessageLayout::paint: 16px at the right edge,
                        // left of the scrollbar padding.
                        let size = 16.0;
                        let icon = Rect::from_min_size(
                            pos2(
                                msg_rect.right() - CLIENT_ICON_PADDING - size,
                                msg_rect.center().y - size / 2.0,
                            ),
                            vec2(size, size),
                        );
                        let frame = animation.frame(img);
                        painter.image(frame.texture, icon, frame.uv, Color32::WHITE);
                    }
                    let selected = selected
                        .and_then(|span| span.range_in(i, selection::last_index(&layout.sels)));
                    for item in &layout.items {
                        match item {
                            Item::Text {
                                pos,
                                galley,
                                link,
                                paintable,
                            } => {
                                let at = origin + pos.to_vec2();
                                // Paints are known by Twitch login.
                                let paintable =
                                    *paintable && msg.platform() == platform::Platform::Twitch;
                                let paint =
                                    paintable_user(link, paintable, cosmetics).and_then(|user| {
                                        badges.paints.read().ok()?.get(&user).cloned()
                                    });
                                match paint {
                                    Some(paint) => paint::draw(
                                        &painter,
                                        at,
                                        galley,
                                        &paint,
                                        cosmetics,
                                        colors.text,
                                        (ctx.images, &mut animation),
                                    ),
                                    None => painter.galley(at, galley.clone(), colors.text),
                                }
                            }
                            Item::Curve { rect: r } => {
                                paint_reply_curve(
                                    &painter,
                                    r.translate(origin.to_vec2()),
                                    colors.system,
                                );
                            }
                            Item::Image {
                                rect: r,
                                layers,
                                tooltip: tip,
                                dim,
                                background,
                                ..
                            } => {
                                let r = r.translate(origin.to_vec2());
                                let _ = dim;
                                if let Some(bg) = background {
                                    painter.rect_filled(r, 0.0, *bg);
                                }
                                let tint = Color32::WHITE;
                                // Layers are centered on each other (LayeredEmoteElement).
                                for (url, size) in layers {
                                    if let Some(img) = ctx.images.get(url) {
                                        let at = Rect::from_center_size(r.center(), *size);
                                        let frame = if clip.intersects(at) {
                                            animation.frame(img)
                                        } else {
                                            animation.frame_unseen(img)
                                        };
                                        painter.image(frame.texture, at, frame.uv, tint);
                                    }
                                }
                                if hover.is_some_and(|p| r.contains(p)) && !tip.is_empty() {
                                    tooltip = Some(tip);
                                }
                            }
                            Item::Button {
                                rect: r,
                                image,
                                lines: text,
                                ..
                            } => {
                                let r = r.translate(origin.to_vec2());
                                let loaded = image.as_deref().and_then(|url| ctx.images.get(url));
                                if let Some(img) = loaded {
                                    let frame = animation.frame(img);
                                    painter.image(frame.texture, r, frame.uv, Color32::WHITE);
                                } else if image.is_none() {
                                    paint_text_icon(&painter, r, text, &tiny, colors.system);
                                }
                            }
                        }
                    }
                    if let Some((from, to)) = selected {
                        for r in layout.selection_rects(from, to) {
                            painter.rect_filled(
                                r.translate(origin.to_vec2()),
                                0.0,
                                colors.selection,
                            );
                        }
                    }
                    // MessageLayout::paint: disabled messages and faded
                    // history are covered with the theme's
                    // `messages.disabled` color.
                    if layout.state.0 || (msg.history && fade_history) {
                        painter.rect_filled(
                            Rect::from_min_size(origin, vec2(width, layout.height)),
                            0.0,
                            colors.disabled,
                        );
                    }
                    // `MessageLayout::paint`: the separation line on top.
                    if backgrounds.separate {
                        painter.rect_filled(
                            Rect::from_min_size(origin, vec2(width, 1.0)),
                            0.0,
                            colors.separator,
                        );
                    }
                    // `MessageLayout::paint`: the last read message line.
                    if let Some((color, dotted)) = backgrounds.last_read_line
                        && last_read == Some(seq)
                    {
                        let y = origin.y + layout.height - 1.0;
                        if dotted {
                            // `Qt::VerPattern`: one pixel in eight.
                            let mut x = origin.x;
                            while x < origin.x + width {
                                painter.rect_filled(
                                    Rect::from_min_size(pos2(x, y), vec2(1.0, 1.0)),
                                    0.0,
                                    color,
                                );
                                x += 8.0;
                            }
                        } else {
                            painter.rect_filled(
                                Rect::from_min_size(pos2(origin.x, y), vec2(width, 1.0)),
                                0.0,
                                color,
                            );
                        }
                    }
                    // Outline the reply target (`ChannelView::paintEvent`).
                    if reply_target.is_some_and(|id| msg.has_id(id)) {
                        painter.rect_stroke(
                            Rect::from_min_size(origin, vec2(width, layout.height)).shrink(1.0),
                            0.0,
                            egui::Stroke::new(2.0, colors.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                // The flash ends after its time, or when the jump ended
                // without drawing the message.
                if let Some((_, start)) = view.flash {
                    let going = match start {
                        Some(start) => now - start < FLASH_SECS,
                        None => view.jump.is_some(),
                    };
                    if going {
                        ctx.ui.ctx().request_repaint();
                    } else {
                        view.flash = None;
                    }
                }
                // Drawn directly rather than with egui's tooltips, which
                // wait for the pointer and content to stop moving, and chat
                // keeps scrolling.
                if paused {
                    paint_paused(&painter, ctx.ui.clip_rect().min);
                }
                let tip_options = link_info::options();
                if let (Some(tip), Some(pointer)) = (tooltip, hover) {
                    let shift_only = ctx.ui.input(|i| i.modifiers == egui::Modifiers::SHIFT);
                    let tip = emote_tooltip(tip, tip_options, shift_only);
                    let style = TipStyle {
                        scale: tip_options.scale,
                        grid: tip.len() > 2,
                        ..TipStyle::EMOTE
                    };
                    show_tooltip(
                        ctx.ui.ctx(),
                        ctx.images,
                        &mut animation,
                        pointer,
                        &tip,
                        style,
                    );
                }

                let link = hovered.and_then(|(_, i)| match i {
                    Some(Item::Text { link, .. }) => link.clone(),
                    Some(Item::Button { link, .. }) => Some(link.clone()),
                    Some(Item::Image { link, .. }) => link.clone(),
                    _ => None,
                });
                if link.is_some() {
                    ctx.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if let (Some(ElementLink::Url(url)), Some(pointer)) = (&link, hover)
                    && let Some(info) = link_info::lookup(url)
                    // An empty tooltip hides it.
                    && !info.tooltip.is_empty()
                {
                    let style = TipStyle {
                        fit: Some(tip_options.thumbnail_size as f32),
                        wrap: true,
                        ..TipStyle::EMOTE
                    };
                    let tip = link_tooltip(&info, tip_options);
                    show_tooltip(
                        ctx.ui.ctx(),
                        ctx.images,
                        &mut animation,
                        pointer,
                        &tip,
                        style,
                    );
                }
                animation.schedule(ctx.ui.ctx());
                // ChannelView::inferChannel: in a multi-channel split, the
                // channel the hovered message is from. `None` when the
                // message is gone: another chat of the split won't do.
                let source_channel = || {
                    if !is_multi {
                        return Some(channel.name.clone());
                    }
                    let msg = hovered.and_then(|(seq, _)| index.message_by_key(channel, seq))?;
                    let source = own_channel(&msg).filter(|c| !c.starts_with('/'));
                    Some(source.unwrap_or(&channel.name).to_owned())
                };
                // `linksDoubleClickOnly`: clicks don't open links, double
                // clicks do (`mouseDoubleClickEvent`).
                let open_link = if tip_options.double_click_only {
                    double_clicked
                } else {
                    response.clicked() || response.middle_clicked()
                };
                // `handleMouseClick`: a click on a collapsed message opens
                // it instead.
                let expand = response
                    .clicked()
                    .then_some(hovered)
                    .flatten()
                    .map(|(seq, _)| seq)
                    .filter(|seq| cache.get(seq).is_some_and(|l| l.collapsed));
                if let Some(seq) = expand {
                    expanded_now = Some(seq);
                } else if open_link {
                    match link {
                        Some(ElementLink::Url(url)) => {
                            // `openLinksIncognito`.
                            chatterino_session::incognito::open_link(&link_info::open_url(&url));
                        }
                        Some(ElementLink::UserInfo(user) | ElementLink::UserWhisper(user)) => {
                            // Someone on another site is only known in
                            // their own chat, also in mentions and searches.
                            let site = hovered
                                .and_then(|(seq, _)| index.message_by_key(channel, seq))
                                .filter(|msg| msg.platform() != Platform::Twitch)
                                .and_then(|msg| own_channel(&msg).map(str::to_owned));
                            actions.extend(
                                site.or_else(source_channel)
                                    .map(|channel| ChatAction::OpenUserCard { user, channel }),
                            );
                        }
                        Some(ElementLink::AutoMod { allow, id }) => {
                            actions.extend(source_channel().map(|channel| ChatAction::AutoMod {
                                allow,
                                id,
                                channel,
                            }));
                        }
                        Some(ElementLink::ViewThread(root_id)) => {
                            actions.push(ChatAction::ViewThread { root_id });
                        }
                        Some(ElementLink::CopyToClipboard(text)) => {
                            ctx.ui.ctx().copy_text(text);
                        }
                        Some(ElementLink::JumpToChannel(name)) => {
                            actions.push(ChatAction::JumpToChannel(name));
                        }
                        // `Link::JumpToMessage`: this view's split, or the
                        // split a search or popup belongs to.
                        Some(ElementLink::JumpToMessage(message_id)) => {
                            actions.push(ChatAction::GoToMessage {
                                message_id,
                                seq: None,
                            });
                        }
                        // The chat may have moved since the button was
                        // pressed, and it is about whoever is under it.
                        Some(ElementLink::UserAction(_))
                            if select.pressed_on != hovered.map(|(seq, _)| seq) => {}
                        Some(ElementLink::UserAction(action)) => {
                            // Hot or on disk: buttons work on old messages too.
                            let msg =
                                hovered.and_then(|(seq, _)| index.message_by_key(channel, seq));
                            if let Some(msg) = &msg {
                                let source = own_channel(msg).unwrap_or(&channel.name);
                                actions.push(moderation_action(msg, &action, source));
                            }
                        }
                        Some(ElementLink::ReplyToMessage(id)) => {
                            let msg =
                                hovered.and_then(|(seq, _)| index.message_by_key(channel, seq));
                            if let Some(msg) = &msg {
                                let root = channel.thread_of(msg).map(|t| &*t.root);
                                if threads::reply_status(msg, root)
                                    != threads::ReplyStatus::NotReplyable
                                {
                                    actions.push(ChatAction::Reply { message_id: id });
                                }
                            }
                        }
                        None => {}
                    }
                } else if response.secondary_clicked()
                    && let Some((seq, item)) = hovered
                {
                    if let Some(ElementLink::UserInfo(user)) = link {
                        let msg = index.message_by_key(channel, seq);
                        let modifiers = ctx.ui.input(|i| i.modifiers);
                        actions.extend(username_right_click(
                            &replies,
                            can_reply,
                            msg.as_deref(),
                            user,
                            modifiers,
                        ));
                    } else if let Some(ElementLink::UserWhisper(user)) = link {
                        actions.push(ChatAction::Whisper(user));
                    } else {
                        let images = match item {
                            Some(Item::Image { menu, .. }) => menu.clone(),
                            _ => Vec::new(),
                        };
                        // `addCopyTextToString`, trimmed.
                        let element_text = match item {
                            Some(Item::Text { galley, .. }) => galley.text().trim().to_owned(),
                            Some(Item::Image { menu, .. }) => menu
                                .first()
                                .and_then(|m| m.name.clone())
                                .unwrap_or_default(),
                            _ => String::new(),
                        };
                        let selection = (!select.selection.is_empty()).then(|| {
                            full_selection_text(
                                select, index, channel, cache, &mut ctx, key, expanded,
                            )
                        });
                        *menu = Some(MenuTarget {
                            split,
                            seq,
                            selection,
                            link,
                            images,
                            element_text,
                            shift: ctx.ui.input(|i| i.modifiers.shift_only()),
                        });
                    }
                }
                if menu.as_ref().is_some_and(|m| m.split == split) {
                    response.context_menu(|ui| {
                        if let Some(target) = menu.as_ref()
                            && let Some(msg) = &index.message_by_key(channel, target.seq)
                            && let Some(layout) = cache.get(&target.seq)
                        {
                            let reply = can_reply.then(|| channel.thread_of(msg).map(|t| &*t.root));
                            let copy = CopyTexts {
                                selection: target.selection.clone(),
                                message: layout.text(0, usize::MAX, CopyMode::OnlyTextAndEmotes),
                                full: layout.text(0, usize::MAX, CopyMode::EverythingButReplies),
                            };
                            // ChannelView::inferChannel: the message's own
                            // channel in mentions, AutoMod and multi splits.
                            let source = own_channel(msg).unwrap_or(&channel.name);
                            let place = MenuPlace {
                                channel: source,
                                moderate: msg.id.as_ref().is_some_and(|id| !id.text().is_empty())
                                    && has_mod_rights_in(source),
                                go_to: offers_go_to,
                                in_split: pausable,
                                activity: chatterino_session::activity::menu_entries(
                                    channel, target.seq, msg,
                                ),
                            };
                            context_menu(ui, target, msg, &copy, reply, &place, &mut actions);
                        }
                    });
                    if !response.context_menu_opened() {
                        *menu = None;
                    }
                }

                if let Some(seq) = expanded_now {
                    view.expanded.insert(seq);
                    cache.remove(&seq);
                    ui.ctx().request_repaint();
                }
                // Forget layouts that are far from the view; only their
                // heights stay.
                if cache.len() > settled.visible.len() + 2 * KEEP_AROUND_VIEW {
                    let from = settled.visible.start.saturating_sub(KEEP_AROUND_VIEW);
                    let to = (settled.visible.end + KEEP_AROUND_VIEW).min(index.len());
                    let keep: std::collections::HashSet<u64> = (from..to)
                        .map(|i| index.seq(i))
                        .chain(menu.as_ref().map(|m| m.seq))
                        .collect();
                    cache.retain(|seq, _| keep.contains(seq));
                }
            });
        // A new message while showing the bottom slides in
        // (`enableSmoothScrollingNewMessages`): this frame is drawn again
        // from where the view was.
        let max_offset = (output.content_size.y - output.inner_rect.height()).max(0.0);
        let offset = output.state.clamped_offset().y;
        let newest = view.index.len().checked_sub(1).map(|i| view.index.seq(i));
        if let Some(expected) = smooth_offset
            && (offset - expected).abs() > 1.0
        {
            // The user scrolled: stop sliding.
            view.smooth = None;
        }
        let showing_bottom = smooth_offset.is_some() || offset >= max_offset - 1.0;
        match view.at_bottom {
            Some((last_max, last_newest))
                if self.paint.smooth_new_messages
                    && newest != last_newest
                    && max_offset > last_max + 0.5
                    && view.smooth.is_none()
                    || smooth_offset.is_some()
                        && view.smooth.is_some()
                        && newest != last_newest =>
            {
                view.smooth = Some((smooth_offset.unwrap_or(last_max), now));
                ui.ctx()
                    .request_discard("smooth scrolling to a new message");
            }
            _ => {}
        }
        view.at_bottom = showing_bottom.then_some((max_offset, newest));
        if let Some(since) = view.pin_bottom {
            if smooth_offset.is_none() && offset >= max_offset - 1.0 && now - since > 0.05
                || now - since > 1.5
            {
                view.pin_bottom = None;
            } else {
                // Not there yet: the next frame aims at the new bottom.
                ui.ctx().request_repaint();
            }
        }
        view.last_max = max_offset;
        view.last_offset = offset;

        // `goToBottom_`: "More messages below" over the bottom of the view
        // while it's scrolled up; a click goes back to the newest messages.
        let scrollable = output.content_size.y > output.inner_rect.height();
        if !self.overlay && scrollable && !showing_bottom {
            let inner = output.inner_rect;
            let bar_width = if self.paint.hide_scrollbar {
                0.0
            } else {
                scrollbar_hit_width(ui.spacing())
            };
            let height = GO_BOTTOM_HEIGHT.min(inner.height());
            let rect = Rect::from_min_max(
                pos2(inner.min.x, inner.max.y - height),
                pos2(inner.max.x - bar_width, inner.max.y),
            );
            let response = ui
                .interact(
                    rect,
                    ui.scope_id().with(("go-bottom", split)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let painter = ui.painter_at(rect);
            // `background-color: rgba(0,0,0,0.66); color: #FFF;`
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(168));
            if response.hovered() {
                painter.rect_filled(rect, 0.0, Color32::from_white_alpha(20));
            }
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "More messages below",
                ui_font,
                Color32::WHITE,
            );
            if response.clicked() && view.go_bottom.is_none() {
                view.go_bottom = Some(now);
                ui.ctx().request_repaint();
            }
        }

        // `Scrollbar::paintEvent`: highlighted messages and the last read
        // message, over the bar.
        let bar_shown = !self.overlay
            && !self.paint.hide_scrollbar
            && output.content_size.y > output.inner_rect.height();
        let marker = self.paint.last_read_line.map(|(color, _)| color);
        let highlights = !self.paint.hide_scrollbar_highlights;
        if bar_shown && (highlights || marker.is_some()) {
            let ignore_highlights =
                self.search.is_none() && self.multi.is_none() && channel.is_special();
            if highlights {
                view.bar.scan(&view.index, channel, ignore_highlights);
            }
            let width = scrollbar_hit_width(ui.spacing());
            let inner = output.inner_rect;
            let rect = Rect::from_min_max(pos2(inner.max.x - width, inner.min.y), inner.max);
            let last_read = view.last_read.and_then(|seq| view.index.find(seq));
            paint_bar_marks(
                ui.painter(),
                rect,
                &view.index,
                &view.bar,
                highlights,
                marker,
                last_read,
            );
        }
        actions
    }
}

/// The highlighted messages a split's scrollbar marks.
#[derive(Default)]
struct BarMarks {
    /// What the marks were found for: the index's length and a sum of its
    /// seqs, which changes when messages come, go or are replaced.
    key: (usize, u64, bool),
    /// Positions in the index and colors.
    positions: Vec<(usize, Color32)>,
}

impl BarMarks {
    /// `ChannelView`'s `addHighlight` / `addHighlightsAtStart`: finds the
    /// highlighted messages again when the shown messages changed. Only
    /// messages in memory are looked at; ones kept on disk get no mark.
    fn scan(&mut self, index: &MessageIndex, channel: &Channel, ignore_highlights: bool) {
        let len = index.len();
        let sum = index
            .seqs()
            .fold(0u64, |sum, seq| sum.wrapping_mul(31).wrapping_add(seq));
        let key = (len, sum, ignore_highlights);
        if self.key == key {
            return;
        }
        self.key = key;
        self.positions.clear();
        if ignore_highlights {
            return;
        }
        for i in index.cold_len()..len {
            if let Some(msg) = index.message(channel, i)
                && msg.highlighted
                && let Some(color) = msg.rare.highlight_color
            {
                self.positions
                    .push((i, Color32::from_rgb(color.r, color.g, color.b)));
            }
        }
    }
}

/// `Scrollbar::paintEvent`'s highlights (a quarter of the bar's width in
/// the middle, one message tall or at least 2 px) and last message marker
/// (a line under the last read message).
fn paint_bar_marks(
    painter: &egui::Painter,
    bar: Rect,
    index: &MessageIndex,
    marks: &BarMarks,
    highlights: bool,
    marker: Option<Color32>,
    last_read: Option<usize>,
) {
    let count = index.len();
    if count == 0 {
        return;
    }
    let step = bar.height() / count as f32;
    if highlights {
        let height = step.max(2.0).ceil();
        let (x, w) = (bar.min.x + bar.width() * 3.0 / 8.0, bar.width() / 4.0);
        for &(i, color) in &marks.positions {
            let y = bar.min.y + step * i as f32;
            painter.rect_filled(
                Rect::from_min_size(pos2(x, y), vec2(w, height)),
                0.0,
                color.to_opaque(),
            );
        }
    }
    if let Some(color) = marker
        && let Some(i) = last_read
    {
        let y = (bar.min.y + step * (i + 1) as f32)
            .round()
            .min(bar.max.y - 1.0);
        painter.rect_filled(
            Rect::from_min_size(pos2(bar.min.x, y), vec2(bar.width(), 1.0)),
            0.0,
            color.to_opaque(),
        );
    }
}

/// `ChannelView::addContextMenuItems`: image, link, message, Twitch link
/// and hidden (Shift) items, in that order.
/// `reply` is `Some` (with the message's thread root, if any) where
/// replying is possible.
fn context_menu(
    ui: &mut egui::Ui,
    target: &MenuTarget,
    msg: &Message,
    copy_texts: &CopyTexts,
    reply: Option<Option<&Message>>,
    place: &MenuPlace<'_>,
    actions: &mut Vec<ChatAction>,
) {
    // addImageContextMenuItems
    if let [single] = target.images.as_slice() {
        image_menu_items(ui, single);
    } else {
        for image in &target.images {
            ui.menu_button(image.name.as_deref().unwrap_or_default(), |ui| {
                image_menu_items(ui, image);
            });
        }
    }
    if !target.images.is_empty() {
        ui.separator();
    }

    // addLinkContextMenuItems
    let url = match &target.link {
        Some(ElementLink::Url(url)) => Some(url.as_str()),
        _ => None,
    };
    if let Some(url) = url {
        if ui.button("Open link").clicked() {
            open_url(url);
            ui.close();
        }
        if chatterino_session::incognito::supported() && ui.button("Open link incognito").clicked()
        {
            chatterino_session::incognito::open_private(url);
            ui.close();
        }
        if ui.button("Copy link").clicked() {
            copy(ui, url);
        }
        ui.separator();
    }

    // addMessageContextMenuItems
    if let Some(selection) = &copy_texts.selection
        && ui.button("Copy selection").clicked()
    {
        copy(ui, selection);
    }
    if ui.button("Copy message").clicked() {
        copy(ui, &copy_texts.message);
    }
    if ui.button("Copy full message").clicked() {
        copy(ui, &copy_texts.full);
    }
    if let Some(root) = reply {
        reply_menu_items(ui, msg, root, actions);
    }
    // "Search with …" for selected text.
    if let Some(selection) = &copy_texts.selection
        && let Some((url, name)) = search_engine()
    {
        let mut label = if name.is_empty() {
            "Search".to_owned()
        } else {
            format!("Search with {name}")
        };
        if chatterino_session::incognito::search_is_private() {
            label.push_str(" in private mode");
        }
        if ui.button(label).clicked() {
            chatterino_session::incognito::open_search(&format!(
                "{url}{}",
                chatterino_session::message_menu::percent_encode(selection.trim())
            ));
            ui.close();
        }
    }
    if place.moderate {
        ui.separator();
        moderate_menu(ui, msg, place.channel, actions);
    }
    if place.go_to
        && let Some(id) = msg.id.as_ref().map(ToString::to_string)
        && ui.button("Go to message").clicked()
    {
        actions.push(ChatAction::GoToMessage {
            message_id: id,
            seq: Some(msg.seq),
        });
        ui.close();
    }
    if !place.activity.is_empty() {
        ui.separator();
        for (label, hide) in &place.activity {
            if ui.button(label).clicked() {
                actions.push(ChatAction::HideActivity(hide.clone()));
                ui.close();
            }
        }
    }

    // addTwitchLinkContextMenuItems
    if let Some(name) = url.and_then(chatterino_session::message_menu::twitch_channel_from_url) {
        ui.separator();
        if ui.button("Open in new split").clicked() {
            actions.push(ChatAction::OpenChannel {
                name: name.clone(),
                new_tab: false,
            });
            ui.close();
        }
        if ui.button("Open in new tab").clicked() {
            actions.push(ChatAction::OpenChannel {
                name: name.clone(),
                new_tab: true,
            });
            ui.close();
        }
        ui.separator();
        if ui.button("Open player in browser").clicked() {
            // FromTwitchLinkOpenChannelIn::BrowserPlayer (`openStreamUrl`)
            chatterino_session::incognito::open_stream(&format!(
                "https://player.twitch.tv/?channel={name}&parent=twitch.tv"
            ));
            ui.close();
        }
        if ui.button("Open in streamlink").clicked() {
            // FromTwitchLinkOpenChannelIn::Streamlink
            crate::streamlink::request(&name);
            ui.close();
        }
    }

    // addHiddenContextMenuItems
    if target.shift {
        if let Some(id) = msg
            .id
            .as_ref()
            .map(|id| id.text())
            .filter(|id| !id.is_empty())
            && ui.button("Copy message ID").clicked()
        {
            copy(ui, &id);
        }
        if ui.button("Copy message JSON").clicked() {
            copy(ui, &msg.to_json_string());
        }
    }

    // addCommandExecutionContextMenuItems
    let commands = menu_commands();
    if !commands.is_empty() {
        ui.separator();
        ui.menu_button("Execute command", |ui| {
            for Command { name, .. } in &commands {
                if ui.button(name).clicked() {
                    // The command, then the selection or the message text.
                    let input = copy_texts.selection.as_deref().unwrap_or(&msg.text);
                    let words = format!("{name} {input}")
                        .split(' ')
                        .map(str::to_owned)
                        .collect();
                    actions.push(ChatAction::ExecuteCommand {
                        name: name.clone(),
                        channel: place.channel.to_owned(),
                        words,
                        sender: Sender::of(msg),
                        message_id: msg.id.as_ref().map(ToString::to_string).unwrap_or_default(),
                        text: msg.text.to_string(),
                        element_text: target.element_text.clone(),
                        in_split: place.in_split,
                    });
                    ui.close();
                }
            }
        });
    }
}

/// Where a message's context menu is: the message's channel
/// (`inferChannel`) and the entries it gets there.
struct MenuPlace<'a> {
    channel: &'a str,
    /// "Moderate": the message has an id and we have mod rights.
    moderate: bool,
    /// "Go to message".
    go_to: bool,
    /// A split's view, not a popup's.
    in_split: bool,
    /// An activity feed line's "Hide …" entries.
    activity: Vec<(String, chatterino_session::activity::Hide)>,
}

/// The custom commands with "Show in message menu" ticked
/// (`showInMsgContextMenu`), kept by the app for every view.
static MENU_COMMANDS: std::sync::RwLock<Vec<Command>> = std::sync::RwLock::new(Vec::new());

pub fn set_menu_commands(commands: Vec<Command>) {
    let changed = MENU_COMMANDS.read().map_or(true, |c| *c != commands);
    if changed && let Ok(mut c) = MENU_COMMANDS.write() {
        *c = commands;
    }
}

fn menu_commands() -> Vec<Command> {
    MENU_COMMANDS.read().map(|c| c.clone()).unwrap_or_default()
}

/// `searchEngineUrl` and `searchEngineName` while `searchEnabled` is on
/// and the URL isn't empty.
static SEARCH_ENGINE: std::sync::RwLock<Option<(String, String)>> = std::sync::RwLock::new(None);

pub fn set_search_engine(engine: Option<(String, String)>) {
    let changed = SEARCH_ENGINE.read().map_or(true, |e| *e != engine);
    if changed && let Ok(mut e) = SEARCH_ENGINE.write() {
        *e = engine;
    }
}

fn search_engine() -> Option<(String, String)> {
    SEARCH_ENGINE.read().ok().and_then(|e| e.clone())
}

/// What the copy entries of the context menu copy.
struct CopyTexts {
    /// "Copy selection", shown only with a selection.
    selection: Option<String>,
    /// "Copy message" (`CopyMode::OnlyTextAndEmotes`).
    message: String,
    /// "Copy full message" (`CopyMode::EverythingButReplies`).
    full: String,
}

/// `ChannelView::getSelectedText`: the selected part of each message, one
/// per line, laying out selected messages that are out of view for it.
fn full_selection_text(
    select: &SelectState,
    index: &MessageIndex,
    channel: &Channel,
    cache: &mut HashMap<u64, Layout>,
    ctx: &mut LayoutCtx<'_>,
    key: (u32, u64),
    expanded: &HashSet<u64>,
) -> String {
    let Some(span) = select.selection.span(select.rows, select.fixed) else {
        return String::new();
    };
    let mut lines = Vec::new();
    for row in span.rows() {
        let seq = index.seq(row);
        if cache.get(&seq).is_none_or(|l| l.key != key)
            && let Some(msg) = index.message(channel, row)
        {
            ctx.expand = expanded.contains(&seq);
            cache.insert(seq, ctx.layout(&msg, key));
        }
        let Some(layout) = cache.get(&seq) else {
            continue;
        };
        if let Some((from, to)) = span.range_in(row, selection::last_index(&layout.sels)) {
            lines.push(layout.text(from, to, CopyMode::Everything));
        }
    }
    lines.join("\n")
}

/// The message under `p` (absolute), if any.
fn hit_message<'a>(
    p: Pos2,
    rect: Rect,
    order: &[(u64, f32)],
    cache: &'a HashMap<u64, Layout>,
) -> Option<HitMessage<'a>> {
    let y = p.y - rect.min.y;
    let i = order.partition_point(|(_, top)| *top <= y).checked_sub(1)?;
    let (seq, top) = order[i];
    let layout = cache.get(&seq)?;
    (y < top + layout.height).then(|| HitMessage {
        seq,
        layout,
        pos: pos2(p.x - rect.min.x, y - top),
    })
}

/// The id under which the view that last got a press is kept, so that
/// Ctrl+C copies from that view only.
fn selection_owner_id() -> egui::Id {
    egui::Id::unique("chatterino-selection-owner")
}

/// `ChannelView::mousePressEvent`, `mouseMoveEvent`, `mouseReleaseEvent`
/// and `mouseDoubleClickEvent` for selecting, and Ctrl+C
/// (`copySelectedText`). Presses and releases are taken from the input
/// events, in order, so that a quick double click within one frame still
/// counts.
#[allow(clippy::too_many_arguments)]
fn handle_selection(
    ui: &egui::Ui,
    rect: Rect,
    order: &[(u64, f32)],
    index: &MessageIndex,
    cache: &HashMap<u64, Layout>,
    state: &mut SelectState,
    split: u64,
    scrollbar: bool,
) -> bool {
    let ctx = ui.ctx().clone();
    let (buttons, down, pointer, time) = ui.input(|i| {
        let buttons: Vec<(Pos2, egui::PointerButton, bool)> = i
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::PointerButton {
                    pos,
                    button: button @ (egui::PointerButton::Primary | egui::PointerButton::Middle),
                    pressed,
                    ..
                } => Some((*pos, *button, *pressed)),
                _ => None,
            })
            .collect();
        (
            buttons,
            i.pointer.primary_down(),
            i.pointer.latest_pos(),
            i.time,
        )
    });
    let double_delay = ctx.options(|o| o.input_options.max_double_click_delay);
    let before = state.selection;
    let mut clip = ui.clip_rect();
    // The scrollbar floats over the messages' right edge; pressing it
    // drags the bar and must not start a selection (in C++ it is its own
    // widget, so `ChannelView` never sees those presses).
    if scrollbar {
        clip.max.x -= scrollbar_hit_width(ui.spacing());
    }
    // Over this view, and not under a menu or popup.
    let over_view = |p: Pos2| clip.contains(p) && ctx.layer_id_at(p) == Some(ui.layer_id());

    for (p, button, pressed) in buttons {
        if pressed && over_view(p) {
            state.pressed_on = hit_message(p, rect, order, cache).map(|hit| hit.seq);
        }
        if button == egui::PointerButton::Middle {
            continue;
        }
        if pressed {
            if over_view(p) {
                ctx.data_mut(|d| d.insert_temp(selection_owner_id(), split));
                state.renewed = true;
                press(state, p, time, double_delay, rect, order, cache);
            }
        } else {
            release(state, p, time, rect, order, cache);
        }
    }

    if down
        && (state.left_down || state.double_click)
        && let Some(p) = pointer
        && let Some(hit) = hit_message(p, rect, order, cache)
    {
        if state.left_down {
            let index = hit.layout.selection_index(hit.pos);
            state.selection.end = SelectionItem::new(hit.seq, index);
        }
        if state.double_click
            && let Some((start, end)) = hit.layout.word_at(hit.pos)
        {
            let word = Selection::new(
                SelectionItem::new(hit.seq, start),
                SelectionItem::new(hit.seq, end),
            );
            state.selection = state
                .double_click_selection
                .union(&word, |seq| index.find(seq));
        }
    }
    if state.selection != before || state.left_down || state.double_click {
        state.rows = state.selection.rows(|seq| index.find(seq));
    }

    // Ctrl+C copies the selection of the view last clicked, unless a text
    // box has text selected (`SplitInput`'s copy handling).
    let copy = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
    copy && !state.selection.is_empty()
        && ctx.data(|d| d.get_temp::<u64>(selection_owner_id())) == Some(split)
        && !text_box_has_selection(&ctx)
}

/// How far from a scroll area's right edge its (hovered, widest) scrollbar
/// takes presses.
fn scrollbar_hit_width(spacing: &egui::style::Spacing) -> f32 {
    // A floating bar senses `bar_width` from the edge (`max_bar_rect`).
    let scroll = &spacing.scroll;
    if scroll.floating {
        scroll.bar_width + scroll.bar_outer_margin
    } else {
        scroll.bar_width + scroll.bar_inner_margin + scroll.bar_outer_margin
    }
}

/// A left press: `mousePressEvent`, or `mouseDoubleClickEvent` for the
/// second press of a double click (Qt sends that one as a double click
/// only; a third press is an ordinary press again).
fn press(
    state: &mut SelectState,
    p: Pos2,
    time: f64,
    double_delay: f64,
    rect: Rect,
    order: &[(u64, f32)],
    cache: &HashMap<u64, Layout>,
) {
    let hit = hit_message(p, rect, order, cache);
    let double = !state.double_click
        && state
            .last_press_time
            .is_some_and(|t| time - t < double_delay)
        && state.last_press.distance(p) < 6.0
        && state
            .last_double_click
            .is_none_or(|(t, _)| time - t > double_delay);
    state.last_press_time = Some(time);
    if double {
        let Some(hit) = hit else {
            return;
        };
        state.double_click = true;
        state.double_clicked = true;
        state.left_down = false;
        state.last_double_click = Some((time, p));
        match hit.layout.word_at(hit.pos) {
            Some((start, end)) => {
                state.double_click_selection = Selection::new(
                    SelectionItem::new(hit.seq, start),
                    SelectionItem::new(hit.seq, end),
                );
                state.selection = state.double_click_selection;
            }
            None => {
                let index = hit.layout.selection_index(hit.pos);
                let item = SelectionItem::new(hit.seq, index);
                state.double_click_selection = Selection::new(item, item);
            }
        }
        return;
    }
    state.last_press = p;
    match hit {
        Some(hit) => {
            state.left_down = true;
            state.pressed = true;
            let item = SelectionItem::new(hit.seq, hit.layout.selection_index(hit.pos));
            state.selection = Selection::new(item, item);
        }
        // Below the messages: start at the last one's end.
        None => {
            if let Some(&(seq, _)) = order.last()
                && let Some(layout) = cache.get(&seq)
            {
                let item = SelectionItem::new(seq, selection::last_index(&layout.sels));
                state.selection = Selection::new(item, item);
            }
        }
    }
}

/// A left release: `mouseReleaseEvent`. A third click near the double
/// click and soon after it selects the whole message.
fn release(
    state: &mut SelectState,
    p: Pos2,
    time: f64,
    rect: Rect,
    order: &[(u64, f32)],
    cache: &HashMap<u64, Layout>,
) {
    if state.double_click {
        state.double_click = false;
        // Not a triple click after all.
        if state
            .last_double_click
            .is_some_and(|(_, at)| at.distance(p) > 10.0)
        {
            state.last_double_click = None;
        }
    } else if state.left_down {
        state.left_down = false;
        let triple = state
            .last_double_click
            .is_some_and(|(t, at)| time - t < TRIPLE_CLICK_SECS && at.distance(p) < 10.0);
        if state.last_press.distance(p) <= 15.0
            && triple
            && let Some(hit) = hit_message(p, rect, order, cache)
        {
            // selectWholeMessage
            let sels = &hit.layout.sels;
            state.selection = Selection::new(
                SelectionItem::new(hit.seq, selection::first_message_index(sels)),
                SelectionItem::new(hit.seq, selection::last_index(sels)),
            );
            state.last_double_click = None;
        }
    }
}

/// Whether the focused widget is a text box with text selected.
fn text_box_has_selection(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused())
        .and_then(|id| egui::text_edit::TextEditState::load(ctx, id))
        .and_then(|state| state.cursor.char_range())
        .is_some_and(|range| !range.is_empty())
}

/// The reply entries of `addMessageContextMenuItems`, by
/// `Message::isReplyable`.
/// The channels where we're a moderator or the broadcaster
/// (`Channel::hasModRights`), kept by the app for every view: mentions,
/// AutoMod and search show messages from other channels.
static MOD_CHANNELS: std::sync::RwLock<Option<std::collections::HashSet<String>>> =
    std::sync::RwLock::new(None);

/// Replaces the channels with mod rights, if they changed.
pub fn set_mod_channels(channels: std::collections::HashSet<String>) {
    let changed = MOD_CHANNELS
        .read()
        .map_or(true, |c| c.as_ref() != Some(&channels));
    if changed && let Ok(mut c) = MOD_CHANNELS.write() {
        *c = Some(channels);
    }
}

fn has_mod_rights_in(channel: &str) -> bool {
    MOD_CHANNELS.read().is_ok_and(|c| {
        c.as_ref()
            .is_some_and(|c| c.contains(&Channel::normalize_name(channel)))
    })
}

/// The "Moderate" submenu's entries (`addMessageContextMenuItems`): a
/// label and the command it runs with the message's `{msg.id}`; the
/// "Pin" submenu's durations and "Unpin" follow.
use chatterino_session::message_menu::{MODERATE_ITEMS, PIN_ITEMS, UNPIN_ITEM, has_pins};

/// The chat `msg` is from, when it says.
fn own_channel(msg: &Message) -> Option<&str> {
    Some(msg.channel.trim_start_matches('#')).filter(|c| !c.is_empty())
}

/// Runs `action` on `msg` in the chat `channel`.
fn moderation_action(msg: &Message, action: &str, channel: &str) -> ChatAction {
    ChatAction::ModerationAction {
        action: action.to_owned(),
        channel: channel.to_owned(),
        sender: Sender::of(msg),
        message_id: msg.id.as_ref().map(ToString::to_string).unwrap_or_default(),
        text: msg.text.to_string(),
    }
}

/// "Moderate": delete, pin for a while, unpin, as moderation actions
/// run in the message's channel.
fn moderate_menu(ui: &mut egui::Ui, msg: &Message, channel: &str, actions: &mut Vec<ChatAction>) {
    let run = |command: &str, actions: &mut Vec<ChatAction>| {
        actions.push(moderation_action(msg, command, channel));
    };
    ui.menu_button("Moderate", |ui| {
        for (label, command) in MODERATE_ITEMS {
            if ui.button(*label).clicked() {
                run(command, actions);
                ui.close();
            }
        }
        if !has_pins(channel) {
            return;
        }
        ui.menu_button("Pin", |ui| {
            for (label, command) in PIN_ITEMS {
                if ui.button(*label).clicked() {
                    run(command, actions);
                    ui.close();
                }
            }
        });
        if ui.button(UNPIN_ITEM.0).clicked() {
            run(UNPIN_ITEM.1, actions);
            ui.close();
        }
    });
}

fn reply_menu_items(
    ui: &mut egui::Ui,
    msg: &Message,
    root: Option<&Message>,
    actions: &mut Vec<ChatAction>,
) {
    let status = threads::reply_status(msg, root);
    if ui
        .add_enabled(status.can_reply(), egui::Button::new("Reply to message"))
        .clicked()
        && let Some(id) = &msg.id
    {
        actions.push(ChatAction::Reply {
            message_id: id.to_string(),
        });
        ui.close();
    }
    if status.has_thread()
        && let Some(root) = root
    {
        let enabled = status != threads::ReplyStatus::NotReplyableDueToThread;
        if ui
            .add_enabled(enabled, egui::Button::new("Reply to original thread"))
            .clicked()
            && let Some(id) = &root.id
        {
            actions.push(ChatAction::Reply {
                message_id: id.to_string(),
            });
            ui.close();
        }
    }
    if let Some(root_id) = msg.reply.as_ref().and_then(|r| r.thread.clone())
        && root.is_some()
        && ui.button("View thread").clicked()
    {
        actions.push(ChatAction::ViewThread { root_id });
        ui.close();
    }
}

/// The name in the line `msg` whose link is `user`, where that is an ID.
fn name_in(msg: &Message, user: &str) -> Option<String> {
    let header = msg.rare.header.as_ref().map(|header| &*header.words);
    let words = msg.words.iter().chain(header.unwrap_or_default());
    let mut names = words.filter_map(|word| match word {
        Word::Mention(m) if m.user.as_deref() == Some(user) => Some(m.name_to_mention()),
        _ => None,
    });
    names.next().map(str::to_owned)
}

/// Right click on a username (`ChannelView::handleMouseClick`): on the
/// message's own sender it does what `usernameRightClickBehavior` says, or
/// `usernameRightClickBehaviorWithModifier` while exactly the chosen
/// modifier is held; elsewhere it mentions.
fn username_right_click(
    options: &ReplyViewOptions,
    can_reply: bool,
    msg: Option<&Message>,
    user: String,
    modifiers: egui::Modifiers,
) -> Option<ChatAction> {
    // On other sites the link has the user's ID (`Message::card_user`,
    // `Mention::card_user`).
    let by_id = msg.filter(|m| m.sender_id_name().as_deref() == Some(&*user));
    let user = match by_id {
        Some(m) => m.name_to_mention().to_owned(),
        None => msg.and_then(|m| name_in(m, &user)).unwrap_or(user),
    };
    let own = by_id.or(msg).filter(|m| {
        by_id.is_some()
            || m.sender
                .login
                .as_deref()
                .is_some_and(|login| login.eq_ignore_ascii_case(&user))
    });
    let behavior = match own {
        Some(own) if can_reply && threads::site_has_replies(own) => {
            if options.right_click_modifier == KeyboardModifier::None {
                return None;
            }
            if only_modifier_held(options.right_click_modifier, modifiers) {
                options.right_click_with_modifier
            } else {
                options.right_click
            }
        }
        _ => UsernameRightClickBehavior::Mention,
    };
    match behavior {
        UsernameRightClickBehavior::Mention => Some(ChatAction::Mention(user)),
        UsernameRightClickBehavior::Reply => Some(ChatAction::Reply {
            message_id: own?.id.clone()?.to_string(),
        }),
        UsernameRightClickBehavior::Ignore => None,
    }
}

/// `ReplyCurveLayoutElement::paint`: a line rising from the bottom that
/// bends right toward the reply's context.
/// `TextIconLayoutElement::paint`: one centered line, or two lines
/// starting at the left, in the tiny font and the system color.
fn paint_text_icon(
    painter: &egui::Painter,
    rect: Rect,
    (line1, line2): &(String, String),
    font: &FontId,
    color: Color32,
) {
    if line2.is_empty() {
        painter.text(
            pos2(rect.center().x, rect.top()),
            egui::Align2::CENTER_TOP,
            line1,
            font.clone(),
            color,
        );
    } else {
        // Qt draws text at its baseline: the first line ends half way
        // down, the second at the bottom.
        painter.text(
            pos2(rect.left(), rect.center().y),
            egui::Align2::LEFT_BOTTOM,
            line1,
            font.clone(),
            color,
        );
        painter.text(
            rect.left_bottom(),
            egui::Align2::LEFT_BOTTOM,
            line2,
            font.clone(),
            color,
        );
    }
}

fn paint_reply_curve(painter: &egui::Painter, rect: Rect, color: Color32) {
    // Width 18, pen 1.5, corner radius 6 and margin 2, as in the C++.
    let (radius, margin) = (6.0, 2.0);
    let left = rect.left() + margin + 4.0;
    let mid = rect.center().y;
    let bottom = rect.bottom() + margin;
    let mut points = vec![pos2(left, bottom), pos2(left, mid + radius)];
    for i in 1..=6 {
        let a = std::f32::consts::FRAC_PI_2 * i as f32 / 6.0;
        points.push(pos2(
            left + radius - radius * a.cos(),
            mid + radius - radius * a.sin(),
        ));
    }
    points.push(pos2(rect.right() - margin, mid));
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.5, color)));
}

/// `addEmoteContextMenuItems`: "Open" and "Copy" submenus with each image
/// size and the emote's page.
fn image_menu_items(ui: &mut egui::Ui, image: &ImageMenu) {
    for (title, open) in [("Open", true), ("Copy", false)] {
        ui.menu_button(title, |ui| {
            for (i, url) in image.urls.iter().enumerate() {
                if ui.button(format!("{}x link", 1 << i)).clicked() {
                    if open {
                        open_url(url);
                        ui.close();
                    } else {
                        copy(ui, url);
                    }
                }
            }
            if let Some(page) = &image.home_page {
                ui.separator();
                let label = format!("{title} {} link", image.kind);
                if ui.button(label).clicked() {
                    if open {
                        open_url(page);
                        ui.close();
                    } else {
                        copy(ui, page);
                    }
                }
            }
        });
    }
}

fn copy(ui: &mut egui::Ui, text: &str) {
    ui.ctx().copy_text(text.to_owned());
    ui.close();
}

fn open_url(url: &str) {
    if let Err(err) = webbrowser::open(url) {
        tracing::warn!("could not open {url}: {err}");
    }
}

struct LayoutCtx<'a> {
    ui: &'a mut egui::Ui,
    images: &'a mut ImageStore,
    badges: &'a Badges,
    badge_options: BadgeOptions,
    channel: &'a str,
    ignore_highlights: bool,
    show_channel_name: bool,
    /// `MessageElementFlag::PlatformBadgeAlways`: the Twitch badge where
    /// the channel name would go.
    marks: Option<Marks>,
    /// `colorUsernames` and `boldUsernames`, for mentions.
    color_usernames: bool,
    bold_usernames: bool,
    /// `MessageElementFlag::RepliedMessage` and `ReplyButton`.
    reply_context: bool,
    reply_button: bool,
    headers: HeaderOptions,
    /// `MessageElementFlag::Timestamp` (`showTimestamps`, unless hidden
    /// while live) and the `timestampFormat` every timestamp uses.
    show_timestamps: bool,
    timestamp_format: &'a str,
    elements: &'a ElementOptions,
    hidden: HiddenMessages,
    /// The buttons to put in front of messages; empty outside moderation
    /// mode.
    moderation_actions: &'a [ModerationAction],
    my_login: Option<&'a str>,
    colors: Colors,
    fonts: ChatFonts,
    width: f32,
    ppp: f32,
    /// Technorino's markdown style for the text being laid out
    /// ([`chatterino_core::markdown`] flags), 0 for none.
    style: std::cell::Cell<u8>,
    /// The word being laid out is a gigantified emote.
    giant: bool,
    /// The message being laid out was clicked open
    /// (`MessageLayoutFlag::Expanded`).
    expand: bool,
}

/// One element waiting for its line to finish.
struct Pending {
    x: f32,
    size: Vec2,
    compact: bool,
    item: Item,
}

struct Lines {
    max_width: f32,
    x: f32,
    y: f32,
    space: f32,
    line: Vec<Pending>,
    items: Vec<Item>,
    /// Per item, in the same order: what selecting it copies.
    sels: Vec<Sel>,
    /// Per item, the line it is on.
    item_lines: Vec<usize>,
    /// Top and bottom of each line.
    line_spans: Vec<(f32, f32)>,
    /// What the elements added next are, for the copy modes.
    part: Part,
    /// The word id of the next element (`MessageLayoutElement::wordId`).
    word: u32,
    /// Keep `word` for the next element: the pieces of a split word.
    same_word: bool,
    /// The line's last element is an emote image followed by a space
    /// (`shouldRemoveSpaceBetweenEmotes`).
    emote_spaced: bool,
    /// `MessageFlag::Collapsed` with `collpseMessagesMinLines`: the most
    /// lines to show, and the green "..." that ends the last one.
    collapse: Option<(usize, Arc<Galley>)>,
    /// The collapsed message has all its lines; more elements are dropped.
    full: bool,
    /// Elements were dropped, so the "..." is shown.
    truncated: bool,
    /// Where the last finished line's elements end.
    last_end_x: f32,
    /// The last line's room for the "..." is taken.
    reserved: bool,
}

impl Lines {
    /// `MessageLayoutContainer::endLayout`: once the collapsed message's
    /// last line is full, the "..." goes at its end.
    fn truncate(&mut self) {
        if self.truncated {
            return;
        }
        self.truncated = true;
        let (Some((_, dots)), Some(&(_, bottom))) = (&self.collapse, self.line_spans.last()) else {
            return;
        };
        let pos = pos2(MARGIN_X + self.last_end_x, bottom - dots.size().y);
        self.items.push(Item::Text {
            pos,
            galley: dots.clone(),
            link: None,
            paintable: false,
        });
        self.sels.push(Sel {
            copy: String::new(),
            image: true,
            trailing_space: false,
            part: Part::Meta,
            word: self.word,
        });
        self.item_lines.push(self.line_spans.len() - 1);
    }

    /// Adds an element; `copy` is its copy text, and `image` makes it count
    /// as one selection index.
    fn add(
        &mut self,
        size: Vec2,
        compact: bool,
        trailing_space: bool,
        item: Item,
        (copy, image): (String, bool),
    ) {
        self.emote_spaced = false;
        if self.x > 0.0 && self.x + size.x > self.max_width {
            self.break_line();
        }
        if self.full {
            self.truncate();
            return;
        }
        self.sels.push(Sel {
            copy,
            image,
            trailing_space,
            part: self.part,
            word: self.word,
        });
        if !self.same_word {
            self.word += 1;
        }
        self.line.push(Pending {
            x: self.x,
            size,
            compact,
            item,
        });
        self.x += size.x;
        if trailing_space {
            self.x += self.space;
        }
    }

    /// `MessageLayoutContainer::breakLine`: bottom-align the line.
    fn break_line(&mut self) {
        if self.full {
            return;
        }
        self.emote_spaced = false;
        if !self.line.is_empty() {
            self.last_end_x = self.x;
        }
        let height = self
            .line
            .iter()
            .map(|p| {
                p.size.y
                    - if p.compact {
                        COMPACT_EMOTES_OFFSET
                    } else {
                        0.0
                    }
            })
            .fold(0.0, f32::max);
        if !self.line.is_empty() {
            self.item_lines
                .extend(std::iter::repeat_n(self.line_spans.len(), self.line.len()));
            self.line_spans.push((self.y, self.y + height));
        }
        for p in self.line.drain(..) {
            let extra = if p.compact {
                COMPACT_EMOTES_OFFSET / 2.0
            } else {
                0.0
            };
            let pos = pos2(MARGIN_X + p.x, self.y + height - p.size.y + extra);
            self.items.push(match p.item {
                Item::Text {
                    galley,
                    link,
                    paintable,
                    ..
                } => Item::Text {
                    pos,
                    galley,
                    link,
                    paintable,
                },
                Item::Curve { .. } => Item::Curve {
                    rect: Rect::from_min_size(pos, p.size),
                },
                Item::Image {
                    layers,
                    tooltip,
                    dim,
                    background,
                    menu,
                    link,
                    ..
                } => Item::Image {
                    rect: Rect::from_min_size(pos, p.size),
                    layers,
                    tooltip,
                    dim,
                    background,
                    menu,
                    link,
                },
                Item::Button {
                    image, lines, link, ..
                } => Item::Button {
                    rect: Rect::from_min_size(pos, p.size),
                    image,
                    lines,
                    link,
                },
            });
        }
        self.x = 0.0;
        self.y += height;
        // `MessageLayoutContainer::breakLine`: room for the "..." on the
        // last line of a collapsed message, and nothing after it.
        if let Some((max_lines, dots)) = &self.collapse {
            let done = self.line_spans.len();
            if done + 1 == *max_lines && !self.reserved {
                self.reserved = true;
                self.max_width -= dots.size().x;
            }
            if done >= *max_lines {
                self.full = true;
            }
        }
    }
}

impl LayoutCtx<'_> {
    /// Mentions, buttons, line breaks, `#channel` and inner timestamps.
    fn special_word(&self, lines: &mut Lines, word: &Word) {
        match word {
            // MentionElement::addToContainer
            Word::Mention(m) => {
                let color = match m.color {
                    Some(c) if self.color_usernames => rgb(c),
                    _ if m.text_fallback => self.colors.text,
                    _ => self.colors.system,
                };
                let font = if self.bold_usernames {
                    self.fonts.bold.clone()
                } else {
                    self.fonts.medium.clone()
                };
                let link = Some(ElementLink::UserInfo(m.card_user().to_owned()));
                self.text_with_link(lines, &m.text, color, m.trailing_space, link, &font);
            }
            Word::Button(b) => {
                let link = match &b.action {
                    WordAction::AutoModAllow(id) => ElementLink::AutoMod {
                        allow: true,
                        id: id.clone(),
                    },
                    WordAction::AutoModDeny(id) => ElementLink::AutoMod {
                        allow: false,
                        id: id.clone(),
                    },
                    // Link-colored text (`MessageColor::Link`), not bold.
                    WordAction::CopyToClipboard(text) => {
                        let link = Some(ElementLink::CopyToClipboard(text.clone()));
                        let font = self.fonts.medium.clone();
                        self.text_with_link(lines, &b.text, self.colors.link, true, link, &font);
                        return;
                    }
                    WordAction::Url(url) => {
                        let link = Some(ElementLink::Url(url.clone()));
                        let font = self.fonts.medium.clone();
                        self.text_with_link(lines, &b.text, self.colors.link, true, link, &font);
                        return;
                    }
                    // `MessageColor::Text`, like the words around it.
                    WordAction::JumpToMessage(id) => {
                        let link = Some(ElementLink::JumpToMessage(id.clone()));
                        let font = self.fonts.medium.clone();
                        self.text_with_link(lines, &b.text, self.colors.text, true, link, &font);
                        return;
                    }
                };
                let bold = self.fonts.bold.clone();
                self.text_with_link(lines, &b.text, rgb(b.color), true, Some(link), &bold);
            }
            Word::LineBreak => lines.break_line(),
            // Only where several channels meet (`MessageElementFlag::ChannelName`).
            Word::ChannelName(name) => {
                if self.show_channel_name {
                    self.text(lines, &format!("#{name}"), self.colors.system, true);
                }
            }
            Word::Timestamp(time) => {
                if self.show_timestamps {
                    let font = self.fonts.timestamp.clone();
                    let text = format_timestamp(*time, self.timestamp_format);
                    self.text_with_link(lines, &text, self.colors.system, true, None, &font);
                }
                // AutoMod and suspicious user lines: the buttons act on
                // the user named next (`eventsub/MessageBuilder.cpp`).
                let part = std::mem::replace(&mut lines.part, Part::Meta);
                self.moderation_buttons(lines);
                lines.part = part;
            }
            Word::Text(_)
            | Word::Span { .. }
            | Word::Link(_)
            | Word::LinkSpan { .. }
            | Word::ChannelLink { .. }
            | Word::Styled { .. }
            | Word::Emote { .. }
            | Word::Cheer(_)
            | Word::TwitchGif(_) => {}
        }
    }

    /// `MessageBuilder::parseThread`: the curve, "Replying to", the
    /// parent's name and its text cut to one line, then a line break.
    fn reply_context_line(&self, lines: &mut Lines, msg: &Message, reply: &Reply) {
        let colors = self.colors;
        let small = self.fonts.small.clone();
        let height = self.galley_in("Ag".into(), colors.text, &small).size().y;
        lines.part = Part::Replied;
        lines.add(
            vec2(18.0, height),
            false,
            false,
            Item::Curve {
                rect: Rect::NOTHING,
            },
            (String::new(), true),
        );
        let view = reply.thread.clone().map(ElementLink::ViewThread);
        self.text_with_link(
            lines,
            "Replying to",
            colors.system,
            true,
            view.clone(),
            &small,
        );
        if !reply.name.is_empty() {
            let name = self.elements.names.replied_to(msg, reply);
            let name = format!("@{name}{}", if reply.is_action { "" } else { ":" });
            let color = reply.color.map_or(colors.text, rgb);
            let link = Some(ElementLink::UserInfo(reply.login.clone()));
            self.text_with_link(lines, &name, color, true, link, &small);
        }
        let color = match reply.color {
            Some(c) if reply.is_action => rgb(c),
            _ => colors.text,
        };
        // SingleLineTextElement: elided to what is left of the line.
        let remaining = (lines.max_width - lines.x).max(10.0);
        let mut job = egui::text::LayoutJob::single_section(
            reply.text.clone(),
            egui::TextFormat::simple(small, color),
        );
        job.wrap = egui::text::TextWrapping {
            max_width: remaining,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = self.ui.painter().layout_job(job);
        let copy = galley.text().to_owned();
        lines.add(
            galley.size(),
            false,
            false,
            text_item(galley, view),
            (copy, false),
        );
        lines.break_line();
        lines.part = Part::Body;
    }

    fn galley(&self, text: String, color: Color32) -> Arc<Galley> {
        self.galley_in(text, color, &self.fonts.medium)
    }

    fn galley_in(&self, text: String, color: Color32, font: &FontId) -> Arc<Galley> {
        use chatterino_core::markdown::{BOLD, CODE, ITALIC, STRIKE};
        let style = self.style.get();
        if style == 0 {
            return self.ui.painter().layout_no_wrap(text, font.clone(), color);
        }
        let font_id = if style & CODE != 0 {
            FontId::monospace(font.size)
        } else if style & BOLD != 0 {
            self.fonts.bold.clone()
        } else {
            font.clone()
        };
        let format = egui::TextFormat {
            font_id,
            color,
            italics: style & ITALIC != 0,
            strikethrough: if style & STRIKE != 0 {
                egui::Stroke::new(1.0, color)
            } else {
                egui::Stroke::NONE
            },
            background: if style & CODE != 0 {
                // Follows the text color, so it shows on light themes too.
                color.gamma_multiply(0.12)
            } else {
                Color32::TRANSPARENT
            },
            ..Default::default()
        };
        let job = egui::text::LayoutJob::single_section(text, format);
        self.ui.painter().layout_job(job)
    }

    /// Plain words in a markdown style (Technorino's `markdownParsing`).
    fn styled(&self, lines: &mut Lines, word: &Word, text: &str, color: Color32) {
        let Word::Styled { style, .. } = word else {
            return;
        };
        self.style.set(*style);
        // Punctuation after the closing marker follows without a space.
        let last_space = style & chatterino_core::markdown::NO_SPACE == 0;
        let mut words = word.plain_words(text).peekable();
        while let Some(text) = words.next() {
            self.text(lines, text, color, words.peek().is_some() || last_space);
        }
        self.style.set(0);
    }

    fn text(&self, lines: &mut Lines, text: &str, color: Color32, trailing_space: bool) {
        let font = self.fonts.medium.clone();
        self.text_with_link(lines, text, color, trailing_space, None, &font);
    }

    fn text_with_link(
        &self,
        lines: &mut Lines,
        text: &str,
        color: Color32,
        trailing_space: bool,
        link: Option<ElementLink>,
        font: &FontId,
    ) {
        let paintable = color != self.colors.system
            && matches!(
                link,
                Some(ElementLink::UserInfo(_) | ElementLink::UserWhisper(_))
            );
        let text_item = |galley, link| {
            let mut item = text_item(galley, link);
            if let Item::Text { paintable: p, .. } = &mut item {
                *p = paintable;
            }
            item
        };
        let galley = self.galley_in(text.to_owned(), color, font);
        if galley.size().x <= lines.max_width {
            lines.add(
                galley.size(),
                false,
                trailing_space,
                text_item(galley, link),
                (text.to_owned(), false),
            );
            return;
        }
        // The pieces stay one word for double clicks.
        lines.same_word = true;
        // A word wider than the line is split by characters.
        let mut chunk = String::new();
        for ch in text.chars() {
            chunk.push(ch);
            let width = self.galley_in(chunk.clone(), color, font).size().x;
            if width > lines.max_width - lines.x && chunk.chars().count() > 1 {
                chunk.pop();
                let piece = std::mem::take(&mut chunk);
                let galley = self.galley_in(piece.clone(), color, font);
                let item = text_item(galley.clone(), link.clone());
                lines.add(galley.size(), false, false, item, (piece, false));
                lines.break_line();
                chunk.push(ch);
            }
        }
        let galley = self.galley_in(chunk.clone(), color, font);
        lines.same_word = false;
        lines.add(
            galley.size(),
            false,
            trailing_space,
            text_item(galley, link),
            (chunk, false),
        );
    }

    /// The URL to draw and the size it takes up: the loaded image's size
    /// times its scale, or the expected size until it loads.
    fn image(&mut self, set: &ImageSet) -> Option<(String, Vec2)> {
        // An image that can't be shown (say, an animation too big to
        // keep in memory at this size) gives way to a smaller one.
        let image = set.best_usable(self.ppp, |url| self.images.failed(url))?;
        let size = match self.images.get(&image.url) {
            Some(loaded) => Vec2::from(set.drawn_size(image, loaded.size.map(|px| px as f32))),
            None => vec2(set.size[0], set.size[1]),
        };
        Some((image.url.clone(), size))
    }

    /// An emote and the zero-width emotes on top of it
    /// (`EmoteElement`, `LayeredEmoteElement`).
    fn emote_word(
        &mut self,
        lines: &mut Lines,
        emote: &Arc<Emote>,
        layers: &[Arc<Emote>],
        trailing_space: bool,
        color: Color32,
        dim: bool,
    ) {
        let mut drawn = Vec::new();
        let mut size = Vec2::ZERO;
        // The emote gets a large image and its full description;
        // zero-width layers a small image and their name.
        let large = tooltip_image(&emote.images);
        let mut tooltip = vec![(large, emote.tooltip.clone())];
        if let Some((url, s)) = self.emote_image(&emote.images) {
            size = size.max(s);
            drawn.push((url, s));
        }
        // Only the gigantified emote itself, not what is stacked on it.
        self.giant = false;
        for layer in layers {
            if let Some((url, s)) = self.emote_image(&layer.images) {
                size = size.max(s);
                drawn.push((url, s));
            }
            let small = layer.images.best_for(1.0).map(|i| (i.url.clone(), 1.0));
            tooltip.push((small, layer.name.clone()));
        }
        if drawn.is_empty() {
            // `EmoteText`: the names.
            let last = layers.len();
            self.text(lines, &emote.name, color, last > 0 || trailing_space);
            for (n, layer) in layers.iter().enumerate() {
                self.text(lines, &layer.name, color, n + 1 < last || trailing_space);
            }
            return;
        }
        // A layered emote gets a submenu per distinct emote.
        let menu = if layers.is_empty() {
            vec![ImageMenu::emote(None, emote)]
        } else {
            let mut menu: Vec<ImageMenu> = Vec::new();
            for e in std::iter::once(emote).chain(layers) {
                let item = ImageMenu::emote(Some(e.name.clone()), e);
                if !menu.contains(&item) {
                    menu.push(item);
                }
            }
            menu
        };
        let item = Item::Image {
            rect: Rect::NOTHING,
            link: None,
            layers: drawn,
            tooltip,
            dim,
            background: None,
            menu,
        };
        // LayeredEmoteElement::getCleanCopyString: the names.
        let mut copy = emote.name.clone();
        for layer in layers {
            copy.push(' ');
            copy.push_str(&layer.name);
        }
        // `removeSpacesBetweenEmotes`: hug the emote image before, if this
        // one fits on the line with the space (`EmoteImage` only, not
        // emoji).
        let emoji = emote.provider == chatterino_providers::Provider::Emoji;
        if self.elements.remove_emote_spaces
            && !emoji
            && lines.emote_spaced
            && lines.x > 0.0
            && lines.x + size.x <= lines.max_width
        {
            lines.x -= lines.space;
        }
        lines.add(size, true, trailing_space, item, (copy, true));
        lines.emote_spaced = trailing_space && !emoji;
    }

    /// `addTwitchGif`: the GIF on a line of its own, scaled by
    /// `twitchGifScale` and shrunk to fit (`TwitchGifElement`), or a link
    /// to it without `showTwitchGifs`.
    fn twitch_gif(&mut self, lines: &mut Lines, id: &str, original: &str) {
        let url = chatterino_core::words::twitch_gif_link(id);
        if !self.elements.twitch_gifs {
            let font = self.fonts.medium.clone();
            let link = Some(ElementLink::Url(url));
            self.text_with_link(lines, original, self.colors.link, true, link, &font);
            return;
        }
        let set = chatterino_core::words::twitch_gif_images(id);
        let scale = self.elements.twitch_gif_scale;
        let Some(image) = set.best_usable(self.ppp * scale, |url| self.images.failed(url)) else {
            return;
        };
        let mut size = match self.images.get(&image.url) {
            Some(loaded) => Vec2::from(set.drawn_size(image, loaded.size.map(|px| px as f32))),
            None => vec2(set.size[0], set.size[1]),
        } * scale;
        lines.break_line();
        if size.x > lines.max_width && size.x > 0.0 {
            size *= lines.max_width / size.x;
        }
        let item = Item::Image {
            rect: Rect::NOTHING,
            link: Some(ElementLink::Url(url)),
            layers: vec![(image.url.clone(), size)],
            tooltip: vec![(None, original.to_owned())],
            dim: false,
            background: None,
            menu: Vec::new(),
        };
        lines.add(size, true, true, item, (original.to_owned(), true));
    }

    /// `EmoteElement::addToContainer`: an emote's image for the scale
    /// times `emoteScale`, sized by it; `None` without emote images.
    fn emote_image(&mut self, set: &ImageSet) -> Option<(String, Vec2)> {
        if !self.elements.emote_images {
            return None;
        }
        let mut scale = self.elements.emote_scale;
        if self.giant {
            scale *= self.elements.gigantified_scale;
        }
        let image = set.best_usable(self.ppp * scale, |url| self.images.failed(url))?;
        let size = match self.images.get(&image.url) {
            Some(loaded) => Vec2::from(set.drawn_size(image, loaded.size.map(|px| px as f32))),
            None => vec2(set.size[0], set.size[1]),
        };
        Some((image.url.clone(), size * scale))
    }

    fn layout(&mut self, msg: &Message, key: (u32, u64)) -> Layout {
        let colors = self.colors;
        let space = self.galley(" ".into(), colors.text).size().x;
        let mut lines = Lines {
            max_width: (self.width - 2.0 * MARGIN_X).max(20.0),
            x: 0.0,
            y: MARGIN_Y,
            space,
            line: Vec::new(),
            items: Vec::new(),
            sels: Vec::new(),
            item_lines: Vec::new(),
            line_spans: Vec::new(),
            part: Part::Body,
            word: 0,
            same_word: false,
            emote_spaced: false,
            collapse: None,
            full: false,
            truncated: false,
            last_end_x: 0.0,
            reserved: false,
        };
        // `MessageFlag::AsciiArt`: art wraps where it does on Twitch.
        if self.elements.wrap_ascii_art
            && msg.kind == MessageKind::Chat
            && chatterino_core::ascii_art::is_ascii_art(&msg.text)
        {
            lines.max_width = lines
                .max_width
                .min(chatterino_core::ascii_art::ASCII_ART_WIDTH);
        }
        // `MessageFlag::Collapsed` (chat messages) unless expanded or in
        // moderation mode, where only disabled messages collapse.
        if self.elements.collapse_lines > 0
            // `MessageFlag::Collapsed`: PRIVMSGs and join/part lists, not
            // AutoMod lines or whispers.
            && ((msg.kind == MessageKind::Chat
                && !msg.pubsub
                && !msg.moderation_action
                && !msg.traits.automod
                && !msg.traits.received_whisper)
                || msg.traits.collapsed)
            && !self.expand
            && (self.moderation_actions.is_empty() || msg.disabled)
        {
            let max_lines = self.elements.collapse_lines as usize;
            let dots = self.galley_in(
                "...".into(),
                Color32::from_rgb(0x00, 0xd8, 0x0a),
                &self.fonts.bold.clone(),
            );
            if max_lines == 1 {
                lines.max_width -= dots.size().x;
                lines.reserved = true;
            }
            lines.collapse = Some((max_lines, dots));
        }
        // Every element skipped: the message takes no space.
        if self.hidden.hides(msg) {
            return Layout {
                key,
                state: (msg.disabled, msg.deleted),
                height: 0.0,
                collapsed: false,
                highlight: None,
                items: Vec::new(),
                sels: Vec::new(),
                item_lines: Vec::new(),
                line_spans: Vec::new(),
                space,
            };
        }
        let dim = msg.disabled;
        // Disabled messages keep their colors; an overlay dims them.
        let text_color = colors.text;

        // TextElement::addToContainer: the platform badge in place of the
        // channel name element.
        if let Some(site) = self.marks.and_then(|marks| marks.logo(msg)) {
            self.site_logo(&mut lines, site);
        }
        // MessageBuilder::appendChannelName, shown in /mentions.
        let own_channel_name = msg.words.iter().any(|w| matches!(w, Word::ChannelName(_)));
        if self.show_channel_name
            && !own_channel_name
            && !msg.channel.is_empty()
            && !msg.channel.starts_with('/')
        {
            lines.part = Part::ChannelName;
            self.text(
                &mut lines,
                &platform::tag(&msg.channel),
                colors.system,
                true,
            );
            lines.part = Part::Body;
        }
        // The sub, announcement or watch streak header and its line break.
        if let Some(header) = &msg.rare.header
            && self.headers.shows(header.kind)
        {
            self.notice_header(&mut lines, msg, header);
        }
        if self.reply_context
            && msg.kind == MessageKind::Chat
            && let Some(reply) = &msg.reply
        {
            self.reply_context_line(&mut lines, msg, reply);
        }
        // TimestampElement draws in the system color.
        let timestamp = self.fonts.timestamp.clone();
        lines.part = Part::Meta;
        if !msg.is_redemption_line() && self.show_timestamps {
            let time = format_timestamp(msg.time, self.timestamp_format);
            self.text_with_link(&mut lines, &time, colors.system, true, None, &timestamp);
        }
        lines.part = Part::Body;

        if msg.kind == MessageKind::System {
            for word in &msg.words {
                match word {
                    Word::Text(_) | Word::Span { .. } => {
                        for text in word.plain_words(&msg.text) {
                            self.text(&mut lines, text, colors.system, true);
                        }
                    }
                    Word::Link(_) | Word::LinkSpan { .. } => {
                        if let Some(link) = word.link(&msg.text) {
                            self.link(&mut lines, &link, colors.system);
                        }
                    }
                    Word::ChannelLink { .. } => self.channel_link(&mut lines, word, &msg.text),
                    Word::Styled { .. } => {
                        self.styled(&mut lines, word, &msg.text, colors.system);
                    }
                    Word::Emote { .. } => {}
                    other => self.special_word(&mut lines, other),
                }
            }
        } else {
            // Badges and the username (`MessageElementFlag::Badges`,
            // `Username`), after the moderation buttons.
            lines.part = Part::Meta;
            // Held messages get theirs on their second line instead.
            let inner_timestamp = msg.words.iter().any(|w| matches!(w, Word::Timestamp(_)));
            if !self.moderation_actions.is_empty()
                && !inner_timestamp
                && moderation_actions::has_buttons(msg, self.my_login)
            {
                self.moderation_buttons(&mut lines);
            }
            self.badges(&mut lines, msg, dim);
            let name_color = rgb(msg.name_color);
            // Usernames are `ChatMediumBold`.
            let bold = self.fonts.bold.clone();
            let user = msg.card_user();
            let shown = self.elements.names.shown(msg);
            if let Some(to) = &msg.rare.whisper_to {
                // appendUsername for a received whisper: `sender -> me:`,
                // the sender linked as Link::UserWhisper.
                let link = Some(ElementLink::UserWhisper(
                    msg.sender.display_name.to_string(),
                ));
                self.text_with_link(&mut lines, &shown, name_color, true, link, &bold);
                self.text(&mut lines, "->", colors.system, true);
                self.text_with_link(&mut lines, &format!("{to}:"), text_color, true, None, &bold);
            } else if msg.is_action {
                let link = Some(ElementLink::UserInfo(user));
                self.text_with_link(&mut lines, &shown, name_color, true, link, &bold);
            } else {
                let name = format!("{shown}:");
                let link = Some(ElementLink::UserInfo(user));
                self.text_with_link(&mut lines, &name, name_color, true, link, &bold);
            }
            lines.part = Part::Body;
            let body_color = if msg.is_action {
                name_color
            } else {
                text_color
            };
            if msg.deleted {
                self.text(&mut lines, "<message deleted>", text_color, true);
            } else {
                self.words(&mut lines, msg, body_color, dim);
            }
            // The reply button, not on whispers, announcements or subs.
            if self.reply_button
                && threads::site_has_replies(msg)
                && msg.rare.whisper_to.is_none()
                && !msg.traits.announcement
                && !msg.traits.subscription
                && let Some(id) = &msg.id
            {
                let link = match msg.reply.as_ref().and_then(|r| r.thread.clone()) {
                    Some(root) => ElementLink::ViewThread(root),
                    None => ElementLink::ReplyToMessage(id.to_string()),
                };
                let font = self.fonts.medium.clone();
                self.text_with_link(&mut lines, "↩", colors.system, false, Some(link), &font);
                // An image button in Chatterino: one index, no copy text.
                if let Some(sel) = lines.sels.last_mut() {
                    sel.copy.clear();
                    sel.image = true;
                }
            }
        }

        lines.break_line();
        Layout {
            key,
            state: (msg.disabled, msg.deleted),
            height: lines.y + MARGIN_Y,
            highlight: msg
                .rare
                .highlight_color
                .filter(|_| msg.highlighted && !self.ignore_highlights)
                .map(rgba),
            items: lines.items,
            sels: lines.sels,
            item_lines: lines.item_lines,
            line_spans: lines.line_spans,
            space,
            collapsed: lines.truncated,
        }
    }

    /// The header elements of `MessageBuilder::parseMessageTags`: an
    /// optional timestamp, the text, then a line break.
    fn notice_header(
        &mut self,
        lines: &mut Lines,
        msg: &Message,
        header: &chatterino_core::Header,
    ) {
        let colors = self.colors;
        lines.part = Part::Meta;
        let abnormal = header.kind == HeaderKind::AbnormalNonce;
        let reward = header.kind == HeaderKind::ChannelPointReward;
        // Every header timestamp needs the plain `Timestamp` flag; sub,
        // announcement and watch streak ones also need `HeaderTimestamp`
        // (`TimestampElement` adds `Timestamp`, and `exhaustiveFlags`
        // requires all of them).
        let shown = self.show_timestamps && (abnormal || reward || self.headers.timestamps);
        if shown {
            let time = format_timestamp(msg.time, self.timestamp_format);
            let timestamp = self.fonts.timestamp.clone();
            self.text_with_link(lines, &time, colors.system, true, None, &timestamp);
        }
        for (i, word) in header.words.iter().enumerate() {
            match word {
                // "Abnormal nonce:" is a system word, the nonce is text.
                Word::Text(text) if abnormal && i > 0 => {
                    self.text(lines, text, colors.text, true);
                }
                // An abnormal nonce that is a link (`builder.addLink`).
                Word::Link(_) => {
                    if let Some(link) = word.link("") {
                        self.link(lines, &link, colors.text);
                    }
                }
                Word::Text(text) if header.kind == HeaderKind::Announcement => {
                    // "Announcement" is `ChatMediumBold`.
                    let bold = self.fonts.bold.clone();
                    self.text_with_link(lines, text, colors.system, true, None, &bold);
                }
                // appendChannelPointRewardMessage: text-colored, the
                // title, cost and "bits" `ChatMediumBold`.
                // "Redeemed" is the first text word.
                Word::Text(text)
                    if reward
                        && header.words[..i]
                            .iter()
                            .all(|w| !matches!(w, Word::Text(_))) =>
                {
                    self.text(lines, text, colors.text, true);
                }
                Word::Text(text) if reward => {
                    let bold = self.fonts.bold.clone();
                    self.text_with_link(lines, text, colors.text, true, None, &bold);
                }
                // The redeemer: `ChatMediumBold`, linked to their card.
                Word::Mention(m) if reward => {
                    let bold = self.fonts.bold.clone();
                    let link = Some(ElementLink::UserInfo(m.card_user().to_owned()));
                    self.text_with_link(lines, &m.text, colors.text, true, link, &bold);
                }
                Word::Emote { emote, .. } if reward => self.header_image(lines, emote),
                Word::Text(text) => self.text(lines, text, colors.system, true),
                other => self.special_word(lines, other),
            }
        }
        // A redemption without a chat message is just its header.
        if !msg.is_redemption_line() {
            lines.break_line();
        }
        lines.part = Part::Body;
    }

    /// The reward's image (`ScalingImageElement`) or a celebration's
    /// emote in a redemption header.
    fn header_image(&mut self, lines: &mut Lines, emote: &Emote) {
        let Some((url, size)) = self.image(&emote.images) else {
            self.text(lines, &emote.name, self.colors.text, true);
            return;
        };
        // The reward image has no tooltip or menu; an emote does.
        let (tooltip, menu) = if emote.tooltip.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            let large = tooltip_image(&emote.images);
            (
                vec![(large, emote.tooltip.clone())],
                vec![ImageMenu::emote(None, emote)],
            )
        };
        let item = Item::Image {
            rect: Rect::NOTHING,
            link: None,
            layers: vec![(url, size)],
            tooltip,
            dim: false,
            background: None,
            menu,
        };
        lines.add(size, true, true, item, (emote.name.clone(), true));
    }

    fn badges(&mut self, lines: &mut Lines, msg: &Message, dim: bool) {
        let opts = self.badge_options;
        // `BadgeSharedChannel`: the shared chat source comes first.
        for b in &msg.rare.external_badges {
            if b.source == BadgeSource::SharedChat {
                self.external_badge(lines, b, dim);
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
                self.external_badge(lines, b, dim);
                continue;
            }
            // A multi-channel split's messages use their own channel's
            // badges.
            let channel = match msg.channel.trim_start_matches('#') {
                from if self.channel.starts_with('/')
                    && !from.is_empty()
                    && !from.starts_with('/') =>
                {
                    from
                }
                _ => self.channel,
            };
            let Some(image) = self.badges.get(channel, &badge.name, &badge.version) else {
                continue;
            };
            let image = image.clone();
            let Some((url, size)) = self.image(&image.images) else {
                continue;
            };
            let large = tooltip_image(&image.images);
            let item = Item::Image {
                rect: Rect::NOTHING,
                link: None,
                layers: vec![(url, size)],
                tooltip: vec![(
                    large,
                    chatterino_session::badge_tooltip(&image.title, badge, msg),
                )],
                dim,
                background: None,
                menu: vec![ImageMenu::new(None, "badge", &image.images, None)],
            };
            // BadgeElement copies nothing.
            lines.add(size, false, true, item, (String::new(), true));
        }
        // appendChatterinoBadges, appendFfzBadges, appendBttvBadges,
        // appendSeventvBadges.
        for b in &msg.rare.external_badges {
            if opts.shows_external(b.source) {
                self.external_badge(lines, b, dim);
            }
        }
    }

    /// `TwitchModerationElement::addToContainer`: a 16×16 button per
    /// moderation action.
    fn moderation_buttons(&self, lines: &mut Lines) {
        let size = vec2(16.0, 16.0);
        for action in self.moderation_actions {
            let image = action.image().map(|image| match image {
                ActionImage::Url(url) => url.to_owned(),
                ActionImage::Ban => images::BUTTON_BAN.to_owned(),
                ActionImage::TrashCan => images::BUTTON_TRASH_CAN.to_owned(),
            });
            let item = Item::Button {
                rect: Rect::NOTHING,
                image,
                lines: Box::new((action.line1.clone(), action.line2.clone())),
                link: ElementLink::UserAction(action.action.clone()),
            };
            lines.add(size, false, true, item, (String::new(), true));
        }
    }

    /// `getTwitchBadge`: a site's logo, for multi-channel splits.
    fn site_logo(&mut self, lines: &mut Lines, site: Platform) {
        let set = site.logo_image();
        let Some((url, size)) = self.image(&set) else {
            return;
        };
        let item = Item::Image {
            rect: Rect::NOTHING,
            link: None,
            layers: vec![(url, size)],
            tooltip: vec![(None, site.name().to_owned())],
            dim: false,
            background: None,
            menu: Vec::new(),
        };
        lines.add(size, false, true, item, (String::new(), true));
    }

    /// `BadgeElement` (and `FfzBadgeElement`, `ModBadgeElement` with their
    /// background) for a third-party badge.
    fn external_badge(&mut self, lines: &mut Lines, badge: &ExternalBadge, dim: bool) {
        let images = match &badge.static_images {
            Some(still) if !self.badge_options.animate_seventv => still,
            _ => &badge.images,
        };
        let Some((url, size)) = self.image(images) else {
            return;
        };
        let large = tooltip_image(images);
        let item = Item::Image {
            rect: Rect::NOTHING,
            link: None,
            layers: vec![(url, size)],
            tooltip: vec![(large, badge.tooltip.clone())],
            dim,
            background: badge
                .background
                .map(|[r, g, b, a]| Color32::from_rgba_unmultiplied(r, g, b, a)),
            menu: vec![ImageMenu::new(None, "badge", images, None)],
        };
        lines.add(size, false, true, item, (String::new(), true));
    }

    /// `MessageBuilder::addLink`: the prefix and suffix are plain text
    /// touching the link.
    fn link(&self, lines: &mut Lines, link: &chatterino_core::links::Link, color: Color32) {
        if !link.prefix.is_empty() {
            self.text(lines, &link.prefix, color, false);
        }
        // MessageBuilder resolves links as it builds the message.
        let _ = link_info::lookup(&link.url);
        let url = Some(ElementLink::Url(link.url.clone()));
        let text = if self.elements.lowercase_links {
            &link.lowercase
        } else {
            &link.original
        };
        self.text_with_link(
            lines,
            text,
            self.colors.link,
            link.suffix.is_empty(),
            url,
            &self.fonts.medium.clone(),
        );
        if !link.suffix.is_empty() {
            self.text(lines, &link.suffix, color, true);
        }
    }

    /// `#name` in the link color, opening the channel
    /// (`MessageBuilder::addWordFromUserMessage` with `channelLinks`).
    fn channel_link(&self, lines: &mut Lines, word: &Word, text: &str) {
        if let Some((text, name)) = word.channel_link(text) {
            let link = Some(ElementLink::JumpToChannel(name));
            let font = self.fonts.medium.clone();
            self.text_with_link(lines, text, self.colors.link, true, link, &font);
        }
    }

    fn words(&mut self, lines: &mut Lines, msg: &Message, color: Color32, dim: bool) {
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
            match word {
                Word::Text(_) | Word::Span { .. } => {
                    for text in word.plain_words(&msg.text) {
                        self.text(lines, text, color, true);
                    }
                }
                Word::Link(_) | Word::LinkSpan { .. } => {
                    if let Some(link) = word.link(&msg.text) {
                        self.link(lines, &link, color);
                    }
                }
                Word::ChannelLink { .. } => self.channel_link(lines, word, &msg.text),
                Word::Styled { .. } => self.styled(lines, word, &msg.text, color),
                Word::Mention { .. }
                | Word::Button { .. }
                | Word::LineBreak
                | Word::ChannelName(_)
                | Word::Timestamp(_) => self.special_word(lines, word),
                // BitsStatic or BitsAnimated, then the BitsAmount text.
                Word::Cheer(cheer) => {
                    let emote = if self.badge_options.animate_emotes {
                        &cheer.tier.animated
                    } else {
                        &cheer.tier.still
                    };
                    let large = tooltip_image(&emote.images);
                    let amount = cheer.amount.to_string();
                    // An `EmoteElement`: scaled, or text without images.
                    if !self.elements.emote_images {
                        self.text(lines, &cheer.tier.prefix, color, false);
                    } else if let Some((url, size)) = self.emote_image(&emote.images) {
                        let item = Item::Image {
                            rect: Rect::NOTHING,
                            link: None,
                            layers: vec![(url, size)],
                            tooltip: vec![(large, emote.tooltip.clone())],
                            dim,
                            background: None,
                            menu: vec![ImageMenu::emote(None, emote)],
                        };
                        let copy = format!("{}{amount}", cheer.tier.prefix);
                        lines.add(size, true, true, item, (copy, true));
                    }
                    let color = cheer
                        .tier
                        .color
                        .map_or(color, |[r, g, b]| Color32::from_rgb(r, g, b));
                    self.text(lines, &amount, color, true);
                }
                Word::TwitchGif(gif) => {
                    let original = msg.text.get(gif.start as usize..gif.end as usize);
                    self.twitch_gif(lines, &gif.id, original.unwrap_or(""));
                }
                Word::Emote {
                    emote,
                    layers,
                    trailing_space,
                } => {
                    if self.elements.zero_width || layers.is_empty() {
                        let layers = layers.iter().as_slice();
                        self.emote_word(lines, emote, layers, *trailing_space, color, dim);
                    } else {
                        // `MessageBuilder`: without `enableZeroWidthEmotes`
                        // zero-width emotes are ordinary emotes.
                        let all: Vec<&Arc<Emote>> = std::iter::once(emote).chain(layers).collect();
                        let last = all.len() - 1;
                        for (n, e) in all.into_iter().enumerate() {
                            let space = n < last || *trailing_space;
                            self.emote_word(lines, e, &[], space, color, dim);
                        }
                    }
                }
            }
        }
        self.giant = false;
    }
}

/// Whether `modifier` and no other is held (Qt compares
/// `KeyboardModifiers` for equality). `None` never counts as held.
fn only_modifier_held(modifier: KeyboardModifier, m: egui::Modifiers) -> bool {
    exactly_held(modifier, m, || windows_key_down(m))
}

/// [`only_modifier_held`] with the Windows key's state from `meta`, asked
/// only when it matters.
fn exactly_held(modifier: KeyboardModifier, m: egui::Modifiers, meta: impl Fn() -> bool) -> bool {
    match modifier {
        KeyboardModifier::None => false,
        KeyboardModifier::Shift => m.shift && !m.ctrl && !m.alt && !meta(),
        KeyboardModifier::Control => m.ctrl && !m.shift && !m.alt && !meta(),
        KeyboardModifier::Alt => m.alt && !m.shift && !m.ctrl && !meta(),
        KeyboardModifier::Meta => !m.shift && !m.ctrl && !m.alt && meta(),
    }
}

/// `Qt::MetaModifier`: the Windows key. egui reports it only on macOS (as
/// Cmd), so on Windows it is read from the OS.
#[cfg(windows)]
fn windows_key_down(_: egui::Modifiers) -> bool {
    use device_query::{DeviceQuery, DeviceState, Keycode};
    DeviceState::new()
        .get_keys()
        .iter()
        .any(|k| matches!(k, Keycode::LMeta | Keycode::RMeta))
}

#[cfg(not(windows))]
fn windows_key_down(m: egui::Modifiers) -> bool {
    m.mac_cmd
}

/// `ChannelView::paintEvent`'s "Paused" sign in the top left corner.
fn paint_paused(painter: &egui::Painter, at: Pos2) {
    let size = 20.0;
    let color = Color32::from_rgb(180, 180, 180);
    let y = size / 4.0;
    let x = 5.0;
    let font = FontId::proportional(size);
    let galley = painter.layout_no_wrap("Paused".to_owned(), font, color);
    let text_x = x * 3.0 + 10.0;
    painter.rect_filled(
        Rect::from_min_size(at, vec2(x + text_x + galley.size().x, size / 2.0 + size)),
        0.0,
        Color32::from_black_alpha(200),
    );
    for bar_x in [x, x * 3.0] {
        painter.rect_filled(
            Rect::from_min_size(at + vec2(bar_x, y), vec2(size / 4.0, size)),
            0.0,
            color,
        );
    }
    let text_y = y + (size - galley.size().y) / 2.0;
    painter.galley(at + vec2(text_x, text_y), galley, color);
}

/// How `TooltipWidget` lays out and sizes its entries.
#[derive(Clone, Copy)]
struct TipStyle {
    /// `getTooltipScale`: multiplies the images' sizes.
    scale: f32,
    /// A box every image fits into (link thumbnails).
    fit: Option<f32>,
    /// `TooltipStyle::Grid`: the first entry on top, the rest in columns.
    grid: bool,
    wrap: bool,
}

impl TipStyle {
    const EMOTE: Self = Self {
        scale: 1.0,
        fit: None,
        grid: false,
        wrap: false,
    };
}

/// `TOOLTIP_EMOTE_ENTRIES_LIMIT` and `GRID_NUM_COLS`.
const TOOLTIP_ENTRIES_LIMIT: usize = 7;
const TOOLTIP_GRID_COLS: usize = 3;

/// `TooltipWidget`: each entry's image at its own pixel size, with its text
/// centered below.
fn show_tooltip(
    ctx: &egui::Context,
    images: &mut ImageStore,
    animation: &mut Animation,
    pointer: Pos2,
    tooltip: &Tooltip,
    style: TipStyle,
) {
    let ppp = ctx.pixels_per_point();
    let mut entry =
        |ui: &mut egui::Ui, images: &mut ImageStore, url: &Option<(String, f32)>, text: &str| {
            ui.vertical_centered(|ui| {
                let image = url
                    .as_ref()
                    .and_then(|(u, zoom)| Some((images.get(u)?, *zoom)));
                if let Some((img, zoom)) = image {
                    let mut size =
                        vec2(img.size[0] as f32, img.size[1] as f32) / ppp * style.scale * zoom;
                    if let Some(fit) = style.fit {
                        size *= fit / size.x.max(size.y).max(1.0);
                    }
                    ui.add(animation.frame(img).image(size));
                }
                for line in text.lines() {
                    if style.wrap {
                        ui.add(egui::Label::new(line).wrap());
                    } else {
                        ui.label(line);
                    }
                }
            });
        };
    egui::Area::new(egui::Id::unique("chat-tooltip"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .fixed_pos(pointer + vec2(16.0, 16.0))
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(320.0);
                if style.grid && tooltip.len() > 1 {
                    let (first, rest) = tooltip.split_first().expect("not empty");
                    entry(ui, images, &first.0, &first.1);
                    egui::Grid::new("chat-tooltip-grid").show(ui, |ui| {
                        for (i, (url, text)) in rest.iter().enumerate() {
                            entry(ui, images, url, text);
                            if (i + 1) % TOOLTIP_GRID_COLS == 0 {
                                ui.end_row();
                            }
                        }
                    });
                } else {
                    for (url, text) in tooltip {
                        entry(ui, images, url, text);
                    }
                }
            });
        });
}

/// What hovering an emote or badge shows, with the "Show emote & badge
/// thumbnail" and size settings and the layered emote limit applied.
fn emote_tooltip(tip: &Tooltip, options: link_info::TooltipOptions, shift_only: bool) -> Tooltip {
    let thumbnails = options.show_thumbnail(shift_only);
    let mut out: Tooltip = tip
        .iter()
        .take(if tip.len() > TOOLTIP_ENTRIES_LIMIT {
            TOOLTIP_ENTRIES_LIMIT - 1
        } else {
            tip.len()
        })
        .map(|(url, text)| (url.clone().filter(|_| thumbnails), text.clone()))
        .collect();
    if tip.len() > TOOLTIP_ENTRIES_LIMIT {
        out.push((None, "...".to_owned()));
    }
    out
}

/// `ChannelView::setLinkInfoTooltip`.
fn link_tooltip(info: &link_info::LinkInfo, options: link_info::TooltipOptions) -> Tooltip {
    // Streamer mode shows no thumbnails (C++ shows its streamer mode icon).
    let thumbnail = info
        .thumbnail
        .clone()
        .filter(|_| options.thumbnail_size > 0 && !options.hide_thumbnails)
        .map(|url| (url, 1.0));
    vec![(thumbnail, info.tooltip.clone())]
}

fn text_item(galley: Arc<Galley>, link: Option<ElementLink>) -> Item {
    Item::Text {
        pos: Pos2::ZERO,
        galley,
        link,
        paintable: false,
    }
}

/// The login whose 7TV paint colors this text, if it is a username and
/// paints are on.
fn paintable_user(
    link: &Option<ElementLink>,
    paintable: bool,
    options: BadgeOptions,
) -> Option<String> {
    if !paintable || !options.paints {
        return None;
    }
    match link {
        Some(ElementLink::UserInfo(name) | ElementLink::UserWhisper(name)) => {
            Some(name.to_lowercase())
        }
        _ => None,
    }
}

/// Drawing 7TV name paints (`Paint::getPixmap`). egui can't fill text
/// with a brush, so each glyph is cut into cells, each colored with the
/// paint at its center, the way Qt's brush colors pixels: as small as a
/// screen pixel for narrow stripes, bigger for smooth gradients
/// ([`Paint::cell_size`]). Coloring only a glyph's corners smeared narrow
/// stripes into a garbled mix. Drop shadows are copies of
/// the text in the shadow color.
mod paint {
    use std::sync::Arc;

    use chatterino_providers::paints::{Paint, PaintKind, overlay};
    use eframe::egui::{
        Color32, Galley, Painter, Pos2, Rect, epaint::RectShape, epaint::Vertex, pos2, vec2,
    };

    use super::BadgeOptions;
    use crate::images::{Animation, ImageStore};

    /// The most cells per glyph side, for very large text.
    const MAX_CELLS: usize = 48;

    pub(super) fn draw(
        painter: &Painter,
        at: Pos2,
        galley: &Arc<Galley>,
        paint: &Paint,
        options: BadgeOptions,
        text_color: Color32,
        (images, animation): (&mut ImageStore, &mut Animation),
    ) {
        let user = galley
            .job
            .sections
            .first()
            .map_or(text_color, |s| s.format.color);
        let user_rgb = [user.r(), user.g(), user.b()];
        // The colon after a name keeps the text color.
        let colon_x = galley
            .rows
            .last()
            .filter(|_| galley.text().ends_with(':'))
            .and_then(|row| row.glyphs.last().map(|g| row.pos.x + g.pos.x))
            .unwrap_or(f32::INFINITY);
        let (w, h) = (colon_x.min(galley.size().x), galley.size().y);
        let samples = match &paint.kind {
            PaintKind::Url { url } => match images.get_sampled(url) {
                Some(image) => image.samples(animation),
                // Plain until the image loads.
                None => return painter.galley(at, galley.clone(), text_color),
            },
            _ => None,
        };
        let color_at = |x: f32, y: f32| -> [u8; 3] {
            if let Some(samples) = samples {
                return overlay(user_rgb, samples.at(x / w.max(1.0), y / h.max(1.0)));
            }
            paint.color_at(x, y, w, h, user_rgb).unwrap_or(user_rgb)
        };
        let cell = paint.cell_size(w, h, 1.0 / painter.pixels_per_point());
        let mut painted: Galley = (**galley).clone();
        let (mut vertices, mut indices) = (0, 0);
        for placed in &mut painted.rows {
            let offset = placed.pos.to_vec2();
            let row = Arc::make_mut(&mut placed.row);
            let old = std::mem::take(&mut row.visuals.mesh);
            let range = row.visuals.glyph_vertex_range.clone();
            let mesh = &mut row.visuals.mesh;
            // Backgrounds come before the glyphs and lines after them;
            // both are kept, the lines moved past the new glyph vertices.
            mesh.vertices
                .extend_from_slice(&old.vertices[..range.start]);
            mesh.indices.extend(
                old.indices
                    .iter()
                    .copied()
                    .filter(|&i| (i as usize) < range.start),
            );
            for glyph in &mut row.glyphs {
                let first = glyph.first_vertex as usize;
                glyph.first_vertex = mesh.vertices.len() as u32;
                if glyph.uv_rect.is_nothing() || first + 4 > range.end {
                    continue;
                }
                let quad: [Vertex; 4] = std::array::from_fn(|i| old.vertices[first + i]);
                let center = (quad[0].pos + quad[3].pos.to_vec2()) / 2.0 + offset;
                let cells = |side: f32, cell: f32| {
                    ((side.abs() / cell).ceil() as usize).clamp(1, MAX_CELLS)
                };
                // Color glyphs (emoji) keep their own colors, the colon
                // the text color.
                let (nx, ny) = if glyph.is_color || center.x >= colon_x {
                    (1, 1)
                } else {
                    (
                        cells(quad[3].pos.x - quad[0].pos.x, cell[0]),
                        cells(quad[3].pos.y - quad[0].pos.y, cell[1]),
                    )
                };
                // Bilinear across the quad, which italics skew.
                let lerp = |fx: f32, fy: f32| -> Vertex {
                    let mix = |a: Pos2, b: Pos2, t: f32| a + (b - a) * t;
                    let top = |f: fn(&Vertex) -> Pos2| mix(f(&quad[0]), f(&quad[1]), fx);
                    let bottom = |f: fn(&Vertex) -> Pos2| mix(f(&quad[2]), f(&quad[3]), fx);
                    Vertex {
                        pos: mix(top(|v| v.pos), bottom(|v| v.pos), fy),
                        uv: mix(top(|v| v.uv), bottom(|v| v.uv), fy),
                        color: quad[0].color,
                    }
                };
                for cy in 0..ny {
                    for cx in 0..nx {
                        let (x0, x1) = (cx as f32 / nx as f32, (cx + 1) as f32 / nx as f32);
                        let (y0, y1) = (cy as f32 / ny as f32, (cy + 1) as f32 / ny as f32);
                        let mid = lerp((x0 + x1) / 2.0, (y0 + y1) / 2.0).pos + offset;
                        let color = if glyph.is_color {
                            quad[0].color
                        } else if mid.x >= colon_x {
                            text_color
                        } else {
                            let [r, g, b] = color_at(mid.x, mid.y);
                            Color32::from_rgba_unmultiplied(r, g, b, quad[0].color.a())
                        };
                        let base = mesh.vertices.len() as u32;
                        for (fx, fy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
                            mesh.vertices.push(Vertex {
                                color,
                                ..lerp(fx, fy)
                            });
                        }
                        mesh.indices.extend_from_slice(&[
                            base,
                            base + 1,
                            base + 2,
                            base + 2,
                            base + 1,
                            base + 3,
                        ]);
                    }
                }
            }
            let end = mesh.vertices.len();
            let shift = end as i64 - range.end as i64;
            mesh.vertices.extend_from_slice(&old.vertices[range.end..]);
            mesh.indices.extend(
                old.indices
                    .iter()
                    .filter(|&&i| (i as usize) >= range.end)
                    .map(|&i| (i64::from(i) + shift) as u32),
            );
            row.visuals.glyph_vertex_range = range.start..end;
            vertices += row.visuals.mesh.vertices.len();
            indices += row.visuals.mesh.indices.len();
        }
        painted.num_vertices = vertices;
        painted.num_indices = indices;
        let painted = Arc::new(painted);
        if options.paint_shadows {
            // `Paint::getPixmap` draws shadows inside the name's own box,
            // and before the colon.
            let clip = Rect::from_min_size(at, vec2(w, h)).intersect(painter.clip_rect());
            let shadows = painter.with_clip_rect(clip);
            // Soft shadows blur a rectangle over each letter (not the colon).
            let em = galley
                .job
                .sections
                .first()
                .map_or(h, |s| s.format.font_id.size);
            let soft_rects: Vec<[f32; 4]> = galley
                .rows
                .iter()
                .flat_map(|placed| {
                    let origin = at + placed.pos.to_vec2();
                    let baseline = origin.y + placed.row.glyphs.first().map_or(0.0, |g| g.pos.y);
                    let letters = placed
                        .row
                        .glyphs
                        .iter()
                        .filter(|g| placed.pos.x + g.pos.x < colon_x)
                        .map(|g| {
                            let x = origin.x + g.pos.x;
                            (g.chr, x, x + g.advance_width)
                        });
                    chatterino_providers::paints::soft_shadow_rects(letters, baseline, em)
                })
                .collect();
            // Each shadow is drawn under the text and the shadows before it.
            for shadow in paint.shadows.iter().rev().filter(|s| s.is_valid()) {
                let [r, g, b, a] = shadow.color;
                // A wide blur melts the letters into a soft glow: a
                // blurred rectangle over each letter, not ghost copies of
                // the name. It fades out past the name's box (clipped to
                // it, the glow showed as a hard-edged rectangle).
                if let Some(band) = shadow.soft(options.large_paint_shadows) {
                    let alpha = (f32::from(a) * band.alpha).round() as u8;
                    let color = Color32::from_rgba_unmultiplied(r, g, b, alpha);
                    for [left, top, right, bottom] in &soft_rects {
                        let rect = Rect::from_min_max(pos2(*left, *top), pos2(*right, *bottom))
                            .translate(vec2(band.offset[0], band.offset[1]));
                        let rounding = rect.width().min(rect.height()) * 0.25;
                        painter.add(
                            RectShape::filled(rect, rounding, color)
                                .with_blur_width(band.sigma * 4.0),
                        );
                    }
                    continue;
                }
                for ([dx, dy], share) in shadow.blur_copies(options.large_paint_shadows) {
                    let alpha = (f32::from(a) * share).round() as u8;
                    if alpha == 0 {
                        continue;
                    }
                    let color = Color32::from_rgba_unmultiplied(r, g, b, alpha);
                    shadows.galley_with_override_text_color(
                        at + vec2(dx, dy),
                        galley.clone(),
                        color,
                    );
                }
            }
        }
        painter.galley(at, painted, text_color);
    }
}

/// `appendBadges`: sub badges add the months (and tier) to the tooltip.
fn rgb([r, g, b]: Rgb) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn rgba(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

/// Technorino's client detection as drawn: the background color per
/// client (`normalNonceDetection`) and the icons (`clientDetectionIcon`).
/// The same for every view, so it is set once per frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ClientView {
    /// Webchat, Android, iOS and new mobile colors, when highlights are on.
    pub colors: Option<[Color32; 4]>,
    pub icons: bool,
}

/// `MessageLayout.cpp`'s `SCROLLBAR_PADDING`, kept clear on the right of a client icon.
const CLIENT_ICON_PADDING: f32 = 20.0;

static CLIENT_VIEW: std::sync::Mutex<ClientView> = std::sync::Mutex::new(ClientView {
    colors: None,
    icons: false,
});

pub fn set_client_view(view: ClientView) {
    if let Ok(mut current) = CLIENT_VIEW.lock() {
        *current = view;
    }
}

fn client_view() -> ClientView {
    CLIENT_VIEW.lock().map(|v| *v).unwrap_or_default()
}

impl ClientView {
    fn color(&self, client: Client) -> Option<Color32> {
        let [webchat, android, ios, mobile] = self.colors?;
        match client {
            Client::Webchat => Some(webchat),
            Client::Android => Some(android),
            Client::Ios => Some(ios),
            Client::MobileNew => Some(mobile),
            Client::Unknown | Client::Abnormal => None,
        }
    }

    fn icon(&self, client: Client) -> Option<&'static str> {
        if !self.icons {
            return None;
        }
        match client {
            Client::Webchat => Some(crate::images::CLIENT_WEBCHAT),
            Client::Android => Some(crate::images::CLIENT_ANDROID),
            Client::Ios => Some(crate::images::CLIENT_IOS),
            Client::MobileNew => Some(crate::images::CLIENT_MOBILE),
            Client::Unknown | Client::Abnormal => None,
        }
    }
}

pub fn theme_color([r, g, b, a]: ThemeRgba) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

#[cfg(test)]
mod tests {

    use super::*;
    use chatterino_twitch::Badge;

    #[test]
    fn moderate_menu_runs_pin_and_delete_on_the_message() {
        use chatterino_core::commands::{Command, CommandEnv, MessageVars, exec_custom_command};
        use chatterino_session::commands::pin::{PinAction, parse_action};
        let env = CommandEnv {
            message: Some(MessageVars {
                id: "abc-123".to_owned(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let run = |action: &str| {
            exec_custom_command(
                &[],
                &Command::new("(modaction)", action),
                &env,
                &HashMap::new(),
            )
        };
        assert_eq!(run(MODERATE_ITEMS[0].1), "/delete abc-123");
        assert_eq!(run(UNPIN_ITEM.1), "/unpin abc-123");
        let durations: Vec<_> = PIN_ITEMS
            .iter()
            .map(|(_, command)| {
                let text = run(command);
                let words: Vec<String> = text.split(' ').map(str::to_owned).collect();
                match parse_action(&words) {
                    Ok(PinAction::Id { id, duration }) => {
                        assert_eq!(id, "abc-123");
                        duration
                    }
                    other => panic!("{text}: {other:?}"),
                }
            })
            .collect();
        assert_eq!(durations, [None, Some(60), Some(600), Some(1800)]);
    }

    #[test]
    fn go_to_message_flash_fades_out() {
        let colors = Colors::from_theme(&Theme::default());
        // In from the end color, brightest at a tenth, then back out.
        assert_eq!(flash_easing(0.0), 1.0);
        assert!(flash_easing(0.1).abs() < 1e-9);
        assert_eq!(flash_easing(1.0), 1.0);
        assert_eq!(colors.flash(0.1 * FLASH_SECS).a(), colors.flash_start[3]);
        assert_eq!(colors.flash(FLASH_SECS).a(), colors.flash_end[3]);
    }

    #[test]
    fn mod_rights_are_looked_up_by_lowercase_login() {
        set_mod_channels(["forsen".to_owned(), "youtube:watch/aBc_dEf-gH1".to_owned()].into());
        assert!(has_mod_rights_in("Forsen"));
        assert!(!has_mod_rights_in("pajlada"));
        assert!(has_mod_rights_in("youtube:watch/aBc_dEf-gH1"));
        assert!(!has_mod_rights_in("youtube:watch/abc_def-gh1"));
    }

    /// What Bob Smith and others wrote in a YouTube chat.
    fn youtube_chat(messages: usize) -> chatterino_core::ChatState {
        use chatterino_core::site_chat::SiteMessage;
        let mut state = chatterino_core::ChatState::default();
        state.open(YOUTUBE);
        for i in 0..messages {
            let said = SiteMessage {
                id: format!("m{i}"),
                user_id: format!("UC{i}"),
                login: "bob smith".to_owned(),
                name: "Bob Smith".to_owned(),
                text: "hi".to_owned(),
                ..SiteMessage::default()
            };
            assert!(state.add_site_message(YOUTUBE, &said));
        }
        state
    }

    const YOUTUBE: &str = "youtube:@owner";

    #[test]
    fn moderation_actions_carry_the_messages_own_chat_and_sender() {
        let state = youtube_chat(1);
        let msg = &state.channel(YOUTUBE).unwrap().messages[0];
        assert_eq!(own_channel(msg), Some(YOUTUBE));
        let ChatAction::ModerationAction {
            sender, message_id, ..
        } = moderation_action(msg, "/ban {user.name}", YOUTUBE)
        else {
            panic!()
        };
        assert_eq!(message_id, "m0");
        assert_eq!(sender.clone().variable("/ban {user.name}", &[]), "id:UC0");
        assert_eq!(sender.variable("hello {user.name}", &[]), "bob smith");
    }

    /// What clicking at each of `at` in a view of 100 px of `channel` does.
    /// `between` runs while the button is held.
    fn clicks(
        channel: &mut Channel,
        at: impl IntoIterator<Item = Pos2>,
        between: impl Fn(&mut Channel),
    ) -> Vec<(Pos2, ChatAction)> {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = cost::test_images(&ctx, &rt, "cv-test");
        let badges = Badges::default();
        let mut view = ChatView::default();
        view.set_moderation_actions(vec![ModerationAction::new("/ban {user.name}", "")]);
        view.moderation_mode = true;
        let mut time = 0.0;
        let mut frame = |channel: &Channel, events: Vec<egui::Event>| {
            time += 0.2;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(input, |ui| {
                actions = view.show(ui, 1, channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
            actions
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for _ in 0..3 {
            frame(channel, vec![]);
        }
        let mut done = Vec::new();
        for at in at {
            // Long enough that two clicks don't make a double click.
            for _ in 0..5 {
                frame(channel, vec![egui::Event::PointerMoved(at)]);
            }
            frame(channel, vec![button(at, true)]);
            between(channel);
            let actions = frame(channel, vec![button(at, false)]);
            done.extend(actions.into_iter().map(|action| (at, action)));
        }
        done
    }

    #[test]
    fn a_split_starts_at_the_bottom_of_another_channel() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = cost::test_images(&ctx, &rt, "cv-start-over-test");
        let badges = Badges::default();
        let mut view = ChatView::default();
        let mut time = 0.0;
        let mut frames = |view: &mut ChatView, state: &chatterino_core::ChatState, wheel: f32| {
            let channel = state.channel(YOUTUBE).unwrap();
            for _ in 0..10 {
                time += 0.1;
                let pos = pos2(50.0, 50.0);
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0))),
                    time: Some(time),
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                };
                if wheel != 0.0 {
                    input.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0.0, wheel),
                        phase: egui::TouchPhase::Move,
                        modifiers: egui::Modifiers::NONE,
                        source: egui::MouseWheelSource::Unknown,
                    });
                }
                let mut out = ctx.run_ui(input, |ui| {
                    view.show(ui, 1, channel, &mut images, &badges, 0, None);
                });
                out.textures_delta.clear();
            }
            // The next time it is shown is a while later.
            time += 10.0;
            view.views[&1].at_bottom.is_some()
        };
        let old = youtube_chat(40);
        assert!(frames(&mut view, &old, 0.0));
        frames(&mut view, &old, 30.0);
        assert!(!frames(&mut view, &old, 0.0));
        view.start_over(1);
        assert!(frames(&mut view, &youtube_chat(60), 0.0));
    }

    #[test]
    fn a_chat_at_the_bottom_stays_there_when_its_size_or_the_zoom_changes() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut channel = Channel::with_limit("forsen", 100);
        for i in 0..40 {
            let words = "some words that wrap differently ".repeat(1 + i % 5);
            channel.push(Message::system(&words));
        }
        // Whether the chat still shows its newest message once it is drawn
        // smaller, after it was scrolled up by `wheel`.
        let stays = |size: Vec2, zoom: f32, wheel: f32| {
            let ctx = egui::Context::default();
            let mut images = cost::test_images(&ctx, &rt, "cv-resize-test");
            let badges = Badges::default();
            let mut view = ChatView::default();
            let mut time = 0.0;
            let mut frames = |size: Vec2, wheel: f32| {
                for _ in 0..10 {
                    time += 0.1;
                    let mut events = vec![egui::Event::PointerMoved(pos2(50.0, 50.0))];
                    if wheel != 0.0 {
                        events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: vec2(0.0, wheel),
                            phase: egui::TouchPhase::Move,
                            modifiers: egui::Modifiers::NONE,
                            source: egui::MouseWheelSource::Unknown,
                        });
                    }
                    let input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        time: Some(time),
                        events,
                        ..Default::default()
                    };
                    let mut out = ctx.run_ui(input, |ui| {
                        view.show(ui, 1, &channel, &mut images, &badges, 0, None);
                    });
                    out.textures_delta.clear();
                }
                view.views[&1].at_bottom.is_some()
            };
            let big = vec2(400.0, 300.0);
            frames(big, 0.0);
            assert_eq!(frames(big, wheel), wheel == 0.0);
            ctx.set_zoom_factor(zoom);
            frames(size, 0.0)
        };
        assert!(stays(vec2(300.0, 200.0), 1.0, 0.0));
        assert!(stays(vec2(400.0, 200.0), 1.0, 0.0));
        assert!(stays(vec2(500.0, 200.0), 1.0, 0.0));
        assert!(stays(vec2(400.0, 300.0), 1.3, 0.0));
        assert!(stays(vec2(400.0, 300.0), 0.8, 0.0));
        // One that was scrolled up doesn't jump down.
        assert!(!stays(vec2(300.0, 200.0), 1.0, 30.0));
        assert!(!stays(vec2(400.0, 300.0), 1.3, 30.0));
    }

    #[test]
    fn a_chat_at_the_bottom_stays_there_when_zoomed() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = cost::test_images(&ctx, &rt, "cv-zoom-test");
        let badges = Badges::default();
        let mut view = ChatView::default();
        let state = youtube_chat(40);
        let mut time = 0.0;
        // Scrolled up, it keeps its place instead.
        for (zoom, wheel, bottom) in [
            (1.0, 0.0, true),
            (1.3, 0.0, true),
            (0.8, 0.0, true),
            (0.8, 30.0, false),
            (1.3, 0.0, false),
        ] {
            ctx.set_zoom_factor(zoom);
            for frame in 0..20 {
                time += 0.1;
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0) / zoom);
                let mut input = egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events: vec![egui::Event::PointerMoved(pos2(50.0, 50.0))],
                    ..Default::default()
                };
                if frame == 0 && wheel != 0.0 {
                    input.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0.0, wheel),
                        phase: egui::TouchPhase::Move,
                        modifiers: egui::Modifiers::NONE,
                        source: egui::MouseWheelSource::Unknown,
                    });
                }
                let mut out = ctx.run_ui(input, |ui| {
                    let channel = state.channel(YOUTUBE).unwrap();
                    view.show(ui, 1, channel, &mut images, &badges, 0, None);
                });
                out.textures_delta.clear();
            }
            assert_eq!(view.views[&1].at_bottom.is_some(), bottom, "at {zoom}");
        }
    }

    #[test]
    fn a_moderation_button_needs_press_and_release_on_the_same_message() {
        let mut state = youtube_chat(20);
        let extra = youtube_chat(1).channel(YOUTUBE).unwrap().messages[0].clone();
        let channel = state.channel_mut(YOUTUBE).unwrap();
        let line = |x: u8| pos2(f32::from(x) * 2.0, 90.0);
        let done = clicks(channel, (0..60).map(line), |_| {});
        let is_ban = |action: &ChatAction| matches!(action, ChatAction::ModerationAction { .. });
        let (at, _) = done.iter().find(|(_, action)| is_ban(action)).unwrap();
        // Someone else's button is there when the mouse comes up.
        let moved = clicks(channel, [*at], |channel| {
            channel.push(Message::clone(&extra));
        });
        assert_eq!(moved, []);
    }

    #[test]
    fn names_from_another_site_open_cards_in_their_own_chat() {
        let state = youtube_chat(1);
        let msg = &state.channel(YOUTUBE).unwrap().messages[0];
        for name in ["/mentions", "multichannel"] {
            let mut channel = Channel::with_limit(name, 10);
            channel.push(Message::clone(msg));
            let line = |x: u8| pos2(f32::from(x) * 4.0, 10.0);
            let done = clicks(&mut channel, (0..100).map(line), |_| {});
            let card = ChatAction::OpenUserCard {
                user: "id:UC0".to_owned(),
                channel: YOUTUBE.to_owned(),
            };
            assert!(done.iter().any(|(_, action)| *action == card), "{done:?}");
        }
    }

    #[test]
    fn badge_settings_pick_what_shows() {
        let all = BadgeOptions {
            chatterino: true,
            ffz: true,
            bttv: true,
            seventv: true,
            ..BadgeOptions::default()
        };
        assert!(all.shows_twitch("moderator") && all.shows_twitch("premium"));
        // Third-party badges are off until turned on in General settings.
        let fresh = BadgeOptions::default();
        assert!(!fresh.shows_external(BadgeSource::SevenTv));
        assert!(!fresh.shows_external(BadgeSource::Bttv));
        let opts = BadgeOptions {
            channel_authority: false,
            vanity: false,
            seventv: false,
            ..all
        };
        assert!(!opts.shows_twitch("broadcaster"));
        assert!(!opts.shows_twitch("bits"));
        assert!(opts.shows_twitch("subscriber"));
        assert!(opts.shows_twitch("staff"));
        assert!(!opts.shows_external(BadgeSource::SevenTv));
        assert!(opts.shows_external(BadgeSource::Bttv));
        // Custom FFZ mod/VIP badges only replace Twitch's.
        assert!(!all.shows_external(BadgeSource::FfzModerator));
    }

    #[test]
    fn only_exact_modifiers_count() {
        let m = egui::Modifiers::SHIFT;
        let none = egui::Modifiers::NONE;
        let up = || false;
        let down = || true;
        assert!(exactly_held(KeyboardModifier::Shift, m, up));
        assert!(!exactly_held(KeyboardModifier::Shift, m, down));
        assert!(!exactly_held(
            KeyboardModifier::Shift,
            m | egui::Modifiers::CTRL,
            up
        ));
        assert!(!exactly_held(KeyboardModifier::Control, m, up));
        assert!(!exactly_held(KeyboardModifier::None, none, up));
        assert!(exactly_held(KeyboardModifier::Meta, none, down));
        assert!(!exactly_held(KeyboardModifier::Meta, none, up));
        assert!(!exactly_held(KeyboardModifier::Meta, m, down));
    }

    #[test]
    fn sub_badge_tooltips_show_months_and_tier() {
        let mut msg = Message::system("");
        msg.badge_info = vec![Badge {
            name: "subscriber".into(),
            version: "14".into(),
        }]
        .into();
        let badge = |version: &str| Badge {
            name: "subscriber".into(),
            version: version.into(),
        };
        assert_eq!(
            chatterino_session::badge_tooltip("Subscriber", &badge("12"), &msg),
            "Subscriber (14 months)"
        );
        assert_eq!(
            chatterino_session::badge_tooltip("Subscriber", &badge("3012"), &msg),
            "Subscriber (Tier 3, 14 months)"
        );
        let vip = Badge {
            name: "vip".into(),
            version: "1".into(),
        };
        assert_eq!(chatterino_session::badge_tooltip("VIP", &vip, &msg), "VIP");
        let bits = Badge {
            name: "bits".into(),
            version: "1000".into(),
        };
        assert_eq!(
            chatterino_session::badge_tooltip("cheer 1000", &bits, &msg),
            "Twitch cheer 1000"
        );
    }
}

/// Frame cost and layout memory of a chat view over a big scrollback.
/// Run with `cargo test --release -p chatterino-app chat_view_cost --
/// --ignored --nocapture`.
#[cfg(test)]
mod cost {
    use super::*;
    use std::time::Instant;

    /// Resident memory in bytes (Linux), a rough stand-in for heap use:
    /// the workspace forbids the unsafe code a counting allocator needs.
    fn rss() -> isize {
        let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
        let pages: isize = statm
            .split(' ')
            .nth(1)
            .and_then(|p| p.parse().ok())
            .unwrap_or(0);
        pages * 4096
    }

    const WORDS: &[&str] = &[
        "hello",
        "chat",
        "LUL",
        "what",
        "is",
        "this",
        "game",
        "pog",
        "the",
        "streamer",
        "just",
        "missed",
        "that",
        "jump",
        "again",
        "xD",
        "no",
        "way",
        "chatterino.com",
        "@someone",
        "monkaS",
        "KEKW",
        "true",
        "real",
        "W",
        "L",
        "ratio",
        "gg",
    ];

    fn message(i: usize) -> Message {
        let n = 3 + i * 7 % 17;
        let text: Vec<&str> = (0..n)
            .map(|k| WORDS[(i * 31 + k * 7) % WORDS.len()])
            .collect();
        let line = format!(
            "@badges=subscriber/12,premium/1;color=#1E90FF;display-name=User{u};id=m{i};\
             tmi-sent-ts=1700000000000;user-id={u} :user{u}!user{u}@user{u} PRIVMSG #c :{}",
            text.join(" "),
            u = i % 500,
        );
        let chatterino_twitch::TwitchEvent::Message(m) = chatterino_twitch::TwitchEvent::from_irc(
            chatterino_twitch::irc::IrcMessage::parse(&line).unwrap(),
        ) else {
            panic!()
        };
        Message::from_chat(&m, &Default::default(), &Default::default())
    }

    #[test]
    #[ignore]
    fn chat_view_cost() {
        let n: usize = std::env::var("MESSAGES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(20_000);
        // As in the app, older messages go to disk (`COLD=0`: all stay
        // in memory).
        let cold = std::env::var("COLD").map_or(true, |v| v != "0");
        let pool = cold.then(|| {
            let dir = std::env::temp_dir().join("chatterino-cost-scrollback");
            chatterino_core::cold::enable(&dir).unwrap();
            chatterino_core::cold::pool().unwrap()
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join("chatterino-cost-cache");
        let mut images = ImageStore::new(
            rt.handle().clone(),
            chatterino_providers::http_client(),
            ctx.clone(),
            chatterino_providers::cache::DiskCache::new(dir, None),
        );
        let badges = Badges::default();
        let mut channel = Channel::with_limit("c", n + 10);
        let before = rss();
        let t = Instant::now();
        for i in 0..n {
            channel.push(message(i));
        }
        let ingest = t.elapsed().as_secs_f64() * 1e6 / n as f64;
        let messages = rss() - before;
        let mut view = ChatView::default();
        let input = |events: Vec<egui::Event>| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 800.0))),
            events,
            ..Default::default()
        };
        let frame = |view: &mut ChatView, channel: &Channel, images: &mut ImageStore, ev| {
            let t = Instant::now();
            let mut out = ctx.run_ui(input(ev), |ui| {
                view.show(ui, 1, channel, images, &badges, 0, None);
            });
            out.textures_delta.clear();
            t.elapsed().as_secs_f64() * 1000.0
        };
        let base = rss();
        let first = frame(&mut view, &channel, &mut images, vec![]);
        let mut steady = 0.0;
        for _ in 0..20 {
            steady += frame(&mut view, &channel, &mut images, vec![]);
        }
        let view_bytes = rss() - base;
        let mut live = 0.0;
        for i in 0..20 {
            channel.push(message(n + i));
            live += frame(&mut view, &channel, &mut images, vec![]);
        }
        let mut scrolling = 0.0;
        for _ in 0..20 {
            let ev = vec![
                egui::Event::PointerMoved(pos2(250.0, 400.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, 2000.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                    source: egui::MouseWheelSource::Unknown,
                },
            ];
            scrolling += frame(&mut view, &channel, &mut images, ev);
        }
        let wheel = |delta: f32| {
            vec![
                egui::Event::PointerMoved(pos2(250.0, 400.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, delta),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                    source: egui::MouseWheelSource::Unknown,
                },
            ]
        };
        // On through the scrollback, a few screens a frame: past the
        // messages in memory, this reads blocks back from disk.
        let (mut through, mut through_max) = (0.0, 0.0f64);
        const THROUGH: usize = 300;
        for _ in 0..THROUGH {
            let ms = frame(&mut view, &channel, &mut images, wheel(3000.0));
            through += ms;
            through_max = through_max.max(ms);
        }
        // Straight to the oldest message, and the frames after it.
        let to_top = frame(&mut view, &channel, &mut images, wheel(1e9));
        let mut at_top = 0.0f64;
        for _ in 0..5 {
            at_top = at_top.max(frame(&mut view, &channel, &mut images, vec![]));
        }
        let top = view.views[&1].memory.anchor.map(|(seq, _)| seq);
        assert_eq!(
            top,
            Some(view.views[&1].index.seq(0)),
            "the view reached the oldest message"
        );
        let after = rss() - before;
        println!(
            "{n} messages ({} in memory, {} on disk, {:.1} MB file): {} B/message stored, \
             ingest {ingest:.2} us/message; view {} B ({} B/message); \
             first frame {first:.1} ms, steady {:.2} ms, new message {:.2} ms, scrolling {:.2} ms, \
             scrolling through {:.2} ms (max {through_max:.2} ms), \
             to the top {to_top:.2} ms (then max {at_top:.2} ms); \
             {} B/message in all afterwards",
            channel.messages.len(),
            channel.cold().len(),
            pool.map_or(0.0, |p| p.file_size() as f64 / 1e6),
            messages / n as isize,
            view_bytes,
            view_bytes / n as isize,
            steady / 20.0,
            live / 20.0,
            scrolling / 20.0,
            through / THROUGH as f64,
            after / n as isize,
        );
    }

    /// A chat line as Twitch sends it, with every tag a real one carries.
    /// `Kappa` gets its Twitch emote ranges.
    fn irc_line(channel: &str, i: usize, text: &str) -> String {
        let mut ranges = Vec::new();
        let mut at = 0;
        for word in text.split(' ') {
            let len = word.chars().count();
            if word == "Kappa" {
                ranges.push(format!("{at}-{}", at + len - 1));
            }
            at += len + 1;
        }
        let emotes = if ranges.is_empty() {
            String::new()
        } else {
            format!("25:{}", ranges.join(","))
        };
        format!(
            "@badge-info=subscriber/14;badges=subscriber/12,premium/1;\
             client-nonce=0123456789abcdef0123456789abcdef;color=#1E90FF;\
             display-name=User{u};emotes={emotes};first-msg=0;flags=;id=b{channel}-{i};mod=0;\
             returning-chatter=0;room-id=1234;subscriber=1;tmi-sent-ts=1700000000000;turbo=0;\
             user-id={u};user-type= :user{u}!user{u}@user{u}.tmi.twitch.tv PRIVMSG #{channel} \
             :{text}",
            u = i % 500,
        )
    }

    const BUSY_WORDS: &[&str] = &[
        "hello",
        "chat",
        "Kappa",
        "what",
        "is",
        "this",
        "game",
        "PogU",
        "the",
        "streamer",
        "just",
        "missed",
        "that",
        "jump",
        "again",
        "xD",
        "no",
        "way",
        "chatterino.com",
        "@someone",
        "monkaS",
        "KEKW",
        "true",
        "real",
        "catJAM",
        "badword",
        "ratio",
        "gg",
        "OMEGALUL",
        "Kappa",
    ];

    fn busy_text(i: usize) -> String {
        let n = 3 + i * 7 % 17;
        let mut words: Vec<&str> = (0..n)
            .map(|k| BUSY_WORDS[(i * 31 + k * 7) % BUSY_WORDS.len()])
            .collect();
        if i % 97 == 0 {
            words.push("@Tester");
        }
        if i % 53 == 0 {
            words.push("pinged");
        }
        words.join(" ")
    }

    pub(super) fn test_images(
        ctx: &egui::Context,
        rt: &tokio::runtime::Runtime,
        dir: &str,
    ) -> ImageStore {
        ImageStore::new(
            rt.handle().clone(),
            chatterino_providers::http_client(),
            ctx.clone(),
            chatterino_providers::cache::DiskCache::new(std::env::temp_dir().join(dir), None),
        )
    }

    /// Ingest and frame cost of several busy splits: each gets `RATE`
    /// messages a second (default 100) with Twitch and third-party emotes,
    /// some animated, while highlights, ignores and a split filter run and
    /// every view follows the bottom. Run with `cargo test --release -p
    /// chatterino-app busy_splits_cost -- --ignored --nocapture`.
    /// `SPLITS`, `RATE`, `SECONDS` and `MESSAGES` (scrollback per split)
    /// change the load; `COLD=0` keeps every message in memory.
    #[test]
    #[ignore]
    fn busy_splits_cost() {
        use chatterino_core::highlights::{Highlight, HighlightSettings, Kind};
        use chatterino_core::ignores::{IgnorePhrase, IgnoreSettings};
        use chatterino_core::words::EmoteSets;
        use chatterino_providers::Provider;
        use chatterino_twitch::{ClientEvent, TwitchEvent, irc::IrcMessage};
        use std::time::Duration;

        let env = |name: &str, default: usize| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let splits = env("SPLITS", 4);
        let rate = env("RATE", 100);
        let seconds = env("SECONDS", 10);
        let scrollback = env("MESSAGES", 10_000);
        // As in the app, messages past the newest few thousand of a split
        // go to disk (`COLD=0`: all stay in memory).
        if env("COLD", 1) != 0 {
            let dir = std::env::temp_dir().join("chatterino-busy-scrollback");
            chatterino_core::cold::enable(&dir).unwrap();
        }

        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = test_images(&ctx, &rt, "chatterino-busy-cache");
        let ms = Duration::from_millis;
        // Loaded up front, so nothing is downloaded: a still Twitch emote
        // and third-party ones, half of them animated.
        for scale in ["1.0", "2.0", "3.0"] {
            images.insert_for_test(
                &format!("https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/{scale}"),
                &[ms(0)],
            );
        }
        let third_party = ["PogU", "monkaS", "KEKW", "catJAM", "OMEGALUL"];
        let mut seventv = chatterino_providers::EmoteMap::new();
        for (i, name) in third_party.into_iter().enumerate() {
            let url = format!("test://emote/{name}");
            let delays: &[Duration] = if i % 2 == 0 {
                &[ms(40), ms(40), ms(40)]
            } else {
                &[ms(0)]
            };
            images.insert_for_test(&url, delays);
            seventv.insert(
                name.to_owned(),
                Arc::new(Emote {
                    name: name.to_owned(),
                    id: name.to_owned(),
                    provider: Provider::SevenTv,
                    images: ImageSet::from_urls([Some(url), None, None], [28.0, 28.0]),
                    zero_width: false,
                    tooltip: format!("{name}\n7TV Emote"),
                    home_page: None,
                }),
            );
        }
        let emotes = EmoteSets {
            seventv: Arc::new(seventv),
            ..EmoteSets::default()
        };

        let mut state = chatterino_core::ChatState::default();
        state.set_scrollback_limit(scrollback);
        state.set_login(Some("tester"));
        let mut highlights = HighlightSettings::default();
        for (pattern, regex) in [("rarephrase", false), (r"\bping(ed|s)?\b", true)] {
            highlights
                .highlights
                .push(Highlight::user_defined(Kind::Message {
                    pattern: pattern.to_owned(),
                    regex: Some(regex),
                    case_sensitive: None,
                }));
        }
        highlights
            .highlights
            .push(Highlight::user_defined(Kind::User {
                username: "user77".to_owned(),
            }));
        state.set_highlight_settings(highlights);
        state.set_ignores(IgnoreSettings {
            phrases: vec![
                IgnorePhrase {
                    pattern: "badword".to_owned(),
                    replace_with: "***".to_owned(),
                    ..IgnorePhrase::default()
                },
                IgnorePhrase {
                    pattern: r"\bspam+\b".to_owned(),
                    regex: true,
                    is_block: true,
                    ..IgnorePhrase::default()
                },
            ],
            ..IgnoreSettings::default()
        });
        let names: Vec<String> = (0..splits).map(|i| format!("busy{i}")).collect();
        for name in &names {
            let i = state.open(name);
            state.channels[i].emotes = emotes.clone();
        }
        // The first split hides messages with a split filter.
        let records = [chatterino_core::filters::FilterRecord::new(
            "no gg",
            r#"!(message.content contains "ratio gg")"#,
        )];
        assert!(records[0].valid());
        let ids = [records[0].id.clone()];
        let include = |m: &Message| {
            chatterino_core::filters::filter_set_passes(
                &records,
                &ids,
                &chatterino_core::filters::MessageContext {
                    message: m,
                    channel_live: false,
                    watching: None,
                    own: false,
                },
            )
        };

        let mut sent = 0;
        let mut ingest = |state: &mut chatterino_core::ChatState, count: usize| {
            let lines: Vec<String> = (0..count)
                .map(|k| {
                    let i = sent + k;
                    irc_line(&names[i % splits], i, &busy_text(i))
                })
                .collect();
            sent += count;
            let t = Instant::now();
            for line in &lines {
                let event = TwitchEvent::from_irc(IrcMessage::parse(line).unwrap());
                state.apply(&ClientEvent::Event(event));
            }
            state.alerts.clear();
            t.elapsed().as_secs_f64()
        };
        let badges = Badges::default();
        let mut view = ChatView::default();
        let mut wakes = Vec::new();
        let mut frame = |view: &mut ChatView,
                         state: &chatterino_core::ChatState,
                         images: &mut ImageStore| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 900.0))),
                ..Default::default()
            };
            let t = Instant::now();
            let mut out = ctx.run_ui(input, |ui| {
                ui.columns(splits, |columns| {
                    for (i, ui) in columns.iter_mut().enumerate() {
                        let filter: Option<MessageFilter<'_>> = (i == 0).then_some((&include, 1));
                        view.show(ui, i as u64, &state.channels[i], images, &badges, 0, filter);
                    }
                });
            });
            out.textures_delta.clear();
            let secs = t.elapsed().as_secs_f64();
            if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT) {
                wakes.push(v.repaint_delay);
            }
            secs
        };

        // Fill the scrollback, then settle.
        ingest(&mut state, scrollback * splits);
        for _ in 0..5 {
            frame(&mut view, &state, &mut images);
        }

        const FPS: usize = 60;
        let per_frame = |f: usize| {
            // Spread `rate` messages a second per split over the frames.
            let total = rate * splits;
            (f + 1) * total / FPS - f * total / FPS
        };
        let (mut ingest_secs, mut messages) = (0.0, 0);
        let mut frames = Vec::new();
        for f in 0..seconds * FPS {
            let count = per_frame(f % FPS);
            ingest_secs += ingest(&mut state, count);
            messages += count;
            images.advance_for_test(Duration::from_secs_f64(1.0 / FPS as f64));
            frames.push(frame(&mut view, &state, &mut images));
        }
        let frame_secs: f64 = frames.iter().sum();
        frames.sort_by(f64::total_cmp);
        let shown = state.channels[0].messages.len();
        let highlighted = state.channels[0]
            .messages
            .iter()
            .filter(|m| m.highlighted)
            .count();
        println!(
            "{splits} splits x {rate} msg/s for {seconds} s ({scrollback} scrollback): \
             ingest {:.2} us/message ({messages} messages); \
             frame avg {:.3} ms, median {:.3} ms, p99 {:.3} ms, max {:.3} ms; \
             CPU {:.1}% of one core at {FPS} fps (ingest {:.1}%, frames {:.1}%); \
             {highlighted}/{shown} highlighted in split 0, {} mentions",
            ingest_secs * 1e6 / messages as f64,
            frame_secs * 1e3 / frames.len() as f64,
            frames[frames.len() / 2] * 1e3,
            frames[frames.len() * 99 / 100] * 1e3,
            frames[frames.len() - 1] * 1e3,
            (ingest_secs + frame_secs) * 100.0 / seconds as f64,
            ingest_secs * 100.0 / seconds as f64,
            frame_secs * 100.0 / seconds as f64,
            state.mentions.messages.len(),
        );
        println!(
            "scrollback per split: {} messages in memory, {} on disk",
            state.channels[0].messages.len(),
            state.channels[0].cold().len(),
        );
        // What the views asked egui for once they had drawn: with new
        // messages every frame the wait hardly matters, but it shows the
        // animated emotes on screen asking for their own frame times.
        let measured = &mut wakes[5..];
        measured.sort();
        println!(
            "repaint asked after: min {:?}, median {:?}, max {:?}",
            measured[0],
            measured[measured.len() / 2],
            measured[measured.len() - 1],
        );
    }

    /// The view asks to be woken only for the next frame of an animated
    /// image that's on screen: not for stills, not for animations scrolled
    /// out of view, and not while animations are off.
    #[test]
    fn repaints_only_for_visible_animation_frames() {
        use std::time::Duration;
        let ms = Duration::from_millis;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = test_images(&ctx, &rt, "cv-repaint-test");
        for scale in ["1.0", "2.0", "3.0"] {
            images.insert_for_test(
                &format!("https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/{scale}"),
                &[ms(100), ms(50)],
            );
        }
        let badges = Badges::default();
        let chat = |i: usize, text: &str| {
            let line = irc_line("c", i, text);
            let chatterino_twitch::TwitchEvent::Message(m) =
                chatterino_twitch::TwitchEvent::from_irc(
                    chatterino_twitch::irc::IrcMessage::parse(&line).unwrap(),
                )
            else {
                panic!()
            };
            Message::from_chat(&m, &Default::default(), &Default::default())
        };
        let mut channel = Channel::with_limit("c", 500);
        for i in 0..200 {
            channel.push(chat(i, "just some words without any emote"));
        }
        let mut view = ChatView::default();
        // The wait egui was asked for; `Duration::MAX` is "don't wake me".
        // egui's own animations (the scroll bar fading in) need its clock
        // to move.
        let time = std::cell::Cell::new(0.0);
        let frame = |view: &mut ChatView,
                     channel: &Channel,
                     images: &mut ImageStore,
                     events: Vec<egui::Event>| {
            time.set(time.get() + 0.1);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                time: Some(time.get()),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, channel, images, &badges, 0, None);
            });
            out.textures_delta.clear();
            out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };
        let settle = |view: &mut ChatView, channel: &Channel, images: &mut ImageStore| {
            let mut wait = Duration::ZERO;
            for _ in 0..10 {
                wait = frame(view, channel, images, vec![]);
            }
            wait
        };

        // Only text: nothing to wake for.
        assert_eq!(settle(&mut view, &channel, &mut images), Duration::MAX);

        // An animated emote in view: wake when its frame changes.
        channel.push(chat(1000, "look Kappa"));
        assert_eq!(settle(&mut view, &channel, &mut images), ms(100));
        images.advance_for_test(ms(30));
        assert_eq!(frame(&mut view, &channel, &mut images, vec![]), ms(70));
        images.advance_for_test(ms(70));
        assert_eq!(frame(&mut view, &channel, &mut images, vec![]), ms(50));
        // A frame that's almost over doesn't wake sooner than the floor.
        images.advance_for_test(ms(45));
        assert_eq!(
            frame(&mut view, &channel, &mut images, vec![]),
            crate::images::MIN_WAKE
        );

        // Animations off (animateEmotes, or unfocused with
        // animationsWhenFocused): the frame stays and nothing wakes.
        images.set_playing(false);
        assert_eq!(settle(&mut view, &channel, &mut images), Duration::MAX);
        images.set_playing(true);
        assert_ne!(settle(&mut view, &channel, &mut images), Duration::MAX);

        // Scrolled up until the emote is out of view: nothing to wake for.
        let wheel = vec![
            egui::Event::PointerMoved(pos2(200.0, 300.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, 400.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
                source: egui::MouseWheelSource::Unknown,
            },
        ];
        for _ in 0..10 {
            frame(&mut view, &channel, &mut images, wheel.clone());
        }
        frame(
            &mut view,
            &channel,
            &mut images,
            vec![egui::Event::PointerGone],
        );
        assert_eq!(settle(&mut view, &channel, &mut images), Duration::MAX);
    }

    /// A search in several channels shows their own messages, whose seqs
    /// aren't in the order shown: a selection still takes the messages
    /// between its ends on screen.
    #[test]
    fn selects_across_a_search_in_several_channels() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = ImageStore::new(
            rt.handle().clone(),
            chatterino_providers::http_client(),
            ctx.clone(),
            chatterino_providers::cache::DiskCache::new(std::env::temp_dir().join("cv-test"), None),
        );
        let badges = Badges::default();
        let mut channel = Channel::with_limit("multichannel", 10);
        for i in 0..4 {
            channel.push(Message::system(&format!("line{i}")));
        }
        // Sorted by time, as the popup's snapshot is: seqs go up and down.
        channel.messages.swap(0, 3);
        let mut view = ChatView {
            search: Some(true),
            ..Default::default()
        };
        let mut frame = |view: &mut ChatView, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, &channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
            out.platform_output.commands
        };
        for _ in 0..3 {
            frame(&mut view, vec![]);
        }
        assert_eq!(
            view.views[&1].index.seqs().collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // From the first message's start to the second one's end.
        let third = view.views[&1].index.top(2);
        let (from, to) = (pos2(2.0, 2.0), pos2(399.0, third - 2.0));
        frame(
            &mut view,
            vec![egui::Event::PointerMoved(from), button(from, true)],
        );
        frame(&mut view, vec![egui::Event::PointerMoved(to)]);
        frame(&mut view, vec![button(to, false)]);
        let commands = frame(&mut view, vec![egui::Event::Copy]);
        let copied: Vec<&str> = commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::CopyText(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let [copied] = copied[..] else {
            panic!("copied {copied:?}");
        };
        let lines: Vec<Option<usize>> = ["line3", "line1", "line2", "line0"]
            .iter()
            .map(|l| copied.find(l))
            .collect();
        assert!(
            matches!(lines[..], [Some(a), Some(b), None, None] if a < b),
            "{copied:?}"
        );
    }

    /// Copies the whole view's text, with the given timestamp settings
    /// and the channel live or not.
    fn copy_all_with(timestamps: &TimestampOptions, live: bool) -> String {
        let mut channel = Channel::with_limit("forsen", 10);
        channel.live.status.live = live;
        let mut msg = Message::system("hello");
        msg.time = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2024, 5, 6, 15, 4, 9)
            .single()
            .unwrap();
        channel.push(msg);
        let mut view = ChatView::default();
        view.set_timestamp_options(timestamps);
        copy_all(&mut view, &channel)
    }

    /// Selects a one-message view's whole message and copies it.
    fn copy_all(view: &mut ChatView, channel: &Channel) -> String {
        copy_dragged(view, channel, 0, 0)
    }

    /// Drags from the start of row `from` to the end of row `to`, both on
    /// screen, and copies what that selects.
    fn copy_dragged(view: &mut ChatView, channel: &Channel, from: usize, to: usize) -> String {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = test_images(&ctx, &rt, "cv-test");
        let badges = Badges::default();
        let mut frame = |view: &mut ChatView, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
            out.platform_output.commands
        };
        for _ in 0..3 {
            frame(view, vec![]);
        }
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let index = &view.views[&1].index;
        let from = pos2(1.0, index.top(from) + 2.0);
        let to = pos2(399.0, index.top(to + 1) - 2.0);
        frame(
            view,
            vec![egui::Event::PointerMoved(from), button(from, true)],
        );
        frame(view, vec![egui::Event::PointerMoved(to)]);
        frame(view, vec![button(to, false)]);
        frame(view, vec![egui::Event::Copy])
            .into_iter()
            .find_map(|c| match c {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .expect("copied the message")
    }

    /// The numbers of the "lineN" lines in copied text.
    fn copied_lines(text: &str) -> Vec<usize> {
        let line = |l: &str| l.rsplit_once("line")?.1.trim().parse().ok();
        text.lines().filter_map(line).collect()
    }

    /// The history of the chat that loads second has lower numbers than
    /// all of the first one's, whose messages it lies between.
    #[test]
    fn selects_the_rows_between_the_ends_in_a_merged_split() {
        use chatterino_core::multi_channel::{IndicatorMode, MultiChannel};
        let line = |i: usize| {
            let mut msg = Message::system(&format!("line{i}"));
            msg.time += chrono::TimeDelta::seconds(i as i64);
            msg
        };
        let history = |name: &str, first: usize| {
            let mut channel = Channel::with_limit(name, 100);
            channel.add_messages_at_start((first..12).step_by(2).map(line).collect());
            channel
        };
        let chats = [history("a", 0), history("b", 1)];
        let mut multi =
            MultiChannel::new(vec!["a".into(), "b".into()], IndicatorMode::default(), 0);
        multi.sync(|name| chats.iter().find(|c| c.name == name));
        let copy = |from, to| {
            copied_lines(&copy_dragged(
                &mut ChatView::default(),
                &multi.channel,
                from,
                to,
            ))
        };
        // Both ends in one chat, then in each.
        assert_eq!(copy(4, 8), [4, 5, 6, 7, 8]);
        assert_eq!(copy(4, 7), [4, 5, 6, 7]);
        assert_eq!(copy(5, 8), [5, 6, 7, 8]);
    }

    /// History that fills the gap of a reconnect has the newest numbers,
    /// in the middle of the chat.
    #[test]
    fn selects_the_rows_between_the_ends_across_filled_in_history() {
        let line = |i: usize| {
            let mut msg = chat_message(&format!("line{i}"));
            msg.id = Some(format!("id{i}").into());
            msg.time = chrono::Local::now() + chrono::TimeDelta::seconds(i as i64);
            msg
        };
        let mut channel = Channel::with_limit("forsen", 100);
        for i in [0, 1, 4, 5] {
            channel.push(line(i));
        }
        channel.fill_in_missing_messages(vec![line(2), line(3)]);
        let copy =
            |from, to| copied_lines(&copy_dragged(&mut ChatView::default(), &channel, from, to));
        assert_eq!(copy(1, 4), [1, 2, 3, 4]);
        assert_eq!(copy(1, 2), [1, 2]);
        assert_eq!(copy(3, 5), [3, 4, 5]);
    }

    /// A view with a pointer, for a chat that goes on meanwhile.
    struct Screen {
        images: ImageStore,
        ctx: egui::Context,
        view: ChatView,
        _rt: tokio::runtime::Runtime,
    }

    impl Screen {
        fn new() -> Self {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let ctx = egui::Context::default();
            Self {
                images: test_images(&ctx, &rt, "cv-test"),
                ctx,
                view: ChatView::default(),
                _rt: rt,
            }
        }

        /// Draws the chat, without the lines `hide` is in; returns what
        /// was copied.
        fn frame(
            &mut self,
            channel: &Channel,
            hide: Option<&str>,
            events: Vec<egui::Event>,
        ) -> Option<String> {
            let includes = |m: &Message| hide.is_none_or(|hide| !m.text.contains(hide));
            let filter = hide.map(|_| (&includes as &dyn Fn(&Message) -> bool, 1));
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let badges = Badges::default();
            let mut out = self.ctx.run_ui(input, |ui| {
                self.view
                    .show(ui, 1, channel, &mut self.images, &badges, 0, filter);
            });
            out.textures_delta.clear();
            let mut commands = out.platform_output.commands.into_iter();
            commands.find_map(|c| match c {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
        }

        fn button(&mut self, channel: &Channel, at: Pos2, pressed: bool) {
            let button = egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(channel, None, vec![egui::Event::PointerMoved(at), button]);
        }

        fn move_to(&mut self, channel: &Channel, at: Pos2) {
            self.frame(channel, None, vec![egui::Event::PointerMoved(at)]);
        }

        /// The start of row `row`.
        fn start_of(&self, row: usize) -> Pos2 {
            pos2(1.0, self.view.views[&1].index.top(row) + 2.0)
        }

        /// The end of row `row`.
        fn end_of(&self, row: usize) -> Pos2 {
            pos2(399.0, self.view.views[&1].index.top(row + 1) - 2.0)
        }

        /// Drags over the rows `from` to `to` of a chat drawn anew.
        fn drag(&mut self, channel: &Channel, from: usize, to: usize) {
            for _ in 0..3 {
                self.frame(channel, None, vec![]);
            }
            let (from, to) = if from <= to {
                (self.start_of(from), self.end_of(to))
            } else {
                (self.end_of(from), self.start_of(to))
            };
            self.button(channel, from, true);
            self.move_to(channel, to);
            self.button(channel, to, false);
        }

        fn copy(&mut self, channel: &Channel, hide: Option<&str>) -> Option<String> {
            self.frame(channel, hide, vec![egui::Event::Copy])
        }
    }

    /// A line whose time is always as wide.
    fn system_line(i: usize) -> Message {
        let mut line = Message::system(&format!("line{i}"));
        line.time = line_time();
        line
    }

    fn line_time() -> chrono::DateTime<chrono::Local> {
        let time = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2024, 5, 6, 15, 4, 9);
        time.single().unwrap()
    }

    /// Lines 0 to 2, a timeout, and lines 4 and 5.
    fn chat_with_a_timeout() -> Channel {
        let mut channel = Channel::with_limit("forsen", 6);
        for i in 0..6 {
            if i == 3 {
                time_out(&mut channel);
            } else {
                channel.push(system_line(i));
            }
        }
        channel
    }

    /// Times one out, again and again in the same line.
    fn time_out(channel: &mut Channel) {
        use chatterino_core::moderation::{TimeoutStackStyle, timeout_message};
        let line = timeout_message("xqc", Some(600), line_time());
        channel.add_or_replace_timeout(line, TimeoutStackStyle::StackHard);
    }

    #[test]
    fn a_selection_goes_on_to_the_line_in_place_of_its_end() {
        for (from, to, lines) in [(1, 3, vec![1, 2]), (3, 1, vec![1, 2]), (3, 4, vec![4])] {
            let mut channel = chat_with_a_timeout();
            let mut screen = Screen::new();
            screen.drag(&channel, from, to);
            for _ in 0..3 {
                time_out(&mut channel);
                time_out(&mut channel);
                let copied = screen.copy(&channel, None).unwrap();
                assert_eq!(copied_lines(&copied), lines, "{copied:?}");
                assert!(copied.contains("xqc has been timed out"), "{copied:?}");
            }
        }
    }

    /// A user card or a reply thread makes a channel of what it shows of
    /// a chat, every time it is drawn.
    #[test]
    fn a_selection_in_a_popup_goes_on_to_the_line_in_place_of_its_end() {
        let mut channel = chat_with_a_timeout();
        let shown = |channel: &Channel| {
            let mut shown = Channel::new("forsen");
            shown.share_replacements_of(channel);
            shown.messages = channel.messages.clone();
            shown
        };
        let mut screen = Screen::new();
        screen.drag(&shown(&channel), 3, 1);
        time_out(&mut channel);
        let copied = screen.copy(&shown(&channel), None).unwrap();
        assert_eq!(copied_lines(&copied), [1, 2], "{copied:?}");
        assert!(copied.contains("timed out"), "{copied:?}");
    }

    #[test]
    fn a_drag_goes_on_from_the_line_in_place_of_its_start() {
        for clicks in [1, 2] {
            let mut channel = chat_with_a_timeout();
            let mut screen = Screen::new();
            screen.drag(&channel, 5, 5);
            // In the second word of the line.
            let start = screen.start_of(3) + vec2(75.0, 10.0);
            for click in 1..=clicks {
                screen.button(&channel, start, true);
                if click < clicks {
                    screen.button(&channel, start, false);
                }
            }
            for row in [4, 5, 4] {
                time_out(&mut channel);
                screen.move_to(&channel, screen.start_of(row) + vec2(57.0, 10.0));
            }
            let copied = screen.copy(&channel, None).unwrap();
            let line = copied.lines().next().unwrap();
            assert!(
                line.ends_with("been timed out for 10m. (4 times) "),
                "{copied:?}"
            );
            assert_eq!(copied.lines().count(), 2, "{copied:?}");
            // A double click takes whole words.
            assert_eq!(copied.starts_with("has"), clicks == 2, "{copied:?}");
            assert_eq!(copied.ends_with("line4"), clicks == 2, "{copied:?}");
        }
    }

    #[test]
    fn a_selection_whose_start_left_at_the_top_starts_there() {
        for (from, to) in [(1, 4), (4, 1)] {
            let mut channel = chat_with_a_timeout();
            let mut screen = Screen::new();
            screen.drag(&channel, from, to);
            for (i, lines) in [(6, vec![1, 2, 4]), (7, vec![2, 4]), (8, vec![4])] {
                channel.push(system_line(i));
                let copied = screen.copy(&channel, None).unwrap();
                assert_eq!(copied_lines(&copied), lines, "{copied:?}");
            }
            channel.push(system_line(9));
            channel.push(system_line(10));
            assert_eq!(screen.copy(&channel, None), None);
        }
    }

    #[test]
    fn a_selection_ends_when_one_of_its_ends_is_hidden() {
        for (from, to) in [(2, 4), (4, 2)] {
            for hide in ["line2", "line4"] {
                let channel = chat_with_a_timeout();
                let mut screen = Screen::new();
                screen.drag(&channel, from, to);
                assert_eq!(screen.copy(&channel, Some(hide)), None, "{from} {hide}");
                assert_eq!(screen.copy(&channel, None), None, "{from} {hide}");
            }
            // One between them doesn't matter.
            let channel = chat_with_a_timeout();
            let mut screen = Screen::new();
            screen.drag(&channel, from, to);
            let copied = screen.copy(&channel, Some("xqc")).unwrap();
            assert_eq!(copied_lines(&copied), [2, 4]);
        }
    }

    fn chat_message(text: &str) -> Message {
        let line = irc_line("forsen", 1, text);
        let chatterino_twitch::TwitchEvent::Message(m) = chatterino_twitch::TwitchEvent::from_irc(
            chatterino_twitch::irc::IrcMessage::parse(&line).unwrap(),
        ) else {
            panic!()
        };
        Message::from_chat(&m, &Default::default(), &Default::default())
    }

    /// The image items' rects and the text of a one-message view laid out
    /// with the given element options.
    fn lay_out_with(options: ElementOptions, text: &str) -> (Vec<Rect>, String) {
        lay_out_message(options, chat_message(text))
    }

    fn lay_out_message(options: ElementOptions, msg: Message) -> (Vec<Rect>, String) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = test_images(&ctx, &rt, "cv-test");
        let badges = Badges::default();
        let mut channel = Channel::with_limit("forsen", 10);
        channel.push(msg);
        let mut view = ChatView::default();
        view.set_element_options(&options);
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, &channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
        }
        let layout = view.splits[&1].values().next().expect("laid out");
        let sizes = layout
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Image { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect();
        let copied = copy_all(&mut view, &channel);
        (sizes, copied)
    }

    /// A nickname stands where the name was, also for a list that changed
    /// while the message was shown.
    #[test]
    fn nicknames_are_drawn() {
        use chatterino_settings::nicknames::{Nickname, store};
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = test_images(&ctx, &rt, "cv-test");
        let badges = Badges::default();
        let mut channel = Channel::with_limit("forsen", 10);
        channel.push(chat_message("hello"));
        let mut view = ChatView::default();
        let mut names = Names::default();
        let mut settings = Settings::in_memory();
        let mut copied = |list: &[Nickname]| {
            store(&mut settings, list);
            names.update(&settings);
            view.set_element_options(&ElementOptions::new(&settings, &names));
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, &channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
            copy_all(&mut view, &channel)
        };
        let real = copied(&[]);
        assert!(!real.contains("Nick:"), "{real}");
        let name = chat_message("").sender.display_name.to_string();
        let nick = copied(&[Nickname::new(&name, "Nick", false, false)]);
        assert_eq!(nick, real.replace(&format!("{name}:"), "Nick:"));
        assert!(nick.contains("Nick: hello"), "{nick}");
        assert_eq!(copied(&[]), real);
    }

    /// `collpseMessagesMinLines` cuts long chat messages off with "...";
    /// a click opens one. Marking a split read puts the last read line
    /// under its newest message.
    #[test]
    fn collapse_and_last_read_apply() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = test_images(&ctx, &rt, "cv-test");
        let badges = Badges::default();
        let mut channel = Channel::with_limit("forsen", 10);
        channel.push(chat_message(&"word ".repeat(80)));
        let mut view = ChatView::default();
        view.set_element_options(&ElementOptions {
            collapse_lines: 2,
            ..ElementOptions::default()
        });
        let mut frame = |view: &mut ChatView, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, &channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
        };
        for _ in 0..3 {
            frame(&mut view, vec![]);
        }
        let layout = view.splits[&1].values().next().expect("laid out");
        assert!(layout.collapsed);
        assert_eq!(layout.line_spans.len(), 2, "{:?}", layout.line_spans);
        let dots = layout
            .items
            .iter()
            .any(|i| matches!(i, Item::Text { galley, .. } if galley.text() == "..."));
        assert!(dots);

        let pos = pos2(100.0, 12.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut view,
            vec![egui::Event::PointerMoved(pos), button(true)],
        );
        frame(&mut view, vec![button(false)]);
        for _ in 0..3 {
            frame(&mut view, vec![]);
        }
        let layout = view.splits[&1].values().next().expect("laid out");
        assert!(!layout.collapsed);
        assert!(layout.line_spans.len() > 2, "{:?}", layout.line_spans);

        assert_eq!(view.views[&1].last_read, None);
        view.mark_read(1);
        let newest = *view.splits[&1].keys().next().unwrap();
        assert_eq!(view.views[&1].last_read, Some(newest));
    }

    /// Highlighted messages get scrollbar marks at their place in the
    /// channel; new ones are found as they come.
    #[test]
    fn scrollbar_highlights_follow_highlighted_messages() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = test_images(&ctx, &rt, "cv-test");
        let badges = Badges::default();
        let mut channel = Channel::with_limit("forsen", 10);
        let highlighted = |text: &str| {
            let mut msg = chat_message(text);
            msg.highlighted = true;
            msg.rare_mut().highlight_color = Some(chatterino_core::highlights::Rgba {
                r: 255,
                g: 0,
                b: 0,
                a: 100,
            });
            msg
        };
        channel.push(chat_message("one"));
        channel.push(highlighted("two"));
        channel.push(chat_message("three"));
        let mut view = ChatView::default();
        let mut frame = |view: &mut ChatView, channel: &Channel| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
        };
        frame(&mut view, &channel);
        let split = view.views.get_mut(&1).unwrap();
        split.bar.scan(&split.index, &channel, false);
        let red = Color32::from_rgb(255, 0, 0);
        assert_eq!(split.bar.positions, [(1, red)]);

        channel.push(highlighted("four"));
        frame(&mut view, &channel);
        let split = view.views.get_mut(&1).unwrap();
        split.bar.scan(&split.index, &channel, false);
        assert_eq!(split.bar.positions, [(1, red), (3, red)]);
        // Not in channels that ignore highlights.
        let mut fresh = BarMarks::default();
        fresh.scan(&split.index, &channel, true);
        assert!(fresh.positions.is_empty());
    }

    /// `emoteScale`, `enableEmoteImages`, `removeSpacesBetweenEmotes` and
    /// `lowercaseDomains` change the layout.
    #[test]
    fn element_settings_apply() {
        let text = "Kappa see https://Example.COM/Path";
        let (rects, copied) = lay_out_with(ElementOptions::default(), text);
        let [one] = rects[..] else {
            panic!("{rects:?}")
        };
        assert!(copied.contains("example.com/Path"), "{copied:?}");

        let scaled = ElementOptions {
            emote_scale: 2.0,
            ..ElementOptions::default()
        };
        let (rects, _) = lay_out_with(scaled, text);
        assert_eq!(
            rects.iter().map(|r| r.size()).collect::<Vec<_>>(),
            [one.size() * 2.0]
        );

        let (rects, _) = lay_out_with(ElementOptions::default(), "Kappa Kappa");
        assert!(rects[1].min.x > rects[0].max.x + 1.0, "{rects:?}");
        let hug = ElementOptions {
            remove_emote_spaces: true,
            ..ElementOptions::default()
        };
        let (rects, _) = lay_out_with(hug, "Kappa Kappa");
        assert!((rects[1].min.x - rects[0].max.x).abs() < 0.01, "{rects:?}");

        let names = ElementOptions {
            emote_images: false,
            lowercase_links: false,
            ..ElementOptions::default()
        };
        let (rects, copied) = lay_out_with(names, text);
        assert!(rects.is_empty(), "{rects:?}");
        assert!(
            copied.contains("Kappa") && copied.contains("Example.COM/Path"),
            "{copied:?}"
        );
    }

    /// A gigantified emote power-up draws the last Twitch emote at
    /// `gigantifiedEmoteScale`; Twitch GIFs get their own line, scaled,
    /// or are links without `showTwitchGifs`.
    #[test]
    fn power_up_settings_apply() {
        let mut msg = chat_message("Kappa Kappa");
        msg.traits.gigantified_emote = true;
        let options = ElementOptions {
            gigantified_scale: 3.0,
            ..ElementOptions::default()
        };
        let (rects, _) = lay_out_message(options, msg);
        let [small, giant] = rects[..] else {
            panic!("{rects:?}")
        };
        assert_eq!(giant.size(), small.size() * 3.0);

        let gif = || {
            let mut msg = chat_message("look GIFNAME");
            let id = "abc".into();
            msg.words
                .push(Word::TwitchGif(Box::new(chatterino_core::TwitchGif {
                    id,
                    start: 5,
                    end: 12,
                })));
            msg
        };
        let options = ElementOptions {
            twitch_gif_scale: 0.5,
            ..ElementOptions::default()
        };
        let (rects, copied) = lay_out_message(options, gif());
        let [image] = rects[..] else {
            panic!("{rects:?}")
        };
        assert_eq!(image.size(), vec2(50.0, 50.0));
        assert!(copied.contains("GIFNAME"), "{copied:?}");

        let links = ElementOptions {
            twitch_gifs: false,
            ..ElementOptions::default()
        };
        let (rects, copied) = lay_out_message(links, gif());
        assert!(rects.is_empty(), "{rects:?}");
        assert!(copied.contains("GIFNAME"), "{copied:?}");
    }

    /// Unchecking "Show timestamps" or picking a format applies to the
    /// shown messages at once (it used to be saved but never used).
    #[test]
    fn timestamp_settings_apply() {
        let shown = TimestampOptions::default();
        let copied = copy_all_with(&shown, false);
        assert!(
            copied.contains("15:04") && copied.contains("hello"),
            "{copied:?}"
        );

        let format = TimestampOptions {
            format: "hh:mm:ss a".to_owned(),
            ..TimestampOptions::default()
        };
        let copied = copy_all_with(&format, false);
        assert!(copied.contains("03:04:09 pm"), "{copied:?}");

        let hidden = TimestampOptions {
            show: false,
            ..TimestampOptions::default()
        };
        let copied = copy_all_with(&hidden, false);
        assert!(
            !copied.contains("15:04") && copied.contains("hello"),
            "{copied:?}"
        );

        // `hideMessageTimestampsWhenLive` only hides them while live.
        let when_live = TimestampOptions {
            hide_when_live: true,
            ..TimestampOptions::default()
        };
        assert!(copy_all_with(&when_live, false).contains("15:04"));
        let copied = copy_all_with(&when_live, true);
        assert!(
            !copied.contains("15:04") && copied.contains("hello"),
            "{copied:?}"
        );
    }

    /// Dragging the scrollbar scrolls without selecting messages.
    #[test]
    fn scrollbar_drag_selects_nothing() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = ImageStore::new(
            rt.handle().clone(),
            chatterino_providers::http_client(),
            ctx.clone(),
            chatterino_providers::cache::DiskCache::new(std::env::temp_dir().join("cv-test"), None),
        );
        let badges = Badges::default();
        let mut channel = Channel::with_limit("forsen", 200);
        for i in 0..100 {
            channel.push(Message::system(&format!("line {i} with some words in it")));
        }
        let mut view = ChatView::default();
        let mut frame = |view: &mut ChatView, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, &channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
            out.platform_output.commands
        };
        for _ in 0..3 {
            frame(&mut view, vec![]);
        }
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // Grab the bar at the right edge and drag it up, past messages.
        let (from, to) = (pos2(396.0, 290.0), pos2(150.0, 100.0));
        frame(&mut view, vec![egui::Event::PointerMoved(from)]);
        frame(&mut view, vec![button(from, true)]);
        frame(&mut view, vec![egui::Event::PointerMoved(to)]);
        frame(&mut view, vec![button(to, false)]);
        assert!(view.selections[&1].selection.is_empty());
        let copied = frame(&mut view, vec![egui::Event::Copy]);
        assert!(
            !copied
                .iter()
                .any(|c| matches!(c, egui::OutputCommand::CopyText(_))),
            "{copied:?}"
        );
    }

    /// Scrolled up, the view stays on the same messages while new ones
    /// arrive and old ones leave; at the bottom it follows new ones.
    #[test]
    fn scrolled_up_view_stays_put() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = ImageStore::new(
            rt.handle().clone(),
            chatterino_providers::http_client(),
            ctx.clone(),
            chatterino_providers::cache::DiskCache::new(std::env::temp_dir().join("cv-test"), None),
        );
        let badges = Badges::default();
        let mut channel = Channel::with_limit("c", 300);
        for i in 0..300 {
            channel.push(message(i));
        }
        let mut view = ChatView::default();
        let mut frame = |view: &mut ChatView, channel: &Channel, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
        };
        let anchor = |view: &ChatView| view.views[&1].memory.anchor.map(|(seq, _)| seq);
        for _ in 0..3 {
            frame(&mut view, &channel, vec![]);
        }
        // Following: the view ends with the last message.
        let v = &view.views[&1];
        assert_eq!(v.memory.total, v.index.total_height());
        let wheel = |dy: f32| {
            vec![
                egui::Event::PointerMoved(pos2(200.0, 300.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, dy),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                    source: egui::MouseWheelSource::Unknown,
                },
            ]
        };
        for _ in 0..10 {
            frame(&mut view, &channel, wheel(400.0));
        }
        for _ in 0..30 {
            frame(&mut view, &channel, vec![]);
        }
        let first = anchor(&view).unwrap();
        let last = channel.messages.back().unwrap().seq;
        assert!(first < last - 20, "scrolled up: {first} vs {last}");
        for i in 0..10 {
            channel.push(message(1000 + i));
            frame(&mut view, &channel, vec![]);
            frame(&mut view, &channel, vec![]);
            assert_eq!(anchor(&view), Some(first));
        }
        // Back to the bottom: follows again.
        for _ in 0..60 {
            frame(&mut view, &channel, wheel(-4000.0));
        }
        for _ in 0..30 {
            frame(&mut view, &channel, vec![]);
        }
        let before = anchor(&view);
        for i in 0..5 {
            channel.push(message(2000 + i));
            frame(&mut view, &channel, vec![]);
        }
        assert_ne!(anchor(&view), before);
    }

    /// "Go to message" for one whose ID is only on disk.
    #[test]
    fn goes_to_a_message_on_disk_by_its_number() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = test_images(&ctx, &rt, "cv-cold-test");
        let badges = Badges::default();
        let mut channel = Channel::with_limit("c", 5000);
        channel.use_cold_storage(None, 40);
        for i in 0..3000 {
            channel.push(message(i));
        }
        let mut view = ChatView::default();
        let mut frame = |view: &mut ChatView| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, &channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
        };
        for _ in 0..3 {
            frame(&mut view);
        }
        let seq = view.views[&1].index.seq(700);
        assert!(channel.find_message("m700").is_none());
        view.scroll_to_message(1, "m700", Some(seq));
        for _ in 0..6 {
            frame(&mut view);
        }
        let anchor = view.views[&1].memory.anchor;
        assert_eq!(anchor.map(|(seq, _)| seq), Some(seq));
        assert!(view.views[&1].jump.is_none());
    }

    /// Scrolling up past the messages in memory shows the ones kept on
    /// disk, and a timeout greys those out too.
    #[test]
    fn shows_messages_kept_on_disk() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut images = test_images(&ctx, &rt, "cv-cold-test");
        let badges = Badges::default();
        let dir = std::env::temp_dir().join(format!("cv-cold-{}", std::process::id()));
        let pool = chatterino_core::cold::Pool::create(&dir).unwrap();
        let mut channel = Channel::with_limit("c", 5000);
        channel.use_cold_storage(Some(pool), 40);
        for i in 0..3000 {
            channel.push(message(i));
        }
        assert_eq!((channel.messages.len(), channel.total_len()), (40, 3000));
        let mut view = ChatView::default();
        let mut frame = |view: &mut ChatView, channel: &Channel, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                view.show(ui, 1, channel, &mut images, &badges, 0, None);
            });
            out.textures_delta.clear();
        };
        let wheel = |dy: f32| {
            vec![
                egui::Event::PointerMoved(pos2(200.0, 300.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, dy),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                    source: egui::MouseWheelSource::Unknown,
                },
            ]
        };
        for _ in 0..3 {
            frame(&mut view, &channel, vec![]);
        }
        assert_eq!(view.views[&1].index.len(), 3000);
        assert_eq!(view.views[&1].index.cold_len(), 2960);
        frame(&mut view, &channel, wheel(1e9));
        for _ in 0..5 {
            frame(&mut view, &channel, vec![]);
        }
        // The oldest message is at the top, laid out from what was read.
        let oldest = view.views[&1].index.seq(0);
        assert_eq!(view.views[&1].memory.anchor, Some((oldest, 0.0)));
        let shown = channel.message_by_seq(oldest).unwrap();
        assert_eq!(shown.text, message(0).text);
        assert_eq!(view.splits[&1][&oldest].state, (false, false));
        // More messages arrive; the view stays where it is.
        for i in 0..100 {
            channel.push(message(3000 + i));
            frame(&mut view, &channel, vec![]);
        }
        assert_eq!(view.views[&1].index.len(), 3100);
        assert_eq!(view.views[&1].memory.anchor, Some((oldest, 0.0)));

        let mut timeout = Message::system("user0 has been timed out for 10m.");
        timeout.timeout = true;
        timeout.moderation_action = true;
        timeout.set_timeout_user(shown.sender_login());
        channel.add_or_replace_timeout(timeout, Default::default());
        frame(&mut view, &channel, vec![]);
        assert_eq!(view.splits[&1][&oldest].state, (true, false));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
