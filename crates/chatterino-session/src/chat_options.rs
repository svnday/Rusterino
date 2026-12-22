//! What both renderers need to draw chat: which badges show, and the
//! image cache on disk.

use chatterino_core::paths::Paths;
use chatterino_providers::ImageSet;
use chatterino_providers::badges::{BadgeSource, SiteBadge};
use chatterino_providers::cache::DiskCache;
use chatterino_settings::{Settings, keys};
use tokio::runtime::Handle;

/// Which badges show, from "Visible badges" in the settings
/// (`WindowManager::updateWordTypeMask`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadgeOptions {
    pub global_authority: bool,
    pub predictions: bool,
    pub channel_authority: bool,
    pub subscription: bool,
    pub vanity: bool,
    pub chatterino: bool,
    pub ffz: bool,
    pub bttv: bool,
    pub seventv: bool,
    pub ffzap: bool,
    pub bluzyrino: bool,
    pub jilchat: bool,
    pub wydios: bool,
    pub badgehq: bool,
    pub homies_supporter: bool,
    pub homies_custom: bool,
    /// `useCustomFfzModeratorBadges`, `useCustomFfzVipBadges`.
    pub custom_ffz_moderator: bool,
    pub custom_ffz_vip: bool,
    /// `animateSevenTVBadges`.
    pub animate_seventv: bool,
    /// `animateEmotes`, which picks animated or still cheermotes.
    pub animate_emotes: bool,
    /// `displaySevenTVPaints`, `displaySevenTVPaintShadows` and
    /// `largeSevenTVPaintShadows` (the other 7TV cosmetic).
    pub paints: bool,
    pub paint_shadows: bool,
    pub large_paint_shadows: bool,
}

impl Default for BadgeOptions {
    fn default() -> Self {
        Self {
            global_authority: true,
            predictions: true,
            channel_authority: true,
            subscription: true,
            vanity: true,
            chatterino: false,
            ffz: false,
            bttv: false,
            seventv: false,
            ffzap: false,
            bluzyrino: false,
            jilchat: false,
            wydios: false,
            badgehq: false,
            homies_supporter: false,
            homies_custom: false,
            custom_ffz_moderator: false,
            custom_ffz_vip: false,
            animate_seventv: true,
            animate_emotes: true,
            paints: true,
            paint_shadows: true,
            large_paint_shadows: true,
        }
    }
}

impl BadgeOptions {
    /// "Visible badges" (`WindowManager::updateWordTypeMask`).
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            global_authority: settings.get(&keys::SHOW_BADGES_GLOBAL_AUTHORITY),
            predictions: settings.get(&keys::SHOW_BADGES_PREDICTIONS),
            channel_authority: settings.get(&keys::SHOW_BADGES_CHANNEL_AUTHORITY),
            subscription: settings.get(&keys::SHOW_BADGES_SUBSCRIPTION),
            vanity: settings.get(&keys::SHOW_BADGES_VANITY),
            chatterino: settings.get(&keys::SHOW_BADGES_CHATTERINO),
            ffz: settings.get(&keys::SHOW_BADGES_FFZ),
            bttv: settings.get(&keys::SHOW_BADGES_BTTV),
            seventv: settings.get(&keys::SHOW_BADGES_SEVEN_TV),
            ffzap: settings.get(&keys::SHOW_BADGES_FFZ_AP),
            bluzyrino: settings.get(&keys::SHOW_BADGES_BLUZYRINO),
            jilchat: settings.get(&keys::SHOW_BADGES_JIL_CHAT),
            wydios: settings.get(&keys::SHOW_BADGES_WYDIOS),
            badgehq: settings.get(&keys::SHOW_BADGES_BADGE_HQ),
            homies_supporter: settings.get(&keys::SHOW_BADGES_HOMIES_SUPPORTER),
            homies_custom: settings.get(&keys::SHOW_BADGES_HOMIES_CUSTOM),
            custom_ffz_moderator: settings.get(&keys::USE_CUSTOM_FFZ_MODERATOR_BADGES),
            custom_ffz_vip: settings.get(&keys::USE_CUSTOM_FFZ_VIP_BADGES),
            animate_seventv: settings.get(&keys::ANIMATE_SEVEN_TV_BADGES),
            animate_emotes: settings.get(&keys::ANIMATE_EMOTES),
            paints: settings.get(&keys::DISPLAY_SEVEN_TV_PAINTS),
            paint_shadows: settings.get(&keys::DISPLAY_SEVEN_TV_PAINT_SHADOWS),
            large_paint_shadows: settings.get(&keys::LARGE_SEVEN_TV_PAINT_SHADOWS),
        }
    }

    /// `TwitchBadge`'s flag for a Twitch badge; anything not listed is
    /// vanity.
    pub fn shows_twitch(&self, name: &str) -> bool {
        match name {
            "staff" | "admin" | "global_mod" => self.global_authority,
            "predictions" => self.predictions,
            "lead_moderator" | "moderator" | "vip" | "broadcaster" => self.channel_authority,
            "subscriber" | "founder" => self.subscription,
            _ => self.vanity,
        }
    }

    pub fn shows_external(&self, source: BadgeSource) -> bool {
        match source {
            BadgeSource::Chatterino => self.chatterino,
            BadgeSource::Ffz => self.ffz,
            BadgeSource::Bttv => self.bttv,
            BadgeSource::SevenTv => self.seventv,
            BadgeSource::FfzAp => self.ffzap,
            BadgeSource::Bluzyrino => self.bluzyrino,
            BadgeSource::JilChat => self.jilchat,
            BadgeSource::Wydios => self.wydios,
            BadgeSource::BadgeHq => self.badgehq,
            BadgeSource::HomiesSupporter => self.homies_supporter,
            BadgeSource::HomiesCustom => self.homies_custom,
            // Drawn in place of the Twitch badge, never on their own.
            // Drawn in its own place, before the Twitch badges.
            BadgeSource::FfzModerator | BadgeSource::FfzVip | BadgeSource::SharedChat => false,
            BadgeSource::Site(SiteBadge::GlobalAuthority) => self.global_authority,
            BadgeSource::Site(SiteBadge::ChannelAuthority) => self.channel_authority,
            BadgeSource::Site(SiteBadge::Subscription) => self.subscription,
            BadgeSource::Site(SiteBadge::Vanity) => self.vanity,
        }
    }
}

/// The image cache under the app-data folder, reading the C++
/// Chatterino's cache too. Old files are deleted a minute after start, as
/// in `RunGui.cpp`.
pub fn disk_cache(runtime: &Handle) -> DiskCache {
    let dir = match Paths::new(None) {
        Ok(paths) => {
            let settings = Settings::load(&paths.settings).0;
            paths.cache_directory(&settings.get(&keys::CACHE_PATH))
        }
        Err(err) => {
            tracing::warn!(%err, "no app data folder; caching in the temp folder");
            std::env::temp_dir().join("chatterino-rust-cache")
        }
    };
    let _ = std::fs::create_dir_all(&dir);
    // Channels with a big scrollback limit keep their older messages in
    // a file here instead of in memory; without it they keep them all.
    if let Err(err) = chatterino_core::cold::enable(&dir.join("Scrollback")) {
        tracing::warn!(%err, "can't keep scrollback on disk; keeping it in memory");
    }
    let cpp = Paths::cpp_root().map(|root| root.join("Cache"));
    let cache = DiskCache::new(dir, cpp);
    let old = cache.clone();
    runtime.spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let _ = tokio::task::spawn_blocking(move || old.remove_old()).await;
    });
    cache
}

/// The tab completion settings.
pub fn completion_settings(settings: &Settings) -> chatterino_core::completion::CompletionSettings {
    chatterino_core::completion::CompletionSettings {
        prefix_only_emote_completion: settings.get(&keys::PREFIX_ONLY_EMOTE_COMPLETION),
        user_completion_only_with_at: settings.get(&keys::USER_COMPLETION_ONLY_WITH_AT),
        emote_completion_with_colon: settings.get(&keys::EMOTE_COMPLETION_WITH_COLON),
        show_username_completion_menu: settings.get(&keys::SHOW_USERNAME_COMPLETION_MENU),
        always_include_broadcaster: settings
            .get(&keys::ALWAYS_INCLUDE_BROADCASTER_IN_USER_COMPLETIONS),
        use_smart_emote_completion: settings.get(&keys::USE_SMART_EMOTE_COMPLETION),
        mention_users_with_comma: settings.get(&keys::MENTION_USERS_WITH_COMMA),
    }
}

/// The image size tooltips load: 2x, shown as large as the 4x one C++
/// shows. An animated 4x image has 4 times the pixels of 2x, often 10 MB
/// or more per hovered emote; with busy chats on Windows, committed memory
/// jumped while hovering and stayed (Julian chose this on 2026-12-19).
const TOOLTIP_IMAGE_SCALE: f32 = 2.0;

/// A tooltip's image: the 2x one ([`TOOLTIP_IMAGE_SCALE`]) and how much
/// to enlarge it so it is as large as the largest image of `set`.
pub fn tooltip_image(set: &ImageSet) -> Option<(String, f32)> {
    let shown = set.best_for(TOOLTIP_IMAGE_SCALE)?;
    let largest = set.best_for(f32::MAX).unwrap_or(shown);
    let zoom = (shown.scale / largest.scale.max(f32::EPSILON)).max(1.0);
    Some((shown.url.clone(), zoom))
}

/// A Twitch badge's tooltip (`MessageBuilder::appendTwitchBadges`): cheer
/// badges say their amount, subscriber badges their tier and months.
pub fn badge_tooltip(
    title: &str,
    badge: &chatterino_twitch::Badge,
    msg: &chatterino_core::Message,
) -> String {
    if badge.name == "bits" {
        return format!("Twitch cheer {}", badge.version);
    }
    if badge.name == "subscriber"
        && let Some(info) = msg.badge_info.iter().find(|b| b.name == badge.name)
    {
        // A 4-digit version is tier then months, e.g. 3054 = tier 3.
        let tier = if badge.version.len() > 3 {
            badge.version.chars().next().unwrap_or('1')
        } else {
            '1'
        };
        let tier = if tier == '1' {
            String::new()
        } else {
            format!("Tier {tier}, ")
        };
        return format!("{title} ({tier}{} months)", info.version);
    }
    title.to_owned()
}

/// The failure messages of `TwitchAccount::autoModAllow/Deny`.
pub fn automod_error_message(allow: bool, error: &chatterino_helix::Error) -> String {
    use chatterino_helix::ErrorKind;
    let verb = if allow { "allow" } else { "deny" };
    let reason = match error.kind {
        ErrorKind::MessageAlreadyProcessed => "message has already been processed.",
        ErrorKind::UserNotAuthenticated => "you need to re-authenticate.",
        ErrorKind::UserNotAuthorized => "you don't have permission to perform that action",
        ErrorKind::MessageNotFound => "target message not found.",
        _ => "an unknown error occurred.",
    };
    format!("Failed to {verb} AutoMod message - {reason}")
}

/// `moderationActions`: the buttons messages get in moderation mode.
pub fn moderation_actions(
    settings: &Settings,
) -> Vec<chatterino_core::moderation_actions::ModerationAction> {
    #[derive(serde::Deserialize)]
    struct Saved {
        #[serde(default)]
        pattern: String,
        #[serde(default)]
        icon: String,
    }
    let saved: Vec<Saved> = settings.get_serde(keys::MODERATION_ACTIONS);
    saved
        .iter()
        .map(|a| chatterino_core::moderation_actions::ModerationAction::new(&a.pattern, &a.icon))
        .collect()
}

/// The bytes of the file a `file://` image URL names, such as a
/// moderation button's icon.
pub async fn read_local_image(url: &str) -> Result<Vec<u8>, chatterino_providers::FetchError> {
    // Only local paths: a `file://host/...` URL would be a network share.
    let path = reqwest::Url::parse(url)
        .ok()
        .filter(|u| u.host_str().is_none_or(str::is_empty))
        .and_then(|u| u.to_file_path().ok())
        .ok_or(chatterino_providers::FetchError::NotFound)?;
    let read = {
        let path = path.clone();
        tokio::task::spawn_blocking(move || std::fs::read(path))
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)))
    };
    read.map_err(|err| {
        tracing::warn!(path = %path.display(), %err, "could not read image");
        chatterino_providers::FetchError::NotFound
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltips_load_2x_shown_as_large_as_4x() {
        let url = |s: &str| Some(s.to_owned());
        let full = ImageSet::from_urls([url("1x"), url("2x"), url("4x")], [28.0, 28.0]);
        assert_eq!(tooltip_image(&full), Some(("2x".to_owned(), 2.0)));
        let small = ImageSet::from_urls([url("1x"), None, None], [28.0, 28.0]);
        assert_eq!(tooltip_image(&small), Some(("1x".to_owned(), 1.0)));
        let two = ImageSet::from_urls([url("1x"), url("2x"), None], [28.0, 28.0]);
        assert_eq!(tooltip_image(&two), Some(("2x".to_owned(), 1.0)));
    }
}
