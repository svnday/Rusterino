//! The browser extension's side of the app (Chatterino's "Chatterino
//! Native Host" extension for Chrome and Firefox):
//!
//! - [`host`]: when a browser starts the app as the extension's native
//!   messaging host, it passes the extension's messages on ([`ipc`]) to
//!   the running app.
//! - [`manifest`]: registers the host with the browsers (Chrome, Edge,
//!   Firefox and Helium on Windows).
//! - [`protocol`]: the messages.
//! - [`attach`]: docks a split over Twitch's chat in the browser window
//!   (Windows only; the Win32 calls are in `win32`).

pub mod attach;
pub mod host;
pub mod ipc;
pub mod manifest;
pub mod protocol;
#[cfg(windows)]
mod win32;
