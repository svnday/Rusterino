//! The Kick page: signing in and out. Like on the YouTube page, the buttons
//! act at once, and the dialog's Cancel doesn't take that back.

use super::parts::{button, primary};
use crate::kick_account::{KickAccount, State};

const INTRO: &str = "Reading Kick chat needs no sign-in. Sign in to send messages, time out, ban \
    and delete.";

const PRIVACY: &str = "You sign in on Kick's own page, so Rusterino never sees your password. Kick \
    only lets apps with a server sign people in, so your sign-in goes through a small one of \
    Rusterino's, which passes it on and doesn't keep it. Messages and mod actions go straight to Kick. Your sign-in \
    is saved in Windows Credential Manager.";

pub type Part = super::parts::Part<Action>;
pub type Button = super::parts::Button<Action>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    SignIn,
    CopySignInLink,
    CancelSignIn,
    CheckAgain,
    SignOut,
    SignOutAgain,
}

/// What the page remembers while it's open.
#[derive(Debug, Clone, Default)]
pub struct PageState {
    /// The link of the sign-in that is going on was copied.
    copied: bool,
}

impl PageState {
    /// Does what a button says. Returns a text for the clipboard, if that is
    /// what it is about.
    pub fn run(&mut self, account: &mut KickAccount, action: Action) -> Option<String> {
        match action {
            Action::SignIn => {
                self.copied = false;
                account.sign_in();
            }
            Action::CopySignInLink => {
                self.copied = true;
                return account.sign_in_url().map(str::to_owned);
            }
            Action::CancelSignIn => account.cancel(),
            Action::CheckAgain => account.check_again(),
            Action::SignOut => account.sign_out(),
            Action::SignOutAgain => account.sign_out_again(),
        }
        None
    }
}

/// What the page shows now.
pub fn parts(account: &KickAccount, page: &PageState) -> Vec<Part> {
    let (experimental, why) = super::experimental("Kick");
    let mut parts = vec![
        Part::Title("Kick"),
        Part::Note(experimental, why),
        Part::Text(INTRO.to_owned()),
        Part::Text(PRIVACY.to_owned()),
        Part::Title("Account"),
    ];
    let mut buttons = match account.state() {
        State::Starting => {
            parts.push(Part::Text("Reading your saved sign-in.".to_owned()));
            Vec::new()
        }
        State::SignedOut => {
            parts.push(Part::Text(
                "You're not signed in, so Kick chats are read-only.".to_owned(),
            ));
            vec![primary("Sign in with Kick", Action::SignIn)]
        }
        State::SigningIn if account.is_finishing() => {
            parts.push(Part::Text(
                "Kick let you in. Asking it who you are.".to_owned(),
            ));
            vec![button("Cancel", Action::CancelSignIn)]
        }
        State::SigningIn => {
            parts.push(Part::Text(
                "Waiting for your browser. Kick signs you in with the account you use there. If \
                 the browser didn't open, or you want another account, copy the link and open it \
                 in another browser or a private window."
                    .to_owned(),
            ));
            if let Some(me) = channel(account) {
                parts.push(Part::Text(
                    "Until then you're still signed in as:".to_owned(),
                ));
                parts.push(me);
            }
            let mut buttons = Vec::new();
            if account.sign_in_url().is_some() {
                let label = if page.copied {
                    "Link copied"
                } else {
                    "Copy the link"
                };
                buttons.push(button(label, Action::CopySignInLink));
            }
            buttons.push(button("Cancel", Action::CancelSignIn));
            buttons
        }
        State::Unconfirmed => {
            parts.push(Part::Text(
                "Kick let you in, but didn't say who you are, so you can't chat or moderate yet."
                    .to_owned(),
            ));
            vec![
                primary("Try again", Action::CheckAgain),
                button("Sign out", Action::SignOut),
            ]
        }
        State::Ready => {
            parts.extend(channel(account));
            vec![
                Button {
                    tooltip: Some("Sign in with another account. This one is signed out then."),
                    ..button("Switch account", Action::SignIn)
                },
                button("Sign out", Action::SignOut),
            ]
        }
    };
    if let Some(notice) = account.notice() {
        parts.push(Part::Notice {
            text: notice.text.clone(),
            is_error: notice.is_error,
        });
    }
    // Stays until it is done, next to the button for it.
    let problems = account.half_signed_out();
    if !problems.is_empty() {
        buttons.push(button("Try signing out again", Action::SignOutAgain));
    }
    parts.extend(problems.into_iter().map(|text| Part::Notice {
        text,
        is_error: true,
    }));
    if !buttons.is_empty() {
        parts.push(Part::Buttons(buttons));
    }
    parts
}

fn channel(account: &KickAccount) -> Option<Part> {
    account.me().map(|me| Part::Channel {
        title: me.name.clone(),
        handle: None,
        picture: me.avatar_url.clone(),
    })
}

/// Whether the page has something for a search in the dialog. It is shown
/// whole or not at all.
pub fn matches(query: &str) -> bool {
    const WORDS: &str = "kick experimental account read-only password sign in with kick, sign \
        out, switch account, log in, login, log out, logout, timeout, moderate";
    let query = query.trim().to_lowercase();
    WORDS.contains(&query) || INTRO.to_lowercase().contains(&query)
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn a_search_finds_the_page_by_its_buttons() {
        for query in [
            "Kick",
            "sign in with kick",
            "Sign out",
            "switch account",
            "ban ",
        ] {
            assert!(matches(query), "{query}");
        }
        assert!(!matches("font"));
    }
}
