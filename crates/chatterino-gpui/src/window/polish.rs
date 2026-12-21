//! The GPUI-only polish: a Windows Mica backdrop behind the chrome,
//! soft shadows under popups and menus, and a short fade when they
//! open. `Reduce motion` turns the fades off.

use std::time::Duration;

use chatterino_settings::keys;
use gpui::{
    Animation, AnimationExt, BoxShadow, Div, IntoElement as _, Rgba, Styled,
    WindowBackgroundAppearance, hsla, point, px,
};

use super::ChatWindow;

/// Corner radius of popups, menus and dialogs.
pub(super) const POPUP_RADIUS: f32 = 8.0;
/// How long a popup fades in.
const FADE: Duration = Duration::from_millis(110);
/// How opaque the chrome stays over the Mica backdrop.
const CHROME_ALPHA: f32 = 0.6;

/// "Reduce motion": the setting, or Windows' "Animation effects" turned
/// off (Settings > Accessibility > Visual effects), which apps are
/// expected to follow.
pub(super) fn reduce_motion(settings: &chatterino_settings::Settings) -> bool {
    settings.get(&keys::REDUCE_MOTION) || !system_animations()
}

#[cfg(windows)]
fn system_animations() -> bool {
    chatterino_browser::system_animations()
}

#[cfg(not(windows))]
fn system_animations() -> bool {
    true
}

/// A soft, blurred drop shadow for floating panels.
pub(super) fn popup_shadow() -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: hsla(0.0, 0.0, 0.0, 0.18),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(4.0),
            spread_radius: px(0.0),
            inset: false,
        },
        BoxShadow {
            color: hsla(0.0, 0.0, 0.0, 0.32),
            offset: point(px(0.0), px(10.0)),
            blur_radius: px(28.0),
            spread_radius: px(-2.0),
            inset: false,
        },
    ]
}

/// What is behind a Prism window (Windows only).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Prism {
    /// Not Prism: Mica or opaque, as the Mica setting says.
    Off,
    /// The desktop blurred, with almost no tint.
    Blur,
    /// The desktop as it is.
    Clear,
}

impl Prism {
    pub(super) fn from_settings(
        look: super::looks::Look,
        settings: &chatterino_settings::Settings,
    ) -> Self {
        if !see_through(look, settings) {
            return Prism::Off;
        }
        if chatterino_session::theme_colors::transparency(settings).blur() {
            Prism::Blur
        } else {
            Prism::Clear
        }
    }
}

/// Whether the window is see-through: always with Prism, with the
/// Transparency option in any look. Windows only.
pub(super) fn see_through(
    look: super::looks::Look,
    settings: &chatterino_settings::Settings,
) -> bool {
    cfg!(windows)
        && (look.blurred_backdrop() || chatterino_session::theme_colors::transparency(settings).on)
}

/// The appearance a window asks GPUI for. Every Prism kind makes GPUI
/// clear to see-through pixels; [`set_prism`] then fills the window.
pub(super) fn backdrop(mica: bool, prism: Prism) -> WindowBackgroundAppearance {
    match prism {
        Prism::Blur => WindowBackgroundAppearance::Blurred,
        Prism::Clear => WindowBackgroundAppearance::Transparent,
        Prism::Off if mica && cfg!(windows) => WindowBackgroundAppearance::MicaBackdrop,
        Prism::Off => WindowBackgroundAppearance::Opaque,
    }
}

/// The DWM side of a Prism window: the frame over the whole window
/// (without it a backdrop only shows in the title bar strip) and the
/// system backdrop kind. Logged, to check on a user's machine.
#[cfg(windows)]
pub(super) fn set_prism(window: &gpui::Window, prism: Prism, mica: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // `Window` has its own `window_handle` (the GPUI handle); this is the
    // OS one.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        tracing::warn!("prism backdrop: no window handle");
        return;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return;
    };
    // An extended frame without a system backdrop makes DWM paint its
    // solid caption color behind the app (the dark gray / accent blue
    // seen on Windows 11), so see-through windows keep the plain frame
    // and rely on GPUI's see-through swapchain alone. (Windows acrylic,
    // backdrop type 3, tinted the whole window blue while focused, so
    // it's gone.)
    let (extend, kind) = match prism {
        Prism::Blur | Prism::Clear => (false, 1),
        Prism::Off => (false, if mica { 2 } else { 1 }),
    };
    let (frame, set) = chatterino_browser::set_frosted_backdrop(win.hwnd.get(), extend, kind);
    tracing::warn!(
        "prism backdrop {prism:?}: extend frame hr={frame:#x}, backdrop type {kind} hr={set:#x}"
    );
}

/// Applies "Always on top" to an open window. GPUI's `Floating` kind does
/// nothing on Windows, so the OS call is made here.
#[cfg(windows)]
pub(super) fn set_top_most(window: &gpui::Window, top_most: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(win) = handle.as_raw()
    {
        chatterino_browser::set_topmost(win.hwnd.get(), top_most);
    }
}

#[cfg(not(windows))]
pub(super) fn set_top_most(_window: &gpui::Window, _top_most: bool) {}

#[cfg(not(windows))]
pub(super) fn set_prism(_window: &gpui::Window, _prism: Prism, _mica: bool) {}

impl ChatWindow {
    /// Whether the main window has the Mica backdrop (takes effect on
    /// the next start; the chrome follows at once).
    pub(super) fn mica(&self) -> bool {
        cfg!(windows) && self.session.settings.get(&keys::WINDOW_MICA)
    }

    /// A chrome color: see-through enough for Mica to show.
    pub(super) fn chrome(&self, color: Rgba) -> Rgba {
        if let Some(alpha) = self.glass_opacity() {
            Rgba {
                a: color.a * alpha * 0.8,
                ..color
            }
        } else if self.mica() {
            Rgba {
                a: color.a * CHROME_ALPHA,
                ..color
            }
        } else {
            color
        }
    }

    /// The color behind everything (the window, the gaps between
    /// splits). Under Prism only a faint tint, so the panels on top are
    /// the one see-through layer: stacked half-clear layers add up to
    /// nearly solid.
    pub(super) fn backdrop_fill(&self, color: Rgba) -> Rgba {
        match self.glass_opacity() {
            Some(alpha) => Rgba {
                a: color.a * alpha * 0.25,
                ..color
            },
            None => self.chrome(color),
        }
    }

    /// Prism on Windows: how opaque its panels are (the
    /// "Prism transparency" setting). `None` for other looks, and where there's
    /// no blurred backdrop to show through.
    pub(super) fn glass_opacity(&self) -> Option<f32> {
        // Live, unlike the held look: the settings' sample can't show it.
        let settings = &self.session.settings;
        see_through(self.look, settings).then(|| {
            let amount = chatterino_session::theme_colors::transparency(settings).amount;
            1.0 - (amount as f32 / 100.0).clamp(0.0, 0.85)
        })
    }

    /// A panel's fill, see-through under Prism so the frosted
    /// desktop shows.
    pub(super) fn glass_fill(&self, color: Rgba) -> Rgba {
        match self.glass_opacity() {
            Some(alpha) => Rgba {
                a: color.a * alpha,
                ..color
            },
            None => color,
        }
    }

    /// A split card's fill: [`Self::glass_fill`], with a soft light
    /// sheen fading down from the top edge on looks that have one
    /// (GPUI draws the gradient on the GPU, so it costs nothing at idle).
    pub(super) fn card_fill(&self, color: Rgba) -> gpui::Background {
        let base = self.glass_fill(color);
        let sheen = self.look.card_sheen();
        if sheen <= 0.0 {
            return base.into();
        }
        let lift = |c: f32| c + (1.0 - c) * sheen;
        let top = Rgba {
            r: lift(base.r),
            g: lift(base.g),
            b: lift(base.b),
            // Glass gets a little more body at the top too.
            a: (base.a + sheen).min(1.0),
        };
        gpui::linear_gradient(
            180.0,
            gpui::linear_color_stop(top, 0.0),
            gpui::linear_color_stop(base, 0.45),
        )
    }

    /// The bright rim of a glass panel, or `fallback` for other looks.
    pub(super) fn glass_rim(&self, fallback: Rgba) -> Rgba {
        if self.look == super::looks::Look::Glass {
            Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.32,
            }
        } else {
            fallback
        }
    }

    /// Rounded corners, a soft shadow and a short fade-in: what a
    /// floating panel gets. `id` must differ per kind of panel so each
    /// one fades when it opens.
    pub(super) fn floating(&self, panel: Div, id: impl Into<gpui::ElementId>) -> gpui::AnyElement {
        let panel = panel.rounded(px(POPUP_RADIUS)).shadow(popup_shadow());
        if reduce_motion(&self.session.settings) {
            return panel.into_any_element();
        }
        panel
            .with_animation(
                id,
                Animation::new(FADE).with_easing(gpui::ease_out_quint()),
                |panel, t| panel.opacity(t),
            )
            .into_any_element()
    }
}
