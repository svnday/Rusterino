//! Signing in with Google in the user's browser, and what comes of it.
//!
//! <https://developers.google.com/identity/protocols/oauth2/native-app>

use std::time::{Duration, Instant};

use chatterino_signin::{
    Loopback, LoopbackOptions, Pkce, RedirectHost, Secret, SignInError, random_state,
};
use serde::Deserialize;
use url::Url;

use crate::error::{Error, ErrorKind, plain};
use crate::{Endpoints, OAuthClient};

/// Reading and writing live chat, and the only thing asked for: with one
/// scope Google shows no checkboxes that could be left unticked.
const SCOPE: &str = "https://www.googleapis.com/auth/youtube.force-ssl";

/// How long the browser may take. Google shows some errors only on its own
/// page and never sends the browser back.
const BROWSER_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Access tokens are renewed this long before they end, so none runs out on
/// the way.
const EARLY: Duration = Duration::from_secs(60);

/// Why a sign-in didn't finish. The texts are for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignInFailed {
    /// Between here and the browser.
    #[error(transparent)]
    Browser(#[from] SignInError),
    /// Between here and Google.
    #[error(transparent)]
    Google(#[from] Error),
}

/// A sign-in that waits for the browser. Each has its own one-time values,
/// so an old browser tab can't answer a new one.
#[derive(Debug)]
pub struct SignIn {
    endpoints: Endpoints,
    client: OAuthClient,
    loopback: Loopback,
    pkce: Pkce,
    state: String,
    url: String,
}

impl SignIn {
    /// Starts listening for the browser.
    pub async fn start(endpoints: &Endpoints, client: &OAuthClient) -> Result<Self, SignInError> {
        let loopback = Loopback::bind(&LoopbackOptions {
            host: RedirectHost::Ip,
            port: 0,
            path: "/callback".to_owned(),
            service_name: "Google".to_owned(),
            refusals_without_state: false,
            timeout: BROWSER_TIMEOUT,
        })
        .await?;
        let pkce = Pkce::new();
        let state = random_state();
        let url = Url::parse_with_params(
            &endpoints.authorize,
            [
                ("client_id", client.client_id.as_str()),
                ("redirect_uri", loopback.redirect_uri()),
                ("response_type", "code"),
                ("scope", SCOPE),
                ("code_challenge", pkce.challenge()),
                ("code_challenge_method", Pkce::METHOD),
                ("state", &state),
                ("access_type", "offline"),
                // Always ask which channel, so nobody ends up moderating
                // with whatever account the browser had open; and always
                // give a refresh token, also the second time.
                ("prompt", "select_account consent"),
            ],
        )
        .map_err(|err| SignInError::Listen(err.to_string()))?;
        Ok(Self {
            endpoints: endpoints.clone(),
            client: client.clone(),
            loopback,
            pkce,
            state,
            url: url.into(),
        })
    }

    /// Google's sign-in page, to open in the user's browser. It holds no
    /// secrets, only this sign-in's one-time values.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Waits for the browser. Drop the future to cancel.
    pub async fn wait(self) -> Result<Allowed, SignInError> {
        let redirect_uri = self.loopback.redirect_uri().to_owned();
        let code = self.loopback.wait(&self.state).await?;
        Ok(Allowed {
            endpoints: self.endpoints,
            client: self.client,
            pkce: self.pkce,
            redirect_uri,
            code,
        })
    }
}

/// The user allowed access, and the browser is done. Google counts them as
/// signed in from here on, so finish this and revoke what comes of it rather
/// than drop it.
#[derive(Debug)]
pub struct Allowed {
    endpoints: Endpoints,
    client: OAuthClient,
    pkce: Pkce,
    redirect_uri: String,
    code: Secret,
}

impl Allowed {
    /// Trades the browser's answer for tokens.
    pub async fn tokens(self) -> Result<Tokens, Error> {
        exchange(
            &self.endpoints,
            &self.client,
            &self.code,
            self.pkce.verifier(),
            &self.redirect_uri,
        )
        .await
    }
}

/// What a finished sign-in gives.
#[derive(Debug, Clone)]
pub struct Tokens {
    /// Keeps the user signed in: whoever has it (and the client) can act as
    /// them. Belongs in the keychain.
    pub refresh_token: Secret,
    pub(crate) access: AccessToken,
}

/// Goes with every call; ends after an hour.
#[derive(Debug, Clone)]
pub(crate) struct AccessToken {
    pub(crate) token: Secret,
    expires: Instant,
}

impl AccessToken {
    pub(crate) fn is_fresh(&self) -> bool {
        Instant::now() < self.expires
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: Secret,
    #[serde(default)]
    expires_in: u64,
    refresh_token: Option<Secret>,
    scope: Option<String>,
}

impl TokenResponse {
    fn access(self) -> Result<AccessToken, Error> {
        if self.access_token.is_empty() {
            return Err(Error::unexpected("no access token"));
        }
        let lifetime = Duration::from_secs(self.expires_in.min(86_400)).saturating_sub(EARLY);
        Ok(AccessToken {
            token: self.access_token,
            expires: Instant::now() + lifetime,
        })
    }
}

/// Trades the browser's code for tokens.
async fn exchange(
    endpoints: &Endpoints,
    client: &OAuthClient,
    code: &Secret,
    verifier: &Secret,
    redirect_uri: &str,
) -> Result<Tokens, Error> {
    let response = ask_for_token(
        endpoints,
        client,
        &[
            ("grant_type", "authorization_code"),
            ("code", code.expose()),
            ("code_verifier", verifier.expose()),
            ("redirect_uri", redirect_uri),
        ],
    )
    .await?;
    let granted = response
        .scope
        .as_deref()
        .is_none_or(|scopes| scopes.split(' ').any(|scope| scope == SCOPE));
    if !granted {
        return Err(Error::new(
            ErrorKind::NotAllowed,
            "Rusterino didn't get access to YouTube. Sign in again and allow it.",
        ));
    }
    let refresh_token = response
        .refresh_token
        .clone()
        .filter(|token| !token.is_empty())
        .ok_or_else(|| Error::unexpected("no refresh token"))?;
    Ok(Tokens {
        refresh_token,
        access: response.access()?,
    })
}

/// A new access token for the refresh token, which stays as it is.
pub(crate) async fn refresh(
    endpoints: &Endpoints,
    client: &OAuthClient,
    refresh_token: &Secret,
) -> Result<AccessToken, Error> {
    ask_for_token(
        endpoints,
        client,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.expose()),
        ],
    )
    .await?
    .access()
}

async fn ask_for_token(
    endpoints: &Endpoints,
    client: &OAuthClient,
    params: &[(&str, &str)],
) -> Result<TokenResponse, Error> {
    // In the body, not the address, which proxies and logs may keep.
    let form = [
        ("client_id", client.client_id.as_str()),
        // Google's page calls it optional for desktop apps; its server
        // doesn't agree.
        ("client_secret", client.client_secret.expose()),
    ]
    .iter()
    .chain(params)
    .copied()
    .collect::<Vec<_>>();
    let response = endpoints
        .http_client()
        .post(&*endpoints.token)
        .form(&form)
        .send()
        .await
        .map_err(Error::network)?;
    let status = response.status();
    let body = response.text().await.map_err(Error::network)?;
    if !status.is_success() {
        return Err(token_error(status.as_u16(), &body));
    }
    // serde's message could quote a token, so it is dropped.
    serde_json::from_str(&body).map_err(|_| Error::unexpected("the sign-in"))
}

fn token_error(status: u16, body: &str) -> Error {
    #[derive(Default, Deserialize)]
    struct Body {
        #[serde(default)]
        error: String,
        #[serde(default)]
        error_description: String,
    }
    let Body {
        error,
        error_description,
    } = serde_json::from_str(body).unwrap_or_default();
    match error.as_str() {
        "invalid_grant" => Error::new(
            ErrorKind::SignedOut,
            "Your YouTube sign-in has ended. Sign in again in Settings > YouTube.",
        ),
        "invalid_client" | "unauthorized_client" | "deleted_client" => Error::new(
            ErrorKind::BadClient,
            "Google doesn't accept the client ID and secret. Check them in Settings > YouTube.",
        ),
        _ => {
            let reason = plain(if error_description.is_empty() {
                &error
            } else {
                &error_description
            });
            let reason = if reason.is_empty() {
                format!("error {status}")
            } else {
                reason
            };
            Error::new(
                ErrorKind::Other,
                format!("Google didn't accept the sign-in: {reason}"),
            )
        }
    }
}

/// Ends a sign-in on Google's side, and with it every other sign-in of the
/// same Google account in the same project, whichever client and computer it
/// was for. One that ended already is fine.
pub async fn revoke(endpoints: &Endpoints, refresh_token: &Secret) -> Result<(), Error> {
    let response = endpoints
        .http_client()
        .post(&*endpoints.revoke)
        .form(&[("token", refresh_token.expose())])
        .send()
        .await
        .map_err(Error::network)?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if status.is_success() || (status.as_u16() == 400 && body.contains("invalid_token")) {
        Ok(())
    } else {
        Err(token_error(status.as_u16(), &body))
    }
}
