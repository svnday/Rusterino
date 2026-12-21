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

/// The frosted window backdrop of the GPUI Prism look; it lives here
/// because this crate holds the app's only unsafe (Win32) code.
#[cfg(windows)]
pub use win32::{flash_window, set_frosted_backdrop, set_topmost, system_animations};
