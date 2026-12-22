//! The user's Kick sign-in, for sending messages and moderating. Reading
//! Kick chats needs none.
//!
//! Signing in and out is in Settings > Kick ([`crate::settings_pages::kick`]).
//! The login is in the system's keychain and nowhere else. `kick.json`, next
//! to `settings.json`, says whose it is.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chatterino_kick::UserId;
use chatterino_kick_api::oauth::{self, SignInServer};
use chatterino_kick_api::{AuthError, Error, KickApi, Login, Me, SignOutError};
use chatterino_signin::{
    Loopback, LoopbackOptions, Pkce, SecretStore, SignInError, StoreError, random_state,
};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use crate::Repaint;
use crate::youtube_account::Notice;

const FILE_NAME: &str = "kick.json";
/// With `CHATTERINO_MIRROR`.
const FAKE_FILE_NAME: &str = "kick.fake.json";
const SERVICE: &str = "rusterino-kick";
/// A little more than [`Login::settle`] takes at most.
const CLOSING_PATIENCE: Duration = Duration::from_secs(6);

/// What the page and the splits' input boxes go by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Reading the login from the keychain, right after the start.
    Starting,
    SignedOut,
    /// Waiting for the browser.
    SigningIn,
    /// Kick let the user in, but didn't say who they are (yet).
    Unconfirmed,
    Ready,
}

/// `kick.json`. Nothing in it is secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct File {
    account: Option<Account>,
    /// Those that should be gone but may still be in the keychain.
    leaving: Vec<SignIn>,
}

/// A user's sign-in. When they sign in again, that is a new one, which takes
/// the place of this one in the keychain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct SignIn {
    user_id: u64,
    /// [`Login::signed_in_at`].
    at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Account {
    sign_in: SignIn,
    #[serde(default)]
    name: String,
    picture: Option<String>,
}

impl Account {
    fn new(me: &Me, login: &Login) -> Self {
        Self {
            sign_in: SignIn {
                user_id: me.user_id.0,
                at: login.signed_in_at(),
            },
            name: me.name.clone(),
            picture: me.avatar_url.clone(),
        }
    }
}

impl From<Account> for Me {
    fn from(account: Account) -> Self {
        Self {
            user_id: UserId(account.sign_in.user_id),
            name: account.name,
            avatar_url: account.picture,
        }
    }
}

impl File {
    fn sign_in(&self) -> Option<SignIn> {
        self.account.as_ref().map(|a| a.sign_in)
    }

    /// `mine`, which was `before` when this copy of the app last saved it,
    /// over what other copies saved since.
    fn merged(mine: &Self, before: &Self, theirs: Self) -> Self {
        let mut leaving = theirs.leaving.clone();
        leaving.retain(|s| mine.leaving.contains(s) || !before.leaving.contains(s));
        leaving.extend(&mine.leaving);
        let changed_here = mine.sign_in() != before.sign_in();
        let changed_there = theirs.sign_in() != before.sign_in();
        // Signed out here, which another sign-in there has nothing to do
        // with.
        let is_other = |theirs: SignIn| mine.account.is_none() && !mine.leaving.contains(&theirs);
        let account = if changed_there && (!changed_here || theirs.sign_in().is_some_and(is_other))
        {
            theirs.account
        } else {
            if changed_there {
                // Only one of the two stays.
                leaving.extend(theirs.sign_in());
            }
            mine.account.clone()
        };
        let mut merged = Self { account, leaving };
        if let Some(stays) = merged.sign_in() {
            merged.leaving.retain(|s| s.user_id != stays.user_id);
        }
        merged.leaving.sort_unstable();
        merged.leaving.dedup();
        merged
    }
}

fn entry(user_id: u64) -> String {
    format!("token {user_id}")
}

/// Where Kick is, and what of this computer signing in uses. Something else
/// in tests.
#[derive(Clone)]
struct Site {
    server: SignInServer,
    /// The API's address, if it isn't the real one.
    api_url: Option<String>,
    loopback: LoopbackOptions,
    store: SecretStore,
    /// Opens Kick's page in the browser.
    open: Arc<dyn Fn(&str) + Send + Sync>,
}

impl Site {
    fn api(&self, login: Login) -> KickApi {
        match &self.api_url {
            Some(url) => KickApi::with_base_url(login, url),
            None => KickApi::new(login),
        }
    }
}

struct SignedIn {
    api: KickApi,
    me: Me,
}

struct Waiting {
    task: AbortHandle,
    /// Kick's page, for when the browser didn't open or was the wrong one.
    url: Option<String>,
    /// The browser is done.
    allowed: bool,
}

/// A login that is being signed out.
struct Leaving {
    /// Tells it from the others.
    serial: u64,
    /// Whose it is, if that is known.
    name: Option<String>,
    /// Which one it is in the keychain, if it was saved.
    saved: Option<SignIn>,
    /// `None` until it is read from there.
    login: Option<Login>,
    /// Why the last try didn't do all of it.
    error: Option<SignOutError>,
}

impl Leaving {
    /// What is wrong, for the settings page.
    fn problem(&self) -> Option<String> {
        let error = self.error.as_ref()?;
        // The user can be signed in as someone else by now.
        let name = self.name.as_deref().map(plain);
        let (who, whose) = match &name {
            Some(name) => (name.as_str(), format!("{name}'s Kick sign-in")),
            None => ("An earlier sign-in", "An earlier Kick sign-in".to_owned()),
        };
        Some(match error {
            SignOutError::Kick(AuthError::NoAnswer) => format!(
                "{who} is signed out here, but Kick didn't confirm it. Try again in a moment."
            ),
            SignOutError::Kick(err) => {
                format!("{who} is signed out here, but Kick didn't confirm it. {err}")
            }
            SignOutError::Keychain(err) => {
                format!("{whose} is still saved on this computer. {err}")
            }
            SignOutError::Both(keychain, kick) => format!(
                "{whose} is still saved on this computer. {keychain} Kick didn't end it either. \
                 {kick}"
            ),
        })
    }
}

enum Update {
    /// The saved login.
    Restored(Result<Option<Login>, StoreError>),
    Browser(String),
    Allowed,
    SignedIn(Result<(KickApi, Result<Me, Error>), SignInFailed>),
    /// Who the user is with this login.
    Checked(KickApi, Result<Me, Error>),
    NotSaved(Login, StoreError),
    /// The sign-out with this [`Leaving::serial`] is done, as far as it
    /// went. With the login, if it had to be read first.
    Left(u64, Option<Login>, Result<(), SignOutError>),
}

#[derive(Debug, thiserror::Error)]
enum SignInFailed {
    #[error(transparent)]
    Browser(#[from] SignInError),
    #[error(transparent)]
    Kick(#[from] AuthError),
}

/// What a background task found, with the round it is from.
type Stamped = (u64, Update);

pub struct KickAccount {
    runtime: Handle,
    repaint: Repaint,
    site: Site,
    path: Option<PathBuf>,
    file: File,
    saved: File,
    starting: bool,
    signed_in: Option<SignedIn>,
    /// A login that Kick didn't say the user of yet. It is neither used nor
    /// saved: the user has to see first who they'd be acting as.
    unconfirmed: Option<KickApi>,
    leaving: Vec<Leaving>,
    next_serial: u64,
    waiting: Option<Waiting>,
    notice: Option<Notice>,
    updates: (Sender<Stamped>, Receiver<Stamped>),
    /// Goes up with every sign-in and cancel, so that the answer to an
    /// earlier one changes nothing.
    round: u64,
    /// Background tasks that must not be cut short have a clone of it.
    busy: Arc<()>,
}

impl KickAccount {
    /// Reads what was saved and asks Kick whether the login still works.
    pub fn load(runtime: Handle, repaint: Repaint, settings_dir: Option<&Path>) -> Self {
        // Never mix what a stand-in hands out with real logins.
        let real = "https://kick.com";
        let (store, file_name) = if chatterino_providers::resolve_url(real) == real {
            (SecretStore::keychain(SERVICE), FILE_NAME)
        } else {
            (SecretStore::in_memory(), FAKE_FILE_NAME)
        };
        let open = |url: &str| {
            if let Err(err) = webbrowser::open(url) {
                tracing::warn!("could not open the browser: {err}");
            }
        };
        let site = Site {
            server: SignInServer::default(),
            api_url: None,
            loopback: oauth::loopback_options(),
            store,
            open: Arc::new(open),
        };
        let path = settings_dir.map(|dir| dir.join(file_name));
        Self::with(runtime, repaint, path, site)
    }

    fn with(runtime: Handle, repaint: Repaint, path: Option<PathBuf>, site: Site) -> Self {
        let file = path.as_deref().and_then(read_file).unwrap_or_default();
        let mut account = Self {
            runtime,
            repaint,
            site,
            path,
            saved: file.clone(),
            file,
            starting: false,
            signed_in: None,
            unconfirmed: None,
            leaving: Vec::new(),
            next_serial: 0,
            waiting: None,
            notice: None,
            updates: channel(),
            round: 0,
            busy: Arc::default(),
        };
        let user_id = account.file.sign_in().map(|s| s.user_id);
        (account.file.leaving).retain(|leaving| Some(leaving.user_id) != user_id);
        for leaving in account.file.leaving.clone() {
            account.leave(None, Some(leaving), None);
        }
        if let Some(user_id) = user_id {
            account.starting = true;
            let (send, site) = (account.sender(), account.site.clone());
            account.runtime.spawn(async move {
                let login = Login::restore(site.server, site.store, &entry(user_id)).await;
                send(Update::Restored(login));
            });
        }
        account
    }

    pub fn state(&self) -> State {
        if self.waiting.is_some() {
            State::SigningIn
        } else if self.signed_in.is_some() {
            State::Ready
        } else if self.unconfirmed.is_some() {
            State::Unconfirmed
        } else if self.starting {
            State::Starting
        } else {
            State::SignedOut
        }
    }

    /// What an input box says while messages can't be sent; `None` when they
    /// can.
    pub fn read_only_hint(&self) -> Option<&'static str> {
        if self.active().is_some() {
            None
        } else if self.is_finishing() || self.state() == State::Starting {
            Some("Read-only until your Kick sign-in is done")
        } else {
            Some("Read-only. Sign in in Settings > Kick to chat and moderate")
        }
    }

    /// Whom to act as. After "Switch account" that's the one from before
    /// while the user is in the browser, and nobody from when the browser is
    /// done until Kick says who it is now.
    fn active(&self) -> Option<&SignedIn> {
        self.signed_in.as_ref().filter(|_| !self.is_finishing())
    }

    /// The API as the signed-in user.
    pub fn api(&self) -> Option<&KickApi> {
        self.active().map(|s| &s.api)
    }

    /// Who the user is on Kick.
    pub fn me(&self) -> Option<&Me> {
        self.active().map(|s| &s.me)
    }

    /// Whether the browser is done with the sign-in that is going on.
    pub fn is_finishing(&self) -> bool {
        self.waiting.as_ref().is_some_and(|w| w.allowed)
    }

    /// What is wrong with sign-outs that were only done in part.
    /// [`Self::sign_out_again`] does the rest.
    pub fn half_signed_out(&self) -> Vec<String> {
        self.leaving.iter().filter_map(Leaving::problem).collect()
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Kick's sign-in page while waiting for the browser, to open by hand in
    /// another one.
    pub fn sign_in_url(&self) -> Option<&str> {
        self.waiting.as_ref()?.url.as_deref()
    }

    /// Opens Kick's sign-in page in the browser and waits for it.
    pub fn sign_in(&mut self) {
        if self.starting {
            return;
        }
        self.cancel();
        self.leave_unconfirmed();
        self.notice = None;
        let (site, send, runtime) = (self.site.clone(), self.sender(), self.runtime.clone());
        let busy = self.busy.clone();
        let task = self.runtime.spawn(async move {
            let (pkce, state) = (Pkce::new(), random_state());
            let code = async {
                let loopback = Loopback::bind(&site.loopback).await?;
                let url = oauth::authorize_url(
                    oauth::CLIENT_ID,
                    loopback.redirect_uri(),
                    &state,
                    pkce.challenge(),
                );
                send(Update::Browser(url.clone()));
                // Starting a browser can take a while.
                let open = site.open.clone();
                tokio::task::spawn_blocking(move || open(&url));
                loopback.wait(&state).await
            }
            .await;
            let code = match code {
                Ok(code) => code,
                Err(err) => return send(Update::SignedIn(Err(err.into()))),
            };
            send(Update::Allowed);
            // Canceling doesn't stop this part: Kick has let the user in, so
            // `poll` has to see what comes of it.
            runtime.spawn(async move {
                let _busy = busy;
                let result = match site.server.exchange(&code, pkce.verifier().expose()).await {
                    Ok(tokens) => {
                        let api = site.api(Login::new(site.server.clone(), tokens));
                        let me = api.me().await;
                        Ok((api, me))
                    }
                    Err(err) => Err(err.into()),
                };
                send(Update::SignedIn(result));
            });
        });
        self.waiting = Some(Waiting {
            task: task.abort_handle(),
            url: None,
            allowed: false,
        });
    }

    /// Stops waiting for the browser.
    pub fn cancel(&mut self) {
        self.round += 1;
        if let Some(waiting) = self.waiting.take() {
            waiting.task.abort();
        }
    }

    /// Asks Kick again who the user is, after it didn't say.
    pub fn check_again(&mut self) {
        self.notice = None;
        if let Some(api) = self.unconfirmed.clone() {
            self.check(api);
        }
    }

    fn check(&self, api: KickApi) {
        let send = self.sender();
        self.runtime.spawn(async move {
            let me = api.me().await;
            send(Update::Checked(api, me));
        });
    }

    /// Signs out here at once and, in the background, at Kick.
    pub fn sign_out(&mut self) {
        if self.starting {
            return;
        }
        self.cancel();
        self.notice = None;
        self.leave_account();
        self.leave_unconfirmed();
        self.save_file();
    }

    /// Does what is still to be done of earlier sign-outs.
    pub fn sign_out_again(&mut self) {
        let (failed, under_way) = std::mem::take(&mut self.leaving)
            .into_iter()
            .partition(|l| l.error.is_some());
        self.leaving = under_way;
        for Leaving {
            name, saved, login, ..
        } in failed
        {
            self.leave(name, saved, login);
        }
    }

    /// Signs out whoever is signed in or was at the last start.
    fn leave_account(&mut self) {
        let login = self.signed_in.take().map(|s| s.api.login().clone());
        if let Some(Account { sign_in, name, .. }) = self.file.account.take() {
            // Another copy may have signed in again as the same user since.
            let at = login.as_ref().map_or(sign_in.at, Login::signed_in_at);
            let sign_in = SignIn { at, ..sign_in };
            self.file.leaving.push(sign_in);
            self.leave(Some(name), Some(sign_in), login);
        }
    }

    fn leave_unconfirmed(&mut self) {
        if let Some(api) = self.unconfirmed.take() {
            self.leave(None, None, Some(api.login().clone()));
        }
    }

    /// Signs out `login`, or else the one that is saved as `saved`.
    fn leave(&mut self, name: Option<String>, saved: Option<SignIn>, login: Option<Login>) {
        let serial = self.next_serial;
        self.next_serial += 1;
        self.leaving.push(Leaving {
            serial,
            name: name.filter(|name| !name.is_empty()),
            saved,
            login: login.clone(),
            error: None,
        });
        let (send, site, busy) = (self.sender(), self.site.clone(), self.busy.clone());
        // From now on nothing is done with it.
        let signing_out = login.as_ref().map(Login::sign_out);
        self.runtime.spawn(async move {
            let _busy = busy;
            if let Some(signing_out) = signing_out {
                return send(Update::Left(serial, None, signing_out.await));
            }
            let Some(SignIn { user_id, at }) = saved else {
                return send(Update::Left(serial, None, Ok(())));
            };
            let restored = Login::restore(site.server, site.store, &entry(user_id)).await;
            let (login, result) = match restored {
                // They signed in again since, maybe in a copy of the app with
                // other settings.
                Ok(Some(login)) if login.signed_in_at() > at => (None, Ok(())),
                Ok(Some(login)) => {
                    let result = login.sign_out().await;
                    (Some(login), result)
                }
                // Nobody can use what can't be read.
                Ok(None) | Err(StoreError::Unreadable) => (None, Ok(())),
                Err(err) => (None, Err(SignOutError::Keychain(err))),
            };
            send(Update::Left(serial, login, result));
        });
    }

    fn left(&mut self, serial: u64, login: Option<Login>, result: Result<(), SignOutError>) {
        let Some(at) = self.leaving.iter().position(|l| l.serial == serial) else {
            return;
        };
        let is_saved = matches!(
            result,
            Err(SignOutError::Keychain(_) | SignOutError::Both(..))
        );
        let leaving = &mut self.leaving[at];
        if !is_saved && let Some(gone) = leaving.saved.take() {
            self.file.leaving.retain(|s| *s != gone);
        }
        if let Err(err) = result {
            leaving.login = login.or(leaving.login.take());
            leaving.error = Some(err);
        } else {
            self.leaving.remove(at);
        }
        self.drop_replaced();
        self.save_file();
    }

    /// Forgets that logins couldn't be removed from the keychain which the
    /// login of who is signed in now has replaced there.
    fn drop_replaced(&mut self) {
        let Some(SignIn { user_id, .. }) = self.file.sign_in() else {
            return;
        };
        self.file.leaving.retain(|s| s.user_id != user_id);
        self.leaving.retain_mut(|l| {
            let is_theirs = l.saved.is_some_and(|s| s.user_id == user_id);
            match l.error.take_if(|_| is_theirs) {
                None => true,
                Some(SignOutError::Keychain(_)) => false,
                Some(SignOutError::Kick(kick) | SignOutError::Both(_, kick)) => {
                    l.saved = None;
                    l.error = Some(SignOutError::Kick(kick));
                    true
                }
            }
        });
    }

    /// Something done with `api`, from [`Self::api`], failed. When that is
    /// because the login ended, the user is signed out here too.
    pub fn on_error(&mut self, api: &KickApi, error: &Error) {
        let current = self.signed_in.as_ref();
        if current.is_some_and(|s| s.api.login().is_same(api.login())) && is_over(error) {
            self.leave_account();
            self.fail(match error {
                Error::SignedOut => "Another Rusterino window signed out of Kick.".to_owned(),
                error => error.to_string(),
            });
            self.save_file();
        }
    }

    /// Applies what arrived in the background. Call once per frame.
    pub fn poll(&mut self) {
        while let Ok((round, update)) = self.updates.1.try_recv() {
            match update {
                Update::Restored(login) => self.restored(login),
                Update::Checked(api, me) => self.checked(&api, me),
                Update::NotSaved(login, err) => {
                    let current = self.signed_in.as_ref();
                    if current.is_some_and(|s| s.api.login().is_same(&login)) {
                        self.not_saved(&err.to_string());
                    }
                }
                Update::Left(serial, login, result) => self.left(serial, login, result),
                Update::SignedIn(Ok((api, me))) if round != self.round => {
                    // Canceled after the browser was done.
                    let name = me.ok().map(|me| me.name);
                    self.leave(name, None, Some(api.login().clone()));
                }
                _ if round != self.round => {}
                Update::Browser(url) => {
                    if let Some(waiting) = &mut self.waiting {
                        waiting.url = Some(url);
                    }
                }
                Update::Allowed => {
                    if let Some(waiting) = &mut self.waiting {
                        waiting.allowed = true;
                    }
                }
                Update::SignedIn(Err(err)) => {
                    self.waiting = None;
                    self.fail(err.to_string());
                }
                Update::SignedIn(Ok((api, me))) => {
                    self.waiting = None;
                    self.confirm(api, me);
                }
            }
        }
    }

    fn restored(&mut self, login: Result<Option<Login>, StoreError>) {
        self.starting = false;
        match (login, self.file.account.clone()) {
            (Ok(Some(login)), Some(mut account)) => {
                account.sign_in.at = login.signed_in_at();
                self.file.account = Some(account.clone());
                let api = self.site.api(login);
                self.check(api.clone());
                self.signed_in = Some(SignedIn {
                    api,
                    me: account.into(),
                });
            }
            (Ok(_), _) => {
                self.file.account = None;
                self.fail(
                    "Your Kick sign-in isn't saved on this computer any more. Sign in again."
                        .to_owned(),
                );
                self.save_file();
            }
            (Err(err), _) => self.fail(format!("Could not read your Kick sign-in. {err}")),
        }
    }

    /// Kick said who the user is with `api`, or didn't.
    fn checked(&mut self, api: &KickApi, me: Result<Me, Error>) {
        let is_same = |other: &KickApi| other.login().is_same(api.login());
        if self.unconfirmed.as_ref().is_some_and(is_same) {
            self.unconfirmed = None;
            self.confirm(api.clone(), me);
            return;
        }
        let Some(signed_in) = &mut self.signed_in else {
            return;
        };
        if !is_same(&signed_in.api) {
            return;
        }
        match me {
            Ok(me) if signed_in.me.user_id == me.user_id => {
                self.file.account = Some(Account::new(&me, api.login()));
                signed_in.me = me;
                self.save_file();
            }
            Ok(me) => {
                // Never act as someone else than the page says.
                self.leave_account();
                self.fail(format!(
                    "Your sign-in is for another Kick account now ({}). Sign in again.",
                    plain(&me.name)
                ));
                self.save_file();
            }
            // Without internet, say, the login may be fine all the same.
            Err(err) => self.on_error(api, &err),
        }
    }

    /// Kick said who the user is after they signed in, or didn't.
    fn confirm(&mut self, api: KickApi, me: Result<Me, Error>) {
        let me = match me {
            Ok(me) => me,
            Err(err) => {
                // Not back to the one from before at the next start either:
                // the user may have picked another one.
                self.leave_account();
                if is_over(&err) {
                    self.leave(None, None, Some(api.login().clone()));
                } else {
                    self.unconfirmed = Some(api);
                }
                self.fail(err.to_string());
                self.save_file();
                return;
            }
        };
        let user_id = me.user_id.0;
        if self.file.sign_in().is_none_or(|s| s.user_id != user_id) {
            self.leave_account();
        }
        let login = api.login().clone();
        self.file.account = Some(Account::new(&me, &login));
        self.signed_in = Some(SignedIn { api, me });
        self.drop_replaced();
        if let Err(err) = self.write_file() {
            self.not_saved(&err.to_string());
        }
        let saving = login.keep_in(self.site.store.clone(), &entry(user_id));
        let (send, busy) = (self.sender(), self.busy.clone());
        self.runtime.spawn(async move {
            let _busy = busy;
            if let Err(err) = saving.await {
                send(Update::NotSaved(login, err));
            }
        });
    }

    /// Finishes what is under way with logins, as they would be lost or stay
    /// signed in. Call when the app closes; takes 6 seconds at most.
    pub fn shutdown(&mut self) {
        let give_up = Instant::now() + CLOSING_PATIENCE;
        self.poll();
        // Nobody gets to see who it is any more, so `poll` signs out what
        // still comes of a sign-in.
        self.cancel();
        self.leave_unconfirmed();
        self.sign_out_again();
        if let Some(SignedIn { api, .. }) = &self.signed_in {
            let (login, busy) = (api.login().clone(), self.busy.clone());
            self.runtime.spawn(async move {
                let _busy = busy;
                login.settle().await;
            });
        }
        loop {
            // First, as a task sends what came of it before it ends.
            let was_idle = self.is_idle();
            self.poll();
            if was_idle && self.is_idle() {
                break;
            }
            if Instant::now() >= give_up {
                tracing::warn!("Couldn't finish with the Kick logins in time");
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.save_file();
    }

    fn is_idle(&self) -> bool {
        Arc::strong_count(&self.busy) == 1
    }

    fn not_saved(&mut self, why: &str) {
        self.fail(format!(
            "You are signed in, but that couldn't be saved. Unless it works later, you have to \
             sign in again after Rusterino closes. {why}"
        ));
    }

    fn fail(&mut self, text: String) {
        self.notice = Some(Notice {
            text,
            is_error: true,
        });
    }

    /// Sends updates of the current round and wakes the UI.
    fn sender(&self) -> impl Fn(Update) + Send + Sync + use<> {
        let (tx, repaint, round) = (self.updates.0.clone(), self.repaint.clone(), self.round);
        move |update| {
            let _ = tx.send((round, update));
            repaint.request_repaint();
        }
    }

    /// Saves what changed. If that fails, the next call tries it again.
    fn save_file(&mut self) {
        if let Err(err) = self.write_file() {
            tracing::warn!("could not save who is signed in to Kick: {err}");
        }
    }

    fn write_file(&mut self) -> std::io::Result<()> {
        if self.file == self.saved {
            return Ok(());
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        // Another window may have saved something since.
        let file = match read_file(path) {
            Some(theirs) => File::merged(&self.file, &self.saved, theirs),
            None => self.file.clone(),
        };
        // Not the one that another window is writing.
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_string_pretty(&file)?)?;
        std::fs::rename(&tmp, path)?;
        self.saved = self.file.clone();
        Ok(())
    }
}

/// Whether the login is no good any more.
fn is_over(error: &Error) -> bool {
    matches!(error, Error::SignedOut | Error::Auth(AuthError::Expired))
}

/// Without what would make a link of it in a notice.
fn plain(name: &str) -> String {
    name.replace(['<', '>'], "")
}

fn read_file(path: &Path) -> Option<File> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text)
        .inspect_err(|err| tracing::warn!("could not read {}: {err}", path.display()))
        .ok()
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Mutex, MutexGuard};
    use std::time::Instant;

    use super::*;
    use crate::settings_pages::kick::{Action, PageState, Part, parts};

    /// How the stand-in for Kick behaves, and what it was asked.
    #[derive(Default)]
    struct Kick {
        /// Who signs in; `None` when Kick doesn't say.
        user: Option<u64>,
        /// Who signs in gets `r1`, then `r2` and so on.
        tokens: usize,
        /// Whose sign-in each one is.
        users: Vec<u64>,
        /// Refresh tokens that are no good any more.
        ended: Vec<String>,
        /// Access tokens are too old at once.
        short: bool,
        /// Sign-outs fail.
        broken: bool,
        /// Doesn't answer who the user is for now.
        slow: bool,
        /// Refresh tokens that Kick was told to end.
        revoked: Vec<String>,
    }

    type Shared = Arc<Mutex<Kick>>;

    fn serve(mut stream: TcpStream, kick: &Shared) {
        let mut data = Vec::new();
        let mut chunk = [0; 4096];
        let request = loop {
            let n = stream.read(&mut chunk).unwrap();
            data.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&data).into_owned();
            let length = text
                .to_lowercase()
                .split_once("content-length: ")
                .map_or(0, |(_, rest)| rest.lines().next().unwrap().parse().unwrap());
            let body = text.split_once("\r\n\r\n").map(|(_, body)| body.len());
            if n == 0 || body.is_some_and(|len| len >= length) {
                break text;
            }
        };
        let path = request.split(' ').nth(1).unwrap().to_owned();
        while path == "/public/v1/users" && kick.lock().unwrap().slow {
            std::thread::sleep(Duration::from_millis(5));
        }
        let old = request
            .split_once(r#""refresh_token":""#)
            .map(|(_, rest)| rest.split('"').next().unwrap().to_owned());
        let mut kick = kick.lock().unwrap();
        let (status, body) = match (path.as_str(), old) {
            ("/api/kick/token", Some(old)) if kick.ended.contains(&old) => {
                (400, r#"{"error":"expired"}"#.to_owned())
            }
            ("/api/kick/token", old) => {
                // Renewing makes `r1+` of `r1`.
                let token = old.map_or_else(
                    || {
                        kick.tokens += 1;
                        let user = kick.user.unwrap_or_default();
                        kick.users.push(user);
                        format!("r{}", kick.tokens)
                    },
                    |old| old + "+",
                );
                let lifetime = if kick.short { 60 } else { 7200 };
                let body = format!(
                    r#"{{"access_token":"a-{token}","refresh_token":"{token}","expires_in":{lifetime}}}"#
                );
                (200, body)
            }
            ("/api/kick/revoke", _) if kick.broken => (502, r#"{"error":"no_answer"}"#.to_owned()),
            ("/api/kick/revoke", Some(token)) => {
                kick.revoked.push(token);
                (200, "{}".to_owned())
            }
            ("/public/v1/users", _) => kick.user.map_or_else(
                || (500, String::new()),
                |id| {
                    let user = format!(r#"{{"user_id":{id},"name":"User{id}"}}"#);
                    (200, format!(r#"{{"data":[{user}],"message":"OK"}}"#))
                },
            ),
            other => panic!("{other:?}"),
        };
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        // The app may have given up on it.
        let _ = stream.write_all(response.as_bytes());
    }

    /// Lets the user in at once and comes back, like a browser.
    fn browser(url: &str) {
        let param = |name: &str| {
            let (_, rest) = url.split_once(&format!("{name}=")).unwrap();
            rest.split('&').next().unwrap().to_owned()
        };
        let port = param("redirect_uri")
            .rsplit_once("%3A")
            .unwrap()
            .1
            .to_owned();
        let port: u16 = port.trim_end_matches("%2F").parse().unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let state = param("state");
        write!(
            stream,
            "GET /?state={state}&code=c HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
        )
        .unwrap();
        let _ = stream.read_to_string(&mut String::new());
    }

    struct App {
        runtime: tokio::runtime::Runtime,
        address: String,
        kick: Shared,
        store: SecretStore,
        dir: PathBuf,
    }

    impl App {
        fn new(name: &str, user: Option<u64>) -> Self {
            let dir =
                std::env::temp_dir().join(format!("rusterino-kick-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let kick = Shared::new(Mutex::new(Kick {
                user,
                ..Kick::default()
            }));
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let shared = kick.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let shared = shared.clone();
                    std::thread::spawn(move || serve(stream, &shared));
                }
            });
            Self {
                runtime: tokio::runtime::Runtime::new().unwrap(),
                address,
                kick,
                store: SecretStore::in_memory(),
                dir,
            }
        }

        fn start_with(&self, copy: &str, open: Arc<dyn Fn(&str) + Send + Sync>) -> KickAccount {
            let mut loopback = oauth::loopback_options();
            loopback.port = 0;
            let site = Site {
                server: SignInServer::with_base_url(&self.address),
                api_url: Some(self.address.clone()),
                loopback,
                store: self.store.clone(),
                open,
            };
            let mut account = KickAccount::with(
                self.runtime.handle().clone(),
                Repaint::none(),
                Some(self.dir.join(copy)),
                site,
            );
            wait(&mut account, |a| a.state() != State::Starting);
            account
        }

        /// A start of the app, with its settings in `copy`.
        fn start(&self, copy: &str) -> KickAccount {
            self.start_with(copy, Arc::new(browser))
        }

        fn kick(&self) -> MutexGuard<'_, Kick> {
            self.kick.lock().unwrap()
        }

        /// Whether there is a login for this user in the keychain.
        fn has(&self, user: u64) -> bool {
            let entry = self.store.load::<serde_json::Value>(&entry(user));
            entry.unwrap().is_some()
        }

        fn file(&self, copy: &str) -> File {
            read_file(&self.dir.join(copy)).unwrap()
        }

        fn write(&self, copy: &str, file: &File) {
            let json = serde_json::to_string(file).unwrap();
            std::fs::write(self.dir.join(copy), json).unwrap();
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[track_caller]
    fn wait(account: &mut KickAccount, done: impl Fn(&KickAccount) -> bool) {
        let give_up = Instant::now() + Duration::from_secs(10);
        while !done(account) {
            let state = account.state();
            assert!(Instant::now() < give_up, "{state:?} {:?}", account.notice());
            std::thread::sleep(Duration::from_millis(5));
            account.poll();
        }
    }

    #[track_caller]
    fn sign_in(account: &mut KickAccount) {
        account.sign_in();
        assert_eq!(account.state(), State::SigningIn);
        wait(account, |a| a.state() != State::SigningIn);
    }

    fn user(account: &KickAccount) -> Option<u64> {
        account.me().map(|me| me.user_id.0)
    }

    fn is_half(account: &KickAccount) -> bool {
        !account.half_signed_out().is_empty()
    }

    fn notice(account: &KickAccount) -> &str {
        account.notice().map_or("", |n| &n.text)
    }

    /// What the settings page shows, as text.
    fn page(account: &KickAccount) -> String {
        parts(account, &PageState::default())
            .iter()
            .map(|part| match part {
                Part::Buttons(buttons) => buttons.iter().map(|b| b.label).collect(),
                part => format!("{part:?}\n"),
            })
            .collect()
    }

    #[test]
    fn signs_in_stays_signed_in_and_signs_out() {
        let app = App::new("flow", Some(1));
        let mut account = app.start("a.json");
        assert_eq!(account.state(), State::SignedOut);
        assert!(account.api().is_none() && account.read_only_hint().is_some());
        assert!(page(&account).contains("Sign in with Kick"));
        sign_in(&mut account);
        assert_eq!(account.state(), State::Ready);
        assert_eq!(account.me().unwrap().name, "User1");
        assert!(account.api().is_some());
        assert_eq!(account.read_only_hint(), None);
        assert_eq!(account.notice(), None);
        assert!(page(&account).contains("User1"));
        account.shutdown();
        assert!(app.has(1));
        // Nothing secret in the file.
        let file = std::fs::read_to_string(app.dir.join("a.json")).unwrap();
        assert!(
            file.contains("User1") && !file.contains(r#""r1""#),
            "{file}"
        );

        let mut account = app.start("a.json");
        assert_eq!((account.state(), user(&account)), (State::Ready, Some(1)));
        account.sign_out();
        assert_eq!(account.state(), State::SignedOut);
        assert_eq!(account.me(), None);
        wait(&mut account, |_| app.kick().revoked == ["r1"]);
        wait(&mut account, |a| a.file.leaving.is_empty());
        assert!(!app.has(1));
        let next = app.start("a.json");
        assert_eq!((next.state(), next.notice()), (State::SignedOut, None));
    }

    #[test]
    fn nobody_acts_before_kick_says_who_it_is() {
        let app = App::new("unconfirmed", None);
        let mut account = app.start("a.json");
        sign_in(&mut account);
        assert_eq!(account.state(), State::Unconfirmed);
        assert!(account.api().is_none() && account.read_only_hint().is_some());
        assert!(account.notice().unwrap().is_error);
        assert_eq!(app.start("a.json").state(), State::SignedOut);

        app.kick().user = Some(1);
        account.check_again();
        wait(&mut account, |a| a.state() == State::Ready);
        assert_eq!(account.notice(), None);
        account.shutdown();
        assert_eq!(user(&app.start("a.json")), Some(1));

        // Signing out ends one like that too.
        app.kick().user = None;
        sign_in(&mut account);
        assert_eq!(account.state(), State::Unconfirmed);
        account.sign_out();
        wait(&mut account, |_| app.kick().revoked.contains(&"r2".into()));
    }

    #[test]
    fn a_canceled_sign_in_changes_nothing() {
        let app = App::new("cancel", Some(1));
        let mut account = app.start_with("a.json", Arc::new(|_| {}));
        account.sign_in();
        wait(&mut account, |a| a.sign_in_url().is_some());
        let mut state = PageState::default();
        let url = account.sign_in_url().unwrap().to_owned();
        let copied = state.run(&mut account, Action::CopySignInLink);
        assert_eq!(copied, Some(url.clone()));
        account.cancel();
        assert_eq!(account.state(), State::SignedOut);
        assert_eq!(account.sign_in_url(), None);
        std::thread::sleep(Duration::from_millis(50));
        // The listener is gone.
        let port = url.split("localhost%3A").nth(1).unwrap();
        let port: u16 = port.split('&').next().unwrap().parse().unwrap();
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn canceling_after_the_browser_is_done_ends_the_login() {
        let app = App::new("late", Some(1));
        let mut account = app.start("a.json");
        app.kick().slow = true;
        account.sign_in();
        wait(&mut account, |a| a.is_finishing() && app.kick().tokens == 1);
        account.cancel();
        assert_eq!(account.state(), State::SignedOut);
        app.kick().slow = false;
        wait(&mut account, |_| app.kick().revoked == ["r1"]);
        assert_eq!(account.state(), State::SignedOut);
        assert!(!app.has(1));
    }

    #[test]
    fn a_switch_signs_the_other_one_out() {
        let app = App::new("switch", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.shutdown();
        let old = account.api().unwrap().clone();

        // Still the old one while the user is in the browser, and nobody
        // from then on.
        app.kick().slow = true;
        account.sign_in();
        assert_eq!(user(&account), Some(1));
        wait(&mut account, KickAccount::is_finishing);
        assert!(account.api().is_none() && account.me().is_none());
        assert!(account.read_only_hint().is_some());
        app.kick().user = Some(2);
        app.kick().slow = false;
        wait(&mut account, |a| a.state() == State::Ready);
        assert_eq!(user(&account), Some(2));
        assert!(old.login().is_signed_out());
        wait(&mut account, |_| app.kick().revoked == ["r1"]);
        account.shutdown();
        assert!(!app.has(1) && app.has(2));

        // A late answer to the old one says nothing about the new.
        account.on_error(&old, &Error::SignedOut);
        account.checked(&old, Err(AuthError::Expired.into()));
        assert_eq!(user(&account), Some(2));
        assert_eq!(user(&app.start("a.json")), Some(2));
    }

    #[test]
    fn a_switch_never_goes_back_by_itself() {
        let app = App::new("back", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.shutdown();
        app.kick().user = None;
        sign_in(&mut account);
        assert_eq!(account.state(), State::Unconfirmed);
        assert_eq!(app.start("a.json").state(), State::SignedOut);
        account.shutdown();
        assert!(!app.has(1));
    }

    #[test]
    fn signing_in_again_replaces_the_login() {
        let app = App::new("again", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.shutdown();
        sign_in(&mut account);
        account.shutdown();
        assert_eq!(account.state(), State::Ready);
        assert!(app.kick().revoked.is_empty());
        // Out and in at once: the new login stays.
        account.sign_out();
        sign_in(&mut account);
        account.shutdown();
        wait(&mut account, |_| app.kick().revoked == ["r2"]);
        assert!(app.has(1));
        assert_eq!(user(&app.start("a.json")), Some(1));
        assert_eq!(app.kick().revoked, ["r2"]);
    }

    #[test]
    fn says_when_a_sign_out_was_only_done_in_part() {
        let app = App::new("half", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.shutdown();
        app.kick().broken = true;
        account.sign_out();
        assert!(!is_half(&account));
        wait(&mut account, is_half);
        let shown = page(&account);
        assert!(shown.contains("User1 is signed out here, but Kick"));
        assert!(shown.contains("Try signing out again"));
        assert!(!app.has(1) && app.file("a.json").leaving.is_empty());

        app.kick().broken = false;
        account.sign_out_again();
        assert!(!is_half(&account));
        wait(&mut account, |a| a.leaving.is_empty());
        assert_eq!(app.kick().revoked, ["r1"]);
        assert!(!page(&account).contains("Try signing out again"));
    }

    #[test]
    fn a_half_sign_out_says_whose_it_is() {
        let app = App::new("whose", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        app.kick().broken = true;
        app.kick().user = Some(2);
        sign_in(&mut account);
        wait(&mut account, is_half);
        assert_eq!(user(&account), Some(2));
        assert!(page(&account).contains("User1 is signed out here"));

        // Canceled after the browser was done.
        app.kick().user = Some(3);
        app.kick().slow = true;
        account.sign_in();
        // It still says what the button is for.
        assert!(page(&account).contains("User1 is signed out here"));
        wait(&mut account, |a| a.is_finishing() && app.kick().tokens == 3);
        account.cancel();
        app.kick().slow = false;
        wait(&mut account, |a| a.half_signed_out().len() == 2);
        assert_eq!(user(&account), Some(2));
        let shown = page(&account);
        assert!(shown.contains("User3 is signed out here") && !shown.contains("You are signed"));

        app.kick().broken = false;
        account.sign_out_again();
        wait(&mut account, |a| a.leaving.is_empty());
        app.kick().revoked.sort_unstable();
        assert_eq!(app.kick().revoked, ["r1", "r3"]);
        assert_eq!(user(&account), Some(2));
    }

    #[test]
    fn what_a_new_sign_in_replaced_needs_no_sign_out() {
        let app = App::new("replaced", Some(1));
        let mut account = app.start("a.json");
        let sign_in_of = |user_id| SignIn { user_id, at: 1 };
        let fail = |account: &mut KickAccount, user_id, error| {
            let serial = account.next_serial;
            account.next_serial += 1;
            account.leaving.push(Leaving {
                serial,
                name: None,
                saved: Some(sign_in_of(user_id)),
                login: None,
                error: None,
            });
            account.left(serial, None, Err(error));
        };
        let keychain = || SignOutError::Keychain(StoreError::Unreadable);
        let both = || SignOutError::Both(StoreError::Unreadable, AuthError::NoAnswer);
        for (user_id, error) in [(1, keychain()), (1, both()), (2, both())] {
            fail(&mut account, user_id, error);
        }
        assert_eq!(account.half_signed_out().len(), 3);
        sign_in(&mut account);
        // Kick didn't end one of the user's.
        let left: Vec<_> = account
            .leaving
            .iter()
            .map(|l| (&l.saved, &l.error))
            .collect();
        let kick = SignOutError::Kick(AuthError::NoAnswer);
        let other = sign_in_of(2);
        assert_eq!(left, [(&None, &Some(kick)), (&Some(other), &Some(both()))]);

        // Or it only failed after they signed in.
        fail(&mut account, 1, keychain());
        assert_eq!(account.half_signed_out().len(), 2);
        assert_eq!(account.state(), State::Ready);
    }

    #[test]
    fn a_login_that_cannot_be_saved_is_only_a_problem_while_it_is_used() {
        let app = App::new("unsaved", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        let login = account.api().unwrap().login().clone();
        let send = account.sender();
        send(Update::NotSaved(login.clone(), StoreError::Unreadable));
        account.poll();
        assert!(notice(&account).contains("couldn't be saved"));
        account.sign_out();
        send(Update::NotSaved(login, StoreError::Unreadable));
        account.poll();
        assert_eq!(account.notice(), None);
    }

    #[test]
    fn says_when_the_file_cannot_be_written_and_tries_again() {
        let app = App::new("file", Some(1));
        let mut account = app.start("a/a.json");
        sign_in(&mut account);
        assert_eq!(user(&account), Some(1));
        assert!(notice(&account).contains("couldn't be saved"));
        std::fs::create_dir(app.dir.join("a")).unwrap();
        account.shutdown();
        assert_eq!(user(&app.start("a/a.json")), Some(1));
    }

    #[test]
    fn finishes_a_sign_out_when_the_app_closes() {
        let app = App::new("closing", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.sign_out();
        account.shutdown();
        assert!(!app.has(1));
        assert_eq!(app.kick().revoked, ["r1"]);
    }

    #[test]
    fn finishes_a_sign_out_at_the_next_start() {
        let app = App::new("leftover", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.shutdown();
        // As if the app had been stopped right after signing out.
        let left = |account: &KickAccount| File {
            account: None,
            leaving: account.file.sign_in().into_iter().collect(),
        };
        let first = left(&account);
        app.write("a.json", &first);
        let mut account = app.start("a.json");
        assert_eq!(account.state(), State::SignedOut);
        // Closing it waits for that.
        account.shutdown();
        assert!(!app.has(1));
        assert_eq!(app.kick().revoked, ["r1"]);
        assert_eq!(app.file("a.json"), File::default());

        // Never the login of someone who is signed in again, in this copy of
        // the app or in one with other settings.
        sign_in(&mut account);
        account.shutdown();
        app.write(
            "a.json",
            &File {
                leaving: left(&account).leaving,
                ..account.file.clone()
            },
        );
        assert_eq!(user(&app.start("a.json")), Some(1));
        app.write("b.json", &first);
        app.start("b.json").shutdown();
        assert_eq!(app.file("b.json"), File::default());
        assert!(app.has(1));
        assert_eq!(app.kick().revoked, ["r1"]);
    }

    #[test]
    fn closing_the_app_ends_a_sign_in_that_is_not_done() {
        let app = App::new("undone", None);
        let mut account = app.start("a.json");
        sign_in(&mut account);
        assert_eq!(account.state(), State::Unconfirmed);
        account.shutdown();
        assert_eq!(app.kick().revoked, ["r1"]);

        app.kick().user = Some(1);
        app.kick().slow = true;
        account.sign_in();
        wait(&mut account, |a| a.is_finishing() && app.kick().tokens == 2);
        let kick = app.kick.clone();
        let answer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            kick.lock().unwrap().slow = false;
        });
        account.shutdown();
        answer.join().unwrap();
        assert_eq!(app.kick().revoked, ["r1", "r2"]);
        assert_eq!(app.start("a.json").state(), State::SignedOut);
    }

    #[test]
    fn closing_the_app_finishes_a_switch() {
        let app = App::new("closing-switch", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.shutdown();
        app.kick().user = Some(2);
        account.sign_in();
        // Kick has answered, but nobody has looked yet.
        while !account.is_idle() {
            std::thread::sleep(Duration::from_millis(5));
        }
        account.shutdown();
        assert!(!app.has(1) && app.has(2));
        assert_eq!(app.kick().revoked, ["r1"]);
        assert_eq!(user(&app.start("a.json")), Some(2));
    }

    #[test]
    fn says_when_the_login_is_gone() {
        let app = App::new("gone", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.shutdown();
        app.store.forget(&entry(1)).unwrap();
        let next = app.start("a.json");
        assert_eq!(next.state(), State::SignedOut);
        assert!(notice(&next).contains("isn't saved"));
        assert_eq!(app.start("a.json").notice(), None);
    }

    #[test]
    fn an_ended_login_is_forgotten() {
        let app = App::new("ended", Some(1));
        app.kick().short = true;
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.shutdown();
        app.kick().ended = vec!["r1".into(), "r1+".into(), "r1++".into()];
        let mut account = app.start("a.json");
        let api = account.api().unwrap().clone();
        account.on_error(&api, &AuthError::NoAnswer.into());
        account.on_error(&api, &Error::Forbidden(String::new()));
        assert_eq!(account.state(), State::Ready);
        account.on_error(&api, &AuthError::Expired.into());
        assert_eq!(account.state(), State::SignedOut);
        assert!(notice(&account).contains("expired"));
        account.shutdown();
        assert!(!app.has(1));
        assert_eq!(app.start("a.json").state(), State::SignedOut);
    }

    #[test]
    fn never_acts_as_someone_else_than_it_shows() {
        let app = App::new("other", Some(1));
        let mut account = app.start("a.json");
        sign_in(&mut account);
        account.shutdown();
        app.kick().user = Some(2);
        let mut account = app.start("a.json");
        wait(&mut account, |a| a.state() == State::SignedOut);
        assert!(notice(&account).contains("another Kick account"));
        account.shutdown();
        assert!(!app.has(1) && !app.has(2));
    }

    #[test]
    fn copies_of_the_app_do_not_undo_each_others_changes() {
        // Users, and which of their sign-ins it is.
        type Is = (u64, u64);
        let sign_in = |(user_id, at): &Is| SignIn {
            user_id: *user_id,
            at: *at,
        };
        let file = |is: Option<Is>, leaving: &[Is]| File {
            account: is.map(|is| Account {
                sign_in: sign_in(&is),
                name: String::new(),
                picture: None,
            }),
            leaving: leaving.iter().map(sign_in).collect(),
        };
        let (one, two, three) = ((1, 10), (2, 20), (3, 30));
        let one_again = (1, 40);
        let before = file(Some(one), &[]);
        for (mine, theirs, merged) in [
            // Only one of them changed anything.
            (
                before.clone(),
                file(Some(two), &[one]),
                file(Some(two), &[one]),
            ),
            (
                file(Some(two), &[one]),
                before.clone(),
                file(Some(two), &[one]),
            ),
            (file(None, &[one]), before.clone(), file(None, &[one])),
            (
                before.clone(),
                file(Some(one_again), &[]),
                file(Some(one_again), &[]),
            ),
            // Signed out here, and signed in there.
            (
                file(None, &[one]),
                file(Some(two), &[]),
                file(Some(two), &[one]),
            ),
            (
                file(None, &[one]),
                file(Some(one_again), &[]),
                file(Some(one_again), &[]),
            ),
            // This copy had got to know of that before it signed out.
            (
                file(None, &[one_again]),
                file(Some(one_again), &[]),
                file(None, &[one_again]),
            ),
            (file(None, &[]), file(None, &[]), file(None, &[])),
            // Signed out there, and signed in again here.
            (
                file(Some(one_again), &[]),
                file(None, &[one]),
                file(Some(one_again), &[]),
            ),
            // Both signed in as someone else: the last one stays.
            (
                file(Some(three), &[one]),
                file(Some(two), &[one]),
                file(Some(three), &[one, two]),
            ),
            (
                file(Some(two), &[one]),
                file(Some(two), &[one]),
                file(Some(two), &[one]),
            ),
        ] {
            let what = format!("{mine:?} {theirs:?}");
            assert_eq!(File::merged(&mine, &before, theirs), merged, "{what}");
        }
        // What is done with stays done.
        let was = file(None, &[one, two]);
        let mine = file(None, &[two]);
        let merged = File::merged(&mine, &was, file(None, &[one, two, three]));
        assert_eq!(merged, file(None, &[two, three]));
        let mut new_name = before.clone();
        if let Some(account) = &mut new_name.account {
            account.name = "New".to_owned();
        }
        assert_eq!(File::merged(&new_name, &before, before.clone()), new_name);
        let theirs = file(Some(two), &[]);
        assert_eq!(File::merged(&new_name, &before, theirs.clone()), theirs);
    }

    #[test]
    fn a_window_that_missed_a_change_does_not_undo_it() {
        let app = App::new("missed", Some(1));
        let mut a = app.start("a.json");
        sign_in(&mut a);
        a.shutdown();
        let mut b = app.start("a.json");
        a.sign_out();
        a.shutdown();
        // It still shows the user, who signs in again as the same one.
        assert_eq!(user(&b), Some(1));
        sign_in(&mut b);
        b.shutdown();
        assert_eq!(user(&app.start("a.json")), Some(1));

        // Now the other way round: the one that is signed out is an old one.
        let mut old = app.start("a.json");
        sign_in(&mut b);
        b.shutdown();
        old.sign_out();
        old.shutdown();
        assert_eq!(old.state(), State::SignedOut);
        assert!(app.has(1));
        assert_eq!(app.kick().revoked, ["r1", "r2"]);
        assert_eq!(user(&app.start("a.json")), Some(1));
    }

    /// The app can be started twice.
    #[test]
    fn signing_out_in_one_window_signs_out_the_other() {
        let app = App::new("windows", Some(1));
        app.kick().short = true;
        let mut a = app.start("a.json");
        sign_in(&mut a);
        a.shutdown();
        let mut b = app.start("a.json");
        assert_eq!(user(&b), Some(1));
        a.sign_out();
        a.shutdown();
        let api = b.api().unwrap().clone();
        // It finds out when it next renews the login.
        let give_up = Instant::now() + Duration::from_secs(10);
        let failed = loop {
            if let Err(err) = app.runtime.block_on(api.me()) {
                break err;
            }
            assert!(Instant::now() < give_up);
            std::thread::sleep(Duration::from_millis(5));
        };
        b.on_error(&api, &failed);
        assert_eq!(b.state(), State::SignedOut, "{failed}");
        b.shutdown();
        assert!(!app.has(1));
        assert_eq!(app.start("a.json").state(), State::SignedOut);
    }
}
