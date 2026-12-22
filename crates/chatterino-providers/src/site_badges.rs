//! Badges for chats on sites that name a role without sending an image for
//! it. They ship with the app and are the same on every site.

pub const BROADCASTER: &str = "resource:badges/site-broadcaster.png";
pub const MODERATOR: &str = "resource:badges/site-moderator.png";
pub const VERIFIED: &str = "resource:badges/site-verified.png";

/// The image one of these URLs stands for.
pub(crate) fn image(url: &str) -> Option<&'static [u8]> {
    match url {
        BROADCASTER => Some(include_bytes!(
            "../../../resources/badges/site-broadcaster.png"
        )),
        MODERATOR => Some(include_bytes!(
            "../../../resources/badges/site-moderator.png"
        )),
        VERIFIED => Some(include_bytes!(
            "../../../resources/badges/site-verified.png"
        )),
        _ => None,
    }
}
