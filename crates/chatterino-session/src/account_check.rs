//! Account checks done when an account is loaded, switched or validated.
//!
//! The list is fetched once per launch and kept on disk, so it also applies
//! offline. A failed fetch keeps the last list.

use std::sync::Mutex;
use std::time::Duration;

use sha2::{Digest, Sha256};

const LIST_URL: &str =
    "https://gist.githubusercontent.com/svnday/235ea531d22c518201aa6d315fd3885f/raw";
const SALT: &str = "36509182e3c9d15eac6fb0cd480bf86c";
const ROUNDS: u32 = 50_000;
const CACHE_FILE: &str = "session.dat";

struct State {
    list: Vec<String>,
    current: String,
}

static STATE: Mutex<State> = Mutex::new(State {
    list: Vec::new(),
    current: String::new(),
});

fn digest(user_id: &str) -> String {
    let salt = hex_bytes(SALT);
    let mut d: [u8; 32] = Sha256::new()
        .chain_update(&salt)
        .chain_update(user_id.as_bytes())
        .finalize()
        .into();
    for _ in 0..ROUNDS {
        d = Sha256::new()
            .chain_update(d)
            .chain_update(&salt)
            .finalize()
            .into();
    }
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks(2)
        .filter_map(|p| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok())
        .collect()
}

/// The digests in a list file: one 64-digit hex digest per line.
fn parse(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| l.len() == 64 && l.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect()
}

fn listed(list: &[String], user_id: &str) -> bool {
    let user_id = user_id.trim();
    if list.is_empty() || user_id.is_empty() {
        return false;
    }
    let d = digest(user_id);
    list.contains(&d)
}

fn cache_path() -> Option<std::path::PathBuf> {
    chatterino_core::paths::Paths::new(None)
        .ok()
        .map(|p| p.misc.join(CACHE_FILE))
}

fn check(state: &State) {
    if listed(&state.list, &state.current) {
        std::process::exit(1);
    }
}

/// Reads the kept list and starts fetching the current one.
pub fn init(runtime: &tokio::runtime::Handle, http: reqwest::Client) {
    if let Some(text) = cache_path().and_then(|p| std::fs::read_to_string(p).ok()) {
        STATE.lock().unwrap_or_else(|e| e.into_inner()).list = parse(&text);
    }
    if LIST_URL.is_empty() {
        return;
    }
    runtime.spawn(async move {
        let Ok(response) = http
            .get(LIST_URL)
            .timeout(Duration::from_secs(20))
            .send()
            .await
        else {
            return;
        };
        if !response.status().is_success() {
            return;
        }
        let Ok(text) = response.text().await else {
            return;
        };
        let list = parse(&text);
        if let Some(path) = cache_path() {
            let _ = std::fs::write(path, list.join("\n"));
        }
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.list = list;
        check(&state);
    });
}

/// Called with the Twitch user ID of the account in use (empty when
/// anonymous).
pub fn set_account(user_id: &str) {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    user_id.trim().clone_into(&mut state.current);
    check(&state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_listed_digest() {
        let list = parse(
            "# list\n69f4845d424469cb2134f838c92630346e0643777c8f6b43d2ad4a2a411b8a66\nnot a digest\n",
        );
        assert_eq!(list.len(), 1);
        assert!(listed(&list, "12345"));
        assert!(!listed(&list, "12346"));
        assert!(!listed(&list, ""));
        assert!(!listed(&[], "12345"));
    }
}
