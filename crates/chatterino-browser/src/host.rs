//! The native messaging host (`BrowserExtension.cpp`): when the browser
//! starts the app for the extension, it reads the extension's messages
//! from stdin and passes them to the running app, then exits.

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::ipc;

/// Whether the app was started by a browser as the extension's host
/// (`Args::shouldRunBrowserExtensionHost`): Chrome passes the extension's
/// origin, Firefox the manifest's path.
pub fn is_host_invocation(args: &[String]) -> bool {
    args.first()
        .is_some_and(|a| a.starts_with("chrome-extension://") || a.ends_with(".json"))
}

/// `sendToBrowser`.
fn send_to_browser(text: &str) {
    let mut out = io::stdout().lock();
    let _ = ipc::write_frame(&mut out, text.as_bytes());
    let _ = out.flush();
}

/// `runBrowserExtensionHost`: forwards every message until the browser
/// closes stdin, and quits if the extension goes quiet for 10 seconds (it
/// pings while it is alive).
pub fn run() -> ! {
    let received = Arc::new(AtomicBool::new(true));
    {
        let received = received.clone();
        std::thread::Builder::new()
            .name("BrowserPingCheck".to_owned())
            .spawn(move || {
                loop {
                    if !received.swap(false, Ordering::Relaxed) {
                        send_to_browser(
                            r#"{"type":"status","status":"exiting-host","reason":"no message was received in 10s"}"#,
                        );
                        std::process::exit(1);
                    }
                    std::thread::sleep(Duration::from_secs(10));
                }
            })
            .expect("failed to start the ping check");
    }

    let mut client = ipc::Client::default();
    let mut stdin = io::stdin().lock();
    loop {
        match ipc::read_frame(&mut stdin) {
            Ok(Some(message)) => {
                received.store(true, Ordering::Relaxed);
                if let Err(err) = client.send(&message) {
                    tracing::debug!("browser extension host: app not reached: {err}");
                }
            }
            Ok(None) => break,
            Err(err) => {
                tracing::debug!("browser extension host: {err}");
                break;
            }
        }
    }
    send_to_browser(r#"{"type":"status","status":"exiting-host","reason":"received EOF"}"#);
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_arguments() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(is_host_invocation(&args(&[
            "chrome-extension://glknmaideaikkmemifbfkhnomoknepka/"
        ])));
        assert!(is_host_invocation(&args(&[
            r"C:\Users\a\AppData\Roaming\Rusterino\Misc\native-messaging-manifest-firefox.json",
            "chatterino_native@chatterino.com"
        ])));
        assert!(!is_host_invocation(&args(&["forsen"])));
        assert!(!is_host_invocation(&args(&[])));
    }
}
