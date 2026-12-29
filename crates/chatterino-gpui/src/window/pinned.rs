//! The pinned message banner between a split's header and its messages
//! (`PinnedMessageWidget`), the header's pin button that toggles it, and
//! the banner's mod menu. When it shows and what it says comes from
//! `chatterino_session::pinned`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex};

use chatterino_core::layout::{Split, SplitId};
use chatterino_core::theme::Rgba;
use chatterino_session::commands::pin;
use chatterino_session::pinned::{PinMenuPick, banner_text};
use chatterino_session::split_menu::split_channel_name;
use gpui::{
    AnyElement, Context, Div, FontWeight, Image, ImageFormat, Pixels, ScrollHandle, SharedString,
    div, img, prelude::*, px,
};

use super::ChatWindow;
use super::header::text_tooltip;
use super::zoom::zoomed;
use crate::message::theme_color;

/// `SplitHeader`'s `UNSELECTED_BUTTON_LIGHT` / `_DARK`.
const UNSELECTED_LIGHT: Rgba = [0x42, 0x42, 0x42, 0xff];
const UNSELECTED_DARK: Rgba = [0xc0, 0xc0, 0xc0, 0xff];
/// `SplitBanner::MUTED_STYLE`.
const MUTED: u32 = 0xadadb8;
/// `messageMaxHeight_`.
const MESSAGE_MAX_HEIGHT: f32 = 110.0;

/// `pinnedMessage-chat.svg` in each color it was drawn in.
static PIN_ICONS: LazyLock<Mutex<HashMap<Rgba, Arc<Image>>>> = LazyLock::new(Mutex::default);

fn pin_icon(color: Rgba) -> Arc<Image> {
    let mut icons = PIN_ICONS.lock().unwrap_or_else(|e| e.into_inner());
    icons
        .entry(color)
        .or_insert_with(|| {
            let [r, g, b, _] = color;
            let svg = include_str!("../../../../resources/buttons/pinnedMessage-chat.svg")
                .replace("#424242", &format!("#{r:02x}{g:02x}{b:02x}"));
            Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
        })
        .clone()
}

/// Where a long pinned message is scrolled to.
#[derive(Clone, Default)]
pub(super) struct PinScroll {
    handle: ScrollHandle,
    /// The same when the wheel was last turned over it.
    seen: Rc<Cell<Pixels>>,
    /// The id of the message, while it shows.
    of: Rc<RefCell<Option<String>>>,
}

impl PinScroll {
    /// Starts at the top again when another message shows, or none.
    fn show(&self, message: Option<&str>) {
        if self.of.borrow().as_deref() != message {
            self.of.replace(message.map(str::to_owned));
            self.handle.set_offset(Default::default());
            self.seen.take();
        }
    }

    /// Whether the turn of the wheel that it just got has moved it.
    fn moved(&self) -> bool {
        self.moved_to(-self.handle.offset().y, self.handle.max_offset().y)
    }

    fn moved_to(&self, at: Pixels, max: Pixels) -> bool {
        // Only the next frame puts it back between its ends.
        let at = at.min(max).max(px(0.0));
        self.seen.replace(at) != at
    }
}

impl ChatWindow {
    /// Brings the shown splits' banners, in every window, up to date
    /// with their channels' pins. Called every tick.
    pub(super) fn update_pinned_banners(&mut self) {
        let shown: Vec<(SplitId, String)> = self
            .session
            .layout
            .windows
            .iter()
            .filter_map(|window| {
                let tabs = &window.tabs;
                tabs.iter().find(|t| t.selected).or(tabs.first())
            })
            .flat_map(|tab| tab.splits.splits())
            .filter_map(|split| Some((split.id, split_channel_name(split)?)))
            .collect();
        for (id, channel) in shown {
            let banner = self.pinned_banners.entry(id).or_default();
            self.session.update_pinned_banner(banner, &channel);
        }
    }

    fn banner_visible(&self, split: SplitId) -> bool {
        self.pinned_banners.get(&split).is_some_and(|b| b.visible())
    }

    /// `SplitHeader::pinButton_`: shown while the channel has a pin,
    /// accented while the banner shows; a click toggles the banner.
    pub(super) fn pin_button(&self, split: &Split, cx: &mut Context<Self>) -> Option<AnyElement> {
        let channel = split_channel_name(split)?;
        self.session.services.pinned(&channel)?;
        let split_id = split.id;
        let z = zoomed(self.style.zoom);
        let color = if self.banner_visible(split_id) {
            self.theme.accent
        } else if self.theme.is_light {
            UNSELECTED_LIGHT
        } else {
            UNSELECTED_DARK
        };
        let hover = theme_color(self.theme.splits.header.border);
        Some(
            div()
                .id(("pin-button", split_id))
                .occlude()
                .flex_none()
                .size(z(20.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.0))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .tooltip(|_, cx| text_tooltip("Toggle pinned message".into(), cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(banner) = this.pinned_banners.get_mut(&split_id) {
                        banner.toggle();
                    }
                    cx.notify();
                }))
                .child(img(pin_icon(color)).size(z(16.0)))
                .into_any_element(),
        )
    }

    /// The banner under the header, while it shows.
    pub(super) fn pinned_banner(&self, split: &Split, cx: &mut Context<Self>) -> Option<Div> {
        let channel = split_channel_name(split)?;
        let pin = self.session.services.pinned(&channel);
        let pin = pin.filter(|_| self.banner_visible(split.id));
        let scroll = self.splits.get(&split.id)?.pin_scroll.clone();
        scroll.show(pin.map(|pin| pin.message_id.as_str()));
        let pin = pin?;
        let is_mod = self
            .session
            .state
            .channel(&channel)
            .is_some_and(|c| self.session.has_mod_rights(c));
        let text = banner_text(pin, &self.session.settings);
        let colors = self.theme.splits.header;
        let split_id = split.id;
        let z = zoomed(self.style.zoom);
        let hover = theme_color(colors.border);
        let menu = is_mod.then(|| {
            div()
                .id(("pin-menu", split_id))
                .flex_none()
                .px(z(6.0))
                .rounded(px(3.0))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .tooltip(|_, cx| text_tooltip("Mod options".into(), cx))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    this.open_pin_menu(split_id, event.position(), cx);
                }))
                .child("⋮")
        });
        let title = div()
            .flex()
            .items_center()
            .text_size(z(12.5))
            .child("Pinned by ")
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    // Cut short in a narrow split, so the menu fits.
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(text.pinned_by)),
            )
            .child(div().flex_1())
            .children(menu);
        let message = div()
            .id(("pin-message", split_id))
            .max_h(z(MESSAGE_MAX_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&scroll.handle)
            // The banners around it scroll only when it is at its end.
            .on_scroll(move |_, _, cx| {
                if scroll.moved() {
                    cx.stop_propagation();
                }
            })
            .text_size(z(14.5))
            .child(SharedString::from(text.message));
        let footer = div()
            .flex()
            .text_size(z(12.0))
            .text_color(gpui::rgb(MUTED))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(text.footer)),
            )
            .children(
                text.countdown
                    .map(|left| div().flex_none().child(SharedString::from(left))),
            );
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(z(3.0))
                .px(z(8.0))
                .py(z(6.0))
                .font_family(self.style.font.clone())
                .line_height(gpui::relative(1.3))
                .text_color(theme_color(colors.text))
                .bg(theme_color(colors.background))
                // `SplitBanner::paintEvent`'s top border and the bottom one.
                .border_t_1()
                .border_b_1()
                .border_color(theme_color(colors.border))
                .child(title)
                .child(message)
                .child(footer),
        )
    }

    /// What was picked in the banner's mod menu.
    pub(super) fn pin_menu_picked(
        &mut self,
        split: SplitId,
        pick: PinMenuPick,
        cx: &mut Context<Self>,
    ) {
        let Some(channel) = self.split_by_id(split).and_then(split_channel_name) else {
            return;
        };
        match pick {
            PinMenuPick::Unpin => pin::unpin_current(self, &channel),
            PinMenuPick::UnpinAfter(secs) => pin::update_pinned(self, &channel, secs),
            PinMenuPick::Hide => {
                if let Some(banner) = self.pinned_banners.get_mut(&split) {
                    banner.hide();
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_pin_scrolls_before_the_banners_do() {
        let scroll = PinScroll::default();
        let turn = |at, max| scroll.moved_to(px(at), px(max));
        assert!(turn(57.0, 61.02));
        assert!(turn(114.0, 61.02), "the rest of the way");
        assert!(!turn(118.02, 61.02), "at the end");
        assert!(turn(4.02, 61.02), "and back");
        assert!(turn(-52.98, 61.02));
        assert!(!turn(-57.0, 61.02));
        assert!(!turn(57.0, 0.0), "all of it is in view");
    }

    #[test]
    fn a_pin_starts_at_the_top() {
        let scroll = PinScroll::default();
        let down = gpui::point(px(0.0), px(-57.0));
        scroll.show(Some("1"));
        for (next, at) in [(Some("1"), down), (Some("2"), Default::default())] {
            scroll.handle.set_offset(down);
            scroll.show(next);
            assert_eq!(scroll.handle.offset(), at);
        }
        // Hidden and shown again.
        scroll.handle.set_offset(down);
        scroll.show(None);
        scroll.show(Some("2"));
        assert_eq!(scroll.handle.offset(), Default::default());
        assert!(!scroll.moved_to(px(0.0), px(50.0)));
    }
}
