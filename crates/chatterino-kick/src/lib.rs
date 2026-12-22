//! Reading Kick chat.
//!
//! Kick has no official way for a desktop app to read chat: its public API
//! only delivers chat to web servers. So this reads the same feed Kick's
//! own website does, like Chatterino7 (`src/providers/kick`):
//!
//! 1. [`Site::channel`] looks up a channel by name and gives its numeric
//!    IDs, chat modes, subscriber badges and live status.
//! 2. [`Feed`] joins chats by those IDs. It asks Kick which kind of
//!    connection to use every time (Pusher or Centrifugo), because apps
//!    with an address built in stopped working when Kick changed it in
//!    October 2026.
//! 3. [`Site::history`] gives the last messages, to show on joining and to
//!    fill the gap after a reconnect.
//!
//! None of it needs an account. This crate knows nothing about splits or
//! rendering; `chatterino-session` turns its events into messages.

pub mod content;
pub mod events;
pub mod feed;
pub mod site;
pub mod slug;
mod wire;

pub use content::Segment;
pub use events::{Badge, BadgeKind, Ban, ChatMessage, Event, Modes, Reply, Sender, User, UserId};
pub use feed::{Feed, FeedUpdate, Room};
pub use site::{Channel, EmoteSet, History, Livestream, Member, Site, SiteEmote, SiteError};
