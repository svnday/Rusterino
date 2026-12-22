//! Kick's official API, for what needs an account: sending messages and
//! moderating. Reading chat is `chatterino-kick`'s job.
//!
//! Kick only lets registered apps sign users in, and wants the app's
//! client secret for it even from a desktop app. The secret isn't here but
//! on a small server, `server/` in this repository.
//!
//! 1. [`oauth::authorize_url`] is the page to open. `chatterino-signin`
//!    waits for the browser to come back from it, with
//!    [`oauth::loopback_options`], and [`SignInServer`] trades the code for
//!    [`Tokens`].
//! 2. [`Login`] keeps the tokens fresh, and in the keychain.
//! 3. [`KickApi`] does things as that user.
//!
//! See <https://docs.kick.com>.

mod api;
mod error;
mod keep;
mod login;
pub mod oauth;

pub use api::{
    Broadcaster, KickApi, LiveChannel, MAX_REASON_CHARS, Me, MessageId, Target, TimeoutLength,
    check_message,
};
pub use error::{AuthError, Error, SignOutError};
pub use login::Login;
pub use oauth::{SignInServer, Tokens};

/// How long to try to reach a server. Shorter than what the requests take at
/// most, to tell apart what never got there.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// A client for `base_url` that says what it is and never follows a
/// redirect, so a login can't be sent on to another address.
fn http_client(base_url: &str) -> reqwest::Client {
    chatterino_twitch::install_crypto_provider();
    let mut client = reqwest::Client::builder()
        .user_agent(concat!("chatterino-rust/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if base_url.starts_with("http://") {
        // This computer, for testing. A proxy would get to read the login.
        client = client.no_proxy();
    }
    client.build().expect("TLS backend is available")
}

/// `url`, or its stand-in under `CHATTERINO_MIRROR` for offline testing.
/// Logins only ever go to the real address or to this computer.
fn resolve(url: &str) -> String {
    let resolved = chatterino_providers::resolve_url(url);
    let is_local = ["http://127.0.0.1:", "http://localhost:"]
        .iter()
        .any(|local| {
            resolved
                .strip_prefix(local)
                .and_then(|rest| rest.split('/').next())
                .is_some_and(|port| port.parse::<u16>().is_ok())
        });
    if is_local { resolved } else { url.to_owned() }
}
