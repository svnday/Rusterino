//! The buttons at the end of the tab bar: the update button with its popup
//! (`initUpdateButton`, `UpdateDialog`) and the streamer mode icon
//! (`SplitNotebook::updateStreamerModeIcon`). The updater itself is
//! `chatterino_session::updates`.

use std::sync::{Arc, LazyLock};

use chatterino_session::{streamer_mode, updates};
use chatterino_settings::keys;
use gpui::{
    AnyElement, Context, Div, Image, ImageFormat, MouseButton, SharedString, div, img, prelude::*,
    px,
};

use super::ChatWindow;
use super::header::text_tooltip;
use crate::message::theme_color;

fn icon(bytes: &'static [u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec()))
}

static UPDATE_DARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/update-darkMode.svg"
    ))
});
static UPDATE_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/update-lightMode.svg"
    ))
});
static UPDATE_ERROR_DARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/updateError-darkMode.svg"
    ))
});
static UPDATE_ERROR_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/updateError-lightMode.svg"
    ))
});
static STREAMER_DARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/streamerModeEnabledDark.svg"
    ))
});
static STREAMER_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(include_bytes!(
        "../../../../resources/buttons/streamerModeEnabledLight.svg"
    ))
});

impl ChatWindow {
    /// Checks for updates on start, when the beta setting changes and
    /// periodically; closes the app once the updater runs.
    pub(super) fn updater_tick(&mut self, cx: &mut Context<Self>) {
        updates::tick(self.session.settings.get(&keys::BETA_UPDATES));
        if updates::take_quit() {
            self.app_quits();
            self.session.save_layout();
            self.session.settings.save();
            cx.quit();
        }
    }

    /// The streamer mode icon and the update button, for the end of the
    /// tab bar.
    pub(super) fn tab_bar_buttons(&self, zoom: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let light = self.theme.is_light;
        let hover = theme_color(self.theme.tabs.regular.backgrounds.hover);
        let button = |id: &'static str, image: Arc<Image>, tooltip: &'static str| {
            div()
                .id(id)
                .flex_none()
                .size(px(22.0 * zoom))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.0))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .tooltip(move |_, cx| text_tooltip(tooltip.into(), cx))
                .child(img(image).size(px(18.0 * zoom)))
        };
        let mut out = Vec::new();
        let snap = updates::snapshot();
        if snap.status.shows_button() && !snap.dismissed {
            let image = match (snap.status.is_error(), light) {
                (true, true) => UPDATE_ERROR_LIGHT.clone(),
                (true, false) => UPDATE_ERROR_DARK.clone(),
                (false, true) => UPDATE_LIGHT.clone(),
                (false, false) => UPDATE_DARK.clone(),
            };
            out.push(
                button("update-button", image, "Update")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.update_popup = !this.update_popup;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if streamer_mode::is_active(&self.session.settings) {
            let image = if light {
                STREAMER_LIGHT.clone()
            } else {
                STREAMER_DARK.clone()
            };
            // `onStreamerModeClicked`: the streamer mode settings.
            out.push(
                button("streamer-mode", image, "Streamer Mode")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_settings(
                            chatterino_session::settings_pages::tabs::Preference::StreamerMode,
                            cx,
                        );
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// The update popup under the button, while open.
    pub(super) fn update_overlay(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.update_popup {
            return None;
        }
        let snap = updates::snapshot();
        if !snap.status.shows_button() || snap.dismissed {
            self.update_popup = false;
            return None;
        }
        let header = &self.theme.splits.header;
        let hover = theme_color(self.theme.tabs.regular.backgrounds.hover);
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px(px(10.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(theme_color(header.border))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(label)
        };
        let mut buttons = div().flex().justify_end().gap(px(6.0));
        if snap.status == updates::Status::UpdateAvailable {
            let label = if updates::install_kind() == updates::InstallKind::Manual {
                "Yes"
            } else {
                "Install"
            };
            buttons = buttons.child(button("update-install", label).on_click(cx.listener(
                |this, _, _, cx| {
                    updates::install();
                    this.update_popup = false;
                    cx.notify();
                },
            )));
        }
        buttons = buttons.child(button("update-dismiss", "Dismiss").on_click(cx.listener(
            |this, _, _, cx| {
                updates::dismiss();
                this.update_popup = false;
                cx.notify();
            },
        )));
        // Under the window's buttons, wherever the tab bar is.
        let top = self.account_popup_origin(250.0).y;
        let popup = div()
            .id("update-popup")
            .absolute()
            .top(top)
            .right(px(4.0))
            .w(px(250.0))
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(theme_color(header.border))
            .bg(theme_color(header.background))
            .text_color(theme_color(header.text))
            .text_size(px(13.0))
            // Clicks on the popup stay in it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(
                updates::status_text(&snap)
                    .split('\n')
                    .map(|line| {
                        div()
                            .min_h(px(8.0))
                            .child(SharedString::from(line.to_owned()))
                    })
                    .collect::<Vec<_>>(),
            )
            .child(buttons);
        // `WindowDeactivateAction::Delete`: a click elsewhere closes it.
        Some(
            div()
                .absolute()
                .inset_0()
                // A click on the update button only closes the popup.
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.update_popup = false;
                        cx.notify();
                    }),
                )
                .child(popup),
        )
    }
}
