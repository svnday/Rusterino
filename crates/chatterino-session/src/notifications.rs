//! What highlights and channels going live set off besides their
//! messages: sounds, toasts and a flashing taskbar button. Each renderer
//! calls these once per frame and flashes its window when asked to.

use chatterino_core::highlights::{DEFAULT_SOUNDS, Sound};
use chatterino_settings::{Settings, keys};

use crate::Session;

impl Session {
    /// `actuallyTriggerHighlights`: plays each highlight's sound, unless
    /// streamer mode mutes mentions or the channel is muted. The sound
    /// plays while the app is `focused` only with "Play highlight sound
    /// even when Chatterino is focused". Returns whether to flash the
    /// taskbar (`WindowManager::sendAlert`).
    pub fn trigger_highlights(&mut self, focused: bool) -> bool {
        if self.state.alerts.is_empty() {
            return false;
        }
        let mute_mentions =
            crate::streamer_mode::hides(&self.settings, &keys::STREAMER_MODE_MUTE_MENTIONS);
        let muted = self.settings.get(&keys::MUTED_CHANNELS);
        let play = !focused || self.settings.get(&keys::HIGHLIGHT_ALWAYS_PLAY_SOUND);
        let mut alert = false;
        for a in self.state.alerts.drain(..) {
            if mute_mentions || is_muted_channel(&muted, &a.channel) {
                continue;
            }
            if play && let Some(sound) = &a.sound {
                crate::sound::play(sound);
            }
            alert |= a.window_alert;
        }
        alert
    }

    /// `NotificationController::notifyTwitchChannelLive`'s effects: a
    /// toast and the notification sound. Returns whether to flash the
    /// taskbar.
    pub fn send_live_notifications(&mut self) -> bool {
        let mut flash = false;
        for alert in self.services.take_alerts() {
            let s = &self.settings;
            if alert.outcome.toast {
                crate::toasts::send(
                    &self.runtime,
                    chatterino_providers::http_client(),
                    self.helix.clone(),
                    crate::toasts::Toast {
                        channel: alert.channel.clone(),
                        title: alert.title.clone(),
                        reaction: s.get(&keys::OPEN_FROM_TOAST),
                        custom_scheme: s.get(&keys::CUSTOM_URI_SCHEME),
                        silent: s.get(&keys::NOTIFICATION_PLAY_SOUND),
                        register_app: s.get(&keys::CREATE_SHORTCUT_FOR_TOASTS),
                    },
                );
            }
            if alert.outcome.sound {
                crate::sound::play(&notification_sound(s));
            }
            flash |= alert.outcome.flash;
        }
        flash
    }
}

/// `NotificationController::playSound`'s sound: the custom file, or
/// the default ping.
pub fn notification_sound(settings: &Settings) -> Sound {
    if settings.get(&keys::NOTIFICATION_CUSTOM_SOUND) {
        Sound::Custom(settings.get(&keys::NOTIFICATION_PATH_SOUND))
    } else {
        Sound::Default(&DEFAULT_SOUNDS[0])
    }
}

/// `Settings::isMutedChannel`.
pub fn is_muted_channel(muted: &[String], channel: &str) -> bool {
    muted
        .iter()
        .any(|c| c.to_lowercase() == channel.to_lowercase())
}

/// `Settings::toggleMutedChannel`.
pub fn toggle_muted_channel(muted: &mut Vec<String>, channel: &str) {
    if is_muted_channel(muted, channel) {
        muted.retain(|c| c.to_lowercase() != channel.to_lowercase());
    } else {
        muted.push(channel.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muted_channels_ignore_case() {
        let mut muted = vec!["Forsen".to_owned()];
        assert!(is_muted_channel(&muted, "forsen"));
        toggle_muted_channel(&mut muted, "FORSEN");
        assert!(muted.is_empty());
        toggle_muted_channel(&mut muted, "pajlada");
        assert_eq!(muted, ["pajlada"]);
    }
}
