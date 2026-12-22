//! Signing in through the user's own browser, for services that use OAuth
//! with a loopback redirect ([RFC 8252]) and PKCE ([RFC 7636]).
//!
//! The parts here know nothing about any one service:
//!
//! 1. Make a [`Pkce`] pair and a [`random_state`].
//! 2. [`Loopback::bind`] a listener and open the service's sign-in page
//!    with [`Loopback::redirect_uri`], the challenge and the state in it.
//! 3. [`Loopback::wait`] for the browser to come back with the code. Drop
//!    the future to cancel.
//! 4. Trade the code and [`Pkce::verifier`] for tokens (the service's own
//!    API client does this) and keep them in a [`SecretStore`].
//!
//! [RFC 7636]: https://www.rfc-editor.org/rfc/rfc7636
//! [RFC 8252]: https://www.rfc-editor.org/rfc/rfc8252

mod loopback;
mod page;
mod pkce;
mod secret;
mod store;

pub use loopback::{Loopback, LoopbackOptions, RedirectHost, SignInError};
pub use pkce::{Pkce, random_state};
pub use secret::Secret;
pub use store::{EntryLock, MAX_ENTRY_CHARS, SecretStore, StoreError};
