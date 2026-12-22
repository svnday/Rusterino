//! What can go wrong with a call, sorted by what the user can do about it.

use serde::Deserialize;

use crate::quota::Call;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// No answer from Google.
    Network,
    /// The sign-in ended (revoked, expired, unused for months). Only a new
    /// one helps.
    SignedOut,
    /// YouTube didn't take the sign-in this time, although Google says that
    /// it hasn't ended.
    SignInRefused,
    /// Google doesn't know the client ID or secret (any more).
    BadClient,
    /// The YouTube API isn't switched on in the user's project.
    ApiNotEnabled,
    /// The day's quota is used up.
    QuotaExceeded,
    /// Too many calls or messages in a short time.
    RateLimited,
    /// The account has no YouTube channel.
    NoChannel,
    /// The user isn't a moderator there, mostly. For a ban also: the person
    /// is banned already.
    NotAllowed,
    /// The person is the channel's owner or another moderator.
    CannotBan,
    /// The live chat ended.
    ChatEnded,
    /// The channel's owner turned the chat off, or the video has none.
    ChatDisabled,
    /// No such chat, video, message, person or ban.
    NotFound,
    /// YouTube didn't take the message's text.
    TextRefused,
    /// Rusterino asked for something it can't have, like a timeout of two
    /// days. Nothing was sent.
    Invalid,
    /// Anything else.
    Other,
}

/// A failed call. The text is for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
    may_have_worked: bool,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            may_have_worked: false,
        }
    }

    /// No response came. The address is left out of the text: it says
    /// nothing to the user.
    pub(crate) fn network(err: reqwest::Error) -> Self {
        let text = if err.is_timeout() {
            "Google didn't answer in time.".to_owned()
        } else if err.is_connect() {
            "Could not reach Google. Check your internet connection.".to_owned()
        } else {
            format!("Could not reach Google: {}", err.without_url())
        };
        Self::new(ErrorKind::Network, text)
    }

    /// An answer that isn't what Google documents.
    pub(crate) fn unexpected(what: &str) -> Self {
        Self::new(
            ErrorKind::Other,
            format!("Google sent an answer Rusterino doesn't understand ({what})."),
        )
    }

    /// Whether the message was sent, the person banned and so on all the
    /// same, for all one can tell from here. Don't just try again then.
    pub fn may_have_worked(&self) -> bool {
        self.may_have_worked
    }

    pub(crate) fn but_may_have_worked(self) -> Self {
        Self {
            may_have_worked: true,
            ..self
        }
    }
}

/// `{"error": {"code", "message", "errors": [{"reason"}], "details"}}`
#[derive(Debug, Default, Deserialize)]
struct Body {
    #[serde(default)]
    error: Details,
}

#[derive(Debug, Default, Deserialize)]
struct Details {
    #[serde(default)]
    message: String,
    #[serde(default)]
    errors: Vec<Reason>,
    #[serde(default)]
    details: Vec<Reason>,
}

#[derive(Debug, Default, Deserialize)]
struct Reason {
    #[serde(default)]
    reason: String,
}

/// Sorts an API error by its status, its reasons and the call that failed.
/// Google writes some reasons in capitals and some not.
pub(crate) fn from_response(call: Call, status: u16, body: &str) -> Error {
    let Details {
        message,
        errors,
        details,
    } = serde_json::from_str::<Body>(body).unwrap_or_default().error;
    let is = |reason: &str| {
        errors
            .iter()
            .chain(&details)
            .any(|r| r.reason.eq_ignore_ascii_case(reason))
    };
    let any = |reasons: &[&str]| reasons.iter().any(|r| is(r));
    let google = plain(&message);

    let kind = if any(&["quotaExceeded", "dailyLimitExceeded"]) {
        ErrorKind::QuotaExceeded
    } else if status == 429 || any(&["rateLimitExceeded", "userRateLimitExceeded"]) {
        ErrorKind::RateLimited
    } else if any(&["accessNotConfigured", "SERVICE_DISABLED"]) {
        ErrorKind::ApiNotEnabled
    } else if any(&["youtubeSignupRequired", "authenticatedUserNotChannel"]) {
        ErrorKind::NoChannel
    } else if is("liveChatEnded") {
        ErrorKind::ChatEnded
    } else if is("liveChatDisabled") {
        ErrorKind::ChatDisabled
    } else if is("liveChatBanInsertionNotAllowed") {
        ErrorKind::CannotBan
    } else if status == 404 || is("invalidLiveChatBanId") {
        ErrorKind::NotFound
    } else if status == 401 {
        ErrorKind::SignInRefused
    } else if status == 403 {
        ErrorKind::NotAllowed
    } else if status == 400 && call == Call::Send {
        ErrorKind::TextRefused
    } else {
        ErrorKind::Other
    };
    let text = match (kind, call) {
        (ErrorKind::QuotaExceeded, _) => {
            "Your Google project has used up today's YouTube quota.".to_owned()
        }
        (ErrorKind::RateLimited, Call::Send) => {
            "You're sending messages too fast for YouTube. Wait a moment.".to_owned()
        }
        (ErrorKind::RateLimited, _) => {
            "That was too much at once for YouTube. Wait a moment and try again.".to_owned()
        }
        // Google also says this about a project that is blocked or being
        // deleted, so its own words go along.
        (ErrorKind::ApiNotEnabled, _) => format!(
            "The YouTube Data API v3 isn't switched on in your Google project.{}",
            quoted(&google)
        ),
        (ErrorKind::NoChannel, _) => "This Google account has no YouTube channel.".to_owned(),
        (ErrorKind::ChatEnded, _) => "This live chat has ended.".to_owned(),
        (ErrorKind::ChatDisabled, _) => "Chat is turned off for this stream.".to_owned(),
        (ErrorKind::CannotBan, _) => {
            "YouTube doesn't let you time out or ban the channel's owner or another moderator."
                .to_owned()
        }
        (ErrorKind::NotFound, Call::Delete) => "YouTube can't find that message.".to_owned(),
        (ErrorKind::NotFound, Call::Ban) => "YouTube can't find that person.".to_owned(),
        (ErrorKind::NotFound, Call::Unban) => "YouTube can't find that ban.".to_owned(),
        (ErrorKind::NotFound, _) => "YouTube can't find this live chat.".to_owned(),
        (ErrorKind::SignInRefused, _) => {
            "YouTube didn't accept your sign-in just now. If it keeps saying so, sign in again in \
             Settings > YouTube."
                .to_owned()
        }
        (ErrorKind::NotAllowed, Call::Send) => {
            format!("YouTube didn't let you chat here.{}", quoted(&google))
        }
        (ErrorKind::NotAllowed, Call::Ban) if is("insufficientPermissions") => {
            "You're not a moderator in this chat, or this person is banned already.".to_owned()
        }
        // The user's own account can be suspended, say.
        (ErrorKind::NotAllowed, Call::Ban) => {
            format!("YouTube didn't let you do that.{}", quoted(&google))
        }
        (ErrorKind::NotAllowed, Call::Unban) => {
            format!("You're not allowed to lift this ban.{}", quoted(&google))
        }
        (ErrorKind::NotAllowed, Call::Delete) => format!(
            "You're not allowed to delete this message.{}",
            quoted(&google)
        ),
        (ErrorKind::TextRefused, _) => format!(
            "YouTube didn't take this message. It may be too long or repeat itself.{}",
            quoted(&google)
        ),
        _ => format!(
            "YouTube answered with an error ({status}).{}",
            quoted(&google)
        ),
    };
    Error::new(kind, text)
}

/// Google's own message, to put after ours.
fn quoted(message: &str) -> String {
    if message.is_empty() {
        String::new()
    } else {
        format!(" Google says: {message}")
    }
}

/// A text from outside, to put in one of ours: without HTML such as links,
/// on one line and not too long.
pub fn plain(message: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in message.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            c if c.is_control() || c.is_whitespace() => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
    }
    let out = out.trim();
    match out.char_indices().nth(300) {
        Some((end, _)) => format!("{}…", &out[..end]),
        None => out.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(call: Call, status: u16, reason: &str) -> Error {
        let body = format!(
            r#"{{"error":{{"code":{status},"message":"Google's <a href=\"/x\">words</a>.","errors":[{{"domain":"global","reason":"{reason}","message":"m"}}],"status":"X"}}}}"#
        );
        from_response(call, status, &body)
    }

    #[test]
    fn sorts_what_google_documents() {
        for (call, status, reason, kind) in [
            (Call::Ban, 403, "quotaExceeded", ErrorKind::QuotaExceeded),
            (
                Call::Ban,
                403,
                "dailyLimitExceeded",
                ErrorKind::QuotaExceeded,
            ),
            (Call::Send, 403, "rateLimitExceeded", ErrorKind::RateLimited),
            (Call::Send, 429, "rateLimitExceeded", ErrorKind::RateLimited),
            (
                Call::Video,
                403,
                "accessNotConfigured",
                ErrorKind::ApiNotEnabled,
            ),
            (
                Call::Channel,
                401,
                "youtubeSignupRequired",
                ErrorKind::NoChannel,
            ),
            (Call::Channel, 401, "authError", ErrorKind::SignInRefused),
            (Call::Send, 403, "liveChatEnded", ErrorKind::ChatEnded),
            (Call::Send, 403, "liveChatDisabled", ErrorKind::ChatDisabled),
            (Call::Send, 404, "liveChatNotFound", ErrorKind::NotFound),
            (
                Call::Send,
                400,
                "INVALID_REQUEST_METADATA",
                ErrorKind::TextRefused,
            ),
            (Call::Ban, 400, "INVALID_REQUEST_METADATA", ErrorKind::Other),
            (
                Call::Ban,
                403,
                "insufficientPermissions",
                ErrorKind::NotAllowed,
            ),
            (
                Call::Ban,
                403,
                "liveChatBanInsertionNotAllowed",
                ErrorKind::CannotBan,
            ),
            (Call::Ban, 404, "liveChatUserNotFound", ErrorKind::NotFound),
            (
                Call::Unban,
                400,
                "invalidLiveChatBanId",
                ErrorKind::NotFound,
            ),
            (Call::Delete, 403, "FORBIDDEN", ErrorKind::NotAllowed),
            (
                Call::Delete,
                404,
                "liveChatMessageNotFound",
                ErrorKind::NotFound,
            ),
            (Call::Send, 500, "internalError", ErrorKind::Other),
        ] {
            let err = error(call, status, reason);
            assert_eq!(err.kind, kind, "{call:?} {status} {reason}");
            assert!(!err.message.contains('<'), "{}", err.message);
        }
    }

    #[test]
    fn says_who_banned_already_only_when_google_means_it() {
        let ours = error(Call::Ban, 403, "insufficientPermissions").message;
        assert!(ours.contains("banned already"));
        let other = error(Call::Ban, 403, "authenticatedUserAccountSuspended").message;
        assert_eq!(
            other,
            "YouTube didn't let you do that. Google says: Google's words."
        );
    }

    #[test]
    fn reads_details_and_survives_other_bodies() {
        let body = r#"{"error":{"code":403,"message":"Off.","status":"PERMISSION_DENIED",
            "details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"SERVICE_DISABLED"}]}}"#;
        let err = from_response(Call::Channel, 403, body);
        assert_eq!(err.kind, ErrorKind::ApiNotEnabled);
        assert!(err.message.ends_with("Google says: Off."));
        for body in ["", "<html>Bad gateway</html>", "[]", r#"{"error":"text"}"#] {
            let err = from_response(Call::Send, 502, body);
            assert_eq!(err.kind, ErrorKind::Other, "{body}");
            assert_eq!(err.message, "YouTube answered with an error (502).");
        }
    }

    #[test]
    fn tidies_googles_words() {
        assert_eq!(plain("  a\r\n\n b<br/>c "), "a bc");
        assert_eq!(plain(&"é".repeat(400)).chars().count(), 301);
    }
}
