//! The user's own Google OAuth client. Rusterino ships none: everything
//! that needs a Google sign-in works only with a client the user made in
//! their own Google Cloud project.

use chatterino_signin::Secret;
use serde::{Deserialize, Serialize};

/// What every Google client ID ends in.
const CLIENT_ID_SUFFIX: &str = ".apps.googleusercontent.com";

/// A "Desktop app" client from the Google Cloud console.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthClient {
    pub client_id: String,
    #[serde(default)]
    pub client_secret: Secret,
}

/// Why something isn't a client Rusterino can use. The texts are for the
/// user, and never have the secret in them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    #[error("Enter the client ID.")]
    MissingId,
    #[error(
        "That isn't a client ID. It ends in {CLIENT_ID_SUFFIX}, and Google shows it when you create the client."
    )]
    NotAnId,
    #[error("Enter the client secret too. Google shows it next to the client ID.")]
    MissingSecret,
    #[error(
        "That isn't a client secret. Copy it again from the window Google showed, without spaces."
    )]
    NotASecret,
    #[error(
        "That isn't the file Google gave you. Its name starts with client_secret and ends in .json."
    )]
    NotAClientFile,
    #[error(
        "That file is for a \"Web application\" client. Create a new client with the type \"Desktop app\" and load its file."
    )]
    WebClient,
}

impl OAuthClient {
    /// Checks what the user typed or pasted.
    pub fn new(client_id: &str, client_secret: &str) -> Result<Self, ClientError> {
        let (client_id, client_secret) = (client_id.trim(), client_secret.trim());
        if client_id.is_empty() {
            return Err(ClientError::MissingId);
        }
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        let is_id = client_id.len() > CLIENT_ID_SUFFIX.len()
            && client_id.ends_with(CLIENT_ID_SUFFIX)
            && client_id.chars().all(plain);
        if !is_id {
            return Err(ClientError::NotAnId);
        }
        if client_secret.is_empty() {
            return Err(ClientError::MissingSecret);
        }
        if !client_secret.chars().all(|c| c.is_ascii_graphic()) {
            return Err(ClientError::NotASecret);
        }
        Ok(Self {
            client_id: client_id.to_owned(),
            client_secret: Secret::new(client_secret),
        })
    }

    /// The Google project the client belongs to: the number its ID starts
    /// with. The daily quota is the project's.
    pub fn project(&self) -> &str {
        self.client_id.split(['-', '.']).next().unwrap_or_default()
    }

    /// Reads the `client_secret_….json` file the console's "Download JSON"
    /// gives. Only the ID and the secret are taken from it: the addresses in
    /// it are ignored, so a doctored file can't send a sign-in elsewhere.
    pub fn from_json(text: &str) -> Result<Self, ClientError> {
        #[derive(Deserialize)]
        struct File {
            installed: Option<Client>,
            web: Option<serde::de::IgnoredAny>,
        }
        #[derive(Deserialize)]
        struct Client {
            #[serde(default)]
            client_id: String,
            #[serde(default)]
            client_secret: String,
        }
        // serde's message could quote the secret, so it is dropped.
        let file: File = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|_| ClientError::NotAClientFile)?;
        match (file.installed, file.web) {
            (Some(client), _) => Self::new(&client.client_id, &client.client_secret),
            (None, Some(_)) => Err(ClientError::WebClient),
            (None, None) => Err(ClientError::NotAClientFile),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "1234-abc.apps.googleusercontent.com";

    #[test]
    fn reads_the_console_file() {
        let client = OAuthClient::from_json(
            r#"{"installed":{"client_id":"1234-abc.apps.googleusercontent.com","project_id":"p",
            "auth_uri":"https://evil.example/auth","token_uri":"https://evil.example/token",
            "client_secret":"GOCSPX-x_y","redirect_uris":["http://localhost"]}}"#,
        )
        .unwrap();
        assert_eq!(client, OAuthClient::new(ID, "GOCSPX-x_y").unwrap());
        assert!(!format!("{client:?}").contains("GOCSPX"));
        assert_eq!(client.project(), "1234");
    }

    #[test]
    fn says_what_is_wrong() {
        let web = r#"{"web":{"client_id":"1-a.apps.googleusercontent.com","client_secret":"s"}}"#;
        for (text, error) in [
            (web, ClientError::WebClient),
            ("{}", ClientError::NotAClientFile),
            ("not json", ClientError::NotAClientFile),
            (r#"{"installed":{}}"#, ClientError::MissingId),
            (r#"{"installed":"secret"}"#, ClientError::NotAClientFile),
        ] {
            assert_eq!(OAuthClient::from_json(text), Err(error), "{text}");
        }
        for (id, secret, error) in [
            ("", "s", ClientError::MissingId),
            ("GOCSPX-abc", "s", ClientError::NotAnId),
            (".apps.googleusercontent.com", "s", ClientError::NotAnId),
            ("a&b.apps.googleusercontent.com", "s", ClientError::NotAnId),
            (ID, " ", ClientError::MissingSecret),
            (ID, "two words", ClientError::NotASecret),
        ] {
            assert_eq!(OAuthClient::new(id, secret), Err(error), "{id} {secret}");
        }
        // Copied with spaces and a line break around them.
        assert!(OAuthClient::new(&format!(" {ID}\n"), " GOCSPX-abc\r\n").is_ok());
    }
}
