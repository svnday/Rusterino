//! Emotes and badges: where to find them and what they look like.
//!
//! Ported from Chatterino's `providers/` (Twitch, BetterTTV, FrankerFaceZ,
//! 7TV) and `messages/Emote`, `messages/ImageSet`. This crate only knows
//! URLs and sizes; downloading and drawing the images is the app's job.

pub mod badges;
pub mod bttv;
pub mod cache;
pub mod extra_badges;
pub mod ffz;
pub mod ivr;
pub mod kick_badges;
pub mod paints;
pub mod pronouns;
pub mod seventv;
pub mod site_badges;
pub mod twitch;
mod twitch_outliers;
pub mod zonian;

use std::collections::HashMap;
use std::sync::Arc;

/// One image of an emote or badge at one resolution.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub url: String,
    /// How much to scale the image to get its 1x size: 1 for the 1x
    /// image, 0.5 for 2x, 0.25 for 4x.
    pub scale: f32,
}

/// The same picture at up to three resolutions, like Chatterino's
/// `ImageSet` (1x, 2x, 3x/4x).
#[derive(Debug, Clone, PartialEq)]
pub struct ImageSet {
    pub images: [Option<Image>; 3],
    /// Width and height at 1x, before the image has loaded. Once it loads,
    /// its real size times its scale is used instead.
    pub size: [f32; 2],
    /// The images come in no known size, so their scales mean nothing:
    /// their shorter side is drawn as long as `size`'s
    /// (`Image::fromAutoscaledUrl`).
    pub fit: bool,
}

impl ImageSet {
    /// An image set from 1x, 2x and 4x URLs with the usual scales.
    pub fn from_urls(urls: [Option<String>; 3], size: [f32; 2]) -> Self {
        let [a, b, c] = urls;
        Self {
            images: [
                a.map(|url| Image { url, scale: 1.0 }),
                b.map(|url| Image { url, scale: 0.5 }),
                c.map(|url| Image { url, scale: 0.25 }),
            ],
            size,
            fit: false,
        }
    }

    /// One image of unknown size, its shorter side drawn `side` long at 1x.
    pub fn fitted(url: String, side: f32) -> Self {
        Self {
            images: [Some(Image { url, scale: 1.0 }), None, None],
            size: [side, side],
            fit: true,
        }
    }

    /// The width and height at 1x of `image`, one of this set's, once it
    /// has loaded and turned out to be `loaded` pixels.
    pub fn drawn_size(&self, image: &Image, loaded: [f32; 2]) -> [f32; 2] {
        let scale = if self.fit {
            self.size[0].min(self.size[1]) / loaded[0].min(loaded[1]).max(1.0)
        } else {
            image.scale
        };
        [loaded[0] * scale, loaded[1] * scale]
    }

    /// The image to draw at `pixels_per_point`: the smallest one that is at
    /// least as sharp as the screen, else the sharpest there is.
    pub fn best_for(&self, pixels_per_point: f32) -> Option<&Image> {
        let available = self.images.iter().flatten();
        available
            .clone()
            .find(|img| 1.0 / img.scale >= pixels_per_point - 0.01)
            .or_else(|| available.last())
    }

    /// [`Self::best_for`], unless that image is `unusable` (it failed to
    /// load, or takes too much memory): then the next smaller one that
    /// isn't, like `getImagePriv` skipping empty images.
    pub fn best_usable(
        &self,
        pixels_per_point: f32,
        unusable: impl Fn(&str) -> bool,
    ) -> Option<&Image> {
        let best = self.best_for(pixels_per_point)?;
        if !unusable(&best.url) {
            return Some(best);
        }
        self.images
            .iter()
            .flatten()
            .rev()
            .find(|img| img.scale > best.scale && !unusable(&img.url))
            .or(Some(best))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    Twitch,
    Bttv,
    Ffz,
    SevenTv,
    /// Emojis (`providers/emoji`).
    Emoji,
    /// Kick's and YouTube's own emotes, in their chats.
    Kick,
    YouTube,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Twitch => "Twitch",
            Self::Bttv => "BetterTTV",
            Self::Ffz => "FrankerFaceZ",
            Self::SevenTv => "7TV",
            Self::Emoji => "Emoji",
            Self::Kick => "Kick",
            Self::YouTube => "YouTube",
        }
    }
}

/// An emote, like Chatterino's `Emote`.
#[derive(Debug, Clone, PartialEq)]
pub struct Emote {
    pub name: String,
    pub id: String,
    pub provider: Provider,
    pub images: ImageSet,
    /// Drawn on top of the emote before it (7TV and some BetterTTV emotes).
    pub zero_width: bool,
    /// Shown on hover, e.g. "Kappa\nTwitch Emote".
    pub tooltip: String,
    /// The emote's page on its provider's site.
    pub home_page: Option<String>,
}

/// Emotes by name.
pub type EmoteMap = HashMap<String, Arc<Emote>>;

/// Errors while fetching emotes or badges.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("unexpected response: {0}")]
    Json(#[from] serde_json::Error),
    /// The provider has no emotes for this channel (HTTP 404).
    #[error("not found")]
    NotFound,
}

/// An HTTP client for the providers' APIs and CDNs.
pub fn http_client() -> reqwest::Client {
    chatterino_twitch::install_crypto_provider();
    reqwest::Client::builder()
        .user_agent(concat!("chatterino-rust/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("TLS backend is available")
}

/// Where to send a request for `url`. Normally `url` itself. For offline
/// development, `CHATTERINO_MIRROR=http://127.0.0.1:6681` sends
/// `https://host/path` to `http://127.0.0.1:6681/host/path` instead, which
/// the `fake_twitch` example serves.
pub fn resolve_url(url: &str) -> String {
    static MIRROR: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let mirror = MIRROR.get_or_init(|| {
        std::env::var("CHATTERINO_MIRROR")
            .ok()
            .filter(|m| !m.is_empty())
    });
    match (mirror, url.strip_prefix("https://")) {
        (Some(mirror), Some(rest)) => format!("{}/{rest}", mirror.trim_end_matches('/')),
        _ => url.to_owned(),
    }
}

/// Sends a request and returns the body, mapping 404 to
/// [`FetchError::NotFound`].
async fn get_text(
    client: &reqwest::Client,
    url: &str,
    customize: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
) -> Result<String, FetchError> {
    let response = customize(client.get(resolve_url(url))).send().await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(FetchError::NotFound);
    }
    Ok(response.error_for_status()?.text().await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_image_for_the_screen() {
        let set = ImageSet::from_urls(
            [Some("1".into()), Some("2".into()), Some("4".into())],
            [28.0, 28.0],
        );
        assert_eq!(set.best_for(1.0).unwrap().url, "1");
        assert_eq!(set.best_for(1.5).unwrap().url, "2");
        assert_eq!(set.best_for(2.0).unwrap().url, "2");
        assert_eq!(set.best_for(3.0).unwrap().url, "4");
        assert_eq!(set.best_for(8.0).unwrap().url, "4");

        let only_1x = ImageSet::from_urls([Some("1".into()), None, None], [28.0, 28.0]);
        assert_eq!(only_1x.best_for(2.0).unwrap().url, "1");
    }

    #[test]
    fn images_of_unknown_size_are_drawn_to_fit() {
        let known = ImageSet::from_urls([None, Some("2".into()), None], [28.0, 28.0]);
        let image = known.images[1].as_ref().unwrap();
        assert_eq!(known.drawn_size(image, [64.0, 56.0]), [32.0, 28.0]);

        let fitted = ImageSet::fitted("x".into(), 28.0);
        let image = fitted.images[0].as_ref().unwrap();
        assert_eq!(fitted.drawn_size(image, [112.0, 112.0]), [28.0, 28.0]);
        assert_eq!(fitted.drawn_size(image, [200.0, 100.0]), [56.0, 28.0]);
        assert_eq!(fitted.drawn_size(image, [14.0, 14.0]), [28.0, 28.0]);
        assert_eq!(fitted.drawn_size(image, [0.0, 0.0]), [0.0, 0.0]);
    }

    #[test]
    fn falls_back_to_a_smaller_image_when_the_best_one_is_unusable() {
        let set = ImageSet::from_urls(
            [Some("1".into()), Some("2".into()), Some("4".into())],
            [28.0, 28.0],
        );
        assert_eq!(set.best_usable(3.0, |_| false).unwrap().url, "4");
        assert_eq!(set.best_usable(3.0, |u| u == "4").unwrap().url, "2");
        assert_eq!(set.best_usable(3.0, |u| u != "1").unwrap().url, "1");
        // Never a bigger one, and the best one if nothing else works.
        assert_eq!(set.best_usable(1.0, |u| u == "1").unwrap().url, "1");
        assert_eq!(set.best_usable(3.0, |_| true).unwrap().url, "4");
    }
}
