//! Shared copies of strings and badge lists that many messages repeat:
//! user names, user IDs, channel names, badge sets and Twitch emotes. A
//! chatter's name is stored once however many messages they send
//! (Chatterino shares these through `TwitchEmotes` and its user caches).
//!
//! Entries nobody else holds any more are dropped now and then, so the
//! tables don't grow forever.

use std::collections::HashMap;
use std::collections::HashSet;
use std::hash::Hash;
use std::sync::{Arc, LazyLock, Mutex};

use chatterino_providers::Emote;
use chatterino_twitch::Badge;

use crate::message::Sender;

/// A set of shared values, swept when it doubles in size.
struct Table<K, V> {
    map: HashMap<K, V>,
    sweep_at: usize,
}

impl<K: Eq + Hash, V> Table<K, V> {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            sweep_at: 1024,
        }
    }

    fn sweep(&mut self, still_used: impl Fn(&V) -> bool) {
        if self.map.len() >= self.sweep_at {
            self.map.retain(|_, v| still_used(v));
            self.sweep_at = (self.map.len() * 2).max(1024);
        }
    }
}

struct Set<T: ?Sized> {
    set: HashSet<Arc<T>>,
    sweep_at: usize,
}

impl<T: ?Sized + Eq + Hash> Set<T> {
    fn new() -> Self {
        Self {
            set: HashSet::new(),
            sweep_at: 1024,
        }
    }

    fn get(&mut self, value: &T, make: impl FnOnce() -> Arc<T>) -> Arc<T> {
        if let Some(found) = self.set.get(value) {
            return found.clone();
        }
        if self.set.len() >= self.sweep_at {
            self.set.retain(|v| Arc::strong_count(v) > 1);
            self.sweep_at = (self.set.len() * 2).max(1024);
        }
        let new = make();
        self.set.insert(new.clone());
        new
    }
}

static STRINGS: LazyLock<Mutex<Set<str>>> = LazyLock::new(|| Mutex::new(Set::new()));
static BADGES: LazyLock<Mutex<Set<[Badge]>>> = LazyLock::new(|| Mutex::new(Set::new()));
static SENDERS: LazyLock<Mutex<Set<Sender>>> = LazyLock::new(|| Mutex::new(Set::new()));
/// Twitch emotes by ID and code.
type EmoteTable = Table<(String, String), Arc<Emote>>;
static TWITCH_EMOTES: LazyLock<Mutex<EmoteTable>> = LazyLock::new(|| Mutex::new(Table::new()));

/// A shared copy of a name, login, user ID or channel name.
pub fn str(s: &str) -> Arc<str> {
    let mut set = STRINGS.lock().unwrap_or_else(|e| e.into_inner());
    set.get(s, || Arc::from(s))
}

/// The shared record of who sent a message: every message with this
/// login, display name and user ID gets the same one.
pub fn sender(login: Option<&str>, display_name: &str, user_id: Option<&str>) -> Arc<Sender> {
    let key = {
        let mut set = STRINGS.lock().unwrap_or_else(|e| e.into_inner());
        let mut shared = |s: &str| set.get(s, || Arc::from(s));
        Sender {
            login: login.map(&mut shared),
            display_name: shared(display_name),
            user_id: user_id.map(&mut shared),
        }
    };
    let mut set = SENDERS.lock().unwrap_or_else(|e| e.into_inner());
    set.get(&key, || Arc::new(key.clone()))
}

/// A shared copy of a badge list (`badges` or `badge-info`).
pub fn badges(badges: &[Badge]) -> Arc<[Badge]> {
    static EMPTY: LazyLock<Arc<[Badge]>> = LazyLock::new(|| Arc::from(Vec::new()));
    if badges.is_empty() {
        return EMPTY.clone();
    }
    let mut set = BADGES.lock().unwrap_or_else(|e| e.into_inner());
    set.get(badges, || Arc::from(badges))
}

/// The emote a message has at a [`chatterino_twitch::EmoteRange`], shared:
/// the Twitch emote with this ID and code
/// (`TwitchEmotes::getOrCreateEmote`), or in another site's chat the one
/// with this image ([`crate::site_chat`]).
pub fn own_emote(id: &str, name: &str) -> Arc<Emote> {
    let mut table = TWITCH_EMOTES.lock().unwrap_or_else(|e| e.into_inner());
    let key = (id.to_owned(), name.to_owned());
    if let Some(emote) = table.map.get(&key) {
        return emote.clone();
    }
    table.sweep(|e| Arc::strong_count(e) > 1);
    let emote = Arc::new(if id.starts_with("https://") {
        crate::site_chat::emote(id, name)
    } else {
        chatterino_providers::twitch::emote(id, name)
    });
    table.map.insert(key, emote.clone());
    emote
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_equal_values() {
        assert!(Arc::ptr_eq(&str("forsen"), &str("forsen")));
        let a = sender(Some("forsen"), "Forsen", Some("22484632"));
        assert!(Arc::ptr_eq(
            &a,
            &sender(Some("forsen"), "Forsen", Some("22484632"))
        ));
        assert!(Arc::ptr_eq(&a.display_name, &str("Forsen")));
        assert!(!Arc::ptr_eq(&a, &sender(Some("forsen"), "forsen", None)));
        let b = vec![Badge {
            name: "subscriber".into(),
            version: "12".into(),
        }];
        assert!(Arc::ptr_eq(&badges(&b), &badges(&b.clone())));
        assert!(Arc::ptr_eq(
            &own_emote("25", "Kappa"),
            &own_emote("25", "Kappa")
        ));
    }
}
