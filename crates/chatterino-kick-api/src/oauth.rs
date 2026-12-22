//! Kick's sign-in: OAuth 2.1 with PKCE.
//! <https://docs.kick.com/getting-started/generating-tokens-oauth2-flow>
//!
//! Kick also wants the app's client secret, which can't be in a program
//! that anyone can download. A small server has it, and does the requests
//! that need it: `server/` in this repository.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chatterino_signin::{LoopbackOptions, RedirectHost, Secret};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{AuthError, network};

/// The page to sign in at.
const AUTHORIZE: &str = "https://id.kick.com/oauth/authorize";
/// The Kick app's public ID. It is here and not asked from the server, so
/// that someone who gets hold of the server's address can't have users sign
/// in to an app of their own.
pub const CLIENT_ID: &str = "01MADYVBD01NSG91DX8YQB8GXT";
/// `server/`, as deployed.
const SERVER: &str = "https://rusterino-auth.vercel.app";
/// The server gives Kick 10 seconds.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The port the browser comes back to. It is part of the redirect URL
/// registered with Kick, so it can't change.
pub const REDIRECT_PORT: u16 = 38275;
/// The redirect URL registered with Kick, exactly so. The server has it too.
pub const REDIRECT_URI: &str = "http://localhost:38275";

/// How long the user has to sign in.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// How to listen for the browser coming back to [`REDIRECT_URI`].
pub fn loopback_options() -> LoopbackOptions {
    LoopbackOptions {
        host: RedirectHost::Localhost,
        port: REDIRECT_PORT,
        path: String::new(),
        service_name: "Kick".to_owned(),
        // Kick doesn't send the `state` along with an error.
        refusals_without_state: true,
        timeout: SIGN_IN_TIMEOUT,
    }
}

/// What to ask permission for: who the user is, live status, sending,
/// banning and deleting messages.
pub const SCOPES: [&str; 5] = [
    "user:read",
    "channel:read",
    "chat:write",
    "moderation:ban",
    "moderation:chat_message:manage",
];

/// A login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub access: Secret,
    pub refresh: Secret,
    /// Seconds since 1970.
    pub expires_at: u64,
    /// What the user allowed.
    pub scopes: Vec<String>,
}

impl Tokens {
    /// It is time to renew the access token, which may still be good for a
    /// few minutes.
    pub fn is_stale(&self) -> bool {
        self.runs_out_within(5 * 60)
    }

    /// The access token is no good any more, or won't be in a moment.
    pub fn is_expired(&self) -> bool {
        self.runs_out_within(30)
    }

    fn runs_out_within(&self, secs: u64) -> bool {
        self.expires_at <= now().saturating_add(secs)
    }

    pub fn allows(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }

    /// From the server's answer. `old` is the refresh token to keep if there is
    /// no new one.
    fn parse(body: &str, old: Option<&Secret>) -> Result<Self, AuthError> {
        let answer: Value = serde_json::from_str(body).map_err(|_| AuthError::BadAnswer)?;
        let secret = |field: &str| {
            answer[field]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(Secret::new)
        };
        // A number, or the same as text.
        let lifetime = match &answer["expires_in"] {
            Value::String(text) => text.trim().parse().ok(),
            other => other.as_u64(),
        };
        Ok(Self {
            access: secret("access_token").ok_or(AuthError::BadAnswer)?,
            refresh: secret("refresh_token")
                .or_else(|| old.cloned())
                .ok_or(AuthError::BadAnswer)?,
            // Never so short that it would be renewed again before its use.
            expires_at: now().saturating_add(lifetime.unwrap_or(3600).max(60)),
            scopes: answer["scope"]
                .as_str()
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
        })
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The page where the user allows the app, to open in their browser.
/// `client_id` is [`CLIENT_ID`], the rest comes from `chatterino-signin`.
/// Kick only takes [`REDIRECT_URI`] as the `redirect_uri`.
pub fn authorize_url(client_id: &str, redirect_uri: &str, state: &str, challenge: &str) -> String {
    let page = crate::resolve(AUTHORIZE);
    let mut url = reqwest::Url::parse(&page).expect("a valid address");
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", &SCOPES.join(" "))
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state);
    // A space as `%20` means the same everywhere; a real plus is `%2B`.
    url.to_string().replace('+', "%20")
}

/// The server with the Kick app's secret; cheap to clone.
#[derive(Debug, Clone)]
pub struct SignInServer {
    http: reqwest::Client,
    base_url: String,
}

impl Default for SignInServer {
    fn default() -> Self {
        Self::with_base_url(&crate::resolve(SERVER))
    }
}

impl SignInServer {
    /// For tests.
    pub fn with_base_url(base_url: &str) -> Self {
        Self {
            http: crate::http_client(base_url),
            base_url: base_url.trim_end_matches('/').to_owned(),
        }
    }

    /// Trades the code from the browser for a login.
    pub async fn exchange(&self, code: &Secret, verifier: &str) -> Result<Tokens, AuthError> {
        let body = json!({ "code": code.expose(), "code_verifier": verifier });
        Tokens::parse(&self.post("token", &body).await?, None)
    }

    /// A new login for an old one. Kick replaces both tokens, so the new
    /// ones must be saved.
    pub async fn refresh(&self, refresh: &Secret) -> Result<Tokens, AuthError> {
        let body = json!({ "refresh_token": refresh.expose() });
        Tokens::parse(&self.post("token", &body).await?, Some(refresh))
    }

    /// Ends a login on Kick's side.
    pub async fn revoke(&self, refresh: &Secret) -> Result<(), AuthError> {
        let body = json!({ "refresh_token": refresh.expose() });
        let answer = self.post("revoke", &body).await?;
        // Not some other page, such as a hotel's own sign-in.
        match serde_json::from_str(&answer) {
            Ok(Value::Object(_)) => Ok(()),
            _ => Err(AuthError::BadAnswer),
        }
    }

    async fn post(&self, page: &str, body: &Value) -> Result<String, AuthError> {
        let url = format!("{}/api/kick/{page}", self.base_url);
        send(self.http.post(url).json(body)).await
    }
}

/// Sends a request and returns the body. Bodies hold tokens, so nothing
/// here logs them.
async fn send(request: reqwest::RequestBuilder) -> Result<String, AuthError> {
    let failed = |err| AuthError::Unreachable(network(err));
    let response = request
        .timeout(TIMEOUT)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(failed)?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("Retry-After")
        .and_then(|after| after.to_str().ok()?.trim().parse().ok())
        .map(Duration::from_secs);
    let body = response.text().await;
    if (200..300).contains(&status) {
        return body.map_err(failed);
    }
    let body = body.unwrap_or_default();
    // The codes in `server/lib/kick.js`. A login is only given up for the
    // one that says so, never because the server itself has a problem.
    let json: Value = serde_json::from_str(&body).unwrap_or_default();
    Err(match json["error"].as_str() {
        Some("expired") => AuthError::Expired,
        Some("refused") => AuthError::Refused(json["kick"].as_u64().unwrap_or_default()),
        // From Kick, or from Vercel in front of the server.
        _ if status == 429 => AuthError::RateLimited(retry_after),
        Some("no_answer") => AuthError::NoAnswer,
        Some("bad_answer") => AuthError::BadAnswer,
        Some(code @ ("bad_app" | "bad_request" | "broken" | "not_configured")) => {
            AuthError::Server(code.replace('_', " "))
        }
        _ => AuthError::Server(status.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sign_in_page() {
        let url = authorize_url("ID+1", REDIRECT_URI, "st&ate", "chal-lenge_");
        assert_eq!(
            url,
            "https://id.kick.com/oauth/authorize?response_type=code&client_id=ID%2B1\
             &redirect_uri=http%3A%2F%2Flocalhost%3A38275\
             &scope=user%3Aread%20channel%3Aread%20chat%3Awrite%20moderation%3Aban%20moderation%3Achat_message%3Amanage\
             &code_challenge=chal-lenge_&code_challenge_method=S256&state=st%26ate"
        );
    }

    #[tokio::test]
    async fn the_way_back() {
        let listener = chatterino_signin::Loopback::bind(&loopback_options()).await;
        assert_eq!(listener.unwrap().redirect_uri(), REDIRECT_URI);
    }

    #[test]
    fn tokens() {
        let body = r#"{"access_token":"a","token_type":"Bearer","refresh_token":"r",
                       "expires_in":"7200","scope":"user:read chat:write"}"#;
        let tokens = Tokens::parse(body, None).unwrap();
        assert_eq!(tokens.access.expose(), "a");
        assert_eq!(tokens.refresh.expose(), "r");
        assert!(tokens.expires_at.abs_diff(now() + 7200) <= 2);
        assert!(!tokens.is_stale());
        assert!(tokens.allows("chat:write") && !tokens.allows("moderation:ban"));

        let old = Secret::new("old");
        let short = Tokens::parse(r#"{"access_token":"a","expires_in":30}"#, Some(&old)).unwrap();
        assert_eq!(short.refresh, old);
        assert!(short.is_stale() && !short.is_expired());
        for bad in [
            "",
            "{}",
            r#"{"access_token":"a"}"#,
            r#"{"refresh_token":"r"}"#,
        ] {
            assert_eq!(Tokens::parse(bad, None), Err(AuthError::BadAnswer), "{bad}");
        }

        let shown = format!("{tokens:?}");
        assert!(shown.contains("hidden") && !shown.contains("\"a\"") && !shown.contains("\"r\""));
        // Saved and loaded again.
        let json = serde_json::to_string(&tokens).unwrap();
        assert_eq!(serde_json::from_str::<Tokens>(&json).unwrap(), tokens);
    }
}
