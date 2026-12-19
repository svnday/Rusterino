//! The performance log file that both renderers write (the egui app's
//! `perf.rs`, GPUI's `window/perf.rs`): where it goes, its header, and the
//! columns every line starts with.
//!
//! Each start of the app (and each time the setting is turned on) writes a
//! NEW file in `Misc/performance-logs`, named after the time it started,
//! so runs never overwrite each other. The newest [`KEEP_FILES`] are kept.
//! `CHATTERINO_PERF_LOG=<file>` writes to that one file instead.
//!
//! The header says which build, renderer, OS and settings the run used,
//! with no paths, account names or channel names, so a file can be sent
//! to someone as it is. Every line then begins with the time, how long the
//! app has been running, its CPU use (as Task Manager shows it) and its
//! memory; the renderer adds its own columns after those.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chatterino_core::paths::Paths;
use chatterino_settings::{Settings, keys};

/// The file to write the log to, instead of a new one in the logs folder.
pub const PERF_LOG_ENV: &str = "CHATTERINO_PERF_LOG";

/// How many log files are kept; older ones are deleted when a new one
/// starts.
pub const KEEP_FILES: usize = 50;

/// What each new file name starts with.
const PREFIX: &str = "performance-log_";

/// "Rusterino 0.1.1 (commit abc1234) built with rustc 1.x", set once by
/// the binary, which is the only crate that knows its build.
static BUILD_LINE: OnceLock<String> = OnceLock::new();

/// When the process started (close enough: when `main` first called
/// [`set_build_line`]).
static STARTED: OnceLock<Instant> = OnceLock::new();

/// Called once at startup, before either renderer opens.
pub fn set_build_line(line: String) {
    let _ = BUILD_LINE.set(line);
    started();
}

fn started() -> Instant {
    *STARTED.get_or_init(Instant::now)
}

/// How long the app has been running.
pub fn uptime() -> Duration {
    started().elapsed()
}

/// The folder the log files go in (`Misc/performance-logs`).
pub fn logs_dir() -> Option<PathBuf> {
    Paths::new(None)
        .ok()
        .map(|p| p.misc.join("performance-logs"))
}

/// The newest log file, for "Show performance log file".
pub fn newest() -> Option<PathBuf> {
    let mut files = log_files(&logs_dir()?);
    files.pop()
}

/// The log files in `dir`, oldest first (the names sort by time).
fn log_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(PREFIX) && n.ends_with(".txt"))
        })
        .collect();
    files.sort();
    files
}

/// Deletes all but the newest `keep` log files in `dir`.
fn prune(dir: &Path, keep: usize) {
    let files = log_files(dir);
    let extra = files.len().saturating_sub(keep);
    for old in &files[..extra] {
        let _ = std::fs::remove_file(old);
    }
}

/// An open log file.
pub struct LogFile {
    file: File,
    /// The process's CPU time when the last line was written.
    cpu: Option<(Instant, Duration)>,
    /// When this file was started.
    opened: Instant,
    lines: u64,
}

impl LogFile {
    /// Opens the log for `renderer` ("egui" or "gpui"): the file named by
    /// [`PERF_LOG_ENV`] when `from_env`, else a new file in [`logs_dir`].
    /// Writes the header.
    pub fn open(renderer: &str, from_env: bool, settings: &Settings) -> Option<Self> {
        let path = if from_env {
            PathBuf::from(std::env::var_os(PERF_LOG_ENV).filter(|p| !p.is_empty())?)
        } else {
            let dir = logs_dir()?;
            let _ = std::fs::create_dir_all(&dir);
            // Room for the new one.
            prune(&dir, KEEP_FILES.saturating_sub(1));
            let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
            let mut path = dir.join(format!("{PREFIX}{stamp}_{renderer}.txt"));
            // Turned off and on again within the same second.
            let mut n = 2;
            while path.exists() {
                path = dir.join(format!("{PREFIX}{stamp}_{renderer}_{n}.txt"));
                n += 1;
            }
            path
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match File::create(&path) {
            Ok(file) => {
                let mut log = Self {
                    file,
                    cpu: cpu_time().map(|t| (Instant::now(), t)),
                    opened: Instant::now(),
                    lines: 0,
                };
                let header = header(renderer, settings);
                if log.write_raw(&header).is_err() {
                    return None;
                }
                Some(log)
            }
            Err(err) => {
                tracing::warn!(?path, %err, "could not create the performance log");
                None
            }
        }
    }

    fn write_raw(&mut self, text: &str) -> std::io::Result<()> {
        self.file.write_all(text.as_bytes())?;
        if !text.ends_with('\n') {
            self.file.write_all(b"\n")?;
        }
        self.file.flush()
    }

    /// Writes one line: the shared columns ([`Self::common_columns`]), then
    /// `rest`.
    pub fn write_line(&mut self, rest: &str) -> std::io::Result<()> {
        let common = self.common_columns();
        self.lines += 1;
        self.write_raw(&format!("{common} {rest}"))
    }

    /// `t=<unix> time=<local> up=<seconds> cpu=<percent> ram_mb= committed_mb=`.
    fn common_columns(&mut self) -> String {
        let now = chrono::Local::now();
        let cpu = match (self.cpu, cpu_time()) {
            (Some((then, before)), Some(after)) => {
                let wall = then.elapsed().as_secs_f64();
                self.cpu = Some((Instant::now(), after));
                cpu_percent(after.saturating_sub(before), wall, cores())
            }
            _ => None,
        };
        let cpu = cpu.map_or_else(|| "-".to_owned(), |c| format!("{c:.1}"));
        let mb = |bytes: usize| bytes as f64 / (1024.0 * 1024.0);
        let (ram, committed) = process_memory().map_or((0.0, 0.0), |(r, c)| (mb(r), mb(c)));
        format!(
            "t={} time={} up={} cpu={cpu} ram_mb={ram:.1} committed_mb={committed:.1}",
            now.timestamp(),
            now.format("%H:%M:%S"),
            uptime().as_secs(),
        )
    }

    /// A comment line ("# ..."), for things that happen between lines.
    pub fn note(&mut self, text: &str) {
        let _ = self.write_raw(&format!("# {text}"));
    }
}

impl Drop for LogFile {
    /// The last line: the app closed (or the log was turned off) normally.
    /// A file without it ended in a crash, a kill or a power loss.
    fn drop(&mut self) {
        let now = chrono::Local::now();
        let _ = self.write_raw(&format!(
            "# end at {} after {} of logging ({} lines), app up {}",
            now.format("%Y-%m-%d %H:%M:%S %:z"),
            duration_text(self.opened.elapsed()),
            self.lines,
            duration_text(uptime()),
        ));
    }
}

/// CPU used as Task Manager shows it: a share of the whole machine.
fn cpu_percent(used: Duration, wall_secs: f64, cores: usize) -> Option<f64> {
    if wall_secs <= 0.0 || cores == 0 {
        return None;
    }
    Some(used.as_secs_f64() / wall_secs / cores as f64 * 100.0)
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
}

/// The process's total CPU time (user + kernel).
fn cpu_time() -> Option<Duration> {
    cpu_time::ProcessTime::try_now()
        .ok()
        .map(|t| t.as_duration())
}

/// The process's memory in bytes: what is in RAM (working set) and what it
/// has committed (private bytes on Windows, virtual size elsewhere).
pub fn process_memory() -> Option<(usize, usize)> {
    memory_stats::memory_stats().map(|m| (m.physical_mem, m.virtual_mem))
}

/// "1h 02m 03s".
fn duration_text(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

/// The lines at the top of a file. Nothing in them names the user, their
/// accounts, channels or folders.
fn header(renderer: &str, settings: &Settings) -> String {
    let build = BUILD_LINE.get().map_or_else(
        || format!("Rusterino {}", env!("CARGO_PKG_VERSION")),
        Clone::clone,
    );
    let current = crate::updates::current_build();
    let commit_date = chrono::DateTime::from_timestamp(current.commit_time, 0).map_or_else(
        || "unknown".to_owned(),
        |d| d.format("%Y-%m-%d %H:%M UTC").to_string(),
    );
    let now = chrono::Local::now();
    let flag = |on: bool| if on { "on" } else { "off" };
    let settings_line = format!(
        "renderer={renderer} beta_updates={} animate_emotes={} animate_when_focused={} avif={} \
         seventv_paints={} seventv_animated_avatars={} seventv_eventapi={} scrollback_limit={} \
         chat_logging={} ui_scale={} emote_scale={}",
        flag(settings.get(&keys::BETA_UPDATES)),
        flag(settings.get(&keys::ANIMATE_EMOTES)),
        flag(settings.get(&keys::ANIMATIONS_WHEN_FOCUSED)),
        flag(settings.get(&keys::ALLOW_AVIF_IMAGES)),
        flag(settings.get(&keys::DISPLAY_SEVEN_TV_PAINTS)),
        flag(settings.get(&keys::DISPLAY_SEVEN_TV_ANIMATED_PROFILE)),
        flag(settings.get(&keys::ENABLE_SEVEN_TV_EVENT_API)),
        settings.get(&keys::SCROLLBACK_SPLIT_LIMIT),
        flag(settings.get(&keys::ENABLE_LOGGING)),
        settings.get(&keys::UI_SCALE),
        settings.get(&keys::EMOTE_SCALE),
    );
    let ram = process_memory().map_or_else(String::new, |(r, c)| {
        format!(
            ", ram {:.1} MB / committed {:.1} MB",
            r as f64 / 1_048_576.0,
            c as f64 / 1_048_576.0
        )
    });
    [
        format!("# {build}"),
        format!(
            "# commit {} from {commit_date}, {} build",
            if current.commit.is_empty() {
                "unknown"
            } else {
                current.commit
            },
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
        ),
        format!("# renderer {renderer}"),
        format!(
            "# {}, {} CPU threads, {} {}",
            crate::settings_pages::about::running_string(),
            cores(),
            std::env::consts::OS,
            std::env::consts::ARCH,
        ),
        format!(
            "# log started {} (UTC {}), app up {}{ram}",
            now.format("%Y-%m-%d %H:%M:%S %:z"),
            now.with_timezone(&chrono::Utc).format("%Y-%m-%d %H:%M:%S"),
            duration_text(uptime()),
        ),
        format!("# settings: {settings_line}"),
        "# every line: t=unix seconds, time=local, up=seconds since start, cpu=% of the whole \
         machine since the last line (as Task Manager), ram_mb=working set, committed_mb=private \
         bytes (Task Manager's Memory column is close to this minus shared pages)"
            .to_owned(),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_is_a_share_of_the_whole_machine() {
        // One core busy for the whole time on a 4-thread machine.
        let p = cpu_percent(Duration::from_secs(5), 5.0, 4).unwrap();
        assert!((p - 25.0).abs() < 1e-9, "{p}");
        assert_eq!(cpu_percent(Duration::ZERO, 0.0, 4), None);
    }

    #[test]
    fn durations_read_well() {
        assert_eq!(duration_text(Duration::from_secs(5)), "5s");
        assert_eq!(duration_text(Duration::from_secs(65)), "1m 05s");
        assert_eq!(duration_text(Duration::from_secs(3723)), "1h 02m 03s");
    }

    #[test]
    fn old_files_are_pruned_and_others_left_alone() {
        let dir = std::env::temp_dir().join(format!("rusterino-perf-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5 {
            std::fs::write(
                dir.join(format!("{PREFIX}2026-12-1{i}_00-00-00_egui.txt")),
                "",
            )
            .unwrap();
        }
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        prune(&dir, 2);
        let left: Vec<String> = log_files(&dir)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            left,
            [
                format!("{PREFIX}2026-12-13_00-00-00_egui.txt"),
                format!("{PREFIX}2026-12-14_00-00-00_egui.txt")
            ]
        );
        assert!(dir.join("notes.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_has_a_header_lines_and_an_end() {
        let path = std::env::temp_dir().join(format!("rusterino-perf-{}.txt", std::process::id()));
        let settings = Settings::in_memory();
        let mut log = LogFile {
            file: File::create(&path).unwrap(),
            cpu: cpu_time().map(|t| (Instant::now(), t)),
            opened: Instant::now(),
            lines: 0,
        };
        log.write_raw(&header("egui", &settings)).unwrap();
        log.write_line("fps=1.0").unwrap();
        drop(log);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("# Rusterino "), "{text}");
        assert!(text.contains("# renderer egui"), "{text}");
        assert!(
            text.contains("# settings: renderer=egui beta_updates="),
            "{text}"
        );
        let line = lines.iter().find(|l| l.starts_with("t=")).unwrap();
        assert!(line.contains(" up=") && line.contains(" cpu="), "{line}");
        assert!(
            line.contains(" ram_mb=") && line.ends_with(" fps=1.0"),
            "{line}"
        );
        assert!(lines.last().unwrap().starts_with("# end at "), "{text}");
        let _ = std::fs::remove_file(path);
    }
}
