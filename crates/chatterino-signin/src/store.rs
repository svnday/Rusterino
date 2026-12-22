//! Where client secrets and tokens are kept: the system's keychain
//! (Windows Credential Manager, macOS Keychain, Secret Service on Linux).

use std::collections::{HashMap, HashSet};
use std::fs::{File, TryLockError};
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// The most an entry can hold, in UTF-16 units: Windows Credential Manager
/// takes 2560 bytes. Keep a client secret and the tokens in entries of
/// their own.
pub const MAX_ENTRY_CHARS: usize = 1280;

/// Why the keychain could not be read or written. The messages never have
/// any of the stored value in them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("The value is too long for the system's keychain.")]
    TooLong,
    /// Something else wrote the entry, or an older version did.
    #[error("The saved entry can't be read.")]
    Unreadable,
    #[error("The system's keychain is not available: {0}")]
    Unavailable(String),
}

#[derive(Clone)]
enum Backend {
    Keychain { service: Arc<str> },
    Memory(Arc<Memory>),
}

#[derive(Default)]
struct Memory {
    entries: Mutex<HashMap<String, String>>,
    locked: Mutex<HashSet<String>>,
}

/// The entries of one service. Clones share the same entries, and so does
/// every other copy of the app that the user runs: give an entry the name
/// of the account it is for, and keep in the copy's own settings which
/// account that is.
///
/// Calls go to the operating system and can block for a moment. Make them
/// all from one thread: Windows may not see on one what another just wrote.
#[derive(Clone)]
pub struct SecretStore(Backend);

impl std::fmt::Debug for SecretStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Backend::Keychain { service } => write!(f, "SecretStore({service})"),
            Backend::Memory(_) => f.write_str("SecretStore(memory)"),
        }
    }
}

impl SecretStore {
    /// The system's keychain, under `service` (e.g. `rusterino-youtube`).
    pub fn keychain(service: &str) -> Self {
        Self(Backend::Keychain {
            service: service.into(),
        })
    }

    /// Forgets everything when the app closes; for tests.
    pub fn in_memory() -> Self {
        Self(Backend::Memory(Arc::default()))
    }

    /// The saved value, or `None` when there is none.
    pub fn load<T: DeserializeOwned>(&self, entry: &str) -> Result<Option<T>, StoreError> {
        let Some(json) = self.read(entry)? else {
            return Ok(None);
        };
        // serde's message can quote the value, so it is not passed on.
        serde_json::from_str(&json)
            .map(Some)
            .map_err(|_| StoreError::Unreadable)
    }

    /// Saves the value over what `entry` had.
    pub fn save<T: Serialize>(&self, entry: &str, value: &T) -> Result<(), StoreError> {
        let json = serde_json::to_string(value).map_err(|_| StoreError::Unreadable)?;
        if json.encode_utf16().count() > MAX_ENTRY_CHARS {
            return Err(StoreError::TooLong);
        }
        match &self.0 {
            Backend::Keychain { service } => open(service, entry)
                .and_then(|e| e.set_password(&json))
                .map_err(describe),
            Backend::Memory(memory) => {
                lock(&memory.entries).insert(entry.to_owned(), json);
                Ok(())
            }
        }
    }

    /// Deletes the entry; one that isn't there is fine.
    pub fn forget(&self, entry: &str) -> Result<(), StoreError> {
        match &self.0 {
            Backend::Keychain { service } => {
                match open(service, entry).and_then(|e| e.delete_credential()) {
                    Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                    Err(err) => Err(describe(err)),
                }
            }
            Backend::Memory(memory) => {
                lock(&memory.entries).remove(entry);
                Ok(())
            }
        }
    }

    fn read(&self, entry: &str) -> Result<Option<String>, StoreError> {
        match &self.0 {
            Backend::Keychain { service } => {
                match open(service, entry).and_then(|e| e.get_password()) {
                    Ok(json) => Ok(Some(json)),
                    Err(keyring::Error::NoEntry) => Ok(None),
                    Err(err) => Err(describe(err)),
                }
            }
            Backend::Memory(memory) => Ok(lock(&memory.entries).get(entry).cloned()),
        }
    }

    /// Locks `entry` for a change that takes several calls, such as trading
    /// the saved token for the next one. `None` while someone else has the
    /// lock, in this copy of the app or in another.
    ///
    /// It only keeps out those who ask for it too, and it ends with the
    /// app, even if that crashes.
    pub fn try_lock(&self, entry: &str) -> std::io::Result<Option<EntryLock>> {
        let held = match &self.0 {
            // The keychain has no locks of its own, so an empty file does it.
            Backend::Keychain { service } => {
                let name = format!("{service} {entry}.lock").replace(
                    |c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '-' | '_'),
                    "-",
                );
                let file = File::options()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(std::env::temp_dir().join(name))?;
                #[expect(clippy::incompatible_msrv, reason = "the app is built with stable")]
                match file.try_lock() {
                    Ok(()) => Held::File(file),
                    Err(TryLockError::WouldBlock) => return Ok(None),
                    Err(TryLockError::Error(err)) => return Err(err),
                }
            }
            Backend::Memory(memory) => {
                if !lock(&memory.locked).insert(entry.to_owned()) {
                    return Ok(None);
                }
                Held::Memory(memory.clone(), entry.to_owned())
            }
        };
        Ok(Some(EntryLock(held)))
    }
}

/// The lock on an entry, until it is dropped.
/// See [`SecretStore::try_lock`].
pub struct EntryLock(Held);

enum Held {
    File(File),
    Memory(Arc<Memory>, String),
}

impl Drop for EntryLock {
    fn drop(&mut self) {
        match &self.0 {
            // Closing it would do as well, but maybe not at once.
            #[expect(clippy::incompatible_msrv, reason = "the app is built with stable")]
            Held::File(file) => drop(file.unlock()),
            Held::Memory(memory, entry) => drop(lock(&memory.locked).remove(entry)),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The keychain entry, kept on this computer. The library's own default on
/// Windows follows a roaming profile to every computer of a company.
fn open(service: &str, entry: &str) -> keyring::Result<keyring::Entry> {
    let opened = keyring::Entry::new(service, entry)?;
    #[cfg(windows)]
    let opened = {
        drop(opened);
        let here = HashMap::from([("persistence", "local")]);
        keyring::Entry {
            inner: keyring_core::Entry::new_with_modifiers(service, entry, &here)?,
        }
    };
    Ok(opened)
}

/// Only the system's own reasons are passed on: some of the other errors
/// carry the stored bytes.
fn describe(err: keyring::Error) -> StoreError {
    match err {
        keyring::Error::PlatformFailure(err) | keyring::Error::NoStorageAccess(err) => {
            StoreError::Unavailable(err.to_string())
        }
        keyring::Error::TooLong(..) => StoreError::TooLong,
        keyring::Error::BadEncoding(_) | keyring::Error::BadDataFormat(..) => {
            StoreError::Unreadable
        }
        _ => StoreError::Unavailable("it refused the request".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Secret;

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Token {
        refresh_token: Secret,
    }

    fn token(value: &str) -> Token {
        Token {
            refresh_token: Secret::new(value),
        }
    }

    #[test]
    fn saves_replaces_and_forgets() {
        let store = SecretStore::in_memory();
        assert_eq!(store.load::<Token>("token"), Ok(None));
        store.save("token", &token("one")).unwrap();
        // Rotated refresh tokens replace the old one.
        store.clone().save("token", &token("two")).unwrap();
        assert_eq!(store.load("token"), Ok(Some(token("two"))));
        assert_eq!(store.load::<Token>("client"), Ok(None));
        store.forget("token").unwrap();
        store.forget("token").unwrap();
        assert_eq!(store.load::<Token>("token"), Ok(None));
    }

    #[test]
    fn one_at_a_time() {
        // Neither of them touches the keychain.
        let service = format!("rusterino-test {}", std::process::id());
        for store in [SecretStore::in_memory(), SecretStore::keychain(&service)] {
            let lock = store.try_lock("token 7").unwrap();
            assert!(lock.is_some());
            assert!(store.clone().try_lock("token 7").unwrap().is_none());
            assert!(store.try_lock("token 8").unwrap().is_some());
            drop(lock);
            assert!(store.try_lock("token 7").unwrap().is_some());
        }
        for entry in ["7", "8"] {
            let file = format!("rusterino-test-{}-token-{entry}.lock", std::process::id());
            std::fs::remove_file(std::env::temp_dir().join(file)).unwrap();
        }
    }

    #[test]
    fn errors_do_not_quote_the_value() {
        let store = SecretStore::in_memory();
        store.save("token", &"s3cret").unwrap();
        let err = store.load::<Token>("token").unwrap_err();
        assert_eq!(err, StoreError::Unreadable);
        assert!(!format!("{err} {err:?}").contains("s3cret"));
        let err = describe(keyring::Error::BadEncoding(b"s3cret".to_vec()));
        assert_eq!(err, StoreError::Unreadable);
    }

    #[test]
    fn refuses_what_windows_cannot_hold() {
        let store = SecretStore::in_memory();
        // Two quotes come with the JSON.
        let fits = "a".repeat(MAX_ENTRY_CHARS - 2);
        assert_eq!(store.save("token", &fits), Ok(()));
        assert_eq!(
            store.save("token", &format!("{fits}a")),
            Err(StoreError::TooLong)
        );
        // The old value is still there.
        assert_eq!(store.load::<String>("token"), Ok(Some(fits)));
    }

    /// The real thing; the other systems' keychains need a desktop session.
    #[cfg(windows)]
    #[test]
    fn uses_windows_credential_manager() {
        let service = format!("rusterino-test-{}", std::process::id());
        let store = SecretStore::keychain(&service);
        assert_eq!(store.load::<Token>("token a"), Ok(None));
        store.save("token a", &token("one")).unwrap();
        let fits = "a".repeat(MAX_ENTRY_CHARS - 2);
        store.save("token b", &fits).unwrap();
        assert_eq!(store.load("token a"), Ok(Some(token("one"))));
        assert_eq!(store.load("token b"), Ok(Some(fits)));
        let attributes = open(&service, "token a").unwrap().inner.get_attributes();
        assert_eq!(attributes.unwrap()["persistence"], "Local");
        for entry in ["token a", "token b", "token a"] {
            store.forget(entry).unwrap();
        }
        assert_eq!(store.load::<Token>("token a"), Ok(None));
    }
}
