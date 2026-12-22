//! Google's addresses.

use std::sync::Arc;
use std::time::Duration;

use url::Url;

/// Long enough for a slow connection; a user is waiting for the answer.
const TIMEOUT: Duration = Duration::from_secs(20);

/// Where requests go: Google, or a stand-in on this computer for tests.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub(crate) authorize: Arc<str>,
    pub(crate) token: Arc<str>,
    pub(crate) revoke: Arc<str>,
    /// Ends in `/`.
    pub(crate) api: Arc<str>,
    local: bool,
}

impl Endpoints {
    pub fn google() -> Self {
        Self {
            authorize: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
            api: "https://youtube.googleapis.com/youtube/v3/".into(),
            local: false,
        }
    }

    /// A fake Google at `base` (`http://127.0.0.1:1234`). `None` unless that
    /// is an address of this computer, so secrets can't be sent elsewhere.
    pub fn local(base: &str) -> Option<Self> {
        let url = Url::parse(base).ok()?;
        let plain = url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none();
        if !plain {
            return None;
        }
        Some(Self {
            authorize: format!("{url}auth").into(),
            token: format!("{url}token").into(),
            revoke: format!("{url}revoke").into(),
            api: format!("{url}youtube/v3/").into(),
            local: true,
        })
    }

    /// A client for these addresses. It follows no redirects: the requests
    /// carry the client secret and tokens, and these addresses don't send
    /// any.
    pub(crate) fn http_client(&self) -> reqwest::Client {
        chatterino_twitch::install_crypto_provider();
        reqwest::Client::builder()
            .user_agent(concat!("chatterino-rust/", env!("CARGO_PKG_VERSION")))
            .https_only(!self.local)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .expect("TLS backend is available")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stand_in_must_be_on_this_computer() {
        let local = Endpoints::local("http://127.0.0.1:81").unwrap();
        assert_eq!(&*local.token, "http://127.0.0.1:81/token");
        assert_eq!(&*local.api, "http://127.0.0.1:81/youtube/v3/");
        for base in [
            "",
            "https://127.0.0.1:81",
            "http://127.0.0.1",
            "http://evil.example:81",
            "http://127.0.0.1.evil.example:81",
            "http://127.0.0.1:81@evil.example:81",
            "http://user@127.0.0.1:81",
            "http://127.0.0.1:81/path",
            "http://127.0.0.1:81/?q",
        ] {
            assert!(Endpoints::local(base).is_none(), "{base}");
        }
    }
}
