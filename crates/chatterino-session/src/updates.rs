//! The updater (UI-free; both renderers draw its button), ported from `singletons/Updates.cpp`,
//! `widgets/dialogs/UpdateDialog.cpp` and `widgets/buttons/InitUpdateButton.cpp`.
//!
//! Two channels, both on the repository's GitHub releases. Each release
//! carries an `update.json` (written by `.CI/build-rust-installer.ps1`):
//!
//! - stable: the newest `rust-v*` release (`releases/latest`),
//! - beta (the "Receive beta updates" setting): the rolling `nightly`
//!   pre-release, rebuilt on every merge.
//!
//! Builds are compared by commit time, so a newer build on either channel
//! is an update and an older one never is (7TV's "don't treat downgrades as
//! updates"). Like C++, the app checks on start and when the beta setting
//! changes; it also checks again while it stays open (see
//! [`recheck_every`]), since people leave it open for days and beta builds
//! come out several times a day. An update shows the update button in the tab bar; its
//! popup installs it:
//!
//! - an installed copy downloads the installer into `Misc` and hands it to
//!   a small PowerShell script that waits for the app to exit, installs it
//!   and starts the app again,
//! - a portable copy replaces its own files ([`portable`]) and restarts.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::runtime::Handle;

use crate::Repaint;

mod portable;

pub const REPO_URL: &str = "https://github.com/svnday/rusterino";
const STABLE_INFO_URL: &str =
    "https://github.com/svnday/rusterino/releases/latest/download/update.json";
/// The release tag the beta channel follows: `nightly`, or another rolling
/// pre-release a test build was made for (the `gpui-prebeta` workflow sets
/// `RUSTERINO_BETA_TAG=gpui-prebeta`, so those builds update from their own
/// release and never from or to `nightly`).
const BETA_TAG: &str = match option_env!("RUSTERINO_BETA_TAG") {
    Some(tag) => tag,
    None => "nightly",
};

/// In `Misc`: why the last update didn't install, for the next start to show.
/// The app is closed when an installer fails or a new version doesn't start.
const FAILURE_FILE: &str = "update-failed.txt";
/// In `Misc`: every update that failed.
const LOG_FILE: &str = "update-log.txt";

/// Whether this exe comes from the release workflow, which sets
/// `RUSTERINO_RELEASE_BUILD`.
const RELEASE_BUILD: bool = option_env!("RUSTERINO_RELEASE_BUILD").is_some();

fn beta_info_url() -> String {
    format!("{REPO_URL}/releases/download/{BETA_TAG}/update.json")
}
/// Until this time (2026-12-26 01:30 UTC, a week after 0.1.1), the app
/// looks again every hour so testers get fixes quickly; after it,
/// every 6 hours (Julian's call).
const FAST_RECHECK_UNTIL: i64 = 1_798_248_600;

/// How often to look again while the app stays open. One small JSON file
/// from GitHub's CDN, so checking often costs nothing.
fn recheck_every(now_unix: i64) -> Duration {
    if now_unix < FAST_RECHECK_UNTIL {
        Duration::from_secs(60 * 60)
    } else {
        Duration::from_secs(6 * 60 * 60)
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `Updates::Status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    None,
    Searching,
    UpdateAvailable,
    NoUpdateAvailable,
    SearchFailed,
    Downloading,
    DownloadFailed,
    WriteFileFailed,
    RunUpdaterFailed,
}

impl Status {
    /// `Updates::shouldShowUpdateButton`.
    pub fn shows_button(self) -> bool {
        matches!(
            self,
            Self::UpdateAvailable
                | Self::SearchFailed
                | Self::Downloading
                | Self::DownloadFailed
                | Self::WriteFileFailed
                | Self::RunUpdaterFailed
        )
    }

    /// `Updates::isError`.
    pub fn is_error(self) -> bool {
        matches!(
            self,
            Self::SearchFailed
                | Self::DownloadFailed
                | Self::WriteFileFailed
                | Self::RunUpdaterFailed
        )
    }
}

/// A release's `update.json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OnlineVersion {
    /// The Cargo version, e.g. "0.2.0".
    pub version: String,
    /// The full commit hash it was built from.
    pub commit: String,
    /// That commit's time, Unix seconds.
    pub commit_time: i64,
    /// Whether this is the nightly (beta) build.
    #[serde(default)]
    pub nightly: bool,
    /// `updateexe`: the installer.
    pub installer_url: String,
    /// `portable_download`: the portable zip.
    pub portable_url: String,
}

impl OnlineVersion {
    /// What the popup calls it: "0.2.0", or "nightly abc1234 (2026-12-18)".
    pub fn display(&self) -> String {
        if self.nightly {
            let short: String = self.commit.chars().take(7).collect();
            let date = chrono::DateTime::from_timestamp(self.commit_time, 0)
                .map(|d| d.format(" (%Y-%m-%d)").to_string())
                .unwrap_or_default();
            format!("nightly {short}{date}")
        } else {
            self.version.clone()
        }
    }
}

/// The running build.
#[derive(Debug, Clone, Copy)]
pub struct Build {
    pub commit: &'static str,
    pub commit_time: i64,
}

static BUILD: OnceLock<Build> = OnceLock::new();

/// Tells the updater which build is running; the app crate knows it from
/// its build script. Call once at start, before [`init`].
pub fn set_build(build: Build) {
    let _ = BUILD.set(build);
}

/// The running build; without [`set_build`] one that never updates.
pub fn current_build() -> Build {
    BUILD.get().copied().unwrap_or(Build {
        commit: "",
        commit_time: 0,
    })
}

/// Whether `online` is newer than the running build. Builds without git
/// information never update.
pub fn is_update(current: Build, online: &OnlineVersion) -> bool {
    if current.commit.is_empty() || current.commit_time <= 0 {
        return false;
    }
    let same =
        online.commit.starts_with(current.commit) || current.commit.starts_with(&online.commit);
    !same && online.commit_time > current.commit_time
}

/// How this copy was installed, from the `modes` file next to the exe that
/// the release builds ship (`common/Modes.cpp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    /// Installed with the installer: run the new installer.
    Installer { exe: PathBuf },
    /// The portable zip: unpack the new zip over the folder.
    Portable { exe: PathBuf },
    /// Only the exe of the portable zip, without its `modes` file: replace
    /// just that. The other files don't belong in its folder (the desktop,
    /// say), and `modes` would move the settings there.
    ExeOnly { exe: PathBuf },
    /// Opened from inside the zip: Windows unpacked it to a temporary
    /// folder, so an update would be gone the next time.
    InZip,
    /// A build from source (or not Windows): open the release page.
    Manual,
}

impl InstallKind {
    /// Whether the app installs the update itself; otherwise it opens the
    /// download page.
    pub fn installs(&self) -> bool {
        !matches!(self, Self::InZip | Self::Manual)
    }
}

/// Found once: the answer stays the same while the app runs, and the UI asks
/// while drawing.
pub fn install_kind() -> InstallKind {
    static KIND: OnceLock<InstallKind> = OnceLock::new();
    KIND.get_or_init(|| {
        let Ok(exe) = std::env::current_exe() else {
            return InstallKind::Manual;
        };
        if !cfg!(windows) {
            return InstallKind::Manual;
        }
        let modes = std::fs::read_to_string(exe.with_file_name("modes")).ok();
        let temporary = is_inside(&exe, &std::env::temp_dir());
        find_kind(modes.as_deref(), exe, temporary, RELEASE_BUILD)
    })
    .clone()
}

fn find_kind(
    modes: Option<&str>,
    exe: PathBuf,
    temporary: bool,
    release_build: bool,
) -> InstallKind {
    let portable = modes.is_some_and(|m| m.lines().any(|l| l.trim() == "portable"));
    match modes {
        None if !release_build => InstallKind::Manual,
        Some(_) if !portable => InstallKind::Installer { exe },
        _ if temporary => InstallKind::InZip,
        Some(_) => InstallKind::Portable { exe },
        None => InstallKind::ExeOnly { exe },
    }
}

/// Whether `path` is somewhere in `dir`, however the two are spelled
/// (`%TEMP%` often has a short name in it, `C:\Users\RUNNER~1`).
fn is_inside(path: &Path, dir: &Path) -> bool {
    match (path.canonicalize(), dir.canonicalize()) {
        (Ok(path), Ok(dir)) => path.starts_with(dir),
        _ => false,
    }
}

#[derive(Default)]
struct State {
    status: Status,
    online: Option<OnlineVersion>,
    /// The channel of the last check (`None` before the first).
    beta: Option<bool>,
    last_check: Option<Instant>,
    /// The button was dismissed; shown again on the next status change.
    dismissed: bool,
    /// What went wrong, for an error `status`.
    error: Option<String>,
    /// Why the last update didn't install, also the one before this start.
    last_failure: Option<String>,
    /// Set once the updater runs: the app should close.
    quit: bool,
    /// A portable copy replaced its files: start it again after closing.
    replaced: Option<portable::Replaced>,
}

struct Updater {
    runtime: Handle,
    client: reqwest::Client,
    repaint: Repaint,
    misc_dir: Option<PathBuf>,
    state: Mutex<State>,
}

static UPDATER: OnceLock<Arc<Updater>> = OnceLock::new();

/// Starts the updater; without it nothing is checked.
/// `Updates::deleteOldFiles` runs first.
pub fn init(runtime: Handle, client: reqwest::Client, repaint: Repaint, misc_dir: Option<PathBuf>) {
    let mut state = State::default();
    if let Some(dir) = &misc_dir {
        for name in ["Update.exe", "update.zip", "update.ps1"] {
            remove_if_stale(&dir.join(name));
        }
        convert_old_log(&dir.join(LOG_FILE));
        let failure = dir.join(FAILURE_FILE);
        state.last_failure = std::fs::read_to_string(&failure).ok();
        let _ = std::fs::remove_file(&failure);
    }
    if let InstallKind::Portable { exe } | InstallKind::ExeOnly { exe } = install_kind() {
        // The copy that was updated may still be closing.
        runtime.spawn(async move {
            for _ in 0..10 {
                if portable::remove_old(&exe) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        });
    }
    let _ = UPDATER.set(Arc::new(Updater {
        runtime,
        client,
        repaint,
        misc_dir,
        state: Mutex::new(state),
    }));
}

/// Removes a file an update left behind. A recent one may be about to be
/// installed: someone who opens the app again while the update runs must not
/// take its files away (the script deletes them when it is done).
fn remove_if_stale(file: &Path) {
    let age = std::fs::metadata(file)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().unwrap_or_default());
    if age.is_ok_and(|age| age > Duration::from_secs(60 * 60)) {
        let _ = std::fs::remove_file(file);
    }
}

/// Up to 0.4.0, Windows PowerShell wrote the log as UTF-16; what is added now
/// is UTF-8.
fn convert_old_log(log: &Path) {
    let Ok(bytes) = std::fs::read(log) else {
        return;
    };
    if let Some(text) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let units: Vec<u16> = text
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let _ = std::fs::write(log, String::from_utf16_lossy(&units));
    }
}

fn updater() -> Option<&'static Arc<Updater>> {
    UPDATER.get()
}

fn set_status(u: &Updater, status: Status) {
    if let Ok(mut s) = u.state.lock()
        && s.status != status
    {
        s.status = status;
        s.dismissed = false;
        s.error = None;
    }
    u.repaint.request_repaint();
}

/// An update that didn't install: shown in the popup, and kept in the log.
fn fail(u: &Updater, status: Status, error: String) {
    tracing::warn!("{status:?}: {error}");
    if let Some(misc) = &u.misc_dir {
        let line = format!(
            "{} {status:?}: {error}\n",
            chrono::Local::now().to_rfc3339()
        );
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(misc.join(LOG_FILE))
            .and_then(|mut file| file.write_all(line.as_bytes()));
    }
    set_status(u, status);
    if let Ok(mut s) = u.state.lock() {
        // The next check goes back to "available"; it says why too.
        s.last_failure = Some(error.clone());
        s.error = Some(error);
    }
    u.repaint.request_repaint();
}

/// Called every frame: checks on start, when the beta setting changes and
/// every [`recheck_every`].
pub fn tick(beta: bool) {
    let Some(u) = updater() else { return };
    let (due, background) = {
        let Ok(s) = u.state.lock() else { return };
        let busy = matches!(s.status, Status::Searching | Status::Downloading) || s.quit;
        let changed = s.beta != Some(beta);
        let stale = s
            .last_check
            .is_none_or(|t| t.elapsed() >= recheck_every(now_unix()));
        (
            !busy && (changed || stale),
            !changed && s.last_check.is_some(),
        )
    };
    if due {
        check_inner(beta, background);
    }
}

fn info_url(beta: bool) -> String {
    if let Ok(url) = std::env::var("CHATTERINO_UPDATE_INFO_URL")
        && !url.is_empty()
    {
        return url;
    }
    if beta {
        beta_info_url()
    } else {
        STABLE_INFO_URL.to_owned()
    }
}

/// `Updates::checkForUpdates`.
pub fn check(beta: bool) {
    check_inner(beta, false);
}

/// A `background` check is a timed re-check: if it fails or finds no
/// update.json (for a few seconds while a new build is being uploaded),
/// it leaves what the UI shows alone instead of flashing the error icon.
fn check_inner(beta: bool, background: bool) {
    let Some(u) = updater() else { return };
    if current_build().commit_time <= 0 {
        // A build without git information can't tell what is newer.
        return;
    }
    if let Ok(mut s) = u.state.lock() {
        s.beta = Some(beta);
        s.last_check = Some(Instant::now());
    }
    // A recheck while an update is shown keeps the button (and a dismissal)
    // until the answer changes something.
    let previous = snapshot().status;
    if previous != Status::UpdateAvailable && !background {
        set_status(u, Status::Searching);
    }
    let u = Arc::clone(u);
    let url = info_url(beta);
    let runtime = u.runtime.clone();
    runtime.spawn(async move {
        tracing::debug!("checking for updates at {url}");
        let result = async {
            let response = u
                .client
                .get(&url)
                .timeout(Duration::from_secs(60))
                .send()
                .await?;
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                // No release on this channel yet.
                return Ok(None);
            }
            response
                .error_for_status()?
                .json::<OnlineVersion>()
                .await
                .map(Some)
        }
        .await;
        if snapshot().status == Status::Downloading {
            // Someone clicked Install meanwhile: don't offer it again.
            return;
        }
        match result {
            Ok(Some(online)) => {
                let available = is_update(current_build(), &online);
                if let Ok(mut s) = u.state.lock() {
                    // A newer build than the one dismissed shows again.
                    if s.online.as_ref().is_some_and(|o| o.commit != online.commit) {
                        s.dismissed = false;
                    }
                    s.online = Some(online);
                    if !available {
                        // It did install after all.
                        s.last_failure = None;
                    }
                }
                set_status(
                    &u,
                    if available {
                        Status::UpdateAvailable
                    } else {
                        Status::NoUpdateAvailable
                    },
                );
            }
            Ok(None) if background => {
                tracing::info!("no release at {url}; keeping {previous:?}");
            }
            Ok(None) => {
                tracing::info!("no release at {url}");
                set_status(&u, Status::NoUpdateAvailable);
            }
            Err(err) if background => {
                tracing::warn!("background update check failed: {err}");
            }
            Err(err) => {
                tracing::warn!("update check failed: {err}");
                set_status(&u, Status::SearchFailed);
            }
        }
    });
}

/// Checks again on the channel of the last check (the About page's
/// "Check for updates").
pub fn recheck() {
    let beta = updater()
        .and_then(|u| u.state.lock().ok())
        .and_then(|s| s.beta)
        .unwrap_or(false);
    check(beta);
}

/// A copy of what the UI shows.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub status: Status,
    pub online: Option<OnlineVersion>,
    pub dismissed: bool,
    /// What went wrong, for an error status.
    pub error: Option<String>,
    /// Why the last update didn't install, also the one before this start.
    pub last_failure: Option<String>,
}

impl Snapshot {
    /// The label of the button that installs the update, if there is
    /// something to install.
    pub fn install_label(&self) -> Option<&'static str> {
        match self.status {
            Status::UpdateAvailable if install_kind().installs() => Some("Install"),
            Status::UpdateAvailable => Some("Yes"),
            Status::DownloadFailed | Status::WriteFileFailed | Status::RunUpdaterFailed => {
                Some("Try again")
            }
            _ => None,
        }
    }
}

pub fn snapshot() -> Snapshot {
    updater()
        .and_then(|u| u.state.lock().ok())
        .map(|s| Snapshot {
            status: s.status,
            online: s.online.clone(),
            dismissed: s.dismissed,
            error: s.error.clone(),
            last_failure: s.last_failure.clone(),
        })
        .unwrap_or_default()
}

/// The update button's "Dismiss": hides it until the status changes.
pub fn dismiss() {
    if let Some(mut s) = updater().and_then(|u| u.state.lock().ok()) {
        s.dismissed = true;
    }
}

/// True once, after the updater started: the app should close so it can
/// replace the files.
pub fn take_quit() -> bool {
    updater()
        .and_then(|u| u.state.lock().ok())
        .is_some_and(|mut s| std::mem::take(&mut s.quit))
}

/// `UpdateDialog::updateStatusChanged`'s text.
pub fn status_text(snap: &Snapshot) -> String {
    let text = match snap.status {
        Status::UpdateAvailable => {
            let version = snap.online.as_ref().map(OnlineVersion::display).unwrap_or_default();
            let question = match install_kind() {
                InstallKind::InZip => {
                    "Rusterino is running from a temporary folder, probably because it was \
                     opened from inside its zip, so it can't update itself. Extract the zip \
                     to a folder and open it from there.\n\n\
                     Do you want to open the download page?"
                }
                InstallKind::Manual => "Do you want to open the download page?",
                _ => "Do you want to download and install it?",
            };
            let failure = match &snap.last_failure {
                Some(why) => format!("The last update didn't install: {}\n\n", why.trim()),
                None => String::new(),
            };
            format!("{failure}An update ({version}) is available.\n\n{question}")
        }
        Status::SearchFailed => "Failed to load version information.".to_owned(),
        Status::Downloading => {
            "Downloading updates.\n\nRusterino will restart automatically when the download is done."
                .to_owned()
        }
        Status::DownloadFailed => "Failed to download the update.".to_owned(),
        Status::WriteFileFailed => "Failed to save the update to disk.".to_owned(),
        Status::RunUpdaterFailed => "Failed to run the updater.".to_owned(),
        Status::Searching => "Checking for updates...".to_owned(),
        Status::NoUpdateAvailable => "Rusterino is up to date.".to_owned(),
        Status::None => String::new(),
    };
    match &snap.error {
        Some(error) => format!("{text}\n\n{error}"),
        None => text,
    }
}

/// The release page of the channel `online` came from.
fn release_page(online: Option<&OnlineVersion>) -> String {
    match online {
        Some(o) if o.nightly => format!("{REPO_URL}/releases/tag/{BETA_TAG}"),
        _ => format!("{REPO_URL}/releases/latest"),
    }
}

/// `Updates::installUpdates`.
pub fn install() {
    let Some(u) = updater() else { return };
    let snap = snapshot();
    if snap.install_label().is_none() {
        return;
    }
    let Some(online) = snap.online else { return };
    let kind = install_kind();
    let url = match &kind {
        InstallKind::InZip | InstallKind::Manual => {
            let _ = webbrowser::open(&release_page(Some(&online)));
            return;
        }
        InstallKind::Installer { .. } => online.installer_url,
        InstallKind::Portable { .. } | InstallKind::ExeOnly { .. } => online.portable_url,
    };
    set_status(u, Status::Downloading);
    if let Ok(mut s) = u.state.lock() {
        s.last_failure = None;
    }
    let u = Arc::clone(u);
    let runtime = u.runtime.clone();
    runtime.spawn(async move {
        let download = async {
            u.client
                .get(&url)
                .timeout(Duration::from_secs(600))
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await
        }
        .await;
        let file = match download {
            Ok(file) => file,
            Err(err) => return fail(&u, Status::DownloadFailed, download_error(err)),
        };
        // Off the network threads: this writes some 70 MB.
        let blocking = Arc::clone(&u);
        let installed = tokio::task::spawn_blocking(move || match kind {
            InstallKind::Installer { exe } => run_installer(&blocking, &file, &exe).map(|()| None),
            InstallKind::Portable { exe } => replace_files(&file, &exe, false).map(Some),
            InstallKind::ExeOnly { exe } => replace_files(&file, &exe, true).map(Some),
            InstallKind::InZip | InstallKind::Manual => Ok(None),
        })
        .await
        .unwrap_or_else(|err| Err((Status::RunUpdaterFailed, err.to_string())));
        match installed {
            Ok(replaced) => {
                if let Ok(mut s) = u.state.lock() {
                    s.replaced = replaced;
                    s.quit = true;
                }
                u.repaint.request_repaint();
            }
            Err((status, error)) => fail(&u, status, error),
        }
    });
}

/// What went wrong with a download, down to its cause ("... timed out"). The
/// address is left out: GitHub's is a signed one of over 500 characters.
fn download_error(err: reqwest::Error) -> String {
    let err = err.without_url();
    let mut text = err.to_string();
    let mut cause = std::error::Error::source(&err);
    while let Some(err) = cause {
        text = format!("{text}: {err}");
        cause = err.source();
    }
    text
}

/// The error status an install ends with, and what went wrong.
type InstallError = (Status, String);

/// The portable copy's update. The app keeps running until [`relaunch`].
fn replace_files(
    zip: &[u8],
    exe: &Path,
    exe_only: bool,
) -> Result<portable::Replaced, InstallError> {
    portable::install(zip, exe, exe_only).map_err(|err| {
        let mut error = err.to_string();
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            error.push_str(
                "\n\nWindows doesn't let Rusterino change files here. Move it somewhere \
                 else, like your Documents, and try again.",
            );
        }
        (Status::WriteFileFailed, error)
    })
}

/// Starts the app again if a portable copy replaced its files. Call once
/// the UI is closed and has saved everything: the new version reads it.
pub fn relaunch() {
    let Some(u) = updater() else { return };
    let Some(replaced) = u.state.lock().ok().and_then(|mut s| s.replaced.take()) else {
        return;
    };
    let start = || portable::retry(|| std::process::Command::new(&replaced.exe).spawn()).map(drop);
    if let Err(err) = start() {
        // An antivirus took the new exe away, say: back to the one that
        // worked rather than no app at all. It shows why.
        let why = format!("{}: {err}", replaced.exe.display());
        if let Some(misc) = &u.misc_dir {
            let _ = std::fs::write(misc.join(FAILURE_FILE), &why);
        }
        fail(u, Status::RunUpdaterFailed, why);
        if let Err(err) = replaced.undo().and_then(|()| start()) {
            fail(
                u,
                Status::RunUpdaterFailed,
                format!("going back failed: {err}"),
            );
        }
    }
}

/// Saves the installer and starts the script that runs it.
fn run_installer(u: &Updater, installer: &[u8], exe: &Path) -> Result<(), InstallError> {
    let no_folder = || (Status::WriteFileFailed, "no app data folder".to_owned());
    let misc = u.misc_dir.as_deref().ok_or_else(no_folder)?;
    let file = misc.join("Update.exe");
    let script = misc.join("update.ps1");
    std::fs::write(&file, installer)
        .and_then(|()| std::fs::write(&script, INSTALL_SCRIPT))
        .map_err(|err| (Status::WriteFileFailed, err.to_string()))?;
    run_script(&script, &file, exe, misc).map_err(|err| (Status::RunUpdaterFailed, err.to_string()))
}

/// Waits for the app (by process id) to exit, runs the installer, then
/// starts the app again. Errors go to [`LOG_FILE`] and [`FAILURE_FILE`].
const INSTALL_SCRIPT: &str = r#"param(
    [int]$ProcessId,
    [string]$File,
    [string]$Exe,
    [string]$Log
)
try {
    $p = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    if ($p -and -not $p.WaitForExit(60000)) { $p.Kill(); $p.WaitForExit(10000) | Out-Null }
    # Other copies of the exe (the browser extension's native host, a second
    # window process) lock the files and make the installer roll back.
    $leaf = [System.IO.Path]::GetFileNameWithoutExtension($Exe)
    for ($i = 0; $i -lt 3; $i++) {
        Get-Process -Name $leaf -ErrorAction SilentlyContinue |
            Where-Object { $_.Id -ne $PID } |
            ForEach-Object { try { $_.Kill(); $_.WaitForExit(5000) | Out-Null } catch {} }
        Start-Sleep -Milliseconds 500
    }
    # Start-Process adds no quotes: with a space in the user's name, the
    # installer couldn't create its log and gave up.
    $proc = Start-Process -FilePath $File -ArgumentList '/SILENT', '/SP-', '/SUPPRESSMSGBOXES', '/NOCANCEL', '/NORESTART', '/CLOSEAPPLICATIONS', "/LOG=`"$($Log).setup.txt`"" -Wait -PassThru -ErrorAction Stop
    if ($proc.ExitCode -ne 0) { throw "installer exited with code $($proc.ExitCode), see $($Log).setup.txt" }
}
catch {
    $failure = [System.IO.Path]::Combine([System.IO.Path]::GetDirectoryName($Log), 'update-failed.txt')
    [System.IO.File]::WriteAllText($failure, "$_")
    [System.IO.File]::AppendAllText($Log, "$(Get-Date -Format o) installer update failed: $_`r`n")
}
Remove-Item -LiteralPath $File, $PSCommandPath -Force -ErrorAction SilentlyContinue
Start-Process -FilePath $Exe
"#;

#[cfg(windows)]
fn run_script(script: &Path, file: &Path, exe: &Path, misc: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(script)
        .arg("-ProcessId")
        .arg(std::process::id().to_string())
        .arg("-File")
        .arg(file)
        .arg("-Exe")
        .arg(exe)
        .arg("-Log")
        .arg(misc.join(LOG_FILE))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(drop)
}

#[cfg(not(windows))]
fn run_script(_: &Path, _: &Path, _: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "automatic updates are only available on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn online(commit: &str, time: i64) -> OnlineVersion {
        OnlineVersion {
            version: "0.2.0".to_owned(),
            commit: commit.to_owned(),
            commit_time: time,
            nightly: false,
            installer_url: String::new(),
            portable_url: String::new(),
        }
    }

    #[test]
    fn rechecks_fast_for_the_first_week() {
        assert_eq!(
            recheck_every(FAST_RECHECK_UNTIL - 1),
            Duration::from_secs(3600)
        );
        assert_eq!(
            recheck_every(FAST_RECHECK_UNTIL),
            Duration::from_secs(6 * 3600)
        );
    }

    #[test]
    fn newer_commit_is_an_update() {
        let current = Build {
            commit: "aaaa",
            commit_time: 100,
        };
        assert!(is_update(current, &online("bbbb", 200)));
    }

    #[test]
    fn same_or_older_commit_is_not() {
        let current = Build {
            commit: "aaaa1111",
            commit_time: 100,
        };
        assert!(!is_update(current, &online("aaaa1111", 100)));
        // A short hash from GIT_HASH matches the full one.
        assert!(!is_update(
            Build {
                commit: "aaaa",
                commit_time: 100
            },
            &online("aaaa1111", 300)
        ));
        // Going from beta back to stable is no downgrade.
        assert!(!is_update(current, &online("bbbb", 50)));
    }

    #[test]
    fn build_without_git_never_updates() {
        let current = Build {
            commit: "",
            commit_time: 0,
        };
        assert!(!is_update(current, &online("bbbb", 200)));
    }

    #[test]
    fn parses_update_json() {
        let json = r#"{
            "version": "0.1.0",
            "commit": "41e5aec9d85b3a932eaed6998ad99418d25f8c37",
            "commit_time": 1766095200,
            "nightly": true,
            "installer_url": "https://example.com/a.exe",
            "portable_url": "https://example.com/a.zip"
        }"#;
        let v: OnlineVersion = serde_json::from_str(json).unwrap();
        assert!(v.nightly);
        assert_eq!(v.display(), "nightly 41e5aec (2025-12-18)");
        let stable = OnlineVersion {
            nightly: false,
            ..v
        };
        assert_eq!(stable.display(), "0.1.0");
    }

    #[test]
    fn modes_file_picks_install_kind() {
        let exe = || PathBuf::from("C:/x/rusterino.exe");
        let kind = |modes, temporary, release| find_kind(modes, exe(), temporary, release);
        let portable = InstallKind::Portable { exe: exe() };
        assert_eq!(kind(Some("nightly\r\nportable\r\n"), false, true), portable);
        assert_eq!(kind(Some("\r\nportable\r\n"), false, true), portable);
        let installed = InstallKind::Installer { exe: exe() };
        assert_eq!(kind(Some("nightly\r\n"), false, true), installed);
        // Someone kept only the exe of the zip.
        assert_eq!(kind(None, false, true), InstallKind::ExeOnly { exe: exe() });
        // Opened from inside the zip, with or without its other files.
        assert_eq!(kind(None, true, true), InstallKind::InZip);
        assert_eq!(kind(Some("portable"), true, true), InstallKind::InZip);
        // `cargo run`.
        assert_eq!(kind(None, false, false), InstallKind::Manual);
    }

    #[test]
    fn finds_the_app_in_the_temporary_folder() {
        let dir = std::env::temp_dir().join(format!("rusterino-zip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("rusterino.exe");
        std::fs::write(&exe, "").unwrap();
        assert!(is_inside(&exe, &std::env::temp_dir()));
        assert!(!is_inside(&exe, &dir.join("missing")));
        assert!(!is_inside(&std::env::current_exe().unwrap(), &dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_old_leftovers_are_removed() {
        let dir = std::env::temp_dir().join(format!("rusterino-stale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("update.zip");
        std::fs::write(&file, "x").unwrap();
        remove_if_stale(&file);
        assert!(file.exists(), "an update that is being installed");
        let two_hours_ago = std::time::SystemTime::now() - Duration::from_secs(2 * 60 * 60);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(two_hours_ago)
            .unwrap();
        remove_if_stale(&file);
        assert!(!file.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_log_from_powershell_becomes_utf8() {
        let log = std::env::temp_dir().join(format!("rusterino-log-{}", std::process::id()));
        let mut old = vec![0xff, 0xfe];
        old.extend(
            "2026 J\u{f6}rg\r\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        std::fs::write(&log, old).unwrap();
        convert_old_log(&log);
        convert_old_log(&log);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "2026 J\u{f6}rg\r\n");
        std::fs::remove_file(&log).unwrap();
    }

    #[test]
    fn a_failed_update_says_why_and_can_be_tried_again() {
        let snap = Snapshot {
            status: Status::WriteFileFailed,
            error: Some("C:/x/rusterino.exe: Access is denied.".to_owned()),
            ..Snapshot::default()
        };
        assert_eq!(
            status_text(&snap),
            "Failed to save the update to disk.\n\nC:/x/rusterino.exe: Access is denied."
        );
        assert_eq!(snap.install_label(), Some("Try again"));
        // Told by the start after it, when the app had to close for it.
        let again = Snapshot {
            status: Status::UpdateAvailable,
            last_failure: Some("The operation was canceled by the user.\r\n".to_owned()),
            ..Snapshot::default()
        };
        assert!(status_text(&again).starts_with(
            "The last update didn't install: The operation was canceled by the user.\n\nAn update"
        ));
        let failed_check = Snapshot {
            status: Status::SearchFailed,
            ..Snapshot::default()
        };
        assert_eq!(failed_check.install_label(), None);
    }

    #[tokio::test]
    async fn the_next_check_keeps_why_an_update_failed() {
        chatterino_twitch::install_crypto_provider();
        let u = Updater {
            runtime: Handle::current(),
            client: reqwest::Client::new(),
            repaint: Repaint::new(|_| {}),
            misc_dir: None,
            state: Mutex::default(),
        };
        fail(&u, Status::WriteFileFailed, "Access is denied.".to_owned());
        let state = |u: &Updater| {
            let s = u.state.lock().unwrap();
            (s.status, s.error.clone(), s.last_failure.clone())
        };
        let why = Some("Access is denied.".to_owned());
        assert_eq!(
            state(&u),
            (Status::WriteFileFailed, why.clone(), why.clone())
        );
        set_status(&u, Status::UpdateAvailable);
        assert_eq!(state(&u), (Status::UpdateAvailable, None, why));
    }

    /// The script's own part, with a batch file as the installer.
    #[cfg(windows)]
    #[test]
    fn the_installer_gets_a_log_path_with_a_space() {
        let dir = std::env::temp_dir().join(format!("John Doe {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("update.ps1");
        let installer = dir.join("Update.cmd");
        let log = dir.join(LOG_FILE);
        std::fs::write(&script, INSTALL_SCRIPT).unwrap();
        std::fs::write(&installer, "@echo %*> \"%~dp0arguments.txt\"\r\n").unwrap();
        // It waits for this process, which is gone already.
        let mut app = std::process::Command::new("cmd.exe")
            .args(["/c", "exit"])
            .spawn()
            .unwrap();
        app.wait().unwrap();
        std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive"])
            .args(["-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .args(["-ProcessId", &app.id().to_string()])
            .arg("-File")
            .arg(&installer)
            .arg("-Exe")
            .arg(dir.join("no such app.exe"))
            .arg("-Log")
            .arg(&log)
            .output()
            .unwrap();
        let arguments = std::fs::read_to_string(dir.join("arguments.txt")).unwrap();
        let expected = format!("/LOG=\"{}.setup.txt\"", log.display());
        assert!(arguments.contains(&expected), "{arguments}");
        assert!(!log.exists(), "no error");
        assert!(!script.exists() && !installer.exists(), "cleaned up");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn button_shows_for_updates_and_errors() {
        assert!(Status::UpdateAvailable.shows_button());
        assert!(Status::SearchFailed.shows_button());
        assert!(!Status::NoUpdateAvailable.shows_button());
        assert!(!Status::Searching.shows_button());
        assert!(Status::DownloadFailed.is_error());
        assert!(!Status::UpdateAvailable.is_error());
    }
}
