//! What the page of a site other than Twitch is made of, from top to bottom.
//! Its [`Button`]s do `A`, the page's own actions.

/// One thing on the page.
#[derive(Debug, Clone, PartialEq)]
pub enum Part<A> {
    /// Starts a group.
    Title(&'static str),
    /// Plain text; can have links, like [`super::view::Item::Description`].
    Text(String),
    /// Something to know beforehand, drawn to stand out: a heading and a
    /// text.
    Note(&'static str, String),
    /// A step of a setup guide, with its number.
    Step(usize, &'static str),
    /// A name and its value on one line.
    Value(&'static str, String),
    /// YouTube's fields for the client ID and the secret (hidden as it's
    /// typed). Enter in either does [`super::youtube::Action::Save`].
    ClientFields,
    /// Who is signed in.
    Channel {
        title: String,
        /// `@name`
        handle: Option<String>,
        /// An `https:` address.
        picture: Option<String>,
    },
    /// What went wrong or worked; can have links.
    Notice {
        text: String,
        is_error: bool,
    },
    /// How much of something is used, from 0 to 1.
    Meter(f32),
    Buttons(Vec<Button<A>>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Button<A> {
    pub label: &'static str,
    pub action: A,
    /// The next thing to do, drawn to stand out.
    pub primary: bool,
    pub tooltip: Option<&'static str>,
}

pub(super) fn button<A>(label: &'static str, action: A) -> Button<A> {
    Button {
        label,
        action,
        primary: false,
        tooltip: None,
    }
}

pub(super) fn primary<A>(label: &'static str, action: A) -> Button<A> {
    Button {
        primary: true,
        ..button(label, action)
    }
}
