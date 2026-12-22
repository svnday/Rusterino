//! The official YouTube Data API, as far as live chat needs it: signing in
//! with Google, sending messages, deleting them, timeouts and bans.
//!
//! Everything here goes through a Google Cloud project of the user's own
//! ([`OAuthClient`]). Rusterino has none, so nothing here works until the
//! user has set one up. Reading chat doesn't come through here: it would
//! use up the project's daily [`Quota`] in a few hours.
//!
//! 1. [`SignIn::start`] opens the listener; open [`SignIn::url`] in the
//!    browser and await [`SignIn::wait`], or drop it to cancel. Then ask for
//!    the [`Allowed::tokens`].
//! 2. Keep the refresh token of the [`Tokens`] and make a [`YouTube`] with
//!    them; next time, [`YouTube::new`] needs only the refresh token.

mod api;
mod client_id;
mod endpoints;
mod error;
mod oauth;
mod quota;
#[cfg(test)]
mod tests;

pub use api::{
    BanId, Channel, LiveMessage, LiveVideo, MAX_MESSAGE, MAX_TIMEOUT, SharedQuota, YouTube,
    is_channel_id,
};
pub use client_id::{ClientError, OAuthClient};
pub use endpoints::Endpoints;
pub use error::{Error, ErrorKind, plain};
pub use oauth::{Allowed, SignIn, SignInFailed, Tokens, revoke};
pub use quota::{Call, DEFAULT_DAILY_LIMIT, Quota, resets_at};
