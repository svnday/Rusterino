//! Windows toast notifications for live channels.
//!
//! Ported from `singletons/Toasts.cpp`: "x is live!" with the channel's
//! avatar and the stream title, and a click that opens the stream as the
//! "On notification click" setting says. Other systems get no toasts
//! (the app is Windows-only).

use std::path::PathBuf;

use chatterino_helix::Helix;
use chatterino_settings::enums::ToastReaction;
use tokio::runtime::Handle;

pub use crate::settings_pages::notifications::reaction_text;

/// `Version::appUserModelID`.
#[cfg(windows)]
const APP_USER_MODEL_ID: &str = "ChatterinoRust.Chatterino";

/// What a toast says and does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub channel: String,
    pub title: String,
    /// `openFromToast`.
    pub reaction: ToastReaction,
    /// `customURIScheme`, for the custom player.
    pub custom_scheme: String,
    /// `notificationPlaySound`: the toast stays silent, the sound is ours.
    pub silent: bool,
    /// `createShortcutForToasts`: register the app's name for toasts.
    pub register_app: bool,
}

/// `performReaction`'s URL, for the reactions that open one.
pub fn reaction_url(reaction: ToastReaction, channel: &str, custom_scheme: &str) -> Option<String> {
    match reaction {
        ToastReaction::OpenInBrowser => Some(format!("https://www.twitch.tv/{channel}")),
        ToastReaction::OpenInPlayer => Some(format!(
            "https://player.twitch.tv/?channel={channel}&parent=twitch.tv"
        )),
        // `openInCustomPlayer`: the scheme and the encoded stream URL.
        ToastReaction::OpenInCustomPlayer if !custom_scheme.is_empty() => Some(format!(
            "{custom_scheme}{}",
            percent_encode(&format!("https://www.twitch.tv/{channel}"))
        )),
        ToastReaction::OpenInCustomPlayer => None,
        ToastReaction::OpenInStreamlink | ToastReaction::DontOpen => None,
    }
}

/// `QUrl::toPercentEncoding`: everything but letters, digits and `-._~`.
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `Toasts::sendChannelNotification`: gets the channel's avatar if it
/// isn't saved yet, then shows the toast.
pub fn send(runtime: &Handle, http: reqwest::Client, helix: Helix, toast: Toast) {
    runtime.spawn(async move {
        let avatar = avatar_for(&http, &helix, &toast.channel).await;
        // Showing a toast blocks on Windows' COM calls.
        let shown = tokio::task::spawn_blocking(move || show(&toast, avatar)).await;
        if let Err(err) = shown {
            tracing::warn!(%err, "toast thread failed");
        }
    });
}

/// `avatarFilePath`: `ProfileAvatars/twitch/<channel>.png`.
fn avatar_path(channel: &str) -> Option<PathBuf> {
    // The folder is created by `Paths::new`.
    let paths = chatterino_core::paths::Paths::new(None).ok()?;
    Some(paths.avatars.join(format!("{channel}.png")))
}

/// `hasAvatarForChannel`, else `AvatarDownloader` after a user lookup.
async fn avatar_for(http: &reqwest::Client, helix: &Helix, channel: &str) -> Option<PathBuf> {
    let path = avatar_path(channel)?;
    if path.is_file() {
        return Some(path);
    }
    let user = helix.get_user_by_name(channel).await.ok()?;
    let bytes = http
        .get(&user.profile_image_url)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .bytes()
        .await
        .ok()?;
    std::fs::write(&path, &bytes).ok()?;
    Some(path)
}

/// `toastActivated`.
fn perform_reaction(toast: &Toast) {
    match toast.reaction {
        ToastReaction::OpenInStreamlink => crate::streamlink::request(&toast.channel),
        ToastReaction::OpenInCustomPlayer if toast.custom_scheme.is_empty() => {
            tracing::warn!(
                "Can't open {} in custom player because no URI scheme is set",
                toast.channel
            );
        }
        reaction => {
            if let Some(url) = reaction_url(reaction, &toast.channel, &toast.custom_scheme)
                && let Err(err) = webbrowser::open(&url)
            {
                tracing::warn!("could not open {url}: {err}");
            }
        }
    }
}

#[cfg(windows)]
fn show(toast: &Toast, avatar: Option<PathBuf>) {
    use tauri_winrt_notification::{IconCrop, Toast as WinToast};

    if toast.register_app {
        register_app_id();
    }
    let mut win = WinToast::new(APP_USER_MODEL_ID).title(&format!("{} is live!", toast.channel));
    if toast.reaction != ToastReaction::DontOpen {
        let mode = reaction_text(toast.reaction).to_lowercase();
        win = win.text1(&format!("{} \nClick to {mode}", toast.title));
    }
    if let Some(avatar) = &avatar {
        win = win.icon(avatar, IconCrop::Square, &toast.channel);
    }
    if toast.silent {
        win = win.sound(None);
    }
    let clicked = toast.clone();
    let result = win
        .on_activated(move |_| {
            perform_reaction(&clicked);
            Ok(())
        })
        .show();
    if let Err(err) = result {
        tracing::warn!(%err, "failed to show toast");
    }
}

/// Windows shows a toast under its app's name only for an app ID it
/// knows; `WinToast` did that with a start menu shortcut
/// (`createShortcutForToasts`), this registers the ID instead.
#[cfg(windows)]
fn register_app_id() {
    use windows_registry::CURRENT_USER;

    let key = CURRENT_USER.create(format!(
        r"Software\Classes\AppUserModelId\{APP_USER_MODEL_ID}"
    ));
    if let Ok(key) = key {
        let _ = key.set_string("DisplayName", "Rusterino");
    }
}

#[cfg(not(windows))]
fn show(toast: &Toast, _avatar: Option<PathBuf>) {
    let _ = (reaction_text(toast.reaction), perform_reaction);
    tracing::debug!("{} is live (toasts are Windows-only)", toast.channel);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reactions_pick_their_urls() {
        use ToastReaction::*;
        assert_eq!(
            reaction_url(OpenInBrowser, "pajlada", "").unwrap(),
            "https://www.twitch.tv/pajlada"
        );
        assert_eq!(
            reaction_url(OpenInPlayer, "pajlada", "").unwrap(),
            "https://player.twitch.tv/?channel=pajlada&parent=twitch.tv"
        );
        assert_eq!(
            reaction_url(OpenInCustomPlayer, "pajlada", "vlc://").unwrap(),
            "vlc://https%3A%2F%2Fwww.twitch.tv%2Fpajlada"
        );
        assert_eq!(reaction_url(OpenInCustomPlayer, "pajlada", ""), None);
        assert_eq!(reaction_url(DontOpen, "pajlada", ""), None);
    }
}
