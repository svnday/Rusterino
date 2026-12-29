//! Chatterino's settings, stored in `settings.json` in the same format as
//! the C++ app (pajlada/settings), so the files are interchangeable.
//!
//! Ported from `singletons/Settings.{hpp,cpp}`, `common/ChatterinoSetting.hpp`
//! and pajlada/settings' `SettingManager` and `Backup`.
//!
//! ```
//! use chatterino_settings::{Settings, keys};
//!
//! let mut settings = Settings::in_memory();
//! assert!(settings.get(&keys::SHOW_TIMESTAMPS));
//! settings.set(&keys::SHOW_TIMESTAMPS, false);
//! assert!(!settings.get(&keys::SHOW_TIMESTAMPS));
//! ```

pub mod enums;
pub mod files;
pub mod hotkeys;
pub mod image_uploader;
pub mod keys;
pub mod nicknames;
mod store;
mod value;

pub use files::BACKUP_SLOTS;
pub use store::{
    BackupFile, BackupState, FILE_NAME, LoadError, SaveResult, Settings, find_backups,
    restore_backup,
};
pub use value::{SettingValue, Size, TimeoutButton};

/// A setting's path and default, like a C++ `ChatterinoSetting<T>`
/// declaration. The value itself lives in [`Settings`].
pub struct Setting<T> {
    pub path: &'static str,
    default: fn() -> T,
}

impl<T> Setting<T> {
    pub const fn new(path: &'static str, default: fn() -> T) -> Self {
        Self { path, default }
    }

    pub fn default(&self) -> T {
        (self.default)()
    }
}

/// `Settings::getClampedUiScale`.
pub fn clamped_ui_scale(settings: &Settings) -> f32 {
    settings.get(&keys::UI_SCALE).clamp(0.2, 10.0)
}

/// `getUsernameBoldness`: the legacy `boldScale` mapped to the nearest
/// OpenType weight, using Qt's table and its early stop.
pub fn username_boldness(bold_scale: f32) -> i32 {
    const MAP: [(i32, i32); 9] = [
        (0, 100),
        (12, 200),
        (25, 300),
        (50, 400),
        (57, 500),
        (63, 600),
        (75, 700),
        (81, 800),
        (87, 900),
    ];
    // `IntSetting` reads the float setting as an int.
    let target = bold_scale as i32;
    let mut result = 500;
    let mut closest = i32::MAX;
    for (old, new) in MAP {
        let dist = (old - target).abs();
        if dist < closest {
            result = new;
            closest = dist;
        } else {
            break;
        }
    }
    result
}

/// `Settings::setClampedUiScale`.
pub fn set_clamped_ui_scale(settings: &mut Settings, value: f32) {
    settings.set(&keys::UI_SCALE, value.clamp(0.2, 10.0));
}

/// How much a zoom key or a notch of Ctrl+wheel changes a scale.
pub const ZOOM_STEP: f32 = 0.1;

/// Zooming with the keys or Ctrl+wheel (`Settings::setClampedUiScale`).
/// It isn't an edit in the settings dialog: Cancel keeps it.
pub fn zoom_ui(settings: &mut Settings, scale: f32) {
    // In floats, steps of 0.1 add up to numbers like 1.3000001.
    let scale = (scale * 1000.0).round() / 1000.0;
    settings.change_for_good(|settings| set_clamped_ui_scale(settings, scale));
}

/// `BaseWindow::wheelEvent`: how a Ctrl+wheel event moved `x` and `y`
/// changes a scale. One step however far it turned, none sideways.
pub fn wheel_zoom_step(x: f32, y: f32) -> Option<f32> {
    (x == 0.0 && y != 0.0).then(|| ZOOM_STEP.copysign(y))
}

/// `Settings::getClampedOverlayScale`.
pub fn clamped_overlay_scale(settings: &Settings) -> f32 {
    settings.get(&keys::OVERLAY_SCALE_FACTOR).clamp(0.2, 10.0)
}

/// `Settings::setClampedOverlayScale`.
pub fn set_clamped_overlay_scale(settings: &mut Settings, value: f32) {
    settings.set(&keys::OVERLAY_SCALE_FACTOR, value.clamp(0.2, 10.0));
}

/// Zooming in an overlay window, as [`zoom_ui`] in the others: Cancel in
/// the settings dialog keeps it.
pub fn zoom_overlay(settings: &mut Settings, scale: f32) {
    settings.change_for_good(|settings| set_clamped_overlay_scale(settings, scale));
}

/// `Settings::shouldSendHelixChat`.
pub fn should_send_helix_chat(settings: &Settings) -> bool {
    settings.get(&keys::CHAT_SEND_PROTOCOL) == enums::ChatSendProtocol::Helix
}

/// `Settings::isMutedChannel`: case-insensitive.
pub fn is_muted_channel(settings: &Settings, channel: &str) -> bool {
    settings
        .get(&keys::MUTED_CHANNELS)
        .iter()
        .any(|c| c.eq_ignore_ascii_case(channel))
}

/// `Settings::mute`: does nothing if it's already muted.
pub fn mute_channel(settings: &mut Settings, channel: &str) {
    if is_muted_channel(settings, channel) {
        return;
    }
    let mut muted = settings.get(&keys::MUTED_CHANNELS);
    muted.push(channel.to_owned());
    settings.set(&keys::MUTED_CHANNELS, muted);
}

/// `Settings::unmute`: removes every case-insensitive match.
pub fn unmute_channel(settings: &mut Settings, channel: &str) {
    let mut muted = settings.get(&keys::MUTED_CHANNELS);
    muted.retain(|c| !c.eq_ignore_ascii_case(channel));
    settings.set(&keys::MUTED_CHANNELS, muted);
}

/// `Settings::toggleMutedChannel`. Returns whether the channel is now muted.
pub fn toggle_muted_channel(settings: &mut Settings, channel: &str) -> bool {
    if is_muted_channel(settings, channel) {
        unmute_channel(settings, channel);
        false
    } else {
        mute_channel(settings, channel);
        true
    }
}

#[cfg(test)]
mod tests;
