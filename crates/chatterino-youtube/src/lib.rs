//! Reads YouTube live chat the way the YouTube website does: no Google
//! account, no API key of ours and no daily quota.
//!
//! - [`Source`]: what a user types or pastes ("@handle", a channel link, a
//!   stream link).
//! - [`Client::look_up`]: which stream that is, and whether it's live.
//! - [`Chat::start`]: follows a source. It waits until the stream is live,
//!   reads its chat, reconnects when something goes wrong, and goes back to
//!   waiting when the stream ends.
//!
//! These pages and endpoints aren't a documented API, so everything read
//! from them is optional: a field that is missing or changed loses that
//! detail, not the whole chat. Sending messages and moderating go through
//! YouTube's official API instead and aren't part of this module.

mod chat;
mod client;
mod page;
mod parser;
mod source;
mod types;

pub use chat::{Chat, Event};
pub use client::{Client, Error};
pub use page::{Status, Stream};
pub use parser::{Batch, Continuation, parse_response};
pub use source::{Source, is_name_char};
pub use types::{Action, Author, Emoji, Kind, MemberBadge, Message, Run};
