//! Badges Kick only names, with Chatterino7's images for them
//! (`KickBadges.cpp`). They ship with the app. The streamer's and the
//! moderators' are the ones every site has ([`crate::site_badges`]).

macro_rules! images {
    ($($name:literal)*) => {
        &[$((
            $name,
            include_bytes!(concat!("../../../resources/badges/kick-", $name, ".webp")),
        )),*]
    };
}

/// The images by name, 36 pixels wide.
const IMAGES: &[(&str, &[u8])] = images!(
    "bot" "founder" "og" "sidekick" "staff" "sub_gifter" "subscriber" "trainwreckstv" "verified"
    "vip" "gift-1" "gift-5" "gift-10" "gift-25" "gift-50" "gift-100" "gift-150" "gift-200"
    "gift-250" "gift-300" "gift-350" "gift-400" "gift-450" "gift-500" "gift-550" "gift-600"
    "gift-650" "gift-700" "gift-750" "gift-800" "gift-850" "gift-900" "gift-950" "gift-1000"
    "gift-2000" "gift-3000" "gift-4000" "gift-5000"
);

/// The address of the badge with this name, if there is an image for it.
pub fn url(name: &str) -> Option<String> {
    let known = IMAGES.iter().any(|(n, _)| *n == name);
    known.then(|| format!("resource:badges/kick-{name}.webp"))
}

/// The address of the badge for `gifted` subscriptions: the last one
/// reached (`lookupSubGifter`).
pub fn gifter_url(gifted: u32) -> Option<String> {
    let steps = IMAGES
        .iter()
        .filter_map(|(name, _)| name.strip_prefix("gift-")?.parse().ok());
    let reached: u32 = steps.filter(|step| *step <= gifted).max()?;
    url(&format!("gift-{reached}"))
}

/// The image one of these addresses stands for.
pub(crate) fn image(url: &str) -> Option<&'static [u8]> {
    let name = url
        .strip_prefix("resource:badges/kick-")?
        .strip_suffix(".webp")?;
    let (_, bytes) = IMAGES.iter().find(|(n, _)| *n == name)?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_images() {
        for (name, _) in IMAGES {
            let bytes = image(&url(name).unwrap()).unwrap();
            assert_eq!(&bytes[8..12], b"WEBP", "{name}");
        }
        assert_eq!(url("broadcaster"), None);
        assert_eq!(image("resource:badges/kick-nope.webp"), None);
    }

    #[test]
    fn gifters_keep_the_last_badge_they_reached() {
        for (gifted, step) in [(1, "1"), (4, "1"), (30, "25"), (999, "950"), (9999, "5000")] {
            assert_eq!(gifter_url(gifted), url(&format!("gift-{step}")), "{gifted}");
        }
        assert_eq!(gifter_url(0), None);
    }
}
