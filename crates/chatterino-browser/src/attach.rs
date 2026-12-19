//! Splits docked over Twitch's chat in a browser window
//! (`widgets/AttachedWindow.cpp`).
//!
//! When the extension asks to attach, the browser window in front is the
//! target. The renderer opens a frameless window titled
//! [`Attached::title`] that shows the channel; a background thread finds
//! it by that title and keeps it over the page's chat: same place, right
//! above the browser in the z-order, hidden while the browser is
//! minimized. When the browser window closes, `on_closed` is told so the
//! renderer closes its window too.
//!
//! The geometry rules are plain functions; the window calls are Windows
//! only (`crate::win32`), and elsewhere nothing can attach.

use std::sync::{Arc, Mutex};

use crate::protocol::Geometry;

/// A window's place on the screen in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// The browsers attached to by default (C++ plus Helium, whose Windows
/// build may also be named `chrome.exe`). Others only with "Attach to any
/// browser" (`attachExtensionToAnyProcess`).
pub const KNOWN_BROWSERS: &[&str] = &[
    "chrome.exe",
    "firefox.exe",
    "zen.exe",
    "vivaldi.exe",
    "opera.exe",
    "msedge.exe",
    "brave.exe",
    "helium.exe",
];

/// Whether the program at `path` is a browser we attach to.
pub fn is_known_browser(path: &str) -> bool {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    KNOWN_BROWSERS.iter().any(|b| file.eq_ignore_ascii_case(b))
}

/// Where the split goes over a browser window at `browser`, for the
/// browser's `dpi` (`AttachedWindow::updateWindowRect`); `None` until the
/// extension has sent a size.
pub fn placement(browser: Rect, dpi: Option<u32>, g: &Geometry) -> Option<Rect> {
    if g.width <= 0 || g.height <= 0 {
        return None;
    }
    let scale = f64::from(dpi.unwrap_or(96)) / 96.0;
    // The invisible resize border around a normal window.
    let border = if g.fullscreen { 0.0 } else { 8.0 };
    let width = f64::from(g.width) * scale;
    let height = f64::from(g.height) * scale;
    let left = if g.pixel_ratio != -1.0 {
        f64::from(browser.left) + g.x * scale * g.pixel_ratio + border - 2.0
    } else if g.x != -1.0 {
        // Extension 1.3.
        f64::from(browser.left) + g.x * scale + border
    } else {
        // Extension 1.2: at the right edge.
        f64::from(browser.right) - width - border
    };
    let top = f64::from(browser.bottom) - height - border;
    let (left, top) = (left as i32, top as i32);
    let mut right = left + width as i32;
    // Not in C++. Twitch's chat is the page's right column, but the size
    // the extension measures can stop a few pixels short of the window's
    // edge, leaving a strip of the page showing. Close a small gap.
    let edge = browser.right - border as i32;
    let slack = (24.0 * scale) as i32;
    if right < edge && edge - right <= slack {
        right = edge;
    }
    Some(Rect {
        left,
        top,
        right,
        bottom: top + height as i32,
    })
}

/// A size of -1 keeps the last one (`AttachedWindow::get`).
fn merge(old: &Geometry, new: &Geometry) -> Geometry {
    Geometry {
        x: new.x,
        pixel_ratio: new.pixel_ratio,
        width: if new.width == -1 {
            old.width
        } else {
            new.width
        },
        height: if new.height == -1 {
            old.height
        } else {
            new.height
        },
        fullscreen: new.fullscreen,
    }
}

/// Why nothing was attached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachError {
    /// No window is in front.
    NoWindow,
    /// The window in front isn't a browser we know (its program's path).
    NotABrowser(String),
    /// Docking needs Windows.
    Unsupported,
}

/// A split docked over a browser window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attached {
    /// Names this docked split until it is closed.
    pub key: u64,
    /// The title the renderer's window must have, so it can be found.
    pub title: String,
    /// The browser window wasn't attached to before: open a window.
    pub new: bool,
}

struct Entry {
    key: u64,
    /// The browser window.
    #[cfg_attr(not(windows), allow(dead_code))]
    target: isize,
    win_id: String,
    title: String,
    geometry: Geometry,
    /// Our window, once found.
    #[cfg_attr(not(windows), allow(dead_code))]
    ours: Option<isize>,
    /// Where it was last put, and whether it is shown.
    #[cfg_attr(not(windows), allow(dead_code))]
    placed: Option<Rect>,
    #[cfg_attr(not(windows), allow(dead_code))]
    shown: Option<bool>,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    next_key: u64,
    tracking: bool,
}

/// The docked splits (`AttachedWindow::items`). Cheap to clone.
#[derive(Clone)]
pub struct Attachments {
    state: Arc<Mutex<State>>,
    #[cfg_attr(not(windows), allow(dead_code))]
    on_closed: Arc<dyn Fn(u64) + Send + Sync>,
}

impl Attachments {
    /// `on_closed` is called (from another thread) with the key of a
    /// docked split whose browser window closed.
    pub fn new(on_closed: impl Fn(u64) + Send + Sync + 'static) -> Self {
        Self {
            state: Arc::default(),
            on_closed: Arc::new(on_closed),
        }
    }

    /// `AttachedWindow::getForeground`: docks a split over the browser
    /// window in front, or updates the one already there. Call it as soon
    /// as the extension's `select` arrives, while that browser is in front.
    pub fn attach_foreground(
        &self,
        win_id: &str,
        geometry: &Geometry,
        any_process: bool,
    ) -> Result<Attached, AttachError> {
        let target = foreground_target(any_process)?;
        Ok(self.attach_to(target, win_id, geometry))
    }

    fn attach_to(&self, target: isize, win_id: &str, geometry: &Geometry) -> Attached {
        let mut state = self.state.lock().expect("attachments lock");
        let attached = if let Some(entry) = state.entries.iter_mut().find(|e| e.target == target) {
            entry.geometry = merge(&entry.geometry, geometry);
            entry.win_id = win_id.to_owned();
            // Placed again with the new size.
            entry.placed = None;
            Attached {
                key: entry.key,
                title: entry.title.clone(),
                new: false,
            }
        } else {
            state.next_key += 1;
            let key = state.next_key;
            let title = format!("Rusterino browser chat {key}");
            state.entries.push(Entry {
                key,
                target,
                win_id: win_id.to_owned(),
                title: title.clone(),
                geometry: merge(
                    &Geometry {
                        x: -1.0,
                        pixel_ratio: -1.0,
                        width: -1,
                        height: -1,
                        fullscreen: false,
                    },
                    geometry,
                ),
                ours: None,
                placed: None,
                shown: None,
            });
            Attached {
                key,
                title,
                new: true,
            }
        };
        if !state.tracking {
            state.tracking = true;
            self.start_tracking();
        }
        attached
    }

    /// `AttachedWindow::detach`: the keys of the splits docked to the
    /// browser window `win_id`, which stop being tracked.
    pub fn detach(&self, win_id: &str) -> Vec<u64> {
        let mut state = self.state.lock().expect("attachments lock");
        let keys = state
            .entries
            .iter()
            .filter(|e| e.win_id == win_id)
            .map(|e| e.key)
            .collect();
        state.entries.retain(|e| e.win_id != win_id);
        keys
    }

    /// The renderer closed the docked split `key` itself.
    pub fn forget(&self, key: u64) {
        let mut state = self.state.lock().expect("attachments lock");
        state.entries.retain(|e| e.key != key);
    }

    /// Whether a split is docked as `key`.
    pub fn contains(&self, key: u64) -> bool {
        let state = self.state.lock().expect("attachments lock");
        state.entries.iter().any(|e| e.key == key)
    }

    #[cfg(not(windows))]
    fn start_tracking(&self) {}

    /// The thread that keeps the windows in place (C++'s 1 ms timer and
    /// the 2 s one for the taskbar). It ends when nothing is docked.
    #[cfg(windows)]
    fn start_tracking(&self) {
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("BrowserDock".to_owned())
            .spawn(move || this.track());
        if spawned.is_err() {
            self.state.lock().expect("attachments lock").tracking = false;
        }
    }

    #[cfg(windows)]
    fn track(&self) {
        use std::time::{Duration, Instant};
        let mut last_taskbar = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(8));
            let taskbar = last_taskbar.elapsed() >= Duration::from_secs(2);
            if taskbar {
                last_taskbar = Instant::now();
            }
            let closed: Vec<u64> = {
                let mut state = self.state.lock().expect("attachments lock");
                if state.entries.is_empty() {
                    state.tracking = false;
                    return;
                }
                let mut closed = Vec::new();
                for entry in &mut state.entries {
                    if !keep_in_place(entry, taskbar) {
                        closed.push(entry.key);
                    }
                }
                state.entries.retain(|e| !closed.contains(&e.key));
                closed
            };
            for key in closed {
                (self.on_closed)(key);
            }
        }
    }
}

/// The browser window in front, if it may be attached to.
#[cfg(windows)]
fn foreground_target(any_process: bool) -> Result<isize, AttachError> {
    use crate::win32;
    let target = win32::foreground_window().ok_or(AttachError::NoWindow)?;
    // Never our own windows.
    if win32::window_process(target) == std::process::id() {
        return Err(AttachError::NotABrowser("Rusterino".to_owned()));
    }
    if !any_process {
        let program = win32::window_program(target).unwrap_or_default();
        if !is_known_browser(&program) {
            tracing::warn!("browser extension: not attaching to {program}");
            return Err(AttachError::NotABrowser(program));
        }
    }
    Ok(target)
}

#[cfg(not(windows))]
fn foreground_target(_any_process: bool) -> Result<isize, AttachError> {
    Err(AttachError::Unsupported)
}

/// One step of keeping `entry`'s window over its browser; `false` once
/// the browser window is gone.
#[cfg(windows)]
fn keep_in_place(entry: &mut Entry, taskbar: bool) -> bool {
    use crate::win32;
    let Some(browser) = win32::window_rect(entry.target) else {
        return false;
    };
    let ours = match entry.ours {
        Some(ours) => ours,
        None => match win32::find_own_window(&entry.title) {
            Some(ours) => {
                win32::make_not_topmost(ours);
                *entry.ours.insert(ours)
            }
            // The renderer hasn't opened it yet.
            None => return true,
        },
    };
    if win32::window_rect(ours).is_none() {
        // Ours was closed and will open again; find it then.
        entry.ours = None;
        entry.placed = None;
        entry.shown = None;
        return true;
    }
    let show = !entry.geometry.hidden() && !win32::is_hidden(entry.target);
    if entry.shown != Some(show) {
        win32::show_window(ours, show);
        entry.shown = Some(show);
    }
    if !show {
        return true;
    }
    if let Some(place) = placement(browser, win32::window_dpi(entry.target), &entry.geometry)
        && entry.placed != Some(place)
    {
        win32::move_window(ours, place);
        entry.placed = Some(place);
    }
    // Right above the browser: below whatever is above it.
    if let Some(above) = win32::window_above(entry.target)
        && above != ours
    {
        win32::place_below(ours, above);
    }
    // Fullscreen streams cover the taskbar.
    if taskbar
        && entry.geometry.fullscreen
        && let Some(below) = win32::window_below(entry.target)
    {
        for bar in win32::taskbars() {
            win32::place_below(bar, below);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(x: f64, pixel_ratio: f64, width: i32, height: i32) -> Geometry {
        Geometry {
            x,
            pixel_ratio,
            width,
            height,
            fullscreen: false,
        }
    }

    const BROWSER: Rect = Rect {
        left: 100,
        top: 50,
        right: 1500,
        bottom: 950,
    };

    #[test]
    fn placement_like_cpp() {
        // Current extension, 150% scaling.
        let g = geometry(1000.0, 1.0, 340, 700);
        let place = placement(BROWSER, Some(144), &g).unwrap();
        assert_eq!(
            place,
            Rect {
                left: 100 + 1500 + 8 - 2,
                top: 950 - 1050 - 8,
                right: 1606 + 510,
                bottom: 950 - 1050 - 8 + 1050,
            }
        );
        // Extension 1.3: no pixel ratio.
        let g = geometry(1000.0, -1.0, 340, 700);
        assert_eq!(placement(BROWSER, None, &g).unwrap().left, 100 + 1000 + 8);
        // Extension 1.2: right edge.
        let g = geometry(-1.0, -1.0, 340, 700);
        let place = placement(BROWSER, None, &g).unwrap();
        assert_eq!(place.right, 1500 - 8);
        assert_eq!(place.bottom, 950 - 8);
        // Fullscreen: no border.
        let mut g = geometry(-1.0, -1.0, 340, 700);
        g.fullscreen = true;
        assert_eq!(placement(BROWSER, None, &g).unwrap().bottom, 950);
        // A small gap to the window's right edge is closed.
        let g = geometry(1040.0, 1.0, 340, 700);
        assert_eq!(placement(BROWSER, None, &g).unwrap().right, 1500 - 8);
        // No size yet.
        assert_eq!(placement(BROWSER, None, &geometry(1.0, 1.0, -1, -1)), None);
    }

    #[test]
    fn sizes_carry_over() {
        let old = geometry(5.0, 1.0, 340, 700);
        let merged = merge(&old, &geometry(7.0, 2.0, -1, 0));
        assert_eq!(merged.width, 340);
        assert_eq!(merged.height, 0);
        assert!(merged.hidden());
        assert_eq!(merged.x, 7.0);
    }

    #[test]
    fn known_browsers() {
        assert!(is_known_browser(
            r"C:\Users\a\AppData\Local\imput\Helium\Application\chrome.exe"
        ));
        assert!(is_known_browser(r"C:\Program Files\Helium\helium.exe"));
        assert!(is_known_browser(r"C:\x\MSEDGE.EXE"));
        assert!(!is_known_browser(r"C:\x\notepad.exe"));
        assert!(!is_known_browser(r"C:\x\notchrome.exe"));
        assert!(!is_known_browser(""));
    }

    #[test]
    fn attach_detach_bookkeeping() {
        let attachments = Attachments::new(|_| {});
        let g = geometry(1.0, 1.0, 300, 600);
        let first = attachments.attach_to(42, "w1", &g);
        assert!(first.new);
        let again = attachments.attach_to(42, "w1", &geometry(1.0, 1.0, -1, -1));
        assert_eq!(again.key, first.key);
        assert!(!again.new);
        assert_eq!(again.title, first.title);
        let other = attachments.attach_to(43, "w2", &g);
        assert_ne!(other.key, first.key);
        assert_eq!(attachments.detach("w1"), vec![first.key]);
        assert!(!attachments.contains(first.key));
        attachments.forget(other.key);
        assert!(!attachments.contains(other.key));
    }
}
