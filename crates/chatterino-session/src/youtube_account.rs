//! The user's YouTube sign-in, through a Google Cloud project of their own.
//!
//! Rusterino has no Google project, so without one of the user's YouTube
//! chats are read-only. Setting one up, signing in and what is left of the
//! day's quota all live in Settings > YouTube
//! ([`crate::settings_pages::youtube`]).
//!
//! The client secret and the refresh token are in the system's keychain and
//! nowhere else. `youtube.json`, next to `settings.json`, says which entries
//! are this copy's and counts the quota.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use chatterino_settings::files;
use chatterino_signin::{Secret, SecretStore, StoreError};
use chatterino_youtube_api::{
    Call, Channel, Endpoints, Error, ErrorKind, OAuthClient, Quota, SharedQuota, SignIn,
    SignInFailed, YouTube, plain, resets_at, revoke,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::Repaint;

const FILE_NAME: &str = "youtube.json";
/// For [`fake_google`].
const FAKE_FILE_NAME: &str = "youtube.fake.json";
const SERVICE: &str = "rusterino-youtube";
/// How often to look for what another copy of the app saved.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// What the page and the splits' input boxes go by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No Google project yet.
    NotSetUp,
    SignedOut,
    /// Waiting for the browser.
    SigningIn,
    /// Google let the user in, but YouTube didn't say who they are (yet).
    Unconfirmed,
    Ready,
}

/// The outcome of the last thing the user did on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub is_error: bool,
}

/// `youtube.json`. Nothing in it is secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct File {
    /// Whose secret to read from the keychain, and whose sign-in. Copies of
    /// the app with their own settings can so use another project or channel
    /// each. With the same ones they share the entries.
    client_id: Option<String>,
    account: Option<Account>,
    /// Someone has signed in with this client, so it works.
    works: bool,
    /// Entries that should be gone but couldn't be deleted yet.
    leftovers: Vec<String>,
    /// The project `quota` is for.
    project: String,
    quota: Quota,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    id: String,
    #[serde(default)]
    title: String,
    handle: Option<String>,
    picture: Option<String>,
}

impl From<Account> for Channel {
    fn from(account: Account) -> Self {
        Self {
            id: account.id,
            title: account.title,
            handle: account.handle,
            picture: account.picture,
        }
    }
}

impl From<&Channel> for Account {
    fn from(channel: &Channel) -> Self {
        Self {
            id: channel.id.clone(),
            title: channel.title.clone(),
            handle: channel.handle.clone(),
            picture: channel.picture.clone(),
        }
    }
}

fn client_entry(client_id: &str) -> String {
    format!("client {client_id}")
}

/// A refresh token works only with the client it was made for.
fn token_entry(client_id: &str, channel_id: &str) -> String {
    format!("token {channel_id} {client_id}")
}

struct SignedIn {
    youtube: YouTube,
    channel: Channel,
}

struct Waiting {
    task: AbortHandle,
    /// Google's page, for when the browser didn't open or was the wrong one.
    url: Option<String>,
    /// The browser is done.
    allowed: bool,
}

enum Update {
    Browser(String),
    Allowed,
    SignedIn(Result<(YouTube, Result<Channel, Error>), SignInFailed>),
    /// Who the user is with this sign-in.
    Checked(YouTube, Result<Channel, Error>),
    /// The user signed out, and Google couldn't be told.
    NotRevoked(Error),
}

/// What a background task found, with the round it is from.
type Stamped = (u64, Update);

pub struct YouTubeAccount {
    runtime: Handle,
    repaint: Repaint,
    endpoints: Endpoints,
    store: SecretStore,
    path: Option<PathBuf>,
    file: File,
    saved: File,
    client: Option<OAuthClient>,
    signed_in: Option<SignedIn>,
    /// A sign-in whose channel isn't known yet. It is neither used nor
    /// saved: the user has to see first who they'd be acting as.
    unconfirmed: Option<YouTube>,
    waiting: Option<Waiting>,
    notice: Option<Notice>,
    quota: SharedQuota,
    /// When to look next whether another copy of the app saved something,
    /// and the time the file had last.
    next_look: Instant,
    seen: Option<SystemTime>,
    updates: (Sender<Stamped>, Receiver<Stamped>),
    /// Goes up with every sign-in and cancel, so that the answer to an
    /// earlier one changes nothing.
    round: u64,
    /// How many sign-outs Google is being told of.
    revoking: watch::Sender<usize>,
    /// Opens Google's page. Not the real browser in tests.
    open: Arc<dyn Fn(&str) + Send + Sync>,
}

impl YouTubeAccount {
    /// Reads what was saved and asks YouTube whether the sign-in still
    /// works.
    pub fn load(runtime: Handle, repaint: Repaint, settings_dir: Option<&Path>) -> Self {
        let (endpoints, store, file_name) = match fake_google() {
            // Never mix what a stand-in hands out with real sign-ins.
            Some(fake) => (fake, SecretStore::in_memory(), FAKE_FILE_NAME),
            None => (
                Endpoints::google(),
                SecretStore::keychain(SERVICE),
                FILE_NAME,
            ),
        };
        let open = |url: &str| {
            if let Err(err) = webbrowser::open(url) {
                tracing::warn!("could not open the browser: {err}");
            }
        };
        Self::with(
            runtime,
            repaint,
            settings_dir.map(|dir| dir.join(file_name)),
            endpoints,
            store,
            Arc::new(open),
        )
    }

    fn with(
        runtime: Handle,
        repaint: Repaint,
        path: Option<PathBuf>,
        endpoints: Endpoints,
        store: SecretStore,
        open: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        let file = path.as_deref().and_then(read_file).unwrap_or_default();
        let mut account = Self {
            runtime,
            repaint,
            endpoints,
            store,
            path,
            saved: file.clone(),
            quota: Arc::new(Mutex::new(file.quota.clone())),
            file,
            client: None,
            signed_in: None,
            unconfirmed: None,
            waiting: None,
            notice: None,
            next_look: Instant::now() + LOOK_AGAIN,
            seen: None,
            updates: channel(),
            round: 0,
            revoking: watch::Sender::new(0),
            open,
        };
        for entry in std::mem::take(&mut account.file.leftovers) {
            account.forget(entry);
        }
        account.load_client();
        account.save_file();
        account
    }

    fn load_client(&mut self) {
        let Some(id) = self.file.client_id.clone() else {
            return;
        };
        match self.store.load::<OAuthClient>(&client_entry(&id)) {
            Ok(Some(client)) if client.client_id == id => {
                self.client = Some(client);
                self.load_token();
            }
            Ok(_) => self.fail(
                "Your Google project's secret isn't saved on this computer any more. Enter the \
                 client ID and the secret again."
                    .to_owned(),
            ),
            Err(err) => self.fail(format!(
                "Could not read your Google project's secret. {err}"
            )),
        }
    }

    fn load_token(&mut self) {
        let (Some(client), Some(account)) = (&self.client, self.file.account.clone()) else {
            return;
        };
        match self.saved_token() {
            Ok(Some(refresh_token)) => {
                let youtube = YouTube::new(
                    &self.endpoints,
                    client.clone(),
                    refresh_token,
                    self.quota.clone(),
                );
                self.check(youtube.clone());
                self.signed_in = Some(SignedIn {
                    youtube,
                    channel: account.into(),
                });
            }
            Ok(None) => {
                self.file.account = None;
                self.fail(
                    "Your YouTube sign-in isn't saved on this computer any more. Sign in again."
                        .to_owned(),
                );
            }
            Err(err) => self.fail(format!("Could not read your YouTube sign-in. {err}")),
        }
    }

    /// The refresh token in the keychain.
    fn saved_token(&self) -> Result<Option<Secret>, StoreError> {
        match (&self.file.client_id, &self.file.account) {
            (Some(client_id), Some(account)) => {
                self.store.load(&token_entry(client_id, &account.id))
            }
            _ => Ok(None),
        }
    }

    /// Saves a secret in the keychain.
    fn keep<T: Serialize>(&mut self, entry: &str, secret: &T) -> Result<(), StoreError> {
        self.store.save(entry, secret)?;
        self.file
            .leftovers
            .retain(|e| !e.eq_ignore_ascii_case(entry));
        Ok(())
    }

    /// Deletes a secret from the keychain, at the next start if it can't be
    /// done now.
    fn forget(&mut self, entry: String) {
        if let Err(err) = self.store.forget(&entry) {
            self.fail(format!(
                "Could not delete a saved secret from this computer. Rusterino tries again when \
                 it starts next. {err}"
            ));
            self.file.leftovers.push(entry);
        }
    }

    pub fn state(&self) -> State {
        if self.client.is_none() {
            State::NotSetUp
        } else if self.waiting.is_some() {
            State::SigningIn
        } else if self.signed_in.is_some() {
            State::Ready
        } else if self.unconfirmed.is_some() {
            State::Unconfirmed
        } else {
            State::SignedOut
        }
    }

    /// What an input box says while messages can't be sent; `None` when they
    /// can.
    pub fn read_only_hint(&self) -> Option<&'static str> {
        if self.active().is_some() {
            None
        } else if self.client.is_none() {
            Some("Read-only. Set up YouTube in Settings > YouTube to chat and moderate")
        } else if self.is_finishing() {
            Some("Read-only until your YouTube sign-in is done")
        } else {
            Some("Read-only. Sign in in Settings > YouTube to chat and moderate")
        }
    }

    /// Whom to act as. After "Switch channel" that's the one from before
    /// while the user is in the browser, and nobody from when the browser is
    /// done until YouTube says who it is now.
    fn active(&self) -> Option<&SignedIn> {
        self.signed_in.as_ref().filter(|_| !self.is_finishing())
    }

    /// The API as the signed-in user.
    pub fn youtube(&self) -> Option<&YouTube> {
        self.active().map(|s| &s.youtube)
    }

    /// Who the user is on YouTube.
    pub fn channel(&self) -> Option<&Channel> {
        self.active().map(|s| &s.channel)
    }

    /// Whether the browser is done with the sign-in that is going on.
    pub fn is_finishing(&self) -> bool {
        self.waiting.as_ref().is_some_and(|w| w.allowed)
    }

    /// Whether the user has been through the whole setup with this client.
    pub fn works(&self) -> bool {
        self.file.works
    }

    pub fn client_id(&self) -> Option<&str> {
        self.client.as_ref().map(|c| c.client_id.as_str())
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Google's sign-in page while waiting for the browser, to open by hand
    /// in another one.
    pub fn sign_in_url(&self) -> Option<&str> {
        self.waiting.as_ref()?.url.as_deref()
    }

    /// Saves the user's Google project. Another client than before signs the
    /// user out of the old one; a new secret for the same one doesn't.
    pub fn set_client(&mut self, client: OAuthClient) -> Result<(), String> {
        self.keep(&client_entry(&client.client_id), &client)
            .map_err(|err| format!("Could not save it. {err}"))?;
        // Windows makes no difference between capitals and small letters in
        // the names of entries.
        let saved = self.file.client_id.as_deref();
        let same = saved.is_some_and(|id| id.eq_ignore_ascii_case(&client.client_id));
        if same {
            self.cancel();
            self.notice = None;
        } else {
            self.remove_client();
        }
        let project = client.project().to_owned();
        if self.file.project != project {
            self.file.project = project;
            self.file.quota = Quota::default();
            *self.lock_quota() = Quota::default();
        }
        self.file.client_id = Some(client.client_id.clone());
        self.client = Some(client.clone());
        let current = self.signed_in.as_mut().map(|s| &mut s.youtube);
        if let Some(youtube) = current.or(self.unconfirmed.as_mut()) {
            *youtube = youtube.with_client(client);
            let youtube = youtube.clone();
            self.check(youtube);
        } else {
            self.load_token();
        }
        self.save_file();
        Ok(())
    }

    /// Signs out and forgets the user's Google project.
    pub fn remove_client(&mut self) {
        self.sign_out();
        self.client = None;
        self.file.works = false;
        if let Some(id) = self.file.client_id.take() {
            self.forget(client_entry(&id));
        }
        self.save_file();
    }

    /// Opens Google's sign-in page in the browser and waits for it.
    pub fn sign_in(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.cancel();
        self.unconfirmed = None;
        self.notice = None;
        let (endpoints, quota) = (self.endpoints.clone(), self.quota.clone());
        let (send, open) = (self.sender(), self.open.clone());
        let (runtime, mut revoking) = (self.runtime.clone(), self.revoking.subscribe());
        let task = self.runtime.spawn(async move {
            let allowed = async {
                // Reaching Google later, a sign-out would end this one too.
                let _ = revoking.wait_for(|n| *n == 0).await;
                let sign_in = SignIn::start(&endpoints, &client).await?;
                let url = sign_in.url().to_owned();
                send(Update::Browser(url.clone()));
                // Starting a browser can take a while.
                tokio::task::spawn_blocking(move || open(&url));
                sign_in.wait().await
            }
            .await;
            let allowed = match allowed {
                Ok(allowed) => allowed,
                Err(err) => return send(Update::SignedIn(Err(err.into()))),
            };
            send(Update::Allowed);
            // Canceling doesn't stop this part: Google has let the user in,
            // so `poll` has to see what comes of it.
            runtime.spawn(async move {
                let result = match allowed.tokens().await {
                    Ok(tokens) => {
                        let youtube = YouTube::from_tokens(&endpoints, client, tokens, quota);
                        let channel = youtube.my_channel().await;
                        Ok((youtube, channel))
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

    /// Asks YouTube again who the user is, after it didn't say.
    pub fn check_again(&mut self) {
        self.notice = None;
        if let Some(youtube) = self.unconfirmed.clone() {
            self.check(youtube);
        }
    }

    fn check(&self, youtube: YouTube) {
        let send = self.sender();
        self.runtime.spawn(async move {
            let channel = youtube.my_channel().await;
            send(Update::Checked(youtube, channel));
        });
    }

    /// Signs out here and, in the background, at Google.
    pub fn sign_out(&mut self) {
        self.cancel();
        self.notice = None;
        let current = self.signed_in.take().map(|s| s.youtube);
        let token = match current.or(self.unconfirmed.take()) {
            Some(youtube) => Ok(Some(youtube.refresh_token().clone())),
            // Saved, but not in use: Google doesn't take the client.
            None => self.saved_token(),
        };
        match token {
            Ok(Some(token)) => self.revoke(token),
            Ok(None) => {}
            Err(err) => self.not_revoked(&err),
        }
        self.forget_account();
        self.save_file();
    }

    /// Ends a sign-in at Google, in the background. As that ends all of them
    /// in the user's project, don't when there is another one in use. A
    /// token that isn't revoked is no use to anyone once it's deleted here.
    fn revoke(&self, token: Secret) {
        let (send, endpoints) = (self.sender(), self.endpoints.clone());
        let revoking = self.revoking.clone();
        revoking.send_modify(|n| *n += 1);
        self.runtime.spawn(async move {
            let result = revoke(&endpoints, &token).await;
            revoking.send_modify(|n| *n -= 1);
            if let Err(err) = result {
                send(Update::NotRevoked(err));
            }
        });
    }

    fn not_revoked(&mut self, err: &dyn std::fmt::Display) {
        self.fail(format!(
            "Rusterino forgot your sign-in but couldn't tell Google. To end it there too, delete \
             your project's access in \
             <a href=\"https://myaccount.google.com/connections\">your Google Account</a>. {err}"
        ));
    }

    /// Deletes the saved sign-in, here only.
    fn forget_account(&mut self) {
        if let (Some(client_id), Some(account)) = (&self.file.client_id, self.file.account.take()) {
            self.forget(token_entry(client_id, &account.id));
        }
    }

    /// A call of `youtube`, from [`Self::youtube`], failed. When Google says
    /// that the sign-in or the project ended, that ends here too, unless the
    /// user signed in anew since.
    pub fn on_error(&mut self, youtube: &YouTube, error: &Error) {
        let current = self.signed_in.as_ref().map(|s| &s.youtube);
        if !current.is_some_and(|current| current.is_same(youtube)) {
            return;
        }
        match error.kind {
            ErrorKind::SignedOut => {
                self.signed_in = None;
                if let Ok(Some(saved)) = self.saved_token()
                    && saved != *youtube.refresh_token()
                {
                    // Another copy of the app has signed in anew.
                    self.load_token();
                    return;
                }
                self.forget_account();
                self.fail(error.message.clone());
                self.save_file();
            }
            // The token stays saved: it works again with the right secret.
            ErrorKind::BadClient => {
                self.signed_in = None;
                self.fail(error.message.clone());
            }
            _ => {}
        }
    }

    /// Applies what arrived in the background and saves the quota. Call once
    /// per frame.
    pub fn poll(&mut self) {
        while let Ok((round, update)) = self.updates.1.try_recv() {
            match update {
                Update::Checked(youtube, channel) => self.checked(&youtube, channel),
                Update::NotRevoked(err) => self.not_revoked(&err),
                Update::SignedIn(Ok((youtube, _))) if round != self.round => {
                    // Canceled after the browser was done.
                    let idle = matches!(self.state(), State::NotSetUp | State::SignedOut);
                    if idle && self.file.account.is_none() {
                        self.revoke(youtube.refresh_token().clone());
                    }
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
                Update::SignedIn(Ok((youtube, channel))) => {
                    self.waiting = None;
                    // The one from before, if there was one, is replaced.
                    self.signed_in = None;
                    self.unconfirmed = Some(youtube);
                    self.confirm(channel);
                }
            }
        }
        let quota = {
            let mut running = self.lock_quota();
            running.drop_future(Utc::now());
            running.clone()
        };
        if quota != self.file.quota {
            self.file.quota = quota;
            self.save_file();
        }
        if Instant::now() >= self.next_look {
            self.next_look = Instant::now() + LOOK_AGAIN;
            self.look_at_file();
        }
    }

    /// Takes over what another running copy of the app has used of the
    /// quota since.
    fn look_at_file(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        let changed = std::fs::metadata(path).and_then(|file| file.modified());
        let changed = changed.ok();
        if changed == std::mem::replace(&mut self.seen, changed) {
            return;
        }
        let Some(theirs) = read_file(path) else {
            return;
        };
        let now = Utc::now();
        // What isn't saved yet comes together when it is. A lower count is
        // of someone who started over: this one goes on.
        if theirs.project != self.file.project
            || self.file.quota != self.saved.quota
            || theirs.quota.used(now) < self.file.quota.used(now)
        {
            return;
        }
        let mut running = self.lock_quota();
        // Calls may have ended since it was saved.
        *running = running.merged(&self.file.quota, &theirs.quota, now);
        drop(running);
        self.file.quota = theirs.quota.clone();
        self.saved.quota = theirs.quota;
    }

    /// YouTube said who the user is with `youtube`, or didn't.
    fn checked(&mut self, youtube: &YouTube, channel: Result<Channel, Error>) {
        if self
            .unconfirmed
            .as_ref()
            .is_some_and(|u| u.is_same(youtube))
        {
            self.confirm(channel);
            return;
        }
        let Some(signed_in) = &mut self.signed_in else {
            return;
        };
        if !signed_in.youtube.is_same(youtube) {
            return;
        }
        match channel {
            Ok(channel) if signed_in.channel.id == channel.id => {
                self.file.account = Some((&channel).into());
                signed_in.channel = channel;
            }
            Ok(channel) => {
                // Never act as someone else than the page says.
                self.signed_in = None;
                self.forget_account();
                self.fail(format!(
                    "Your sign-in is for another channel now ({}). Sign in again.",
                    plain(&channel.title)
                ));
            }
            // Without internet, say, the sign-in may be fine all the same.
            Err(err) => self.on_error(youtube, &err),
        }
        self.save_file();
    }

    /// YouTube said who the user is after a sign-in, or didn't.
    fn confirm(&mut self, channel: Result<Channel, Error>) {
        let channel = match channel {
            Ok(channel) => channel,
            Err(err) => {
                // Not back to the one from before at the next start either:
                // the user may have picked another one.
                self.forget_account();
                if err.kind == ErrorKind::SignedOut {
                    self.unconfirmed = None;
                }
                self.fail(err.message);
                self.save_file();
                return;
            }
        };
        let (Some(youtube), Some(client_id)) =
            (self.unconfirmed.take(), self.file.client_id.clone())
        else {
            return;
        };
        self.file.works = true;
        // The token of another channel from before isn't needed any more. It
        // isn't revoked, as that could end the new sign-in too: channels can
        // belong to the same Google account.
        self.forget_account();
        match self.keep(
            &token_entry(&client_id, &channel.id),
            youtube.refresh_token(),
        ) {
            Ok(()) => self.file.account = Some((&channel).into()),
            Err(err) => self.fail(format!(
                "You're signed in until Rusterino closes: the sign-in could not be saved. {err}"
            )),
        }
        self.signed_in = Some(SignedIn { youtube, channel });
        self.save_file();
    }

    /// The units used today, and how many timeouts or bans `limit` still has
    /// room for.
    pub fn quota(&self, now: DateTime<Utc>, limit: u32) -> QuotaLeft {
        let quota = self.lock_quota();
        let refused = quota.is_refused(now);
        QuotaLeft {
            used: if refused {
                limit.saturating_sub(quota.left(now, limit))
            } else {
                quota.used(now)
            },
            refused,
            bans: quota.calls_left(now, limit, Call::Ban),
            resets: resets_at(now),
        }
    }

    fn lock_quota(&self) -> std::sync::MutexGuard<'_, Quota> {
        self.quota.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fail(&mut self, text: String) {
        self.notice = Some(Notice {
            text,
            is_error: true,
        });
    }

    /// Sends updates of the current round and wakes the UI.
    fn sender(&self) -> impl Fn(Update) + Send + use<> {
        let (tx, repaint, round) = (self.updates.0.clone(), self.repaint.clone(), self.round);
        move |update| {
            let _ = tx.send((round, update));
            repaint.request_repaint();
        }
    }

    fn save_file(&mut self) {
        if self.file == self.saved {
            return;
        }
        let Some(path) = &self.path else {
            return;
        };
        let (mine, before, now) = (&self.file, &self.saved, Utc::now());
        let counted = if before.project == mine.project {
            before.quota.clone()
        } else {
            Quota::default()
        };
        let file = match read_file(path) {
            // Another window may have saved something since. Only what
            // changed in this one goes over it.
            Some(theirs) => {
                fn newer<T: PartialEq + Clone>(theirs: T, mine: &T, before: &T) -> T {
                    if mine == before { theirs } else { mine.clone() }
                }
                File {
                    client_id: newer(theirs.client_id, &mine.client_id, &before.client_id),
                    account: newer(theirs.account, &mine.account, &before.account),
                    works: newer(theirs.works, &mine.works, &before.works),
                    leftovers: newer(theirs.leftovers, &mine.leftovers, &before.leftovers),
                    // Both windows use up the same project's quota.
                    quota: if theirs.project == mine.project {
                        mine.quota.merged(&counted, &theirs.quota, now)
                    } else if mine.project == before.project {
                        theirs.quota
                    } else {
                        mine.quota.clone()
                    },
                    project: newer(theirs.project, &mine.project, &before.project),
                }
            }
            None => mine.clone(),
        };
        let written = serde_json::to_string_pretty(&file)
            .map_err(std::io::Error::other)
            .and_then(|json| files::replace(path, &json));
        match written {
            Ok(()) => {
                if file.project == self.file.project {
                    let mut running = self.lock_quota();
                    // Calls may have ended since `mine` was taken from it.
                    *running = running.merged(&self.file.quota, &file.quota, now);
                    drop(running);
                    self.file.quota = file.quota;
                }
                self.saved = self.file.clone();
            }
            Err(err) => tracing::warn!("could not save {}: {err}", path.display()),
        }
    }
}

/// What is left of the day's quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaLeft {
    pub used: u32,
    /// Google refused a call because the quota is used up, or not enough was
    /// left for it. Then `used` is the least that must be gone.
    pub refused: bool,
    /// Timeouts and bans still possible.
    pub bans: u32,
    pub resets: DateTime<Utc>,
}

fn read_file(path: &Path) -> Option<File> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text)
        .inspect_err(|err| tracing::warn!("could not read {}: {err}", path.display()))
        .ok()
}

/// Whether [`fake_google`] is used. What came from it must not mix with
/// real data.
pub(crate) fn is_fake() -> bool {
    fake_google().is_some()
}

/// `RUSTERINO_FAKE_GOOGLE=http://127.0.0.1:1234`: a stand-in on this
/// computer, for trying the sign-in without Google. Not in release builds.
fn fake_google() -> Option<Endpoints> {
    if !cfg!(debug_assertions) {
        return None;
    }
    Endpoints::local(&std::env::var("RUSTERINO_FAKE_GOOGLE").ok()?)
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};

    use super::*;
    use crate::settings_pages::youtube::{Action, PageState, Part, parts};
    use crate::youtube_actions::{Chat, YouTubeActions};

    const ONE: &str = "UCaaaaaaaaaaaaaaaaaaaaaa";
    const TWO: &str = "UCbbbbbbbbbbbbbbbbbbbbbb";

    /// How the stand-in for Google behaves, and what it was asked.
    #[derive(Default)]
    struct Google {
        /// The channel that signs in; `None` when the API is switched off.
        channel: Option<&'static str>,
        /// Who signs in gets `refresh-1`, then `refresh-2` and so on.
        tokens: usize,
        /// How many of them don't work any more.
        ended: usize,
        /// The client secret is wrong.
        bad_client: bool,
        /// Sign-outs fail.
        broken: bool,
        /// Doesn't answer who the user is for now.
        slow: bool,
        requests: Vec<String>,
    }

    type Shared = Arc<Mutex<Google>>;

    fn google(channel: Option<&'static str>) -> (Endpoints, Shared) {
        let google = Shared::new(Mutex::new(Google {
            channel,
            ..Google::default()
        }));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let shared = google.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = shared.clone();
                std::thread::spawn(move || serve(stream, &shared));
            }
        });
        (Endpoints::local(&base).unwrap(), google)
    }

    fn serve(mut stream: TcpStream, google: &Shared) {
        let mut data = Vec::new();
        let mut chunk = [0; 4096];
        let request = loop {
            let n = stream.read(&mut chunk).unwrap();
            data.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&data).into_owned();
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let length = head
                .to_lowercase()
                .split_once("content-length: ")
                .map_or(0, |(_, rest)| rest.lines().next().unwrap().parse().unwrap());
            if n == 0 || body.len() >= length {
                break text;
            }
        };
        google.lock().unwrap().requests.push(request.clone());
        let path = request.split(' ').nth(1).unwrap();
        if path.starts_with("/youtube") {
            while google.lock().unwrap().slow {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let mut google = google.lock().unwrap();
        let (status, body) = if path == "/token" {
            let refreshes = request.split_once("refresh_token=refresh-");
            let n = refreshes.map(|(_, n)| n.split('&').next().unwrap().parse::<usize>().unwrap());
            if google.bad_client {
                (401, r#"{"error":"invalid_client"}"#.to_owned())
            } else if n.is_some_and(|n| n <= google.ended) {
                (400, r#"{"error":"invalid_grant"}"#.to_owned())
            } else {
                google.tokens += usize::from(n.is_none());
                let token = google.tokens;
                (
                    200,
                    format!(
                        r#"{{"access_token":"a","refresh_token":"refresh-{token}","expires_in":3599}}"#
                    ),
                )
            }
        } else if path == "/revoke" {
            (if google.broken { 503 } else { 200 }, "{}".to_owned())
        } else if let Some(id) = google.channel {
            (
                200,
                format!(r#"{{"items":[{{"id":"{id}","snippet":{{"title":"Me"}}}}]}}"#),
            )
        } else {
            (
                403,
                r#"{"error":{"errors":[{"reason":"accessNotConfigured"}]}}"#.to_owned(),
            )
        };
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
    }

    /// Lets the user in at once and comes back, like a browser.
    fn browser(url: &str) {
        let param = |name: &str| {
            let (_, rest) = url.split_once(&format!("{name}=")).unwrap();
            rest.split('&').next().unwrap().to_owned()
        };
        let back = param("redirect_uri")
            .replace("%3A", ":")
            .replace("%2F", "/");
        let (host, path) = back
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        let mut stream = TcpStream::connect(host).unwrap();
        let state = param("state");
        write!(
            stream,
            "GET /{path}?state={state}&code=c HTTP/1.1\r\nHost: {host}\r\n\r\n"
        )
        .unwrap();
        let _ = stream.read_to_string(&mut String::new());
    }

    struct App {
        runtime: tokio::runtime::Runtime,
        endpoints: Endpoints,
        google: Shared,
        store: SecretStore,
        dir: PathBuf,
    }

    impl App {
        fn new(name: &str, channel: Option<&'static str>) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("rusterino-youtube-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let (endpoints, google) = google(channel);
            Self {
                runtime: tokio::runtime::Runtime::new().unwrap(),
                endpoints,
                google,
                store: SecretStore::in_memory(),
                dir,
            }
        }

        /// A start of the app, with its settings in `copy`.
        fn start(&self, copy: &str) -> YouTubeAccount {
            self.start_with(copy, Arc::new(browser))
        }

        fn start_with(&self, copy: &str, open: Arc<dyn Fn(&str) + Send + Sync>) -> YouTubeAccount {
            self.start_on(self.runtime.handle(), copy, open)
        }

        /// What was used today as `a.json` has it, before a start asks
        /// Google for the channel, which counts too.
        fn used_at_start(&self) -> u32 {
            let nothing_runs = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let account = self.start_on(nothing_runs.handle(), "a.json", Arc::new(browser));
            account.quota(Utc::now(), 10_000).used
        }

        fn start_on(
            &self,
            runtime: &Handle,
            copy: &str,
            open: Arc<dyn Fn(&str) + Send + Sync>,
        ) -> YouTubeAccount {
            YouTubeAccount::with(
                runtime.clone(),
                Repaint::none(),
                Some(self.dir.join(copy)),
                self.endpoints.clone(),
                self.store.clone(),
                open,
            )
        }

        fn google(&self) -> std::sync::MutexGuard<'_, Google> {
            self.google.lock().unwrap()
        }

        /// The refresh tokens that Google was told to end.
        fn revoked(&self) -> Vec<String> {
            self.google()
                .requests
                .iter()
                .filter(|r| r.starts_with("POST /revoke "))
                .map(|r| r.split_once("token=").unwrap().1.to_owned())
                .collect()
        }

        fn token(&self, client_id: &str, channel_id: &str) -> Option<String> {
            let client = client(client_id, "s");
            let entry = token_entry(&client.client_id, channel_id);
            let token = self.store.load::<Secret>(&entry).unwrap()?;
            Some(token.expose().to_owned())
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn client(id: &str, secret: &str) -> OAuthClient {
        OAuthClient::new(&format!("{id}.apps.googleusercontent.com"), secret).unwrap()
    }

    #[track_caller]
    fn wait(account: &mut YouTubeAccount, done: impl Fn(&YouTubeAccount) -> bool) {
        let give_up = Instant::now() + Duration::from_secs(10);
        while !done(account) {
            assert!(Instant::now() < give_up, "{:?}", account.state());
            std::thread::sleep(Duration::from_millis(5));
            account.poll();
        }
    }

    fn sign_in(account: &mut YouTubeAccount) {
        account.sign_in();
        assert_eq!(account.state(), State::SigningIn);
        wait(account, |a| a.state() != State::SigningIn);
    }

    fn notice(account: &YouTubeAccount) -> &str {
        account.notice().map_or("", |n| &n.text)
    }

    /// What the settings page shows, as text.
    fn page(account: &YouTubeAccount, page: &PageState) -> String {
        let settings = chatterino_settings::Settings::in_memory();
        parts(account, &settings, page, Utc::now())
            .iter()
            .map(|part| match part {
                Part::Buttons(buttons) => buttons.iter().map(|b| b.label).collect(),
                part => format!("{part:?}\n"),
            })
            .collect()
    }

    #[test]
    fn signs_in_stays_signed_in_and_signs_out() {
        let app = App::new("flow", Some(ONE));
        let mut account = app.start("a.json");
        assert_eq!(account.state(), State::NotSetUp);
        assert!(account.read_only_hint().unwrap().contains("Set up"));
        account.sign_in();
        assert_eq!(account.state(), State::NotSetUp);

        account.set_client(client("1-a", "GOCSPX-s")).unwrap();
        assert_eq!(account.state(), State::SignedOut);
        sign_in(&mut account);
        assert_eq!(account.state(), State::Ready);
        assert_eq!(account.channel().unwrap().id, ONE);
        assert_eq!(account.read_only_hint(), None);
        assert_eq!(account.notice(), None);

        // Nothing secret in the file.
        let file = std::fs::read_to_string(app.dir.join("a.json")).unwrap();
        assert!(file.contains(ONE) && !file.contains("GOCSPX") && !file.contains("refresh-1"));

        // Next start: signed in at once, and counting on.
        let mut account = app.start("a.json");
        assert_eq!(account.state(), State::Ready);
        wait(&mut account, |a| a.quota(Utc::now(), 10_000).used == 2);

        account.sign_out();
        assert_eq!(account.state(), State::SignedOut);
        wait(&mut account, |_| app.revoked() == ["refresh-1"]);
        assert_eq!(app.token("1-a", ONE), None);
        let next = app.start("a.json");
        assert_eq!(next.state(), State::SignedOut);
        assert_eq!(next.notice(), None);

        account.remove_client();
        let next = app.start("a.json");
        assert_eq!(next.state(), State::NotSetUp);
        assert_eq!(next.notice(), None);
    }

    #[test]
    fn nobody_acts_before_the_channel_is_known() {
        let app = App::new("unconfirmed", None);
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        assert_eq!(account.state(), State::Unconfirmed);
        assert!(account.youtube().is_none() && account.read_only_hint().is_some());
        assert!(account.notice().unwrap().text.contains("isn't switched on"));
        assert_eq!(app.start("a.json").state(), State::SignedOut);

        app.google().channel = Some(ONE);
        account.check_again();
        wait(&mut account, |a| a.state() == State::Ready);
        assert_eq!(account.notice(), None);
        assert_eq!(app.start("a.json").state(), State::Ready);
    }

    #[test]
    fn a_canceled_sign_in_changes_nothing() {
        let app = App::new("cancel", Some(ONE));
        let mut account = app.start_with("a.json", Arc::new(|_| {}));
        account.set_client(client("1-a", "s")).unwrap();
        account.sign_in();
        wait(&mut account, |a| a.sign_in_url().is_some());
        let url = account.sign_in_url().unwrap().to_owned();
        account.cancel();
        assert_eq!(account.state(), State::SignedOut);
        assert_eq!(account.sign_in_url(), None);
        std::thread::sleep(Duration::from_millis(50));
        // The listener is gone.
        let port = url.split("127.0.0.1%3A").nth(1).unwrap();
        let port: u16 = port.split('%').next().unwrap().parse().unwrap();
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn the_guide_stays_until_the_setup_is_done() {
        let app = App::new("guide", Some(ONE));
        let mut account = app.start("a.json");
        let mut state = PageState::default();
        assert!(page(&account, &state).contains("Step(6"));
        let file = app.dir.join("client.json");
        std::fs::write(
            &file,
            r#"{"installed":{"client_id":"1-a.apps.googleusercontent.com","client_secret":"s"}}"#,
        )
        .unwrap();
        assert!(state.load_file(&mut account, &file));
        let now = page(&account, &state);
        assert!(now.contains("Step(6") && now.contains("personal use only"));
        assert!(now.contains("You can delete the file"));
        app.google().slow = true;
        state.run(&mut account, Action::SignIn);
        wait(&mut account, YouTubeAccount::is_finishing);
        assert!(page(&account, &state).contains("Step(6"));
        app.google().slow = false;
        wait(&mut account, |a| a.state() == State::Ready);
        assert!(!page(&account, &state).contains("Step("));
        // Switching channel shows who is still signed in, and the help for
        // Google's own error page.
        app.google().slow = true;
        state.run(&mut account, Action::SignIn);
        let now = page(&account, &state);
        assert!(now.contains("Channel {") && now.contains("personal use only"));
        assert!(!now.contains("Step("));
        app.google().slow = false;
    }

    #[test]
    fn canceling_after_the_browser_is_done_signs_out_at_google() {
        let app = App::new("late", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        app.google().slow = true;
        account.sign_in();
        wait(&mut account, |a| {
            a.is_finishing() && app.google().tokens == 1
        });
        account.cancel();
        assert_eq!(account.state(), State::SignedOut);
        app.google().slow = false;
        wait(&mut account, |_| app.revoked() == ["refresh-1"]);
        assert_eq!(account.state(), State::SignedOut);
    }

    #[test]
    fn a_switch_never_goes_back_by_itself() {
        let app = App::new("switch", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        let one = account.youtube().unwrap().clone();

        // Still the old one while the user is in the browser, and nobody
        // from then on.
        app.google().slow = true;
        account.sign_in();
        assert_eq!(account.channel().unwrap().id, ONE);
        wait(&mut account, YouTubeAccount::is_finishing);
        assert!(account.youtube().is_none() && account.channel().is_none());
        assert!(account.read_only_hint().is_some());

        app.google().channel = None;
        app.google().slow = false;
        wait(&mut account, |a| a.state() == State::Unconfirmed);
        assert_eq!(app.token("1-a", ONE), None);
        assert_eq!(app.start("a.json").state(), State::SignedOut);

        // A late answer about the old sign-in says nothing about the new.
        let channel = Channel {
            id: ONE.to_owned(),
            title: String::new(),
            handle: None,
            picture: None,
        };
        let late = Update::Checked(one, Ok(channel));
        account.updates.0.send((account.round, late)).unwrap();
        account.poll();
        assert_eq!(account.state(), State::Unconfirmed);

        app.google().channel = Some(TWO);
        account.check_again();
        wait(&mut account, |a| a.state() == State::Ready);
        assert_eq!(account.channel().unwrap().id, TWO);
        assert_eq!(app.token("1-a", TWO).unwrap(), "refresh-2");
        assert_eq!(app.start("a.json").channel().unwrap().id, TWO);
        // That could have ended the new one too.
        assert!(app.revoked().is_empty());
    }

    #[test]
    fn says_when_google_could_not_be_told() {
        let app = App::new("untold", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        app.google().broken = true;
        account.sign_out();
        // Also when the user goes on right away.
        account.sign_in();
        wait(&mut account, |a| a.state() == State::Ready);
        assert!(notice(&account).contains("couldn't tell Google"));
        account.remove_client();
        assert_eq!(account.notice(), None);
        wait(&mut account, |a| a.notice().is_some());
        assert_eq!(account.state(), State::NotSetUp);
        let page = page(&account, &PageState::default());
        assert!(page.contains("couldn't tell Google"), "{page}");
        assert_eq!(app.revoked(), ["refresh-1", "refresh-2"]);
        assert_eq!(app.token("1-a", ONE), None);
    }

    #[test]
    fn a_sign_in_out_of_use_is_revoked_too() {
        let app = App::new("unused", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        app.google().bad_client = true;
        let mut account = app.start("a.json");
        wait(&mut account, |a| a.state() == State::SignedOut);
        assert!(notice(&account).contains("client ID and secret"));
        assert_eq!(app.token("1-a", ONE).unwrap(), "refresh-1");
        account.remove_client();
        wait(&mut account, |_| app.revoked() == ["refresh-1"]);
        assert_eq!(app.token("1-a", ONE), None);
    }

    #[test]
    fn deletes_later_what_it_could_not_delete() {
        let app = App::new("leftovers", Some(ONE));
        app.store.save("old", &Secret::new("s")).unwrap();
        let file = r#"{"leftovers":["old"]}"#;
        std::fs::write(app.dir.join("a.json"), file).unwrap();
        let account = app.start("a.json");
        assert!(app.store.load::<Secret>("old").unwrap().is_none());
        assert!(account.file.leftovers.is_empty());
        assert_eq!(read_file(&app.dir.join("a.json")), Some(File::default()));
    }

    #[test]
    fn says_when_something_saved_is_gone() {
        let app = App::new("gone", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        let client_id = client("1-a", "s").client_id;
        app.store.forget(&token_entry(&client_id, ONE)).unwrap();
        let next = app.start("a.json");
        assert_eq!(next.state(), State::SignedOut);
        assert!(notice(&next).contains("sign-in isn't saved"));
        app.store.forget(&client_entry(&client_id)).unwrap();
        let next = app.start("a.json");
        assert_eq!(next.state(), State::NotSetUp);
        assert!(notice(&next).contains("secret isn't saved"));
    }

    #[test]
    fn another_project_signs_out_and_a_new_secret_does_not() {
        let app = App::new("client", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        wait(&mut account, |a| a.quota(Utc::now(), 10_000).used == 1);

        // Windows' keychain takes both names for the same.
        account.set_client(client("1-A", "new")).unwrap();
        account.set_client(client("1-a", "new")).unwrap();
        assert_eq!(account.state(), State::Ready);
        wait(&mut account, |a| a.quota(Utc::now(), 10_000).used == 3);
        // Another client in the same project shares its quota.
        account.set_client(client("1-b", "s")).unwrap();
        assert_eq!(account.state(), State::SignedOut);
        assert_eq!(account.quota(Utc::now(), 10_000).used, 3);
        account.set_client(client("2-c", "s")).unwrap();
        assert_eq!(account.quota(Utc::now(), 10_000).used, 0);
        for (old, there) in [("1-a", false), ("1-b", false), ("2-c", true)] {
            let entry = client_entry(&client(old, "s").client_id);
            let saved = app.store.load::<OAuthClient>(&entry).unwrap();
            assert_eq!(saved.is_some(), there, "{old}");
        }
    }

    #[test]
    fn a_new_secret_keeps_a_sign_in_that_is_not_saved() {
        let app = App::new("secret", None);
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        assert_eq!(account.state(), State::Unconfirmed);
        app.google().channel = Some(ONE);
        account.set_client(client("1-a", "new")).unwrap();
        assert_eq!(account.state(), State::Unconfirmed);
        wait(&mut account, |a| a.state() == State::Ready);
        assert_eq!(app.token("1-a", ONE).unwrap(), "refresh-1");
        let asked = app.google().requests.last().cloned().unwrap();
        assert!(asked.starts_with("GET /youtube"));
        assert!(
            app.google().requests.iter().any(|r| {
                r.contains("client_secret=new") && r.contains("refresh_token=refresh-1")
            })
        );
    }

    #[test]
    fn an_ended_sign_in_is_forgotten() {
        let app = App::new("ended", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        app.google().ended = 1;
        let mut account = app.start("a.json");
        assert_eq!(account.state(), State::Ready);
        wait(&mut account, |a| a.state() == State::SignedOut);
        assert!(account.notice().unwrap().is_error);
        assert_eq!(app.start("a.json").state(), State::SignedOut);
    }

    #[test]
    fn an_old_sign_in_cannot_end_a_new_one() {
        let app = App::new("stale", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        let old = account.youtube().unwrap().clone();
        sign_in(&mut account);
        let ended = Error::new(ErrorKind::SignedOut, "ended");
        account.on_error(&old, &ended);
        assert_eq!(account.state(), State::Ready);
        let new = account.youtube().unwrap().clone();
        account.on_error(&new, &ended);
        assert_eq!(account.state(), State::SignedOut);
        assert_eq!(account.notice().unwrap().text, "ended");
    }

    #[test]
    fn never_acts_as_another_channel_than_it_shows() {
        let app = App::new("other", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        app.google().channel = Some(TWO);
        let mut account = app.start("a.json");
        assert_eq!(account.channel().unwrap().id, ONE);
        wait(&mut account, |a| a.state() == State::SignedOut);
        assert!(account.notice().unwrap().text.contains("another channel"));
        assert_eq!(app.start("a.json").state(), State::SignedOut);
    }

    /// The installed app and a portable one share Windows' keychain.
    #[test]
    fn copies_of_the_app_keep_their_own_accounts() {
        let app = App::new("copies", Some(ONE));
        let mut a = app.start("a.json");
        a.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut a);
        app.google().channel = Some(TWO);
        let mut b = app.start("b.json");
        assert_eq!(b.state(), State::NotSetUp);
        b.set_client(client("2-b", "s")).unwrap();
        sign_in(&mut b);
        assert_eq!(app.start("a.json").channel().unwrap().id, ONE);
        assert_eq!(app.start("b.json").channel().unwrap().id, TWO);
        b.remove_client();
        assert_eq!(app.start("a.json").state(), State::Ready);
    }

    #[test]
    fn copies_with_the_same_account_share_the_sign_in() {
        let app = App::new("shared", Some(ONE));
        let mut a = app.start("a.json");
        a.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut a);
        std::fs::copy(app.dir.join("a.json"), app.dir.join("b.json")).unwrap();
        let mut b = app.start("b.json");
        wait(&mut b, |b| b.quota(Utc::now(), 10_000).used == 2);
        // A signs in anew, and B finds out that the old one has ended.
        sign_in(&mut a);
        app.google().ended = 1;
        let old = b.youtube().unwrap().clone();
        b.on_error(&old, &Error::new(ErrorKind::SignedOut, "ended"));
        assert_eq!(b.state(), State::Ready);
        assert_eq!(b.youtube().unwrap().refresh_token().expose(), "refresh-2");
        assert_eq!(app.start("a.json").state(), State::Ready);
    }

    /// The app can be started twice.
    #[test]
    fn windows_do_not_undo_each_others_changes() {
        let app = App::new("windows", Some(ONE));
        let mut a = app.start("a.json");
        a.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut a);
        let mut b = app.start("a.json");
        wait(&mut b, |b| b.quota(Utc::now(), 10_000).used == 2);
        app.google().channel = Some(TWO);
        sign_in(&mut a);
        b.lock_quota().spend(Utc::now(), Call::Ban);
        b.poll();
        // B's 2 and its ban, and the one unit of A's new sign-in.
        assert_eq!(app.used_at_start(), 203);
        assert_eq!(app.start("a.json").channel().unwrap().id, TWO);
    }

    #[test]
    fn windows_add_up_what_they_use() {
        let app = App::new("quotas", Some(ONE));
        let mut a = app.start("a.json");
        a.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut a);
        let mut b = app.start("a.json");
        wait(&mut b, |b| b.quota(Utc::now(), 10_000).used == 2);
        let used = |account: &YouTubeAccount| account.quota(Utc::now(), 10_000).used;
        for _ in 0..2 {
            a.lock_quota().spend(Utc::now(), Call::Ban);
            a.poll();
            b.lock_quota().spend(Utc::now(), Call::Ban);
            b.poll();
        }
        assert_eq!(used(&b), 802);
        a.lock_quota().spend(Utc::now(), Call::Send);
        a.poll();
        assert_eq!(used(&a), 822);
        assert_eq!(app.used_at_start(), 822);

        // Another project has its own quota.
        a.set_client(client("2-b", "s")).unwrap();
        assert_eq!(used(&a), 0);
        assert_eq!(app.used_at_start(), 0);
        a.lock_quota().spend(Utc::now(), Call::Send);
        a.poll();
        b.lock_quota().spend(Utc::now(), Call::Ban);
        b.poll();
        assert_eq!(used(&a), 20);
        assert_eq!(used(&b), 1002);
        assert_eq!(app.used_at_start(), 20);
    }

    #[test]
    fn a_copy_without_calls_shows_what_the_others_used() {
        let app = App::new("quiet", Some(ONE));
        let mut a = app.start("a.json");
        a.set_client(client("1-a", "s")).unwrap();
        let mut b = app.start("a.json");
        let used = |account: &YouTubeAccount| account.lock_quota().used(Utc::now());
        let look = |account: &mut YouTubeAccount| {
            // Files saved right after each other can have the same time.
            std::thread::sleep(Duration::from_millis(30));
            account.next_look = Instant::now();
            account.poll();
        };
        look(&mut b);
        a.lock_quota().spend(Utc::now(), Call::Ban);
        a.poll();
        b.poll();
        assert_eq!(used(&b), 0, "not at every frame");
        look(&mut b);
        assert_eq!(used(&b), 200);

        // Its own calls count on from there, and none twice.
        b.lock_quota().spend(Utc::now(), Call::Send);
        for _ in 0..2 {
            look(&mut b);
            look(&mut a);
        }
        assert_eq!((used(&a), used(&b)), (220, 220));

        // A file that says less takes nothing away.
        let file = std::fs::read_to_string(app.dir.join("a.json")).unwrap();
        for text in [file.replace("220", "20"), String::new()] {
            std::fs::write(app.dir.join("a.json"), text).unwrap();
            look(&mut a);
            assert_eq!(used(&a), 220);
        }
    }

    #[test]
    fn a_clock_that_was_ahead_does_not_stop_the_count() {
        let app = App::new("ahead", Some(ONE));
        // It is set right by now.
        let start = || {
            let file = r#"{"quota":{"day":"2999-01-01","used":200}}"#;
            std::fs::write(app.dir.join("a.json"), file).unwrap();
            app.start("a.json")
        };
        let used = |account: &YouTubeAccount| account.quota(Utc::now(), 10_000).used;
        let mut account = start();
        account.lock_quota().spend(Utc::now(), Call::Send);
        account.poll();
        assert_eq!(used(&account), 20);
        assert_eq!(app.used_at_start(), 20);

        // Google's refusals count too, also before anything else does.
        let mut account = start();
        account.poll();
        // Late enough on any day for a refusal to be about it.
        let late = resets_at(Utc::now()) - chrono::TimeDelta::minutes(1);
        account.lock_quota().refused(late, Call::Send);
        assert!(account.lock_quota().is_refused(late));
    }

    #[test]
    fn what_ends_while_the_app_closes_counts() {
        let app = App::new("closing", Some(ONE));
        let mut account = app.start("a.json");
        account.set_client(client("1-a", "s")).unwrap();
        sign_in(&mut account);
        assert_eq!(account.quota(Utc::now(), 10_000).used, 1);
        let handle = app.runtime.handle().clone();
        let mut actions = YouTubeActions::load(handle, Repaint::none(), None);
        let chat = Chat {
            key: "yt".to_owned(),
            video_id: "abcdefghijk".to_owned(),
            owner_id: ONE.to_owned(),
            by: ONE.to_owned(),
        };
        app.google().slow = true;
        let youtube = account.youtube().unwrap().clone();
        actions.send(&youtube, &chat, "bye");
        let google = app.google.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            google.lock().unwrap().slow = false;
        });
        crate::session::shut_down_youtube(&mut actions, &mut account);
        let next = app.start("a.json");
        assert_eq!(next.quota(Utc::now(), 10_000).used, 2);
    }
}
