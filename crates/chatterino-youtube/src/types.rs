//! Chat as the rest of the app sees it.

/// One change to the chat, in the order YouTube sent them.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Add(Box<Message>),
    /// The message `id` now reads differently.
    Replace {
        id: String,
        message: Box<Message>,
    },
    /// A moderator (or the author) removed one message.
    Delete {
        id: String,
    },
    /// Everything `channel_id` wrote was removed: a timeout or a ban.
    /// YouTube doesn't say which, or by whom.
    DeleteAuthor {
        channel_id: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub id: String,
    /// When it was sent, in microseconds since the Unix epoch.
    pub timestamp_usec: Option<i64>,
    pub author: Author,
    /// What the author wrote. Empty for a Super Sticker, and often for a
    /// Super Chat or membership.
    pub body: Vec<Run>,
    pub kind: Kind,
}

impl Message {
    /// The body as plain text, with emotes as their codes.
    pub fn text(&self) -> String {
        self.body.iter().map(Run::text).collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Author {
    /// `UC…`, the author's channel.
    pub channel_id: String,
    /// The name YouTube shows, without the `@` of a handle.
    pub name: String,
    pub avatar: Option<String>,
    /// The streamer.
    pub owner: bool,
    pub moderator: bool,
    pub verified: bool,
    /// The channel's member badge.
    pub member: Option<MemberBadge>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberBadge {
    /// E.g. "Member (6 months)".
    pub tooltip: String,
    pub image: String,
}

/// A piece of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Run {
    Text(String),
    Emoji(Emoji),
}

impl Run {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Emoji(emoji) => &emoji.text,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emoji {
    /// The Unicode emoji, or the code of a custom one such as `:hello:`.
    pub text: String,
    /// A channel's or YouTube's own emoji rather than a Unicode one.
    pub custom: bool,
    /// `None` when YouTube sent no image we'd load.
    pub image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Chat,
    /// A paid message; `amount` as YouTube formats it, e.g. "$5.00".
    SuperChat {
        amount: String,
    },
    SuperSticker {
        amount: String,
        /// What the sticker shows.
        label: String,
    },
    /// Someone became a member, or shared how long they have been one.
    Membership {
        text: String,
    },
    /// Someone gifted memberships: "Gifted 5 memberships".
    GiftPurchase {
        text: String,
    },
    /// Someone was given a membership.
    GiftReceived,
    /// An animated gift bought with Jewels.
    Gift,
}
