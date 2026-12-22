//! The browser extension, for both renderers (`NativeMessagingServer`):
//! registers the native messaging host, takes the extension's messages
//! from it, and docks splits over Twitch's chat in the browser.
//!
//! The renderer opens a frameless window for each [`BrowserEvent::Dock`]
//! (titled as it says, showing its channel in one split, not saved in the
//! layout) and closes it on [`BrowserEvent::Undock`];
//! `chatterino_browser::attach` keeps it in place.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use chatterino_browser::attach::Attachments;
use chatterino_browser::protocol::{self, Message};
use chatterino_browser::{ipc, manifest};
use chatterino_settings::enums::BrowserManifestFormat;
use chatterino_settings::{Settings, keys};
use tokio::runtime::Handle;

use crate::Repaint;

/// What the renderer should do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserEvent {
    /// Dock a split over a browser window, or show `channel` in the one
    /// already docked as `key`.
    Dock {
        key: u64,
        /// The window's title, by which it is found and kept in place.
        title: String,
        /// The channel to show; `None` keeps what it shows.
        channel: Option<String>,
    },
    /// Close the split docked as `key`: the browser window closed or no
    /// longer shows a Twitch chat.
    Undock { key: u64 },
}

/// The extension's side of the session.
pub struct BrowserExtension {
    events: Receiver<BrowserEvent>,
    attachments: Attachments,
    /// "Attach to any browser", read when the extension asks to attach.
    any_process: Arc<AtomicBool>,
}

impl BrowserExtension {
    /// Registers the host (not in portable mode, like C++) and starts
    /// listening for it.
    pub fn start(runtime: &Handle, repaint: &Repaint, settings: &Settings) -> Self {
        register(runtime, settings);
        let (tx, events) = channel();
        let closed = {
            let tx = tx.clone();
            let repaint = repaint.clone();
            move |key| {
                let _ = tx.send(BrowserEvent::Undock { key });
                repaint.request_repaint();
            }
        };
        let attachments = Attachments::new(closed);
        let any_process = Arc::new(AtomicBool::new(
            settings.get(&keys::ATTACH_EXTENSION_TO_ANY_PROCESS),
        ));
        let handler = Handler {
            tx,
            repaint: repaint.clone(),
            attachments: attachments.clone(),
            any_process: any_process.clone(),
        };
        runtime.spawn(ipc::serve(ipc::endpoint(), move |bytes| {
            handler.handle(&bytes);
        }));
        Self {
            events,
            attachments,
            any_process,
        }
    }

    /// Neither registered nor listening, for tests.
    #[cfg(test)]
    pub(crate) fn off() -> Self {
        Self {
            events: channel().1,
            attachments: Attachments::new(|_| {}),
            any_process: Arc::default(),
        }
    }

    /// What arrived since the last call. Called every frame.
    pub fn poll(&self, settings: &Settings) -> Vec<BrowserEvent> {
        self.any_process.store(
            settings.get(&keys::ATTACH_EXTENSION_TO_ANY_PROCESS),
            Ordering::Relaxed,
        );
        self.events.try_iter().collect()
    }

    /// The renderer closed the split docked as `key` itself.
    pub fn closed(&self, key: u64) {
        self.attachments.forget(key);
    }
}

/// Handles the extension's messages on the network thread.
struct Handler {
    tx: Sender<BrowserEvent>,
    repaint: Repaint,
    attachments: Attachments,
    any_process: Arc<AtomicBool>,
}

impl Handler {
    fn handle(&self, bytes: &[u8]) {
        let Some(message) = protocol::parse(bytes) else {
            return;
        };
        match message {
            Message::Select(select) => {
                // `setWatchingChannel`: there is no /watching split yet,
                // so a select only matters when it docks.
                if !select.attach {
                    return;
                }
                let Some(win_id) = select.win_id else {
                    tracing::debug!("browser extension: winId in select is missing");
                    return;
                };
                match self.attachments.attach_foreground(
                    &win_id,
                    &select.geometry,
                    self.any_process.load(Ordering::Relaxed),
                ) {
                    Ok(attached) => {
                        let channel = (!select.channel.is_empty())
                            .then(|| select.channel.to_ascii_lowercase());
                        let _ = self.tx.send(BrowserEvent::Dock {
                            key: attached.key,
                            title: attached.title,
                            channel,
                        });
                        self.repaint.request_repaint();
                    }
                    Err(err) => tracing::debug!("browser extension: not attached: {err:?}"),
                }
            }
            Message::Detach { win_id } => {
                for key in self.attachments.detach(&win_id) {
                    let _ = self.tx.send(BrowserEvent::Undock { key });
                }
                self.repaint.request_repaint();
            }
            // The channel warmer (joining every channel open in the
            // browser ahead of time) isn't ported.
            Message::Sync { .. } => {}
        }
    }
}

/// `registerNmHost`, off the UI thread.
fn register(runtime: &Handle, settings: &Settings) {
    let Ok(paths) = chatterino_core::paths::Paths::new(None) else {
        return;
    };
    // `registerNmHost(Modes, Paths)`: a portable install leaves the
    // browsers alone.
    if paths.portable {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let extra = settings.get(&keys::ADDITIONAL_EXTENSION_IDS);
    let custom_path = settings.get(&keys::CUSTOM_NATIVE_MESSAGING_MANIFEST_PATH);
    let custom_format = match settings.get(&keys::CUSTOM_NATIVE_MESSAGING_MANIFEST_FORMAT) {
        BrowserManifestFormat::Chrome => manifest::Format::Chrome,
        BrowserManifestFormat::Firefox => manifest::Format::Firefox,
    };
    runtime.spawn_blocking(move || {
        let custom = (!custom_path.is_empty()).then_some((custom_path.as_str(), custom_format));
        if let Err(err) = manifest::register(&paths.misc, &exe, &extra, custom) {
            tracing::warn!("browser extension: native messaging registration: {err}");
        }
    });
}
