//! Twitch emotes and badges.
//!
//! Ported from `providers/twitch/TwitchEmotes.cpp` (emote URLs and sizes),
//! `providers/twitch/TwitchBadges.cpp` (global badges from Helix, with
//! `crates/chatterino-providers/data/twitch-badges.json` as the fallback) and
//! `TwitchChannel::refreshBadges` (channel badges from Helix).

use std::collections::HashMap;
use std::sync::Arc;

use serde::Deserialize;

use crate::twitch_outliers::{BASE_SIZES, SCALE_3X};
use crate::{Emote, FetchError, Image, ImageSet, Provider, get_text};

/// `TWITCH_EMOTE_TEMPLATE`: `{id}` and `{scale}` (1.0, 2.0, 3.0).
pub fn emote_url(id: &str, scale: &str) -> String {
    format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/{scale}")
}

/// The emote for a Twitch emote ID from a message's `emotes` tag
/// (`TwitchEmotes::getOrCreateEmote`).
pub fn emote(id: &str, name: &str) -> Emote {
    let name = clean_up_emote_code(name);
    let (w, h) = BASE_SIZES
        .binary_search_by_key(&id, |(i, _, _)| i)
        .map_or((28.0, 28.0), |i| {
            (f32::from(BASE_SIZES[i].1), f32::from(BASE_SIZES[i].2))
        });
    let scale_3x = SCALE_3X
        .binary_search_by_key(&id, |(i, _)| i)
        .map_or(0.25, |i| SCALE_3X[i].1);
    Emote {
        name: name.clone(),
        id: id.to_owned(),
        provider: Provider::Twitch,
        images: ImageSet {
            images: [
                Some(Image {
                    url: emote_url(id, "1.0"),
                    scale: 1.0,
                }),
                Some(Image {
                    url: emote_url(id, "2.0"),
                    scale: 0.5,
                }),
                Some(Image {
                    url: emote_url(id, "3.0"),
                    scale: scale_3x,
                }),
            ],
            size: [w, h],
            fit: false,
        },
        zero_width: false,
        tooltip: format!("{name}\nTwitch Emote"),
        home_page: None,
    }
}

/// Old Twitch smileys are named by regexes; show their real code
/// (`TwitchEmotes::cleanUpEmoteCode`).
pub fn clean_up_emote_code(code: &str) -> String {
    match code {
        "[oO](_|\\.)[oO]" => "O_o",
        "\\&gt\\;\\(" => ">(",
        "\\&lt\\;3" => "<3",
        "\\:-?(o|O)" => ":O",
        "\\:-?(p|P)" => ":P",
        "\\:-?[\\\\/]" => ":/",
        "\\:-?[z|Z|\\|]" => ":Z",
        "\\:-?\\(" => ":(",
        "\\:-?\\)" => ":)",
        "\\:-?D" => ":D",
        "\\;-?(p|P)" => ";P",
        "\\;-?\\)" => ";)",
        "R-?\\)" => "R)",
        "B-?\\)" => "B)",
        _ => code,
    }
    .to_owned()
}

/// A badge image, like the `Emote` Chatterino keeps per badge version.
#[derive(Debug, Clone, PartialEq)]
pub struct BadgeImage {
    pub images: ImageSet,
    /// The badge's title, e.g. "Moderator".
    pub title: String,
    pub click_url: Option<String>,
}

/// Badge images by set (`moderator`) and version (`1`).
#[derive(Debug, Clone, Default)]
pub struct BadgeSets {
    sets: HashMap<String, HashMap<String, Arc<BadgeImage>>>,
}

/// `BADGE_BASE_SIZE`: badges are 18x18 at 1x.
pub const BADGE_SIZE: [f32; 2] = [18.0, 18.0];

impl BadgeSets {
    pub fn get(&self, set: &str, version: &str) -> Option<&Arc<BadgeImage>> {
        self.sets.get(set)?.get(version)
    }

    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    fn insert(&mut self, set: &str, version: &str, badge: BadgeImage) {
        self.sets
            .entry(set.to_owned())
            .or_default()
            .insert(version.to_owned(), Arc::new(badge));
    }

    /// Parses a Helix `chat/badges` or `chat/badges/global` response.
    pub fn from_helix(json: &str) -> Result<Self, serde_json::Error> {
        let response: HelixBadges = serde_json::from_str(json)?;
        Ok(Self::from_response(response))
    }

    /// The badge list bundled with Chatterino, used when Helix can't be
    /// reached (`TwitchBadges::loadLocalBadges`).
    pub fn bundled() -> Self {
        let json: HashMap<String, Vec<LocalBadge>> =
            serde_json::from_str(include_str!("../data/twitch-badges.json"))
                .expect("bundled badge list is valid");
        let mut sets = Self::default();
        for (set, versions) in json {
            for v in versions {
                let urls = ["1", "2", "3"].map(|n| Some(format!("{}{n}", v.image)));
                sets.insert(
                    &set,
                    &v.id,
                    BadgeImage {
                        images: ImageSet::from_urls(urls, BADGE_SIZE),
                        title: v.title,
                        click_url: v.url.filter(|u| !u.is_empty()),
                    },
                );
            }
        }
        sets
    }
}

impl BadgeSets {
    fn from_response(response: HelixBadges) -> Self {
        let mut sets = Self::default();
        for set in response.data {
            for v in set.versions {
                let urls = [v.image_url_1x, v.image_url_2x, v.image_url_4x].map(Some);
                sets.insert(
                    &set.set_id,
                    &v.id,
                    BadgeImage {
                        images: ImageSet::from_urls(urls, BADGE_SIZE),
                        title: v.title,
                        click_url: v.click_url.filter(|u| !u.is_empty()),
                    },
                );
            }
        }
        sets
    }
}

#[derive(Deserialize)]
struct LocalBadge {
    id: String,
    title: String,
    image: String,
    url: Option<String>,
}

#[derive(Deserialize)]
struct HelixBadges {
    data: Vec<HelixBadgeSet>,
}

#[derive(Deserialize)]
struct HelixBadgeSet {
    set_id: String,
    versions: Vec<HelixBadgeVersion>,
}

#[derive(Deserialize)]
struct HelixBadgeVersion {
    id: String,
    image_url_1x: String,
    image_url_2x: String,
    image_url_4x: String,
    title: String,
    click_url: Option<String>,
}

/// What Helix needs to know who is asking.
#[derive(Clone)]
pub struct HelixAuth {
    pub client_id: String,
    pub token: String,
}

impl std::fmt::Debug for HelixAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelixAuth")
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

const HELIX: &str = "https://api.twitch.tv/helix";

async fn helix_get(
    client: &reqwest::Client,
    auth: &HelixAuth,
    url: &str,
) -> Result<String, FetchError> {
    get_text(client, url, |r| {
        r.header("Client-Id", &auth.client_id)
            .bearer_auth(auth.token.trim_start_matches("oauth:"))
    })
    .await
}

/// Global badges from Helix (`Helix::getGlobalBadges`).
pub async fn fetch_global_badges(
    client: &reqwest::Client,
    auth: &HelixAuth,
) -> Result<BadgeSets, FetchError> {
    let url = format!("{HELIX}/chat/badges/global");
    Ok(BadgeSets::from_helix(
        &helix_get(client, auth, &url).await?,
    )?)
}

/// A channel's own badges, e.g. its sub badges (`Helix::getChannelBadges`).
pub async fn fetch_channel_badges(
    client: &reqwest::Client,
    auth: &HelixAuth,
    broadcaster_id: &str,
) -> Result<BadgeSets, FetchError> {
    let url = format!("{HELIX}/chat/badges?broadcaster_id={broadcaster_id}");
    Ok(BadgeSets::from_helix(
        &helix_get(client, auth, &url).await?,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_emote_urls_and_sizes() {
        let kappa = emote("25", "Kappa");
        assert_eq!(
            kappa.images.images[0].as_ref().unwrap().url,
            "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/1.0"
        );
        // Kappa is one of the outliers in TwitchEmotes.cpp.
        assert_eq!(kappa.images.size, [25.0, 28.0]);
        let ordinary = emote("emotesv2_abc", "catJAM");
        assert_eq!(ordinary.images.size, [28.0, 28.0]);
        assert_eq!(ordinary.images.images[2].as_ref().unwrap().scale, 0.25);

        // ":)" is one of the small old smileys.
        let smile = emote("1", "\\:-?\\)");
        assert_eq!(smile.name, ":)");
        assert_eq!(smile.images.size, [24.0, 18.0]);
        assert!((smile.images.images[2].as_ref().unwrap().scale - 1.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn parses_helix_badges() {
        // Shape from https://dev.twitch.tv/docs/api/reference/#get-global-chat-badges
        let sets = BadgeSets::from_helix(
            r#"{"data":[{"set_id":"vip","versions":[{"id":"1","image_url_1x":"https://x/1","image_url_2x":"https://x/2","image_url_4x":"https://x/3","title":"VIP","description":"VIP","click_action":"visit_url","click_url":"https://help.twitch.tv"}]}]}"#,
        )
        .unwrap();
        let vip = sets.get("vip", "1").unwrap();
        assert_eq!(vip.title, "VIP");
        assert_eq!(vip.images.images[2].as_ref().unwrap().url, "https://x/3");
        assert!(sets.get("vip", "2").is_none());
    }

    #[test]
    fn loads_bundled_badges() {
        let sets = BadgeSets::bundled();
        let moderator = sets.get("moderator", "1").expect("moderator badge");
        assert_eq!(moderator.title, "Moderator");
        assert!(
            moderator.images.images[0]
                .as_ref()
                .unwrap()
                .url
                .ends_with("/1")
        );
    }
}
