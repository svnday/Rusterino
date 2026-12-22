//! The one-time values that tie a browser's answer to the sign-in that
//! asked for it.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};

use crate::Secret;

/// 32 random bytes from the operating system, as 43 characters that need no
/// escaping in a URL.
fn random_token() -> String {
    let mut bytes = [0u8; 32];
    // Without random numbers there is no safe way to go on; every supported
    // system has them.
    getrandom::fill(&mut bytes).expect("the system gave no random numbers");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The `state` value: sent along to the sign-in page, which hands it back
/// with the code, so an answer to anything else is told apart.
pub fn random_state() -> String {
    random_token()
}

/// A PKCE pair. The sign-in page gets the challenge; only who has the
/// verifier can use the code it answers with, so another program that sees
/// the code can't.
#[derive(Debug, Clone)]
pub struct Pkce {
    verifier: Secret,
    challenge: String,
}

impl Pkce {
    /// What `code_challenge_method` is for [`Pkce::challenge`].
    pub const METHOD: &'static str = "S256";

    #[allow(clippy::new_without_default)] // Each one is different.
    pub fn new() -> Self {
        Self::from_verifier(random_token())
    }

    fn from_verifier(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self {
            verifier: Secret::new(verifier),
            challenge,
        }
    }

    /// Goes with the code when it is traded for tokens, and nowhere else.
    pub fn verifier(&self) -> &Secret {
        &self.verifier
    }

    /// Goes in the sign-in page's address.
    pub fn challenge(&self) -> &str {
        &self.challenge
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_example_in_rfc_7636() {
        let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".to_owned());
        assert_eq!(
            pkce.challenge(),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn values_are_long_url_safe_and_never_repeat() {
        let a = Pkce::new();
        let b = Pkce::new();
        assert_ne!(a.verifier(), b.verifier());
        assert_ne!(random_state(), random_state());
        for value in [a.verifier().expose(), a.challenge(), &random_state()] {
            // RFC 7636 asks for 43 to 128 characters.
            assert_eq!(value.len(), 43);
            assert!(
                value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            );
        }
    }

    #[test]
    fn debug_hides_the_verifier() {
        let pkce = Pkce::new();
        assert!(!format!("{pkce:?}").contains(pkce.verifier().expose()));
    }
}
