//! Where a login is kept between runs: an entry in the system's keychain.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, LazyLock, mpsc};
use std::time::Duration;

use chatterino_signin::{EntryLock, SecretStore, StoreError};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, timeout};

use crate::oauth::Tokens;

/// How long to wait for the keychain, which may be asking the user something.
const KEYCHAIN_PATIENCE: Duration = Duration::from_secs(10);
/// Longer than another copy of the app needs to renew a login.
const LOCK_PATIENCE: Duration = Duration::from_secs(30);

/// What an entry has.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Kept {
    /// Tells apart two sign-ins of the same user, which share an entry.
    /// Renewing keeps it.
    pub sign_in: String,
    /// When that was, in Unix milliseconds.
    #[serde(default)]
    pub signed_in_at: u64,
    pub tokens: Tokens,
}

/// One user's entry. Other copies of the app use it too.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    store: SecretStore,
    name: Arc<str>,
}

impl Entry {
    pub fn new(store: SecretStore, name: &str) -> Self {
        let name = name.into();
        Self { store, name }
    }

    pub fn load(&self) -> Result<Option<Kept>, StoreError> {
        self.store.load(&self.name)
    }

    pub fn save(&self, kept: &Kept) -> Result<(), StoreError> {
        self.store.save(&self.name, kept)
    }

    pub fn forget(&self) -> Result<(), StoreError> {
        self.store.forget(&self.name)
    }

    /// Keeps other copies of the app from changing the entry, if none has it
    /// locked right now.
    pub fn try_lock(&self) -> Option<EntryLock> {
        self.store.try_lock(&self.name).ok().flatten()
    }

    /// Waits until no other copy of the app is changing the entry. If that
    /// can't be had, the work is done without it: whoever writes looks
    /// first anyway, so this only avoids renewing a login twice.
    pub async fn lock(&self) -> Option<EntryLock> {
        let start = Instant::now();
        loop {
            match self.store.try_lock(&self.name) {
                Ok(Some(lock)) => return Some(lock),
                Ok(None) if start.elapsed() < LOCK_PATIENCE => {
                    sleep(Duration::from_millis(50)).await;
                }
                Ok(None) => {
                    tracing::warn!("Another copy of the app is stuck with the Kick login");
                    return None;
                }
                Err(err) => {
                    tracing::warn!("Couldn't lock the Kick login: {err}");
                    return None;
                }
            }
        }
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// The one thread that uses the keychain, which can block, and on Windows
/// may not show one thread what another just wrote.
static KEYCHAIN: LazyLock<mpsc::Sender<Job>> = LazyLock::new(|| {
    let (jobs, queue) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("kick-keychain".to_owned())
        .spawn(move || {
            for job in queue {
                // The next one is still to be done if this one panics.
                let _ = catch_unwind(AssertUnwindSafe(job));
            }
        })
        .expect("a thread can be started");
    jobs
});

/// Does `job` on the keychain's thread, after the ones before it. It is
/// done even if nobody waits for it any more, which can be much later: it
/// must look at how things are then.
pub(crate) async fn on_keychain_thread<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    let (done, result) = oneshot::channel();
    let _ = KEYCHAIN.send(Box::new(move || {
        let _ = done.send(job());
    }));
    let failed = |why: &str| Err(StoreError::Unavailable(why.to_owned()));
    match timeout(KEYCHAIN_PATIENCE, result).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => failed("it stopped halfway"),
        Err(_) => failed("it didn't answer"),
    }
}
