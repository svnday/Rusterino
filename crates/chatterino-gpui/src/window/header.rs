//! A split's header (`SplitHeader`): its title with the live status, its
//! buttons, and the main menu on "⋮" or a right click.

use chatterino_core::layout::{Split, SplitId};
use chatterino_core::notebook_layout::TAB_LOGO;
use chatterino_core::platform::Platform;
use chatterino_core::split_header::{HeaderSettings, header_text};
use chatterino_core::split_menu::MenuAction;
use std::sync::{Arc, LazyLock};

use chatterino_session::settings_pages::tabs::Preference;
use chatterino_session::split_menu::split_channel_name;
use chatterino_session::streamer_mode;
use chatterino_settings::keys;
use gpui::{
    AnyElement, App, Context, Div, Image, ImageFormat, MouseButton, SharedString, Window, div, img,
    prelude::*, px,
};

use super::ChatWindow;
use super::manage::PromptKind;
use super::zoom::zoomed;
use crate::message::theme_color;

/// A split header's height at zoom 1.
const HEADER_HEIGHT: f32 = 26.0;

/// `SplitHeader::scaleChangedEvent`: its height at `zoom`.
pub(super) fn header_height(zoom: f32) -> f32 {
    (HEADER_HEIGHT * zoom).floor()
}

impl ChatWindow {
    /// `SplitHeader::updateChannelText`: the title and its tooltip.
    fn header_title(&self, split: &Split) -> (String, String) {
        let s = &self.session.settings;
        let channel = split_channel_name(split).and_then(|c| self.session.state.channel(&c));
        let (title, tooltip) = match channel {
            None => ("<empty>".to_owned(), String::new()),
            Some(channel) if channel.is_special() => (super::split_title(split), String::new()),
            Some(channel) => header_text(
                channel,
                HeaderSettings {
                    uptime: s.get(&keys::HEADER_UPTIME),
                    viewer_count: s.get(&keys::HEADER_VIEWER_COUNT),
                    game: s.get(&keys::HEADER_GAME),
                    stream_title: s.get(&keys::HEADER_STREAM_TITLE),
                    hide_viewer_count_and_duration: streamer_mode::hides(
                        s,
                        &keys::STREAMER_MODE_HIDE_VIEWER_COUNT_AND_DURATION,
                    ),
                    name_mode: chatterino_session::pinned::name_mode(s),
                },
            ),
        };
        // " - filtered" when the split has filters.
        let title = if !split.filters.is_empty() {
            format!("{title} - filtered")
        } else {
            title
        };
        (title, tooltip)
    }

    pub(super) fn split_header(&self, split: &Split, cx: &mut Context<Self>) -> Div {
        let colors = &self.theme.splits.header;
        // `SplitHeader::paintEvent`: the focused split's header stands out.
        let focused = self.focus_split == Some(split.id);
        let (background, border, text) = if focused {
            (
                colors.focused_background,
                colors.focused_border,
                colors.focused_text,
            )
        } else {
            (colors.background, colors.border, colors.text)
        };
        let split_id = split.id;
        let z = zoomed(self.style.zoom);
        let hover = theme_color(colors.border);
        let button = |name: &'static str, label: &'static str| {
            div()
                .id((name, split_id))
                // Over the title: its clicks stay with the button.
                .occlude()
                .flex_none()
                .px(z(7.0))
                .rounded(px(3.0))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(label)
        };
        let (title, tooltip) = self.header_title(split);
        let tooltip = SharedString::from(tooltip);
        div()
            .h(px(header_height(self.style.zoom)))
            .w_full()
            .flex()
            .flex_none()
            .items_center()
            .text_size(z(12.0))
            .bg(self.chrome(theme_color(background)))
            .border_1()
            .border_color(theme_color(border))
            .text_color(theme_color(text))
            // The title takes the room the buttons leave, centered in it,
            // and is cut short with "…" when it doesn't fit
            // (`SplitHeader`'s layout, `ElidedLabel`).
            .child(
                div()
                    .id(("split-title", split_id))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(z(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    // `SplitHeader::mouseDoubleClickEvent`: change the channel.
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        // A drag of the header (`Split::drag`) is no click.
                        if !this.drag_just_ended() && event.click_count() >= 2 {
                            this.open_prompt(PromptKind::ChangeChannel(split_id), cx);
                        }
                    }))
                    // `Split::drag`: the header picks the split up.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            this.split_header_pressed(split_id, event, cx);
                            cx.notify();
                        }),
                    )
                    // A right click opens the main menu.
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            this.open_split_menu(split_id, event.position, cx);
                        }),
                    )
                    // `SplitHeader::mousePressEvent`: a middle click opens
                    // the stream.
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| {
                            this.split_menu_action(split_id, MenuAction::OpenInBrowser, cx);
                        }),
                    )
                    .when(!tooltip.is_empty(), |title| {
                        let hovered = split.clone();
                        title
                            .tooltip(self.header_tooltip(split, tooltip))
                            .on_hover(cx.listener(move |this, hovered_now: &bool, _, cx| {
                                this.header_hovered(&hovered, *hovered_now);
                                cx.notify();
                            }))
                    })
                    // Whose chat it is, for sites other than Twitch.
                    .when_some(split.header_logo(), |title, platform| {
                        title
                            .gap(z(5.0))
                            .child(img(platform_logo(platform)).flex_none().size(z(TAB_LOGO)))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .max_w_full()
                            .truncate()
                            .child(SharedString::from(title)),
                    ),
            )
            // Cut off in a split too narrow for them, so the buttons after
            // them stay in view.
            .child(
                div()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .overflow_hidden()
                    .children(self.header_extras(split, cx)),
            )
            .child(button("split-menu-button", "⋮").on_click(cx.listener(
                move |this, event: &gpui::ClickEvent, _, cx| {
                    this.open_split_menu(split_id, event.position(), cx);
                },
            )))
            // One docked over a browser stays the only one there.
            .when(self.window().docked.is_none(), |header| {
                header
                    .child(
                        button("add-split", "+").on_click(cx.listener(move |this, _, _, cx| {
                            this.open_prompt(PromptKind::AddSplit(Some(split_id)), cx);
                        })),
                    )
                    .child(button("close-split", "×").on_click(
                        cx.listener(move |this, _, _, cx| this.close_split(split_id, cx)),
                    ))
            })
    }
}

/// A plain text tooltip.
struct TextTooltip(SharedString);

impl Render for TextTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(360.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(3.0))
            .bg(gpui::rgb(0x1e1e1e))
            .border_1()
            .border_color(gpui::rgb(0x505050))
            .text_size(px(12.0))
            .text_color(gpui::rgb(0xe0e0e0))
            .children(
                self.0
                    .lines()
                    .map(|line| {
                        div()
                            .min_h(px(14.0))
                            .child(SharedString::from(line.to_owned()))
                    })
                    .collect::<Vec<_>>(),
            )
    }
}

pub(super) fn text_tooltip(text: SharedString, cx: &mut App) -> gpui::AnyView {
    cx.new(|_| TextTooltip(text)).into()
}

/// An SVG from `resources/buttons`, drawn once.
fn icon(bytes: &'static [u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec()))
}

/// The logo of a chat's site.
pub(super) fn platform_logo(platform: Platform) -> Arc<Image> {
    static LOGOS: LazyLock<[Arc<Image>; Platform::ALL.len()]> =
        LazyLock::new(|| Platform::ALL.map(|p| icon(p.logo_svg())));
    LOGOS[platform as usize].clone()
}

static MODERATION_ON_DARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/moderationEnabled-darkMode.svg"
    ))
});
static MODERATION_ON_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/moderationEnabled-lightMode.svg"
    ))
});
static MODERATION_OFF_DARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/moderationDisabled-darkMode.svg"
    ))
});
static MODERATION_OFF_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/moderationDisabled-lightMode.svg"
    ))
});
static CHATTERS_DARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/chatters-darkMode.svg"
    ))
});
static CHATTERS_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/chatters-lightMode.svg"
    ))
});

impl ChatWindow {
    /// `SplitHeader::updateIcons` and `updateRoomModes`: the room modes,
    /// and for moderators the moderation and chatter list buttons.
    fn header_extras(&self, split: &Split, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some(channel) = split_channel_name(split)
            .and_then(|c| self.session.state.channel(&c))
            .filter(|c| !c.is_special())
        else {
            return out;
        };
        let split_id = split.id;
        let z = zoomed(self.style.zoom);
        let is_mod = self.session.has_mod_rights(channel);
        let hover = theme_color(self.theme.splits.header.border);
        let icon_button = |name: &'static str, image: Arc<Image>, tooltip: &'static str| {
            div()
                .id((name, split_id))
                // Over the title: its clicks stay with the button.
                .occlude()
                .flex_none()
                .size(z(20.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.0))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .tooltip(move |_, cx| text_tooltip(tooltip.into(), cx))
                .child(img(image).size(z(16.0)))
        };
        // `modeButton_`: the modes; moderators change them from its menu
        // (`createChatModeMenu`).
        // `pinButton_`.
        out.extend(self.pin_button(split, cx));
        let modes = self.session.header_room_modes(channel);
        if !modes.is_empty() {
            let text = div()
                .id(("room-modes", split_id))
                .occlude()
                .flex_none()
                .px(z(4.0))
                .rounded(px(3.0))
                .text_size(z(10.0))
                .line_height(z(11.0))
                .opacity(0.8)
                .tooltip(|_, cx| text_tooltip("Room modes".into(), cx))
                .children(
                    modes
                        .lines()
                        .map(|line| div().child(SharedString::from(line.to_owned())))
                        .collect::<Vec<_>>(),
                );
            let text = if is_mod && channel.is_twitch() {
                text.cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        this.open_room_mode_menu(split_id, event.position(), cx);
                    }))
            } else {
                text
            };
            out.push(text.into_any_element());
        }
        let light = self.theme.is_light;
        // `moderationButton_`: for mods, or while moderation mode is on,
        // which takes buttons to show.
        let moderation_mode = split.moderation_mode && self.moderation_style.is_some();
        if is_mod || moderation_mode {
            let image = match (moderation_mode, light) {
                (true, false) => MODERATION_ON_DARK.clone(),
                (true, true) => MODERATION_ON_LIGHT.clone(),
                (false, false) => MODERATION_OFF_DARK.clone(),
                (false, true) => MODERATION_OFF_LIGHT.clone(),
            };
            out.push(
                icon_button("moderation-mode", image, "Moderation mode")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.moderation_button_clicked(split_id, cx);
                    }))
                    .on_aux_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                        if event.is_right_click() || event.is_middle_click() {
                            this.open_settings(Preference::ModerationActions, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        // The chatter list button, for mods.
        if is_mod && channel.is_twitch() {
            let image = if light {
                CHATTERS_LIGHT.clone()
            } else {
                CHATTERS_DARK.clone()
            };
            out.push(
                icon_button("chatter-list", image, "Chatter list")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.split_menu_action(split_id, MenuAction::ChatterList, cx);
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// A left click on `moderationButton_` turns moderation mode on or
    /// off. While there are no buttons to show it opens their settings.
    fn moderation_button_clicked(&mut self, split: SplitId, cx: &mut Context<Self>) {
        if self.moderation_style.is_none() {
            self.open_settings(Preference::ModerationActions, cx);
            if self.split_by_id(split).is_some_and(|s| s.moderation_mode) {
                return;
            }
        }
        self.split_menu_action(split, MenuAction::ToggleModerationMode, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::header_height;

    #[test]
    fn the_header_grows_with_the_zoom_in_whole_pixels() {
        assert_eq!(header_height(1.0), 26.0);
        assert_eq!(header_height(1.4), 36.0);
        assert_eq!(header_height(0.5), 13.0);
    }
}
