//! Which names more than one person has had in a chat, on sites where names
//! aren't unique.
//!
//! This outlives the scrollback: that only one Bob is left in it doesn't
//! mean that a typed "bob" is about him.

use std::collections::HashMap;
use std::hash::{BuildHasher as _, RandomState};

use crate::Message;

/// A name as people are compared by: without what a mention adds to it.
pub fn plain_name(name: &str) -> String {
    let name = name.trim();
    let name = name.strip_suffix(',').unwrap_or(name);
    name.strip_prefix('@').unwrap_or(name).to_lowercase()
}

/// Everyone who wrote in a chat, as hashes: there can be very many. Two
/// names with the same hash would only look like one that is shared.
#[derive(Debug, Clone, Default)]
pub struct SeenNames {
    hasher: RandomState,
    /// By name, the ID of who has it; `None` when several people have.
    people: HashMap<u64, Option<u64>>,
}

impl SeenNames {
    /// Notes who wrote `msg`.
    pub fn see(&mut self, msg: &Message) {
        let Some(id) = msg.user_id().filter(|id| !id.is_empty()) else {
            return;
        };
        let id = self.hasher.hash_one(id);
        for name in [Some(msg.display_name()), msg.sender_login()] {
            let name = plain_name(name.unwrap_or_default());
            if name.is_empty() {
                continue;
            }
            let person = self
                .people
                .entry(self.hasher.hash_one(&*name))
                .or_insert(Some(id));
            if *person != Some(id) {
                *person = None;
            }
        }
    }

    /// Whether someone other than the user `id` has had the
    /// [plain](plain_name) `name` here.
    pub fn is_shared(&self, name: &str, id: &str) -> bool {
        let person = self.people.get(&self.hasher.hash_one(name));
        person.is_some_and(|person| *person != Some(self.hasher.hash_one(id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_two_people_stay_shared() {
        let mut names = SeenNames::default();
        let mut say = |id: &str, name: &str| {
            let mut msg = Message::system("hi");
            msg.set_sender(Some(&name.to_lowercase()), name, Some(id));
            names.see(&msg);
        };
        for (id, name) in [("1", "@Bob"), ("2", "Al"), ("3", "bob"), ("1", "Bob")] {
            say(id, name);
        }
        say("", "Al");
        assert!(names.is_shared("bob", "1") && names.is_shared("bob", "3"));
        assert!(!names.is_shared("al", "2") && names.is_shared("al", "1"));
        assert!(!names.is_shared("nobody", "1"));
        assert_eq!(plain_name(" @Bob Smith, "), "bob smith");
    }
}
