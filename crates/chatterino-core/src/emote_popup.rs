//! What the emote picker shows.
//!
//! Ported from `widgets/dialogs/EmotePopup.cpp` (`reloadEmotes`,
//! `filterEmotes`, `filterTwitchEmotes`, `updateFavouriteEmotesAndEmojis`,
//! `findEmote`, `getSearchWordAndTags`) and the emote insertion in
//! `SplitInput::openEmotePopup`. The egui window only draws these rows.

use std::cmp::Ordering;
use std::sync::Arc;

use chatterino_providers::{Emote, EmoteMap};

use crate::Channel;

/// One row of a picker page (each C++ row is a centered message).
#[derive(Debug, Clone)]
pub enum Row {
    /// A section title, e.g. "BetterTTV".
    Title(String),
    /// Emotes, wrapped and centered.
    Emotes(Vec<Arc<Emote>>),
    /// Gray explanatory text.
    Info(String),
    /// Favourite emotes that aren't available here, as clickable names.
    Unavailable(Vec<String>),
}

/// The picker's tabs, in order. Subs is selected when it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Favourite,
    Subs,
    Channel,
    Global,
    Emojis,
}

impl Tab {
    pub const ALL: [Tab; 5] = [
        Tab::Favourite,
        Tab::Subs,
        Tab::Channel,
        Tab::Global,
        Tab::Emojis,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Favourite => "Favourite",
            Tab::Subs => "Subs",
            Tab::Channel => "Channel",
            Tab::Global => "Global",
            Tab::Emojis => "Emojis",
        }
    }
}

const NO_FAVOURITES: &str = "No favourites. You can add them by Ctrl+clicking on an Emote or marking it as favourite in the context menu";
const UNAVAILABLE_EXPLANATION: &str = "Emotes can be unavailable because they are specific for a particular channel, you are no longer subscribed to a channel that provides the emotes or we were unable to verify that you have access to an emote due to network issues.";

/// `compareEmoteStrings`.
fn compare_emote_strings(a: &str, b: &str) -> Ordering {
    match a.to_lowercase().cmp(&b.to_lowercase()) {
        Ordering::Equal => b.cmp(a),
        k => k,
    }
}

/// `makeEmoteMessage(EmoteMap)`: the map's emotes sorted by name.
fn sorted(map: &EmoteMap) -> Vec<Arc<Emote>> {
    let mut emotes: Vec<Arc<Emote>> = map.values().cloned().collect();
    emotes.sort_by(|a, b| compare_emote_strings(&a.name, &b.name));
    emotes
}

/// `addEmotes`: a title, then the emotes (or "No emotes available").
fn add_emotes(rows: &mut Vec<Row>, map: &EmoteMap, title: &str) {
    rows.push(Row::Title(title.to_owned()));
    if map.is_empty() {
        rows.push(Row::Info("No emotes available".to_owned()));
    } else {
        rows.push(Row::Emotes(sorted(map)));
    }
}

/// `EmotePopup::findEmote`: the channel's follower emotes, the account's
/// Twitch emotes, then channel FFZ, BTTV, 7TV, then global FFZ, BTTV, 7TV.
pub fn find_emote(channel: &Channel, name: &str) -> Option<Arc<Emote>> {
    if channel.is_twitch()
        && let Some(emote) = channel.follower_emotes.get(name)
    {
        return Some(emote.clone());
    }
    if channel.is_twitch()
        && let Some(emote) = channel
            .own_twitch_emotes
            .read()
            .ok()
            .and_then(|own| own.emotes.get(name).cloned())
    {
        return Some(emote);
    }
    if let Some(emote) = channel.site_emotes.get(name) {
        return Some(emote.clone());
    }
    let c = &channel.emotes;
    let g = &channel.global_emotes;
    [&c.ffz, &c.bttv, &c.seventv, &g.ffz, &g.bttv, &g.seventv]
        .into_iter()
        .find_map(|map| map.get(name).cloned())
}

/// `addTwitchEmoteSets`: the channel's follower emotes and the current
/// channel's set first in Subs, then the other sets by title, sub-like ones
/// in Subs and the rest in Global.
fn add_twitch_emote_sets(rows: &mut Vec<Row>, channel: &Channel, subs: bool) {
    if subs && !channel.follower_emotes.is_empty() {
        add_emotes(
            rows,
            &channel.follower_emotes,
            &format!("{} (Follower)", channel.name),
        );
    }
    let Ok(own) = channel.own_twitch_emotes.read() else {
        return;
    };
    let current = channel.room_state.room_id.as_deref().unwrap_or_default();
    let is_current = |owner: &str| !owner.is_empty() && owner == current;
    if subs {
        for set in own.sets.iter().filter(|s| is_current(&s.owner_id)) {
            add_emotes(rows, &set.emotes, &set.title);
        }
    }
    for set in own
        .sets
        .iter()
        .filter(|s| !is_current(&s.owner_id) && s.is_sub_like == subs)
    {
        add_emotes(rows, &set.emotes, &set.title);
    }
}

/// The rows of one tab (`EmotePopup::reloadEmotes`).
///
/// Not ported yet: the per-provider enable settings (all on by default in
/// C++).
pub fn page(tab: Tab, channel: &Channel, favourites: &[String]) -> Vec<Row> {
    let mut rows = Vec::new();
    match tab {
        Tab::Favourite => {
            let available: Vec<Arc<Emote>> = favourites
                .iter()
                .filter_map(|name| find_emote(channel, name))
                .collect();
            if available.is_empty() && favourites.is_empty() {
                rows.push(Row::Info(NO_FAVOURITES.to_owned()));
                return rows;
            }
            if !available.is_empty() {
                rows.push(Row::Emotes(available.clone()));
            }
            let unavailable: Vec<String> = favourites
                .iter()
                .filter(|name| !available.iter().any(|e| e.name == **name))
                .cloned()
                .collect();
            if !unavailable.is_empty() {
                rows.push(Row::Info(
                    "Currently unavailable favourite emotes".to_owned(),
                ));
                rows.push(Row::Info(UNAVAILABLE_EXPLANATION.to_owned()));
                rows.push(Row::Unavailable(unavailable));
            }
        }
        Tab::Subs => {
            if channel.is_twitch() {
                add_twitch_emote_sets(&mut rows, channel, true);
                for set in crate::personal_emotes::own_sets(&channel.personal_emotes) {
                    add_emotes(&mut rows, &set, "7TV (Personal)");
                }
            }
            if rows.is_empty() {
                rows.push(Row::Info("no subscription emotes available".to_owned()));
            }
        }
        Tab::Channel => {
            add_emotes(&mut rows, &channel.emotes.bttv, "BetterTTV");
            add_emotes(&mut rows, &channel.emotes.ffz, "FrankerFaceZ");
            add_emotes(&mut rows, &channel.emotes.seventv, "7TV");
        }
        Tab::Global => {
            if channel.is_twitch() {
                add_twitch_emote_sets(&mut rows, channel, false);
            }
            if !channel.site_emotes.is_empty() {
                add_emotes(&mut rows, &channel.site_emotes, channel.platform().name());
            }
            add_emotes(&mut rows, &channel.global_emotes.bttv, "BetterTTV");
            add_emotes(&mut rows, &channel.global_emotes.ffz, "FrankerFaceZ");
            add_emotes(&mut rows, &channel.global_emotes.seventv, "7TV");
        }
        Tab::Emojis => {
            // `loadEmojis`: a title and the emojis for each category.
            let style = crate::emoji::style();
            for (category, emojis) in crate::emoji::emojis().categories() {
                rows.push(Row::Title(category.to_owned()));
                rows.push(Row::Emotes(emojis.map(|e| e.emote(style)).collect()));
            }
        }
    }
    rows
}

/// `getSearchWordAndTags`: the first plain word, and every `tag:x`.
pub fn search_word_and_tags(text: &str) -> (String, Vec<String>) {
    let mut word = String::new();
    let mut tags = Vec::new();
    for part in text.split_whitespace() {
        let tag = part
            .get(..4)
            .filter(|p| p.eq_ignore_ascii_case("tag:"))
            .map(|_| &part[4..])
            .filter(|t| !t.is_empty());
        match tag {
            Some(tag) => tags.push(tag.to_owned()),
            None if word.is_empty() => word = part.to_owned(),
            None => {}
        }
    }
    (word, tags)
}

/// `emoteMatchesSearchAndTags`. Emote tags (7TV) aren't kept yet, so a
/// search with `tag:` matches nothing.
fn matches(emote: &Emote, word: &str, tags: &[String]) -> bool {
    tags.is_empty() && emote.name.to_lowercase().contains(&word.to_lowercase())
}

fn add_filtered(rows: &mut Vec<Row>, map: &EmoteMap, word: &str, tags: &[String], title: &str) {
    let filtered: EmoteMap = map
        .iter()
        .filter(|(_, e)| matches(e, word, tags))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if !filtered.is_empty() {
        rows.push(Row::Title(title.to_owned()));
        rows.push(Row::Emotes(sorted(&filtered)));
    }
}

/// The search results for the search box text (`filterEmotes`). Empty
/// text means "show the tabs".
pub fn search(channel: &Channel, text: &str) -> Vec<Row> {
    let (word, tags) = search_word_and_tags(text);
    let mut rows = Vec::new();
    // filterTwitchEmotes: the follower emotes and the account's sets come
    // first.
    if channel.is_twitch() {
        let title = format!("{} (Follower)", channel.name);
        add_filtered(&mut rows, &channel.follower_emotes, &word, &tags, &title);
    }
    if channel.is_twitch()
        && let Ok(own) = channel.own_twitch_emotes.read()
    {
        for set in &own.sets {
            add_filtered(&mut rows, &set.emotes, &word, &tags, &set.title);
        }
    }
    let g = &channel.global_emotes;
    let c = &channel.emotes;
    let site = channel.platform().name();
    add_filtered(&mut rows, &channel.site_emotes, &word, &tags, site);
    add_filtered(&mut rows, &g.bttv, &word, &tags, "BetterTTV (Global)");
    add_filtered(&mut rows, &g.ffz, &word, &tags, "FrankerFaceZ (Global)");
    add_filtered(&mut rows, &g.seventv, &word, &tags, "7TV (Global)");
    add_filtered(&mut rows, &c.bttv, &word, &tags, "BetterTTV (Channel)");
    add_filtered(&mut rows, &c.ffz, &word, &tags, "FrankerFaceZ (Channel)");
    add_filtered(&mut rows, &c.seventv, &word, &tags, "7TV (Channel)");
    for set in crate::personal_emotes::own_sets(&channel.personal_emotes) {
        add_filtered(&mut rows, &set, &word, &tags, "SevenTV (Personal)");
    }
    if tags.is_empty() {
        let word = word.to_lowercase();
        let style = crate::emoji::style();
        let emojis: Vec<Arc<Emote>> = crate::emoji::emojis()
            .emojis()
            .iter()
            // Those are all lower case.
            .filter(|e| e.short_codes[0].contains(&word))
            .map(|e| e.emote(style))
            .collect();
        if !emojis.is_empty() {
            rows.push(Row::Title("Emojis".to_owned()));
            rows.push(Row::Emotes(emojis));
        }
    }
    rows
}

/// Adds or removes a favourite (`addFavouriteEmote` /
/// `removeFavouriteEmote`). Only emotes that exist can be added.
pub fn toggle_favourite(favourites: &mut Vec<String>, channel: &Channel, name: &str) {
    if let Some(i) = favourites.iter().position(|f| f == name) {
        favourites.remove(i);
    } else if find_emote(channel, name).is_some() {
        favourites.push(name.to_owned());
    }
}

/// Inserts a picked emote at the cursor (a char index), with a space after
/// it and one before it unless there already is one. Returns the new text
/// and cursor.
pub fn insert_emote(text: &str, cursor: usize, name: &str) -> (String, usize) {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor.min(chars.len());
    let mut insert = format!("{name} ");
    if cursor > 0 && !chars[cursor - 1].is_whitespace() {
        insert.insert(0, ' ');
    }
    let mut out: String = chars[..cursor].iter().collect();
    out.push_str(&insert);
    let new_cursor = out.chars().count();
    out.extend(&chars[cursor..]);
    (out, new_cursor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_providers::{ImageSet, Provider};

    fn emote(name: &str) -> Arc<Emote> {
        Arc::new(Emote {
            name: name.to_owned(),
            id: name.to_owned(),
            provider: Provider::Bttv,
            images: ImageSet::from_urls([None, None, None], [28.0, 28.0]),
            zero_width: false,
            tooltip: String::new(),
            home_page: None,
        })
    }

    fn map(names: &[&str]) -> Arc<EmoteMap> {
        Arc::new(names.iter().map(|n| ((*n).to_owned(), emote(n))).collect())
    }

    fn channel() -> Channel {
        let mut c = Channel::new("forsen");
        c.emotes.bttv = map(&["forsenE", "LUL", "LuL"]);
        c.global_emotes.seventv = map(&["Clap", "catJAM"]);
        c
    }

    fn names(row: &Row) -> Vec<&str> {
        match row {
            Row::Emotes(e) => e.iter().map(|e| e.name.as_str()).collect(),
            _ => vec![],
        }
    }

    #[test]
    fn channel_page_sorts_and_marks_empty_providers() {
        let rows = page(Tab::Channel, &channel(), &[]);
        assert!(matches!(&rows[0], Row::Title(t) if t == "BetterTTV"));
        // compareEmoteStrings: LuL before LUL.
        assert_eq!(names(&rows[1]), ["forsenE", "LuL", "LUL"]);
        assert!(matches!(&rows[3], Row::Info(t) if t == "No emotes available"));
    }

    #[test]
    fn favourites_page() {
        let c = channel();
        assert!(
            matches!(&page(Tab::Favourite, &c, &[])[0], Row::Info(t) if t.starts_with("No favourites"))
        );
        let rows = page(Tab::Favourite, &c, &["Clap".into(), "gone".into()]);
        assert_eq!(names(&rows[0]), ["Clap"]);
        assert!(matches!(&rows[3], Row::Unavailable(n) if n == &["gone".to_owned()]));

        let mut favs = Vec::new();
        toggle_favourite(&mut favs, &c, "Clap");
        toggle_favourite(&mut favs, &c, "nope");
        assert_eq!(favs, ["Clap"]);
        toggle_favourite(&mut favs, &c, "Clap");
        assert!(favs.is_empty());
    }

    #[test]
    fn searches_all_providers() {
        let rows = search(&channel(), "l");
        assert!(matches!(&rows[0], Row::Title(t) if t == "7TV (Global)"));
        assert_eq!(names(&rows[1]), ["Clap"]);
        assert!(matches!(&rows[2], Row::Title(t) if t == "BetterTTV (Channel)"));
        assert_eq!(names(&rows[3]), ["LuL", "LUL"]);
        assert!(search(&channel(), "x tag:foo").is_empty());
    }

    #[test]
    fn searches_emojis_by_their_first_name() {
        let codes = |text: &str| -> Vec<String> {
            let rows = search(&channel(), text);
            let title = rows
                .iter()
                .position(|r| matches!(r, Row::Title(t) if t == "Emojis"));
            let Some(title) = title else {
                return Vec::new();
            };
            assert_eq!(title + 2, rows.len(), "one list, after the emotes");
            let Row::Emotes(emojis) = &rows[title + 1] else {
                panic!("no emojis under the title");
            };
            let code = |e: &Arc<Emote>| e.tooltip.lines().next().unwrap().to_owned();
            emojis.iter().map(code).collect()
        };
        assert_eq!(codes("Thinking"), [":thinking_face:"]);
        assert!(codes("lul").is_empty());
        assert!(codes("thinking tag:foo").is_empty());
        // Another name of "+1".
        assert!(codes("thumbsup").is_empty());
        assert_eq!(codes("+1")[..2], [":+1:", ":+1_tone1:"]);
    }

    fn with_own_emotes() -> Channel {
        let c = channel();
        let e = |id: &str, name: &str, kind: &str, owner: &str| chatterino_helix::UserEmote {
            id: id.into(),
            name: name.into(),
            emote_type: kind.into(),
            emote_set_id: "s".into(),
            owner_id: owner.into(),
        };
        let list = [
            e("25", "Kappa", "globals", "0"),
            e("1", "aaaHi", "subscriptions", "1"),
            e("2", "zzzHi", "subscriptions", "2"),
            e("3", "hereHi", "subscriptions", "3"),
        ];
        let names = [("1", "aaa"), ("2", "zzz"), ("3", "here")]
            .map(|(i, n)| (i.to_owned(), n.to_owned()))
            .into();
        *c.own_twitch_emotes.write().unwrap() =
            crate::own_emotes::OwnTwitchEmotes::build(&list, &names);
        c
    }

    #[test]
    fn twitch_sets_fill_subs_and_global() {
        let mut c = with_own_emotes();
        c.room_state.room_id = Some("3".into());
        let titles = |rows: &[Row]| -> Vec<String> {
            rows.iter()
                .filter_map(|r| match r {
                    Row::Title(t) => Some(t.clone()),
                    _ => None,
                })
                .collect()
        };
        // The current channel's set first, then by title.
        assert_eq!(titles(&page(Tab::Subs, &c, &[])), ["here", "aaa", "zzz"]);
        c.follower_emotes.insert(
            "fFollow".to_owned(),
            Arc::new(chatterino_providers::twitch::emote("9", "fFollow")),
        );
        assert_eq!(titles(&page(Tab::Subs, &c, &[]))[0], "forsen (Follower)");
        assert!(matches!(&search(&c, "ffol")[0], Row::Title(t) if t == "forsen (Follower)"));
        assert!(find_emote(&c, "fFollow").is_some());
        assert_eq!(titles(&page(Tab::Global, &c, &[]))[0], "Twitch");
        assert_eq!(names(&search(&c, "kap")[1]), ["Kappa"]);
        assert!(find_emote(&c, "aaaHi").is_some());
    }

    #[test]
    fn parses_search_tags() {
        assert_eq!(
            search_word_and_tags("cat tag:dance more TAG:cute"),
            (
                "cat".to_owned(),
                vec!["dance".to_owned(), "cute".to_owned()]
            )
        );
    }

    #[test]
    fn inserts_with_spacing() {
        assert_eq!(insert_emote("hi", 2, "Clap"), ("hi Clap ".into(), 8));
        assert_eq!(insert_emote("hi ", 3, "Clap"), ("hi Clap ".into(), 8));
        assert_eq!(insert_emote("", 0, "Clap"), ("Clap ".into(), 5));
        assert_eq!(insert_emote("ab", 1, "Clap"), ("a Clap b".into(), 7));
    }
}
