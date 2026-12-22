//! What can go wrong, worded for the person using the app. None of these
//! ever holds a token or secret.

use std::time::Duration;

use chatterino_signin::StoreError;

/// Signing in or staying signed in failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// The code or the login is used up, too old or revoked.
    #[error("The Kick sign-in has expired. Sign in again in Settings > Kick.")]
    Expired,
    #[error(
        "Kick refused the sign-in ({0}). If this keeps happening, sign in again in Settings > Kick."
    )]
    Refused(u64),
    #[error("Kick says to slow down{}", wait(.0))]
    RateLimited(Option<Duration>),
    #[error("Kick didn't answer the sign-in. Try again in a moment.")]
    NoAnswer,
    #[error("The answer to the Kick sign-in made no sense")]
    BadAnswer,
    /// Something its owner has to fix, or a wrong address.
    #[error("Rusterino's sign-in server for Kick has a problem ({0}). Try again later.")]
    Server(String),
    #[error("Can't reach Rusterino's sign-in server for Kick: {0}")]
    Unreachable(String),
    /// The app is closing, or something in it broke.
    #[error("The Kick sign-in was interrupted. Try again.")]
    Interrupted,
}

/// Signing out was only done in part. To do the rest, call
/// [`Login::sign_out`](crate::Login::sign_out) again.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignOutError {
    /// Someone who has the login could still use it.
    #[error("You are signed out here, but Kick didn't confirm it. {0}")]
    Kick(AuthError),
    /// The app would sign in again the next time it starts.
    #[error("The Kick sign-in is still saved on this computer. {0}")]
    Keychain(StoreError),
    #[error("The Kick sign-in is still saved on this computer. {0} Kick didn't end it either. {1}")]
    Both(StoreError, AuthError),
}

/// An action failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Nothing was sent to Kick.
    #[error("{0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("You are signed out of Kick")]
    SignedOut,
    /// Nothing was done, and nothing will be: by now the user may not want
    /// it any more.
    #[error("This took too long, so it wasn't done. Try again.")]
    TooLate,
    /// 401 with a login that was just renewed.
    #[error(
        "Kick didn't accept your sign-in for this. Sign in again in Settings > Kick{}", detail(.0)
    )]
    Unauthorized(String),
    /// Not a moderator there, or the target can't be moderated.
    #[error("Kick doesn't let you do that in this chat{}", detail(.0))]
    Forbidden(String),
    #[error("Kick can't find that{}", detail(.0))]
    NotFound(String),
    #[error("Kick says to slow down{}", wait(.0))]
    RateLimited(Option<Duration>),
    #[error("Kick didn't accept that{}", detail(.0))]
    Rejected(String),
    #[error("Kick took the message but didn't send it")]
    NotSent,
    /// It never got to Kick, or it was a question and there was no answer.
    #[error("Can't reach Kick: {0}")]
    Unreachable(String),
    /// It may have got there, so it may have worked.
    #[error("Kick didn't answer, so this may or may not have worked: {0}")]
    NoAnswer(String),
    #[error("Kick had an error ({0}), so this may or may not have worked")]
    Server(u16),
    /// The same for a question, which changes nothing.
    #[error("Kick has a problem ({0}). Try again later.")]
    Down(u16),
    /// Kick says it is fine, but not in the way it should.
    #[error("Kick's answer made no sense, so this may or may not have worked")]
    Unclear,
    /// To a question, so nothing was changed.
    #[error("Kick's answer made no sense")]
    BadAnswer,
}

fn detail(message: &str) -> String {
    if message.is_empty() {
        String::new()
    } else {
        format!(": {message}")
    }
}

fn wait(after: &Option<Duration>) -> String {
    after.map_or_else(String::new, |after| {
        format!(" (try again in {} s)", after.as_secs().max(1))
    })
}

/// Kick's `message` on one line and short enough to show, and without what
/// would make a link of it in a notice.
pub(crate) fn message_in(body: &str) -> String {
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let text = ["error_description", "message", "error"]
        .iter()
        .find_map(|field| json[*field].as_str())
        .unwrap_or_default();
    let line: Vec<_> = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    let line = line.join(" ");
    line.chars()
        .filter(|c| !matches!(c, '<' | '>'))
        .take(200)
        .collect()
}

/// A network error without its URL.
pub(crate) fn network(err: reqwest::Error) -> String {
    let err = err.without_url();
    if err.is_timeout() {
        "it took too long".to_owned()
    } else {
        err.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_one_short_line() {
        assert_eq!(
            message_in(r#"{"message":"not\nallowed","data":{}}"#),
            "not allowed"
        );
        assert_eq!(
            message_in(r#"{"error":"Invalid request"}"#),
            "Invalid request"
        );
        assert_eq!(message_in("<html>"), "");
        assert_eq!(
            message_in(r#"{"message":"<a href='https://x'>Sign in</a>"}"#),
            "a href='https://x'Sign in/a"
        );
        assert_eq!(message_in(r#"{"message":7}"#), "");
        let long = format!(r#"{{"message":"{}"}}"#, "ä".repeat(500));
        assert_eq!(message_in(&long).chars().count(), 200);
    }

    #[test]
    fn wording() {
        assert_eq!(
            Error::Forbidden(String::new()).to_string(),
            "Kick doesn't let you do that in this chat"
        );
        assert_eq!(
            Error::RateLimited(Some(Duration::from_secs(5))).to_string(),
            "Kick says to slow down (try again in 5 s)"
        );
    }
}
