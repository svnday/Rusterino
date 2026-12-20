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

/// The backdrop a new main window asks for. Prism asks for Mica too:
/// that makes GPUI clear to see-through pixels, and [`set_frosted`] then
/// swaps Mica for acrylic and lets it fill the window.
pub(super) fn backdrop(enabled: bool, blurred: bool) -> WindowBackgroundAppearance {
    if (blurred || enabled) && cfg!(windows) {
        WindowBackgroundAppearance::MicaBackdrop
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

/// Prism's frosted backdrop over the whole window (Windows 11), or back
/// to Mica (`mica`) or none. GPUI's own `Blurred` only tints the title
/// bar area: the DWM frame has to cover the window for it to show.
#[cfg(windows)]
pub(super) fn set_frosted(window: &gpui::Window, on: bool, mica: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // `Window` has its own `window_handle` (the GPUI handle); this is the
    // OS one.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    if let RawWindowHandle::Win32(win) = handle.as_raw() {
        chatterino_browser::set_frosted_backdrop(win.hwnd.get(), on, if mica { 2 } else { 1 });
    }
}

#[cfg(not(windows))]
pub(super) fn set_frosted(_window: &gpui::Window, _on: bool, _mica: bool) {}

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
        (self.look == super::looks::Look::Glass && cfg!(windows)).then(|| {
            1.0 - (self.session.settings.get(&keys::GLASS_TRANSPARENCY) as f32 / 100.0)
                .clamp(0.0, 0.85)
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

    /// The bright rim of a glass panel, or `fallback` for other looks.
    pub(super) fn glass_rim(&self, fallback: Rgba) -> Rgba {
        if self.look == super::looks::Look::Glass {
            Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.22,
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
        if self.session.settings.get(&keys::REDUCE_MOTION) {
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
