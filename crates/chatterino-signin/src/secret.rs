//! A string that must not end up in logs, messages or crash reports.

use serde::{Deserialize, Serialize};

/// A token, a client secret or an authorization code. `Debug` hides the
/// value and there is no `Display`: showing it takes [`Secret::expose`].
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself, to put in a request.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(hidden)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_value() {
        let secret = Secret::new("hunter2");
        assert_eq!(format!("{secret:?}"), "Secret(hidden)");
        assert_eq!(format!("{:?}", Some(&secret)), "Some(Secret(hidden))");
        assert_eq!(secret.expose(), "hunter2");
    }

    #[test]
    fn is_a_plain_string_in_json() {
        let json = serde_json::to_string(&Secret::new("a\"b")).unwrap();
        assert_eq!(json, r#""a\"b""#);
        assert_eq!(
            serde_json::from_str::<Secret>(&json).unwrap().expose(),
            "a\"b"
        );
    }
}
