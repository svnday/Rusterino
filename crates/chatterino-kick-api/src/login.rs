//! A signed-in user, whose tokens are renewed as needed.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use chatterino_signin::{EntryLock, Secret, SecretStore, StoreError, random_state};
use tokio::sync::watch;
use tokio::time::timeout;

use crate::error::{AuthError, Error, SignOutError};
use crate::keep::{Entry, Kept, on_keychain_thread};
use crate::oauth::{SignInServer, Tokens};

/// If Kick refuses an access token this new, another one won't help.
const NEW: Duration = Duration::from_secs(60);
/// How long the app may take to close because of this.
const CLOSING_PATIENCE: Duration = Duration::from_secs(5);

/// A handle to a login; cheap to clone. All clones share the tokens, so
/// they are only ever renewed once.
///
/// Other copies of the app may [keep](Self::keep_in) it in the same entry.
/// Whichever renews it does so for all of them, and signing out in one signs
/// out all of them, which the others notice when they next renew it.
#[derive(Clone)]
pub struct Login {
    inner: Arc<Inner>,
}

struct Inner {
    server: SignInServer,
    /// Only held for a moment, never while waiting for anything.
    state: Mutex<State>,
    /// Held while signing out, so that it is done once.
    ending: tokio::sync::Mutex<()>,
}

struct State {
    /// See [`Kept::sign_in`].
    sign_in: String,
    signed_in_at: u64,
    tokens: Tokens,
    /// When this app got them, if that wasn't at the start.
    got_at: Option<Instant>,
    /// A refresh token that Kick said is no good any more, or that was ended.
    over: Option<Secret>,
    /// From now on no token is given out or saved.
    signed_out: bool,
    /// Where the login is kept, if it is.
    entry: Option<Entry>,
    /// What this login last had in there; `None` until it is in there.
    saved: Option<Tokens>,
    /// The refresh token that was in there instead, which is the same user's
    /// and ends with this login.
    older: Option<Secret>,
    /// The renewal under way, for everyone who needs its result.
    renewal: Option<watch::Receiver<Renewal>>,
}

/// `None` if it can't be had.
type Lock = Option<Arc<EntryLock>>;

/// `None` until it is done.
type Renewal = Option<Result<Secret, Error>>;

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login").finish_non_exhaustive()
    }
}

impl Login {
    /// A login that was just made. It ends with the app unless it gets
    /// [an entry](Self::keep_in).
    pub fn new(server: SignInServer, tokens: Tokens) -> Self {
        let now = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
        let kept = Kept {
            // Only has to be different each time.
            sign_in: random_state(),
            signed_in_at: now.as_millis().try_into().unwrap_or(u64::MAX),
            tokens,
        };
        Self::with(server, kept, None)
    }

    /// The login kept in `store` as `entry`, if there is one.
    pub async fn restore(
        server: SignInServer,
        store: SecretStore,
        entry: &str,
    ) -> Result<Option<Self>, StoreError> {
        let entry = Entry::new(store, entry);
        let kept = on_keychain_thread({
            let entry = entry.clone();
            move || entry.load()
        });
        Ok(kept
            .await?
            .map(|kept| Self::with(server, kept, Some(entry))))
    }

    fn with(server: SignInServer, kept: Kept, entry: Option<Entry>) -> Self {
        let state = Mutex::new(State {
            saved: entry.is_some().then(|| kept.tokens.clone()),
            entry,
            older: None,
            sign_in: kept.sign_in,
            signed_in_at: kept.signed_in_at,
            tokens: kept.tokens,
            got_at: None,
            over: None,
            signed_out: false,
            renewal: None,
        });
        let ending = tokio::sync::Mutex::default();
        Self {
            inner: Arc::new(Inner {
                server,
                state,
                ending,
            }),
        }
    }

    /// Keeps the login in `store` as `entry`, in place of what is there,
    /// from when this is called until [`Self::sign_out`]. If the future
    /// fails or is dropped, it is tried again with every renewal and by
    /// [`Self::settle`].
    ///
    /// The entry must be for this user alone. It is only ever removed by
    /// signing out.
    pub fn keep_in(
        &self,
        store: SecretStore,
        entry: &str,
    ) -> impl Future<Output = Result<(), StoreError>> + Send + use<> {
        let inner = self.inner.clone();
        {
            let mut state = inner.state();
            state.entry = Some(Entry::new(store, entry));
            state.saved = None;
        }
        async move {
            let lock = inner.lock().await;
            inner.save(lock).await
        }
    }

    /// Whether the user allowed this scope.
    pub fn allows(&self, scope: &str) -> bool {
        self.inner.state().tokens.allows(scope)
    }

    /// When the user signed in, in milliseconds since 1970, which tells
    /// their sign-ins apart. A later one can take this one's place, when it
    /// was made in another copy of the app.
    pub fn signed_in_at(&self) -> u64 {
        self.inner.state().signed_in_at
    }

    /// Whether this is a clone of `other`.
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Whether it was signed out, here or in another copy of the app.
    pub fn is_signed_out(&self) -> bool {
        self.inner.state().signed_out
    }

    /// Whether it makes sense to ask for another access token than this one,
    /// which Kick just answered 401 to.
    pub(crate) fn can_replace(&self, refused: &Secret) -> bool {
        let state = self.inner.state();
        *refused != state.tokens.access || state.got_at.is_none_or(|at| at.elapsed() >= NEW)
    }

    /// The access token to use. `refused` is one that Kick just answered
    /// 401 to, which is replaced even if it should still be good.
    pub(crate) async fn access(&self, refused: Option<&Secret>) -> Result<Secret, Error> {
        let mut renewal = {
            let mut state = self.inner.state();
            if state.signed_out {
                return Err(Error::SignedOut);
            }
            if refused != Some(&state.tokens.access) && !state.tokens.is_expired() {
                let access = state.tokens.access.clone();
                if state.tokens.is_stale() {
                    // Still good, so there is no need to wait.
                    self.inner.renewal(&mut state, None);
                }
                return Ok(access);
            }
            self.inner.renewal(&mut state, refused)
        };
        // Everyone waiting shares the result, a failure too: a pile of mod
        // actions must not each try again.
        let result = match renewal.wait_for(Option::is_some).await {
            Ok(done) => done.clone().unwrap_or(Err(Error::SignedOut)),
            Err(_) => Err(AuthError::Interrupted.into()),
        };
        if self.inner.state().signed_out {
            return Err(Error::SignedOut);
        }
        result
    }

    /// Finishes what is under way, for a moment before the app closes: a
    /// renewal, whose new tokens would be lost, or signing out. So this is
    /// for a login that was just signed out too. Takes 5 seconds at most.
    pub async fn settle(&self) {
        let inner = &self.inner;
        let work = async {
            if !inner.state().signed_out {
                inner.renewed().await;
            }
            if inner.state().is_unsaved() {
                let lock = inner.lock().await;
                inner.save(lock).await.map_err(SignOutError::Keychain)?;
            }
            if inner.state().signed_out {
                inner.clone().end().await?;
            }
            Ok::<_, SignOutError>(())
        };
        match timeout(CLOSING_PATIENCE, work).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!("Couldn't finish with the Kick login: {err}"),
            Err(_) => tracing::warn!("Couldn't finish with the Kick login in time"),
        }
    }

    /// Signs out. As soon as this is called, nothing new is done with this
    /// login; the future then removes it from the keychain and ends it on
    /// Kick's side.
    pub fn sign_out(&self) -> impl Future<Output = Result<(), SignOutError>> + Send + use<> {
        let inner = self.inner.clone();
        inner.state().signed_out = true;
        async move {
            // In its own task, so that it is done to the end.
            let ending = tokio::spawn(inner.end());
            let broke = SignOutError::Kick(AuthError::Interrupted);
            ending.await.unwrap_or(Err(broke))
        }
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps other copies of the app from changing the entry meanwhile. Work
    /// on the keychain has it too, as that may go on after nobody waits for
    /// it any more.
    async fn lock(&self) -> Lock {
        let entry = self.state().entry.clone()?;
        entry.lock().await.map(Arc::new)
    }

    /// The renewal under way, or a new one.
    fn renewal(
        self: &Arc<Self>,
        state: &mut State,
        refused: Option<&Secret>,
    ) -> watch::Receiver<Renewal> {
        // One that broke off has hung up.
        if let Some(renewal) = &state.renewal
            && renewal.has_changed().is_ok()
        {
            return renewal.clone();
        }
        let (done, renewal) = watch::channel(None);
        state.renewal = Some(renewal.clone());
        let (inner, refused) = (self.clone(), refused.cloned());
        // In its own task: if whoever asked gave up halfway, Kick would have
        // replaced the tokens and the new ones would be lost.
        tokio::spawn(async move {
            let result = inner.renew(refused).await;
            inner.state().renewal = None;
            done.send_replace(Some(result));
        });
        renewal
    }

    /// Waits for the renewal under way, if there is one.
    async fn renewed(&self) {
        let renewal = self.state().renewal.clone();
        if let Some(mut renewal) = renewal {
            let _ = renewal.wait_for(Option::is_some).await;
        }
    }

    async fn renew(self: &Arc<Self>, refused: Option<Secret>) -> Result<Secret, Error> {
        // To the end, so that two copies of the app never use the same
        // refresh token: it is only good once.
        let lock = self.lock().await;
        if let Err(err) = self.look(lock.clone()).await {
            // Ours is as good as any, then.
            tracing::warn!("Couldn't read the Kick login: {err}");
        }
        let old = {
            let state = self.state();
            if state.signed_out {
                None
            } else if refused.as_ref() != Some(&state.tokens.access) && !state.tokens.is_stale() {
                // Another copy did it.
                return Ok(state.tokens.access.clone());
            } else if state.over.as_ref() == Some(&state.tokens.refresh) {
                return Err(AuthError::Expired.into());
            } else {
                Some(state.tokens.clone())
            }
        };
        if let Some(old) = old {
            match self.server.refresh(&old.refresh).await {
                Ok(mut new) => {
                    if new.scopes.is_empty() {
                        new.scopes = old.scopes;
                    }
                    let mut state = self.state();
                    // Unless the keychain was slow and only now had a newer
                    // sign-in for us.
                    if state.tokens.refresh == old.refresh {
                        state.tokens = new;
                        state.got_at = Some(Instant::now());
                    }
                }
                Err(err) => {
                    if err == AuthError::Expired {
                        self.state().over = Some(old.refresh);
                    }
                    return Err(err.into());
                }
            }
            if let Err(err) = self.save(lock).await {
                tracing::warn!("Couldn't save the renewed Kick login: {err}");
            }
        }
        let state = self.state();
        if state.signed_out {
            // Maybe in another copy, and then nobody else ends these tokens.
            tokio::spawn(self.clone().end());
            return Err(Error::SignedOut);
        }
        Ok(state.tokens.access.clone())
    }

    /// Takes over what other copies of the app did with the login since.
    async fn look(self: &Arc<Self>, lock: Lock) -> Result<(), StoreError> {
        let inner = self.clone();
        on_keychain_thread(move || {
            let _lock = lock;
            let Some(entry) = inner.state().entry.clone() else {
                return Ok(());
            };
            let theirs = entry.load()?;
            inner.state().catch_up(theirs);
            Ok(())
        })
        .await
    }

    /// Saves the tokens if they aren't yet.
    async fn save(self: &Arc<Self>, lock: Lock) -> Result<(), StoreError> {
        let inner = self.clone();
        on_keychain_thread(move || {
            let _lock = lock;
            let (entry, was_kept) = {
                let state = inner.state();
                let Some(entry) = state.entry.clone().filter(|_| state.is_unsaved()) else {
                    return Ok(());
                };
                (entry, state.saved.is_some())
            };
            if was_kept {
                // Never bring back a login that was signed out elsewhere.
                let theirs = entry.load()?;
                inner.state().catch_up(theirs);
            }
            let kept = {
                let state = inner.state();
                if !state.is_unsaved() {
                    return Ok(());
                }
                Kept {
                    sign_in: state.sign_in.clone(),
                    signed_in_at: state.signed_in_at,
                    tokens: state.tokens.clone(),
                }
            };
            entry.save(&kept)?;
            inner.state().saved = Some(kept.tokens);
            Ok(())
        })
        .await
    }

    /// Removes the login from the keychain. One that someone signed in to
    /// since stays. `is_last` says that nobody can bring it back now.
    async fn forget(self: &Arc<Self>, lock: Lock, is_last: bool) -> Result<(), StoreError> {
        let inner = self.clone();
        on_keychain_thread(move || {
            let Some(entry) = inner.state().entry.clone() else {
                return Ok(());
            };
            let _lock = lock.or_else(|| entry.try_lock().map(Arc::new));
            let theirs = match entry.load() {
                Ok(theirs) => Some(theirs),
                // Whatever it is, nobody can use it.
                Err(StoreError::Unreadable) => None,
                Err(err) => return Err(err),
            };
            let was_kept = {
                let mut state = inner.state();
                let was_kept = state.saved.is_some();
                match theirs {
                    Some(theirs) if was_kept => state.catch_up(theirs),
                    // It couldn't be saved, but one that came after it could.
                    Some(Some(newer)) if newer.signed_in_at > state.signed_in_at => state.leave(),
                    Some(Some(older)) => state.older = Some(older.tokens.refresh),
                    _ => {}
                }
                if state.entry.is_none() {
                    // It is someone else's by now, or gone.
                    return Ok(());
                }
                was_kept
            };
            entry.forget()?;
            if is_last || !was_kept {
                inner.state().leave();
            }
            Ok(())
        })
        .await
    }

    /// The part of signing out that takes a while. Does what is still to be
    /// done of it.
    async fn end(self: Arc<Self>) -> Result<(), SignOutError> {
        let _once = self.ending.lock().await;
        // First, as the rest can take longer than the app has if it is being
        // closed. Another copy that is just renewing the login looks again
        // before it saves it. If this fails, it is tried again below.
        let _ = self.forget(None, false).await;
        // It may bring new tokens, which are then the ones to end.
        self.renewed().await;
        let lock = self.lock().await;
        let forgotten = self.forget(lock, true).await;
        let mut ended = Ok(());
        let (refresh, older) = {
            let state = self.state();
            let refresh = state.tokens.refresh.clone();
            let is_over = state.over.as_ref() == Some(&refresh);
            ((!is_over).then_some(refresh), state.older.clone())
        };
        if let Some(older) = older {
            ended = self.server.revoke(&older).await;
            if ended.is_ok() {
                self.state().older = None;
            }
        }
        if let Some(refresh) = refresh {
            match self.server.revoke(&refresh).await {
                Ok(()) => self.state().over = Some(refresh),
                Err(err) => ended = Err(err),
            }
        }
        match (forgotten, ended) {
            (Ok(()), Ok(())) => Ok(()),
            (Ok(()), Err(kick)) => Err(SignOutError::Kick(kick)),
            (Err(keychain), Ok(())) => Err(SignOutError::Keychain(keychain)),
            (Err(keychain), Err(kick)) => Err(SignOutError::Both(keychain, kick)),
        }
    }
}

impl State {
    fn is_unsaved(&self) -> bool {
        self.entry.is_some() && !self.signed_out && self.saved.as_ref() != Some(&self.tokens)
    }

    /// Takes over what the entry has now, if another copy of the app
    /// changed it: it renewed the login, signed in anew or signed out.
    fn catch_up(&mut self, theirs: Option<Kept>) {
        let Some(saved) = &self.saved else {
            // It is about someone else's login, to be replaced by this one.
            return;
        };
        // After signing out, a new one is none of this login's business.
        let theirs = theirs.filter(|new| !self.signed_out || new.sign_in == self.sign_in);
        let Some(theirs) = theirs else {
            self.signed_out = true;
            self.leave();
            return;
        };
        if theirs.tokens != *saved {
            self.sign_in = theirs.sign_in;
            self.signed_in_at = theirs.signed_in_at;
            self.tokens = theirs.tokens.clone();
            self.got_at = Some(Instant::now());
        }
        self.saved = Some(theirs.tokens);
    }

    /// The entry isn't this login's any more.
    fn leave(&mut self) {
        self.entry = None;
        self.saved = None;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_slow_keychain_holds_on_to_the_lock() {
        let (go_on, wait) = mpsc::channel::<()>();
        let slow = on_keychain_thread(move || {
            let _ = wait.recv();
            Ok(())
        });
        tokio::spawn(slow);
        tokio::task::yield_now().await;

        let tokens = Tokens {
            access: Secret::new("a"),
            refresh: Secret::new("r"),
            expires_at: u64::MAX,
            scopes: Vec::new(),
        };
        let store = SecretStore::in_memory();
        let login = Login::new(SignInServer::with_base_url("http://127.0.0.1:1"), tokens);
        let saved = login.keep_in(store.clone(), "entry").await;
        assert!(matches!(saved, Err(StoreError::Unavailable(_))));
        // It is still to be saved, so nobody else may change the entry.
        assert!(store.try_lock("entry").unwrap().is_none());
        drop(go_on);
        while store.try_lock("entry").unwrap().is_none() {
            std::thread::yield_now();
        }
        assert!(store.load::<Kept>("entry").unwrap().is_some());
    }
}
