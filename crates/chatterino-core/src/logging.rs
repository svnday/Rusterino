//! Chat logging to disk.
//!
//! Ported from `singletons/Logging.cpp` and `singletons/helper/
//! LoggingChannel.cpp`. Messages are turned into text lines on the
//! calling thread and a background thread writes them, so a busy chat
//! never waits for the disk. Files are `Logs/Twitch/Channels/<name>/
//! <name>-<yyyy-MM-dd>.log` (and `<name>-<stream id>.log` for the
//! separate per-stream logs), with `# Start logging at ...` and `# Stop
//! logging at ...` lines, like the C++ app.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use chrono::{DateTime, Datelike, Local, Timelike};

use crate::Message;
use crate::platform::{Platform, split_key};

pub const PLATFORM: &str = "Twitch";

/// `Settings::enableLogging` and the rest of the `/logging` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSettings {
    /// `enableLogging`
    pub enabled: bool,
    /// `onlyLogListedChannels`
    pub only_listed: bool,
    /// `loggedChannels`, lowercase.
    pub listed: HashSet<String>,
    /// `separatelyStoreStreamLogs`
    pub separate_stream_logs: bool,
    /// `logTimestampFormat`, a Qt format or `Disable`.
    pub timestamp_format: String,
    /// `tryUseTwitchTimestamps`
    pub use_twitch_timestamps: bool,
    /// The log folder (`logPath`, or `Paths::messageLogDirectory`).
    pub base_dir: PathBuf,
    /// `stripReplyMention`
    pub strip_reply_mention: bool,
    /// `hideReplyContext`
    pub hide_reply_context: bool,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            only_listed: false,
            listed: HashSet::new(),
            separate_stream_logs: false,
            timestamp_format: "hh:mm:ss".to_owned(),
            use_twitch_timestamps: false,
            base_dir: PathBuf::new(),
            strip_reply_mention: true,
            hide_reply_context: false,
        }
    }
}

enum Command {
    Line {
        channel: String,
        dir: PathBuf,
        date: String,
        line: String,
        stream_id: Option<String>,
    },
    Close(String),
    Shutdown,
}

/// The logger. Share it with [`SharedLogger`].
#[derive(Debug)]
pub struct Logger {
    settings: Mutex<LogSettings>,
    tx: Mutex<Option<Sender<Command>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

pub type SharedLogger = Arc<Logger>;

impl Logger {
    pub fn new(settings: LogSettings) -> SharedLogger {
        let (tx, rx) = channel();
        let thread = std::thread::Builder::new()
            .name("chat-logger".to_owned())
            .spawn(move || {
                let mut writer = Writer::default();
                for command in rx {
                    match command {
                        Command::Line {
                            channel,
                            dir,
                            date,
                            line,
                            stream_id,
                        } => writer.line(&channel, &dir, &date, &line, stream_id.as_deref()),
                        Command::Close(channel) => writer.close(&channel),
                        Command::Shutdown => break,
                    }
                }
                writer.close_all();
            })
            .ok();
        Arc::new(Self {
            settings: Mutex::new(settings),
            tx: Mutex::new(Some(tx)),
            thread: Mutex::new(thread),
        })
    }

    pub fn set_settings(&self, settings: LogSettings) {
        *self.settings.lock().expect("log settings") = settings;
    }

    pub fn settings(&self) -> LogSettings {
        self.settings.lock().expect("log settings").clone()
    }

    fn send(&self, command: Command) {
        if let Some(tx) = &*self.tx.lock().expect("log sender") {
            let _ = tx.send(command);
        }
    }

    /// `Logging::addMessage`. `stream_id` is the current live stream's ID,
    /// empty when offline.
    pub fn add_message(&self, channel: &str, message: &Message, stream_id: &str) {
        let settings = self.settings();
        if !settings.enabled {
            return;
        }
        if settings.only_listed && !is_listed(&settings.listed, channel) {
            return;
        }
        let time = if settings.use_twitch_timestamps {
            message.time
        } else {
            Local::now()
        };
        let line = format_line(channel, message, time, &settings);
        let stream_id =
            (!stream_id.is_empty() && settings.separate_stream_logs).then(|| stream_id.to_owned());
        self.send(Command::Line {
            channel: channel.to_owned(),
            dir: channel_dir(&settings.base_dir, channel),
            date: time.format("%Y-%m-%d").to_string(),
            line,
            stream_id,
        });
    }

    /// `Logging::closeChannel`: writes the closing line.
    pub fn close_channel(&self, channel: &str) {
        self.send(Command::Close(channel.to_owned()));
    }

    /// Writes the closing lines and waits for the writer to finish.
    pub fn shutdown(&self) {
        self.send(Command::Shutdown);
        *self.tx.lock().expect("log sender") = None;
        if let Some(thread) = self.thread.lock().expect("log thread").take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Logger {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Whether the chat `channel` is among the `listed` ones, which people write
/// as names: one covers the chats of that name on every site.
fn is_listed(listed: &HashSet<String>, channel: &str) -> bool {
    let key = channel.to_lowercase();
    let (platform, name) = split_key(&key);
    let mut names = [&*key, name, name.trim_start_matches('@')].into_iter();
    if names.any(|name| listed.contains(name)) {
        return true;
    }
    if platform != Platform::Kick || !name.contains(['-', '_']) {
        return false;
    }
    // The name in a Kick link has a "-" for a "_".
    let in_link = |name: &str| name.replace('_', "-");
    let (key, name) = (in_link(&key), in_link(name));
    let mut listed = listed.iter().map(|name| in_link(name));
    listed.any(|listed| listed == key || listed == name)
}

/// `LoggingChannel`'s sub directory: `Twitch/Channels/<name>`, or
/// `Twitch/Whispers` and so on for the special channels. Other sites have
/// a folder of their own: `YouTube/Channels/<name>`.
pub fn channel_dir(base: &Path, channel: &str) -> PathBuf {
    let (platform, id) = split_key(channel);
    if platform != Platform::Twitch {
        return base
            .join(platform.name())
            .join("Channels")
            .join(safe_file_name(id));
    }
    let mut dir = base.join(PLATFORM);
    if channel.starts_with("/whispers") {
        dir.push("Whispers");
    } else if channel.starts_with("/mentions") {
        dir.push("Mentions");
    } else if channel.starts_with("/live") {
        dir.push("Live");
    } else if channel.starts_with("/automod") {
        dir.push("AutoMod");
    } else {
        dir.push("Channels");
        dir.push(channel);
    }
    dir
}

/// The text a message is logged as (`LoggingChannel::addMessage`), without
/// the line ending.
pub fn format_line(
    channel: &str,
    message: &Message,
    time: DateTime<Local>,
    settings: &LogSettings,
) -> String {
    let mut line = String::new();
    if channel.starts_with("/mentions") || channel.starts_with("/automod") {
        line.push_str(&crate::platform::tag(&message.channel));
        line.push(' ');
    }
    if settings.timestamp_format != "Disable" {
        line.push('[');
        line.push_str(&format_qt_time(time, &settings.timestamp_format));
        line.push_str("] ");
    }
    let mut text = match &message.sender.login {
        None => message.text.to_string(),
        Some(login) => {
            // `localizedName`: a display name that isn't the login.
            if message.sender.display_name.is_empty()
                || message.sender.display_name.to_lowercase() == **login
            {
                format!("{login}: {}", message.text)
            } else {
                format!("{} {login}: {}", message.sender.display_name, message.text)
            }
        }
    };
    if settings.strip_reply_mention
        && !settings.hide_reply_context
        && let Some(reply) = &message.reply
        && let Some(colon) = text.find(':')
    {
        text.insert_str(colon + 1, &format!(" @{}", reply.login));
    }
    line.push_str(&text);
    line
}

/// Formats a time with a Qt `QDateTime::toString` format: `h`, `hh`, `H`,
/// `HH`, `m`, `mm`, `s`, `ss`, `z`, `zzz`, `a`, `A`, `AP`, `ap`, `d`, `dd`,
/// `M`, `MM`, `yy`, `yyyy` and `'quoted'` text.
pub fn format_qt_time(time: DateTime<Local>, format: &str) -> String {
    let chars: Vec<char> = format.chars().collect();
    // With an AM/PM marker the hours are 1-12.
    let twelve = {
        let mut quoted = false;
        chars.iter().any(|&c| {
            if c == '\'' {
                quoted = !quoted;
            }
            !quoted && matches!(c, 'a' | 'A' | 'p' | 'P')
        })
    };
    let mut out = String::new();
    let mut i = 0;
    let run = |i: usize, c: char| chars[i..].iter().take_while(|&&x| x == c).count();
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    out.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            'h' | 'H' => {
                let n = run(i, c).min(2);
                let hour = time.hour();
                let hour = if twelve && c == 'h' {
                    match hour % 12 {
                        0 => 12,
                        h => h,
                    }
                } else {
                    hour
                };
                out.push_str(&if n == 2 {
                    format!("{hour:02}")
                } else {
                    hour.to_string()
                });
                i += n;
            }
            'm' | 's' => {
                let n = run(i, c).min(2);
                let v = if c == 'm' {
                    time.minute()
                } else {
                    time.second()
                };
                out.push_str(&if n == 2 {
                    format!("{v:02}")
                } else {
                    v.to_string()
                });
                i += n;
            }
            'z' => {
                let n = run(i, 'z').min(3);
                let ms = time.timestamp_subsec_millis() % 1000;
                out.push_str(&if n == 3 {
                    format!("{ms:03}")
                } else {
                    ms.to_string()
                });
                i += n;
            }
            'd' => {
                let n = run(i, 'd').min(2);
                out.push_str(&if n == 2 {
                    format!("{:02}", time.day())
                } else {
                    time.day().to_string()
                });
                i += n;
            }
            'M' => {
                let n = run(i, 'M').min(2);
                out.push_str(&if n == 2 {
                    format!("{:02}", time.month())
                } else {
                    time.month().to_string()
                });
                i += n;
            }
            'y' => {
                let n = run(i, 'y');
                if n >= 4 {
                    out.push_str(&format!("{:04}", time.year()));
                    i += 4;
                } else if n >= 2 {
                    out.push_str(&format!("{:02}", time.year() % 100));
                    i += 2;
                } else {
                    out.push('y');
                    i += 1;
                }
            }
            'a' | 'A' | 'p' | 'P' => {
                let upper = c.is_uppercase();
                let pm = time.hour() >= 12;
                // `AP`/`ap` or a lone `a`/`A`.
                let two = matches!(chars.get(i + 1), Some('p' | 'P'));
                out.push_str(match (pm, upper) {
                    (false, false) => "am",
                    (true, false) => "pm",
                    (false, true) => "AM",
                    (true, true) => "PM",
                });
                i += if two { 2 } else { 1 };
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    out
}

fn closing_line(now: DateTime<Local>) -> String {
    format!("# Stop logging at {}\n", now.format("%Y-%m-%d %H:%M:%S %Z"))
}

fn opening_line(now: DateTime<Local>) -> String {
    format!(
        "# Start logging at {}\n",
        now.format("%Y-%m-%d %H:%M:%S %Z")
    )
}

/// A log file name for a channel: the special channels lose their slash.
fn file_stem(channel: &str) -> String {
    match split_key(channel) {
        (Platform::Twitch, name) => name.trim_start_matches('/').to_owned(),
        (_, id) => safe_file_name(id),
    }
}

/// Another site's chat ID as a file name: IDs come from links people
/// paste, and Windows refuses some characters.
fn safe_file_name(id: &str) -> String {
    let name: String = id
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    // Windows drops trailing dots and spaces, and `..` is no name.
    match name.trim_matches(['.', ' ']) {
        "" => "_".to_owned(),
        name => name.to_owned(),
    }
}

struct OpenLog {
    dir: PathBuf,
    date: String,
    file: Option<File>,
    stream: Option<(String, File)>,
}

#[derive(Default)]
struct Writer {
    open: HashMap<String, OpenLog>,
}

impl Writer {
    fn line(&mut self, channel: &str, dir: &Path, date: &str, line: &str, stream_id: Option<&str>) {
        let log = self
            .open
            .entry(channel.to_owned())
            .or_insert_with(|| OpenLog {
                dir: PathBuf::new(),
                date: String::new(),
                file: None,
                stream: None,
            });
        // `openLogFile`: on the first message, a new folder or a new day.
        if log.file.is_none() || log.dir != dir || log.date != date {
            log.dir = dir.to_owned();
            log.date = date.to_owned();
            log.file = open_file(dir, &format!("{}-{date}.log", file_stem(channel)));
            // A changed folder also moves the stream log.
            log.stream = None;
        }
        let text = format!("{line}\n");
        if let Some(file) = &mut log.file {
            write_flush(file, &text);
        }
        if let Some(id) = stream_id {
            if log.stream.as_ref().is_none_or(|(current, _)| current != id)
                && let Some(file) = open_file(dir, &format!("{}-{id}.log", file_stem(channel)))
            {
                log.stream = Some((id.to_owned(), file));
            }
            if let Some((_, file)) = &mut log.stream {
                write_flush(file, &text);
            }
        }
    }

    fn close(&mut self, channel: &str) {
        if let Some(mut log) = self.open.remove(channel)
            && let Some(file) = &mut log.file
        {
            write_flush(file, &closing_line(Local::now()));
        }
    }

    fn close_all(&mut self) {
        let names: Vec<String> = self.open.keys().cloned().collect();
        for name in names {
            self.close(&name);
        }
    }
}

/// Opens a log file for appending and writes the `# Start logging` line.
fn open_file(dir: &Path, name: &str) -> Option<File> {
    if let Err(e) = fs::create_dir_all(dir) {
        tracing::warn!("Unable to create logging path {}: {e}", dir.display());
        return None;
    }
    let path = dir.join(name);
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut file) => {
            write_flush(&mut file, &opening_line(Local::now()));
            Some(file)
        }
        Err(e) => {
            tracing::warn!("Failed to open log file {}: {e}", path.display());
            None
        }
    }
}

fn write_flush(file: &mut File, text: &str) {
    let _ = file.write_all(text.as_bytes());
    let _ = file.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn time(h: u32, m: u32, s: u32, ms: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(2024, 5, 6, h, m, s)
            .unwrap()
            .with_nanosecond(ms * 1_000_000)
            .unwrap()
    }

    #[test]
    fn formats_qt_times() {
        let t = time(15, 4, 9, 7);
        assert_eq!(format_qt_time(t, "hh:mm:ss"), "15:04:09");
        assert_eq!(format_qt_time(t, "h:mm"), "15:04");
        assert_eq!(format_qt_time(t, "h:mm a"), "3:04 pm");
        assert_eq!(format_qt_time(t, "hh:mm:ss.zzz A"), "03:04:09.007 PM");
        assert_eq!(format_qt_time(t, "h:mm AP"), "3:04 PM");
        assert_eq!(format_qt_time(t, "yyyy-MM-dd 'at' HH"), "2024-05-06 at 15");
        let midnight = time(0, 5, 0, 0);
        assert_eq!(format_qt_time(midnight, "h:mm a"), "12:05 am");
    }

    #[test]
    fn channel_directories() {
        let base = Path::new("/logs");
        assert_eq!(
            channel_dir(base, "forsen"),
            Path::new("/logs/Twitch/Channels/forsen")
        );
        assert_eq!(
            channel_dir(base, "/whispers"),
            Path::new("/logs/Twitch/Whispers")
        );
        assert_eq!(
            channel_dir(base, "/mentions"),
            Path::new("/logs/Twitch/Mentions")
        );
        assert_eq!(
            channel_dir(base, "youtube:watch/a_b"),
            Path::new("/logs/YouTube/Channels/watch_a_b")
        );
        // Nothing in a pasted name leaves the log folder.
        assert_eq!(
            channel_dir(base, "kick:../../x"),
            Path::new("/logs/Kick/Channels/_.._x")
        );
        assert_eq!(
            channel_dir(base, "kick:.."),
            Path::new("/logs/Kick/Channels/_")
        );
    }

    #[test]
    fn writes_files_like_chatterino() {
        let dir = std::env::temp_dir().join(format!("chatterino-log-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let settings = LogSettings {
            enabled: true,
            separate_stream_logs: true,
            base_dir: dir.clone(),
            ..LogSettings::default()
        };
        let logger = Logger::new(settings);
        let msg = Message::system("hello there");
        logger.add_message("forsen", &msg, "");
        logger.add_message("forsen", &msg, "12345");
        logger.add_message("/mentions", &msg, "");
        logger.close_channel("forsen");
        logger.shutdown();

        let channel_dir = dir.join("Twitch/Channels/forsen");
        let day = Local::now().format("%Y-%m-%d").to_string();
        let main = fs::read_to_string(channel_dir.join(format!("forsen-{day}.log"))).unwrap();
        let lines: Vec<&str> = main.lines().collect();
        assert!(lines[0].starts_with("# Start logging at "));
        assert!(lines[1].ends_with("] hello there"));
        assert!(lines[2].ends_with("] hello there"));
        assert!(lines[3].starts_with("# Stop logging at "));
        let stream = fs::read_to_string(channel_dir.join("forsen-12345.log")).unwrap();
        assert_eq!(stream.lines().count(), 2);
        let mentions =
            fs::read_to_string(dir.join(format!("Twitch/Mentions/mentions-{day}.log"))).unwrap();
        assert!(mentions.lines().nth(1).unwrap().starts_with("# ["));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_and_unlisted_channels_are_not_logged() {
        let dir = std::env::temp_dir().join(format!("chatterino-log-off-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut settings = LogSettings {
            enabled: false,
            base_dir: dir.clone(),
            ..LogSettings::default()
        };
        let logger = Logger::new(settings.clone());
        let msg = Message::system("hi");
        logger.add_message("forsen", &msg, "");
        settings.enabled = true;
        settings.only_listed = true;
        settings.listed.insert("pajlada".to_owned());
        logger.set_settings(settings);
        logger.add_message("forsen", &msg, "");
        logger.add_message("Pajlada", &msg, "");
        // The name covers the same streamer's chats on other sites.
        logger.add_message("kick:pajlada", &msg, "");
        logger.add_message("youtube:@pajlada", &msg, "");
        logger.add_message("kick:forsen", &msg, "");
        logger.shutdown();
        assert!(!dir.join("Twitch/Channels/forsen").exists());
        assert!(dir.join("Twitch/Channels/Pajlada").exists());
        assert!(dir.join("Kick/Channels/pajlada").exists());
        assert!(dir.join("YouTube/Channels/@pajlada").exists());
        assert!(!dir.join("Kick/Channels/forsen").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn kick_names_are_listed_with_either_line() {
        let listed = |name: &str| HashSet::from([name.to_owned()]);
        for name in ["some_streamer", "some-streamer"] {
            for listed in [listed(name), listed(&format!("kick:{name}"))] {
                assert!(is_listed(&listed, "kick:some-streamer"), "{listed:?}");
                assert!(is_listed(&listed, "kick:Some_Streamer"), "{listed:?}");
                assert!(!is_listed(&listed, "kick:somestreamer"));
                assert!(!is_listed(&listed, "kick:some-streamer-2"));
            }
        }
        // Elsewhere these are two people.
        assert!(!is_listed(&listed("some-one"), "some_one"));
        assert!(!is_listed(&listed("@some-one"), "youtube:@some_one"));
        assert!(!is_listed(&listed("youtube:some_one"), "kick:some-one"));
    }
}
