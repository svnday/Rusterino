//! Applying BetterTTV and 7TV live emote updates to a channel.
//!
//! Ported from `TwitchChannel::addBttvEmote`, `updateBttvEmote`,
//! `removeBttvEmote`, `addSeventvEmote`, `updateSeventvEmote`,
//! `removeSeventvEmote`, `addOrReplaceLiveUpdatesAddRemove` and
//! `tryReplaceLastLiveUpdateAddOrRemove` (`providers/twitch/TwitchChannel.cpp`),
//! `BttvEmotes::addEmote`/`updateEmote`/`removeEmote`,
//! `SeventvEmotes::addEmote`/`updateEmote`/`removeEmote`, and the
//! `liveUpdates*Message` builders and `formatUpdatedEmoteList`
//! (`messages/MessageBuilder.cpp`).

use std::sync::Arc;

use chatterino_providers::{Emote, EmoteMap};
use chrono::{DateTime, Local, TimeDelta};

use crate::{Channel, Message};

/// The last "added/removed emotes" line, which later changes by the same
/// person within 5 seconds are merged into.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LastLiveUpdate {
    /// The message's `seq`.
    seq: Option<u64>,
    platform: String,
    actor: String,
    is_add: bool,
    names: Vec<String>,
}

/// `formatUpdatedEmoteList`: "Added 7TV emote x." or
/// "removed 3 BTTV emotes a, b and c."
pub fn format_updated_emote_list(
    platform: &str,
    names: &[String],
    is_add: bool,
    is_first_word: bool,
) -> String {
    let mut text = match (is_add, is_first_word) {
        (true, true) => "Added",
        (true, false) => "added",
        (false, true) => "Removed",
        (false, false) => "removed",
    }
    .to_owned();
    if names.len() == 1 {
        text.push_str(&format!(" {platform} emote "));
    } else {
        text.push_str(&format!(" {} {platform} emotes ", names.len()));
    }
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            text.push_str(if i + 1 == names.len() { " and " } else { ", " });
        }
        text.push_str(name);
    }
    text.push('.');
    text
}

/// A live update line: "actor text", or the capitalized text alone.
fn live_update_message(actor: &str, text: &str, time: DateTime<Local>) -> Message {
    let full = if actor.is_empty() {
        text.to_owned()
    } else {
        format!("{actor} {text}")
    };
    let mut msg = Message::system(&full);
    msg.time = time;
    if !actor.is_empty() {
        msg.set_sender_login(Some(actor));
    }
    msg
}

/// `findEmote`: by name first if it matches the ID, else by ID.
fn find_emote<'a>(map: &'a EmoteMap, name_hint: &str, id: &str) -> Option<&'a String> {
    if let Some((key, emote)) = map.get_key_value(name_hint)
        && emote.id == id
    {
        return Some(key);
    }
    map.iter().find(|(_, e)| e.id == id).map(|(k, _)| k)
}

impl Channel {
    /// `addOrReplaceLiveUpdatesAddRemove`.
    fn add_or_replace_live_update(
        &mut self,
        is_add: bool,
        platform: &str,
        actor: &str,
        emote_name: &str,
        now: DateTime<Local>,
    ) {
        if self.try_replace_last_live_update(is_add, platform, actor, emote_name, now) {
            return;
        }
        let names = vec![emote_name.to_owned()];
        let text = format_updated_emote_list(platform, &names, is_add, actor.is_empty());
        self.push(live_update_message(actor, &text, now));
        self.live.last_update = LastLiveUpdate {
            seq: self.messages.back().map(|m| m.seq),
            platform: platform.to_owned(),
            actor: actor.to_owned(),
            is_add,
            names,
        };
    }

    /// `tryReplaceLastLiveUpdateAddOrRemove`.
    fn try_replace_last_live_update(
        &mut self,
        is_add: bool,
        platform: &str,
        actor: &str,
        emote_name: &str,
        now: DateTime<Local>,
    ) -> bool {
        let last = &self.live.last_update;
        if last.platform != platform || last.is_add != is_add || last.actor != actor {
            return false;
        }
        let Some(seq) = last.seq else { return false };
        let Some(index) = self.messages.iter().position(|m| m.seq == seq) else {
            return false;
        };
        if self.messages[index].time < now - TimeDelta::seconds(5) {
            return false;
        }
        self.live.last_update.names.push(emote_name.to_owned());
        let text = format_updated_emote_list(
            platform,
            &self.live.last_update.names,
            is_add,
            actor.is_empty(),
        );
        self.replace_at(index, live_update_message(actor, &text, now));
        self.live.last_update.seq = Some(self.messages[index].seq);
        true
    }

    /// `liveUpdatesUpdateEmoteMessage`.
    fn push_rename(&mut self, platform: &str, actor: &str, old: &str, new: &str) {
        let verb = if actor.is_empty() {
            "Renamed"
        } else {
            "renamed"
        };
        let text = format!("{verb} {platform} emote {old} to {new}.");
        self.push(live_update_message(actor, &text, Local::now()));
    }

    /// `liveUpdatesUpdateEmoteSetMessage`: after a 7TV emote set switch.
    pub fn seventv_emote_set_switched(&mut self, actor: &str, set_name: &str, emotes: EmoteMap) {
        self.emotes.seventv = Arc::new(emotes);
        let text = format!("switched the active 7TV Emote Set to \"{set_name}\".");
        self.push(live_update_message(actor, &text, Local::now()));
    }

    /// `addBttvEmote`.
    pub fn add_bttv_emote(&mut self, emote: Emote, now: DateTime<Local>) {
        let name = emote.name.clone();
        let mut map = (*self.emotes.bttv).clone();
        map.insert(name.clone(), Arc::new(emote));
        self.emotes.bttv = Arc::new(map);
        self.add_or_replace_live_update(true, "BTTV", "", &name, now);
    }

    /// `updateBttvEmote`: `update` turns the old emote into the new one, or
    /// returns `None` if nothing changed.
    pub fn update_bttv_emote(
        &mut self,
        emote_id: &str,
        update: impl FnOnce(&Emote) -> Option<Emote>,
    ) {
        let Some(key) = find_emote(&self.emotes.bttv, "", emote_id).cloned() else {
            return;
        };
        let old = self.emotes.bttv[&key].clone();
        let Some(new) = update(&old) else { return };
        let mut map = (*self.emotes.bttv).clone();
        map.remove(&key);
        let new_name = new.name.clone();
        map.insert(new_name.clone(), Arc::new(new));
        self.emotes.bttv = Arc::new(map);
        if old.name != new_name {
            self.push_rename("BTTV", "", &old.name, &new_name);
        }
    }

    /// `removeBttvEmote`.
    pub fn remove_bttv_emote(&mut self, emote_id: &str, now: DateTime<Local>) {
        let Some(key) = find_emote(&self.emotes.bttv, "", emote_id).cloned() else {
            return;
        };
        let mut map = (*self.emotes.bttv).clone();
        let removed = map.remove(&key);
        self.emotes.bttv = Arc::new(map);
        if let Some(removed) = removed {
            self.add_or_replace_live_update(false, "BTTV", "", &removed.name, now);
        }
    }

    /// `addSeventvEmote`: `emote` is `None` when the emote is hidden or
    /// has no images, and then nothing happens.
    pub fn add_seventv_emote(&mut self, emote: Option<Emote>, actor: &str, now: DateTime<Local>) {
        let Some(emote) = emote else { return };
        let name = emote.name.clone();
        let mut map = (*self.emotes.seventv).clone();
        map.insert(name.clone(), Arc::new(emote));
        self.emotes.seventv = Arc::new(map);
        self.add_or_replace_live_update(true, "7TV", actor, &name, now);
    }

    /// `updateSeventvEmote`: a rename. `rename` builds the renamed emote.
    pub fn update_seventv_emote(
        &mut self,
        emote_id: &str,
        old_name: &str,
        new_name: &str,
        actor: &str,
        rename: impl FnOnce(&Emote, &str) -> Emote,
    ) {
        let Some(key) = find_emote(&self.emotes.seventv, new_name, emote_id).cloned() else {
            return;
        };
        let mut map = (*self.emotes.seventv).clone();
        let Some(old) = map.remove(&key) else { return };
        let new = rename(&old, new_name);
        map.insert(new.name.clone(), Arc::new(new));
        self.emotes.seventv = Arc::new(map);
        self.push_rename("7TV", actor, old_name, new_name);
    }

    /// `removeSeventvEmote`.
    pub fn remove_seventv_emote(
        &mut self,
        emote_id: &str,
        emote_name: &str,
        actor: &str,
        now: DateTime<Local>,
    ) {
        let Some(key) = find_emote(&self.emotes.seventv, emote_name, emote_id).cloned() else {
            return;
        };
        let mut map = (*self.emotes.seventv).clone();
        let removed = map.remove(&key);
        self.emotes.seventv = Arc::new(map);
        if let Some(removed) = removed {
            self.add_or_replace_live_update(false, "7TV", actor, &removed.name, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_providers::{ImageSet, Provider};

    fn emote(id: &str, name: &str) -> Emote {
        Emote {
            name: name.into(),
            id: id.into(),
            provider: Provider::SevenTv,
            images: ImageSet::from_urls([None, None, None], [28.0, 28.0]),
            zero_width: false,
            tooltip: String::new(),
            home_page: None,
        }
    }

    fn texts(channel: &Channel) -> Vec<&str> {
        channel.messages.iter().map(|m| &*m.text).collect()
    }

    #[test]
    fn formats_emote_lists() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            format_updated_emote_list("7TV", &names(&["a"]), true, true),
            "Added 7TV emote a."
        );
        assert_eq!(
            format_updated_emote_list("BTTV", &names(&["a", "b", "c"]), false, false),
            "removed 3 BTTV emotes a, b and c."
        );
        assert_eq!(
            format_updated_emote_list("7TV", &names(&["a", "b"]), true, false),
            "added 2 7TV emotes a and b."
        );
    }

    #[test]
    fn merges_quick_changes_by_the_same_person() {
        let mut channel = Channel::new("c");
        let t0 = Local::now();
        channel.add_seventv_emote(Some(emote("1", "a")), "Mod", t0);
        channel.add_seventv_emote(Some(emote("2", "b")), "Mod", t0 + TimeDelta::seconds(2));
        assert_eq!(texts(&channel), ["Mod added 2 7TV emotes a and b."]);
        assert_eq!(channel.messages[0].sender.login.as_deref(), Some("Mod"));
        // Another person, a removal, or 5+ seconds later: a new line.
        channel.add_seventv_emote(Some(emote("3", "c")), "Other", t0 + TimeDelta::seconds(3));
        channel.remove_seventv_emote("3", "c", "Other", t0 + TimeDelta::seconds(3));
        channel.add_seventv_emote(Some(emote("4", "d")), "Other", t0 + TimeDelta::seconds(20));
        assert_eq!(
            texts(&channel),
            [
                "Mod added 2 7TV emotes a and b.",
                "Other added 7TV emote c.",
                "Other removed 7TV emote c.",
                "Other added 7TV emote d."
            ]
        );
        assert!(channel.emotes.seventv.contains_key("a"));
        assert!(!channel.emotes.seventv.contains_key("c"));
        // Hidden emotes do nothing.
        channel.add_seventv_emote(None, "Mod", t0);
        assert_eq!(channel.messages.len(), 4);
    }

    #[test]
    fn renames_and_bttv_changes() {
        let mut channel = Channel::new("c");
        let t0 = Local::now();
        channel.add_bttv_emote(emote("b1", "catJAM"), t0);
        assert_eq!(texts(&channel), ["Added BTTV emote catJAM."]);
        channel.update_bttv_emote("b1", |old| {
            Some(Emote {
                name: "catJAM2".into(),
                ..old.clone()
            })
        });
        assert!(channel.emotes.bttv.contains_key("catJAM2"));
        assert_eq!(texts(&channel)[1], "Renamed BTTV emote catJAM to catJAM2.");
        // Only the author changed: no message.
        channel.update_bttv_emote("b1", |old| Some(old.clone()));
        assert_eq!(channel.messages.len(), 2);
        channel.remove_bttv_emote("b1", t0 + TimeDelta::seconds(60));
        assert_eq!(texts(&channel)[2], "Removed BTTV emote catJAM2.");
        channel.remove_bttv_emote("missing", t0);
        assert_eq!(channel.messages.len(), 3);

        channel.add_seventv_emote(Some(emote("s1", "old")), "", t0);
        channel.update_seventv_emote("s1", "old", "new", "Mod", |e, n| Emote {
            name: n.into(),
            ..e.clone()
        });
        assert!(channel.emotes.seventv.contains_key("new"));
        assert_eq!(
            texts(&channel).last().copied(),
            Some("Mod renamed 7TV emote old to new.")
        );

        channel.seventv_emote_set_switched("Streamer", "Set 2", EmoteMap::new());
        assert!(channel.emotes.seventv.is_empty());
        assert_eq!(
            texts(&channel).last().copied(),
            Some("Streamer switched the active 7TV Emote Set to \"Set 2\".")
        );
    }
}
