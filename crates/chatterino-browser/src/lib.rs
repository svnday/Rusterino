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
//!
//! As this crate holds the app's only Win32 calls, it also has the ones for
//! the app's own windows, such as the flashing taskbar button
//! (`flash_guard` keeps it from opening the window).

pub mod attach;
#[cfg(any(windows, test))]
mod flash_guard;
pub mod host;
pub mod ipc;
pub mod manifest;
pub mod protocol;
#[cfg(windows)]
mod win32;

/// For the app's own windows; they live here because this crate holds the
/// app's only unsafe (Win32) code.
#[cfg(windows)]
pub use win32::{flash_window, set_frosted_backdrop, set_topmost, system_animations};
