//! Highlights and filters. Here all highlights are one list; Moltorino has
//! the lists Chatterino had before, one per kind, and adds lists of words
//! and highlights for only some channels.

use std::sync::LazyLock;

use chatterino_core::filters::FilterRecord;
use chatterino_core::highlights::{
    Background, Highlight, HighlightSettings, Kind, Outcome, Rgba, migrate_legacy,
};
use chatterino_settings::{Settings, keys};
use regex::Regex;
use serde_json::{Value, json};

use super::quoted;
use super::source::{Entry, Source, as_list};

const DEFAULT_SOUND: &str = "001-ping2";

/// What the "Add" buttons of Chatterino's settings pages start with.
const PLACEHOLDERS: [&str; 2] = ["my phrase", "highlighted user"];

#[derive(Default)]
pub(super) struct Highlights {
    /// The app's own highlights, with only what the user changed.
    builtins: Vec<Highlight>,
    phrases: Vec<Highlight>,
    users: Vec<Highlight>,
    badges: Vec<Highlight>,
    /// Highlights that can't work here.
    pub left_out: Vec<String>,
}

/// Reads the highlights, already in the form they have here.
pub(super) fn read(source: &Source) -> Highlights {
    let mut found = Highlights::default();
    let new_list = source.get(HighlightSettings::HIGHLIGHTS_PATH);
    // Moltorino doesn't have the one list. One in its file is from another
    // Chatterino that used the same folder once.
    if new_list.is_some() && !source.is_moltorino() {
        for highlight in as_list(new_list).iter().filter_map(Highlight::from_json) {
            let group = match highlight.kind {
                Kind::Message { .. } | Kind::Filter { .. } => &mut found.phrases,
                Kind::User { .. } => &mut found.users,
                Kind::Badge { .. } => &mut found.badges,
                _ => &mut found.builtins,
            };
            group.push(highlight);
        }
        found.builtins.iter_mut().for_each(keep_changes);
        for group in [&mut found.phrases, &mut found.users, &mut found.badges] {
            group.retain(Highlight::can_match);
        }
        rewrite_chats(&mut found.phrases);
        return found;
    }
    found.builtins = builtins(source);
    let sounds = Sounds::of(source);
    for value in source.list("/highlighting/highlights") {
        let entry = Entry(value);
        let pattern = entry.text("pattern");
        if skipped(pattern) {
            continue;
        }
        let whole_words = !entry.flag("regex").unwrap_or(false);
        let case_sensitive = entry.flag("case").unwrap_or(false);
        let kind = match Channels::of_entry(entry) {
            Channels::All => Some(Kind::Message {
                pattern: pattern.to_owned(),
                regex: Some(!whole_words),
                case_sensitive: Some(case_sensitive),
            }),
            channels => {
                let regex = if whole_words {
                    words(&[pattern])
                } else {
                    pattern.to_owned()
                };
                channels.filter(OTHERS_TEXT, &regex, case_sensitive)
            }
        };
        let outcome = outcome(entry, &sounds, true);
        found.add(kind, "", pattern, outcome, |found| &mut found.phrases);
    }
    for value in source.list("/highlighting/wordLists") {
        word_list(Entry(value), &sounds, &mut found);
    }
    for value in source.list("/highlighting/users") {
        let entry = Entry(value);
        let name = entry.text("pattern").trim();
        if skipped(name) {
            continue;
        }
        let regex = entry.flag("regex").unwrap_or(false);
        let kind = match Channels::of_entry(entry) {
            Channels::All if !regex => Some(Kind::User {
                username: name.to_owned(),
            }),
            channels => {
                let pattern = if regex {
                    name.to_owned()
                } else {
                    format!("^{}$", regex::escape(name))
                };
                let case_sensitive = regex && entry.flag("case").unwrap_or(false);
                channels.filter(AUTHOR, &pattern, case_sensitive)
            }
        };
        let outcome = outcome(entry, &sounds, true);
        found.add(kind, "", name, outcome, |found| &mut found.users);
    }
    for value in source.list("/highlighting/badges") {
        let entry = Entry(value);
        let badge = entry.text("name");
        if badge.is_empty() {
            continue;
        }
        let kind = Kind::Badge {
            badge_name: badge.to_owned(),
        };
        let name = entry.text("displayName");
        let outcome = outcome(entry, &sounds, false);
        found.add(Some(kind), name, badge, outcome, |found| &mut found.badges);
    }
    found
}

fn skipped(pattern: &str) -> bool {
    pattern.is_empty() || PLACEHOLDERS.contains(&pattern)
}

/// What a merge did.
#[derive(Default)]
pub(super) struct Merged {
    /// How many highlights are new.
    pub added: usize,
    /// How many that were here got something set.
    pub filled: usize,
    /// How many of the app's own are set differently here.
    pub kept: usize,
}

impl Highlights {
    /// Adds a highlight if it can work here; `shown` is what the user knows
    /// it by. Returns the new one.
    fn add(
        &mut self,
        kind: Option<Kind>,
        name: &str,
        shown: &str,
        outcome: Outcome,
        group: impl Fn(&mut Self) -> &mut Vec<Highlight>,
    ) -> Option<&mut Highlight> {
        let highlight = kind.map(|kind| Highlight {
            name: name.to_owned(),
            outcome,
            ..Highlight::user_defined(kind)
        });
        let Some(highlight) = highlight.filter(Highlight::can_match) else {
            self.left_out
                .push(format!("the highlight {}", quoted(shown)));
            return None;
        };
        let group = group(self);
        group.push(highlight);
        group.last_mut()
    }

    /// Adds what's missing.
    pub fn merge(&self, settings: &mut Settings) -> Merged {
        let saved = settings.get_raw(HighlightSettings::HIGHLIGHTS_PATH);
        let mut here = HighlightSettings::from_values(saved, None);
        here.cleanup();
        let mut merged = Merged::default();
        for theirs in &self.builtins {
            if let Some(mine) = here.highlights.iter_mut().find(|h| h.id == theirs.id) {
                let (filled, differs) = fill_in(mine, theirs);
                merged.filled += usize::from(filled);
                merged.kept += usize::from(differs);
            }
        }
        // Where Chatterino puts each kind in the list; the first highlight
        // that matches a message colors it. Never before the user's own.
        for (group, place) in [
            (&self.phrases, "yourmessages"),
            (&self.users, "subscribedthread"),
            (&self.badges, "announcements"),
        ] {
            let list = &mut here.highlights;
            let mut have: Vec<_> = list.iter().map(identity).collect();
            let mut new: Vec<&Highlight> = Vec::new();
            for highlight in group {
                let id = identity(highlight);
                if !have.contains(&id) {
                    have.push(id);
                    new.push(highlight);
                }
            }
            let place = list.iter().position(|h| h.id == place);
            let own = list.iter().rposition(|h| h.kind.is_user_defined());
            let at = place.unwrap_or(list.len()).max(own.map_or(0, |i| i + 1));
            merged.added += new.len();
            list.splice(at..at, new.into_iter().cloned());
        }
        if merged.added + merged.filled > 0 {
            let value = here.highlights_value();
            settings.set_raw(HighlightSettings::HIGHLIGHTS_PATH, value);
        }
        merged
    }
}

/// Changes the highlights that version 0.4.1 or older brought over for some
/// chats only, for [`rewrite_chats`]. Just once: a filter that is written so
/// later means what it says. Those versions didn't note theirs.
///
/// Saved right away: an app that closes with something unsaved writes all of
/// its settings, over what another open copy of the app has saved meanwhile.
pub fn update_imported(settings: &mut Settings) {
    let before = settings.get(&keys::CURRENT_VERSION);
    settings.set(&keys::CURRENT_VERSION, env!("CARGO_PKG_VERSION").to_owned());
    if before.is_empty() {
        let saved = settings.get_raw(HighlightSettings::HIGHLIGHTS_PATH);
        let mut here = HighlightSettings::from_values(saved, None);
        if rewrite_chats(&mut here.highlights) > 0 {
            let value = here.highlights_value();
            settings.set_raw(HighlightSettings::HIGHLIGHTS_PATH, value);
        }
    }
    settings.save();
}

/// Makes highlights that [`Channels::filter`] wrote up to version 0.4.1 say
/// what it writes now, or they would go off in the Kick chat of that name
/// too. Returns how many.
fn rewrite_chats(highlights: &mut [Highlight]) -> usize {
    let mut count = 0;
    for highlight in highlights {
        let Kind::Filter { filter_text } = &mut highlight.kind else {
            continue;
        };
        if let Some((chats, condition)) = chats_now(filter_text) {
            *filter_text = format!("{chats}{condition}");
            count += 1;
        }
    }
    count
}

/// The two parts of a filter that [`Channels::filter`] wrote up to version
/// 0.4.1, the one about its chats as it is written now. A name without a
/// site was only the chat on Twitch then.
fn chats_now(filter_text: &str) -> Option<(String, &str)> {
    static WRITTEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)^(!?)\(\{"([^{}]+)"\} contains channel\.name\) && (.+)$"#)
            .expect("valid regex")
    });
    let (_, [not, names, condition]) = WRITTEN.captures(filter_text)?.extract();
    let is_ours = [OTHERS_TEXT, AUTHOR].iter().any(|what| {
        let rest = condition.strip_prefix(what);
        rest.is_some_and(|rest| rest.starts_with(" match r"))
    });
    let names: Vec<_> = names.split("\", \"").map(str::to_owned).collect();
    let chats = format!("{not}({}) && ", in_chats(&names));
    (is_ours && !filter_text.starts_with(&chats)).then_some((chats, condition))
}

/// What makes two highlights the same one.
fn identity(highlight: &Highlight) -> Value {
    match &highlight.kind {
        Kind::Message {
            pattern,
            regex,
            case_sensitive,
        } => {
            let case_sensitive = case_sensitive.unwrap_or(false);
            let regex = regex.unwrap_or(false);
            let pattern = if case_sensitive || regex {
                pattern.clone()
            } else {
                pattern.to_lowercase()
            };
            json!(["message", pattern, regex, case_sensitive])
        }
        Kind::User { username } => json!(["user", username.to_lowercase()]),
        Kind::Badge { badge_name } => {
            let mut badges: Vec<_> = badge_name.split(',').map(str::to_lowercase).collect();
            badges.sort();
            json!(["badge", badges])
        }
        Kind::Filter { filter_text } => json!(["filter", filter_text]),
        _ => json!([highlight.id]),
    }
}

/// Sets what is unset in `mine`. Returns whether that was anything, and
/// whether something is set differently.
fn fill_in(mine: &mut Highlight, theirs: &Highlight) -> (bool, bool) {
    fn field<T: Clone + PartialEq>(mine: &mut Option<T>, theirs: &Option<T>) -> (bool, bool) {
        match (&mine, theirs) {
            (None, Some(_)) => {
                mine.clone_from(theirs);
                (true, false)
            }
            (Some(mine), Some(theirs)) => (false, mine != theirs),
            _ => (false, false),
        }
    }
    let mut fields = vec![
        field(&mut mine.enabled, &theirs.enabled),
        field(
            &mut mine.outcome.show_in_mentions,
            &theirs.outcome.show_in_mentions,
        ),
        field(&mut mine.outcome.alert, &theirs.outcome.alert),
        field(&mut mine.outcome.sound, &theirs.outcome.sound),
        field(
            &mut mine.outcome.background_color,
            &theirs.outcome.background_color,
        ),
    ];
    if let (
        Kind::Announcements {
            override_colored_announcements: mine,
        },
        Kind::Announcements {
            override_colored_announcements: theirs,
        },
    ) = (&mut mine.kind, &theirs.kind)
    {
        fields.push(field(mine, theirs));
    }
    (
        fields.iter().any(|(filled, _)| *filled),
        fields.iter().any(|(_, differs)| *differs),
    )
}

/// Unsets everything that is what this app does anyway.
fn keep_changes(highlight: &mut Highlight) {
    let info = highlight.kind.info();
    let Highlight {
        enabled, outcome, ..
    } = highlight;
    enabled.take_if(|on| *on == info.enabled);
    outcome
        .show_in_mentions
        .take_if(|on| *on == info.show_in_mentions);
    outcome.alert.take_if(|on| *on == info.alert);
    outcome
        .sound
        .take_if(|sound| sound.as_str() == info.sound.unwrap_or_default());
    outcome
        .background_color
        .take_if(|color| *color == Background::Color(info.color));
    if let Kind::Announcements {
        override_colored_announcements,
    } = &mut highlight.kind
    {
        override_colored_announcements.take_if(|on| !*on);
    }
}

/// The app's own highlights: whispers, subscriptions and so on.
fn builtins(source: &Source) -> Vec<Highlight> {
    const SELF: &str = "/highlighting/selfHighlight/enableSound";
    const THREAD: &str = "/highlighting/thread/enableSound";
    let get = |path: &str| -> Option<Value> {
        // Read by `read`, which knows Moltorino's additions to them.
        if matches!(
            path,
            "/highlighting/highlights" | "/highlighting/users" | "/highlighting/badges"
        ) {
            return None;
        }
        // These two make a sound unless that was turned off.
        for (switch, sound) in [
            (SELF, "/highlighting/selfHighlightSoundUrl"),
            (THREAD, "/highlighting/threadHighlightSoundUrl"),
        ] {
            if path == switch && source.get(switch).is_none() && source.get(sound).is_some() {
                return Some(json!(true));
            }
        }
        let value = source.get(path)?;
        // To Chatterino a color it can't read is no choice at all.
        let is_color = path.ends_with("Color") || path.ends_with("/color");
        (!is_color || value.as_str().and_then(Rgba::parse).is_some()).then(|| value.clone())
    };
    let mut all = migrate_legacy(&get);
    let sounds = Sounds::of(source);
    let color_of = |all: &[Highlight], id: &str| {
        let highlight = all.iter().find(|h| h.id == id);
        highlight.and_then(|h| h.outcome.background_color)
    };
    let subscriptions = color_of(&all, "subscriptions");
    for highlight in &mut all {
        if let Some(sound) = &mut highlight.outcome.sound
            && !sound.is_empty()
        {
            *sound = sounds.sound(if sound == DEFAULT_SOUND { "" } else { sound });
        }
        match highlight.kind {
            // Always gray in Moltorino.
            Kind::LowTrustUser => highlight.outcome.background_color = None,
            // Drawn like a subscription there.
            Kind::UncategorizedNotification => highlight.outcome.background_color = subscriptions,
            _ => {}
        }
        keep_changes(highlight);
    }
    all
}

/// The sounds of highlights that have one but don't say which.
struct Sounds {
    default: String,
}

impl Sounds {
    fn of(source: &Source) -> Self {
        let own = source
            .text("/highlighting/highlightSoundPath")
            .filter(|path| std::path::Path::new(path).is_file());
        Self {
            default: own.unwrap_or(DEFAULT_SOUND).to_owned(),
        }
    }

    fn sound(&self, url: &str) -> String {
        if url.is_empty() {
            self.default.clone()
        } else if url.starts_with("qrc:") || url.starts_with("http") {
            // Chatterino's built-in sound; nothing is ever downloaded.
            DEFAULT_SOUND.to_owned()
        } else {
            url.to_owned()
        }
    }
}

/// What a highlight does. `mentions`: whether one that doesn't say shows
/// its messages in the mentions tab.
fn outcome(entry: Entry, sounds: &Sounds, mentions: bool) -> Outcome {
    let sound = if entry.flag("sound").unwrap_or(false) {
        sounds.sound(entry.text("soundUrl"))
    } else {
        String::new()
    };
    let default = Kind::User {
        username: String::new(),
    };
    let color = Rgba::parse(entry.text("color")).unwrap_or(default.info().color);
    Outcome {
        show_in_mentions: Some(entry.flag("showInMentions").unwrap_or(mentions)),
        alert: Some(entry.flag("alert").unwrap_or(true)),
        sound: Some(sound),
        background_color: Some(Background::Color(color)),
    }
}

/// The channels a highlight works in, by their names in filters.
enum Channels {
    All,
    Only(Vec<String>),
    Except(Vec<String>),
}

impl Channels {
    fn of_entry(entry: Entry) -> Self {
        let scope = entry.text("channelScope").to_lowercase();
        if scope.is_empty() {
            // How it was saved before there were channels of other sites.
            let except = names(entry.texts("ExcludedChannels"));
            if entry.flag("global") == Some(false) {
                let mut only = names(entry.texts("channels"));
                only.retain(|name| !except.contains(name));
                return Self::Only(only);
            }
            return Self::Except(except).simplified();
        }
        let targets = names(entry.texts("channelTargets"));
        match scope.as_str() {
            "only" | "include" => Self::Only(targets),
            "except" | "exclude" => Self::Except(targets).simplified(),
            _ => Self::All,
        }
    }

    fn simplified(self) -> Self {
        match self {
            Self::Except(names) if names.is_empty() => Self::All,
            other => other,
        }
    }

    /// A highlight for messages in these channels, `what` of which matches
    /// `pattern`. `None` when there is no channel left it could work in, or
    /// the pattern isn't valid here.
    fn filter(&self, what: &str, pattern: &str, case_sensitive: bool) -> Option<Kind> {
        if !is_valid(pattern, case_sensitive) {
            return None;
        }
        let condition = format!("{what} match {}", regex_literal(pattern, case_sensitive));
        let filter_text = match self {
            Self::All => condition,
            Self::Only(names) if names.is_empty() => return None,
            Self::Only(names) => format!("({}) && {condition}", in_chats(names)),
            Self::Except(names) => format!("!({}) && {condition}", in_chats(names)),
        };
        Some(Kind::Filter { filter_text })
    }
}

/// Whether a message is in one of these chats. A name without a site means
/// the one on Twitch, but in a filter it also is that name on Kick.
fn in_chats(names: &[String]) -> String {
    let list = |names: &[&String]| {
        let names: Vec<_> = names.iter().map(|name| format!("\"{name}\"")).collect();
        format!("{{{}}} contains channel.name", names.join(", "))
    };
    let (twitch_only, others): (Vec<_>, Vec<_>) = names
        .iter()
        .partition(|name| !name.contains(':') && !names.contains(&format!("kick:{name}")));
    if twitch_only.is_empty() {
        return list(&others);
    }
    let twitch_only = format!("{} && !(channel.name contains \":\")", list(&twitch_only));
    if others.is_empty() {
        return twitch_only;
    }
    format!("({twitch_only}) || ({})", list(&others))
}

/// The text of messages that aren't the user's own: phrases and word lists
/// never match those, but filters do.
const OTHERS_TEXT: &str = "!author.self && message.content";

/// Who wrote a message.
const AUTHOR: &str = "author.login";

/// Whether `pattern` works as a regex here. In a filter one that doesn't
/// just never matches.
fn is_valid(pattern: &str, case_sensitive: bool) -> bool {
    Highlight::user_defined(Kind::Message {
        pattern: pattern.to_owned(),
        regex: Some(true),
        case_sensitive: Some(case_sensitive),
    })
    .can_match()
}

/// Moltorino's channel names (`twitch:forsen`, `any:forsen`) as filters
/// here have them. Sites that aren't supported here are left out.
fn names<'a>(targets: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut names = Vec::new();
    for target in targets {
        // Saved without a site, it's the channel of that name on any.
        let (site, name) = target.split_once(':').unwrap_or(("any", target));
        let name = name.trim_start_matches(['#', '@']).to_lowercase();
        if name.is_empty() || !name.chars().all(chatterino_youtube::is_name_char) {
            continue;
        }
        let site = site.to_lowercase();
        let any = matches!(site.as_str(), "any" | "all");
        if any || site == "twitch" {
            names.push(name.clone());
        }
        if any || site == "kick" {
            names.push(format!("kick:{name}"));
        }
        if any || site == "youtube" {
            // It isn't said which of these the name is.
            let kinds = ["@", "channel/", "watch/"];
            names.extend(kinds.map(|kind| format!("youtube:{kind}{name}")));
        }
    }
    names
}

/// One of Moltorino's word lists as a highlight. Regexes that name one of
/// their groups or refer to it each get a highlight of their own: joined
/// with others that could be some other regex's group.
fn word_list(entry: Entry, sounds: &Sounds, found: &mut Highlights) {
    let mut terms: Vec<_> = entry.texts("terms").collect();
    if terms.is_empty() {
        return;
    }
    let name = entry.text("name").trim();
    let shown = if name.is_empty() { terms[0] } else { name };
    let case_sensitive = entry.flag("case").unwrap_or(false);
    let patterns = if entry.flag("regex").unwrap_or(false) {
        let all = terms.len();
        terms.retain(|term| is_valid(term, case_sensitive));
        match all - terms.len() {
            0 => {}
            _ if terms.is_empty() => {
                let shown = quoted(shown);
                found.left_out.push(format!("the highlight {shown}"));
                return;
            }
            n => {
                let regexes = if n == 1 { "regex" } else { "regexes" };
                let shown = quoted(shown);
                (found.left_out).push(format!("{n} {regexes} of the word list {shown}"));
            }
        }
        let (own, joined): (Vec<&str>, Vec<&str>) =
            terms.into_iter().partition(|term| needs_its_groups(term));
        let mut patterns = join(&joined, case_sensitive);
        patterns.extend(own.into_iter().map(str::to_owned));
        patterns
    } else {
        vec![words(&terms)]
    };
    let platform = entry.text("platform").to_lowercase();
    let site = if platform.is_empty() || platform == "all" {
        "any"
    } else {
        &platform
    };
    let targets: Vec<String> = entry
        .texts("channels")
        .map(|name| match name.contains(':') {
            true => name.to_owned(),
            false => format!("{site}:{name}"),
        })
        .collect();
    let everywhere = targets.is_empty() && site == "any";
    // For a whole site there is no list of its channels.
    let channels = Channels::Only(names(targets.iter().map(String::as_str)));
    let outcome = Outcome {
        show_in_mentions: Some(entry.flag("showInMentions").unwrap_or(false)),
        alert: Some(entry.flag("alert").unwrap_or(false)),
        ..outcome(entry, sounds, false)
    };
    for pattern in patterns {
        let kind = if everywhere {
            Some(Kind::Message {
                pattern,
                regex: Some(true),
                case_sensitive: Some(case_sensitive),
            })
        } else {
            channels.filter(OTHERS_TEXT, &pattern, case_sensitive)
        };
        let outcome = outcome.clone();
        let added = found.add(kind, shown, shown, outcome, |found| &mut found.phrases);
        let Some(added) = added else {
            // There is no channel for it, and they're the same for all.
            return;
        };
        added.enabled = entry.flag("enabled").filter(|on| !on);
    }
}

/// As few regexes as possible for any of `terms`, which are valid by
/// themselves. Joined they may not be: there is a limit to a regex's size,
/// and a comment in one would go on into the next.
fn join(terms: &[&str], case_sensitive: bool) -> Vec<String> {
    let [first, rest @ ..] = terms else {
        return Vec::new();
    };
    if rest.is_empty() {
        return vec![(*first).to_owned()];
    }
    let grouped: Vec<_> = terms.iter().map(|term| format!("(?:{term})")).collect();
    let joined = grouped.join("|");
    if is_valid(&joined, case_sensitive) {
        return vec![joined];
    }
    let (left, right) = terms.split_at(terms.len() / 2);
    let mut patterns = join(left, case_sensitive);
    patterns.extend(join(right, case_sensitive));
    patterns
}

fn needs_its_groups(pattern: &str) -> bool {
    static GROUP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\[1-9kg]|\(\?(?:[(&R]|[+-]?[0-9]|P[=>]|P?<[A-Za-z_])").expect("valid regex")
    });
    GROUP.is_match(pattern)
}

/// A regex for any of `texts` as whole words, as phrases match them.
fn words(texts: &[&str]) -> String {
    let texts: Vec<_> = texts.iter().map(|text| regex::escape(text)).collect();
    format!(r"(?:\b|\s|^)(?:{})(?:\b|\s|$)", texts.join("|"))
}

/// A regex as filters write it.
fn regex_literal(pattern: &str, case_sensitive: bool) -> String {
    let flag = if case_sensitive { "" } else { "i" };
    format!("r{flag}\"{}\"", pattern.replace('"', "\\\""))
}

/// Moltorino's filters, with what it calls differently renamed. Also the
/// names of those that use something this app doesn't have: in a split such
/// a filter would hide every message.
pub(super) fn filters(source: &Source) -> (Vec<Value>, Vec<String>) {
    let (mut filters, mut left_out) = (Vec::new(), Vec::new());
    for value in source.list(chatterino_core::filters::FILTERS_PATH) {
        let entry = Entry(value);
        let (name, text, id) = (entry.text("name"), entry.text("filter"), entry.text("id"));
        if text.is_empty() || id.is_empty() {
            continue;
        }
        let record = filter_text(text).map(|text| FilterRecord::with_id(name, &text, id));
        match record.filter(FilterRecord::valid) {
            Some(record) => filters.push(record.to_json()),
            None => left_out.push(format!("the filter {}", quoted(name))),
        }
    }
    (filters, left_out)
}

/// `None` for a filter that compares with one of Moltorino's names for a
/// kind of client in a way that isn't understood here.
fn filter_text(text: &str) -> Option<String> {
    static COMPARED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)moltorino\.client_detection\s*(==|!=)\s*"(web|abnormal)""#)
            .expect("valid regex")
    });
    static NAMED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)"(web|abnormal)""#).expect("valid regex"));
    const THERE: &str = "moltorino.client_detection";
    const HERE: &str = "technorino.client_detection";
    let rest = COMPARED.replace_all(text, "");
    if rest.contains(THERE) && NAMED.is_match(&rest) {
        return None;
    }
    let text = COMPARED.replace_all(text, |found: &regex::Captures| {
        let (operator, client) = (&found[1], found[2].to_lowercase());
        if client == "web" {
            return format!("{HERE} {operator} \"Webchat\"");
        }
        // Two kinds here.
        let not = if operator == "!=" { "!" } else { "" };
        format!("{not}({{\"Abnormal\", \"MobileNew\"}} contains {HERE})")
    });
    Some(text.replace(THERE, HERE))
}

#[cfg(test)]
mod tests {
    use chatterino_core::filters::Filter;

    use super::*;

    #[test]
    fn filters_say_what_they_said() {
        for (text, expected) in [
            ("author.subbed", "author.subbed"),
            (
                r#"moltorino.client_detection == "Web""#,
                r#"technorino.client_detection == "Webchat""#,
            ),
            (
                r#"!flags.reply && moltorino.client_detection != "Abnormal""#,
                r#"!flags.reply && !({"Abnormal", "MobileNew"} contains technorino.client_detection)"#,
            ),
            (
                r#"moltorino.client_detection == "Android""#,
                r#"technorino.client_detection == "Android""#,
            ),
        ] {
            let converted = filter_text(text).unwrap();
            assert_eq!(converted, expected);
            assert!(Filter::parse(&converted).is_ok(), "{converted}");
        }
        for text in [
            r#"{"Web", "Android"} contains moltorino.client_detection"#,
            r#""abnormal" == moltorino.client_detection"#,
        ] {
            assert_eq!(filter_text(text), None, "{text}");
        }
    }

    #[test]
    fn channel_names() {
        let targets = ["twitch:Forsen", "kick:xqc", "youtube:some.one", "tiktok:x"];
        assert_eq!(
            names(targets.into_iter()),
            [
                "forsen",
                "kick:xqc",
                "youtube:@some.one",
                "youtube:channel/some.one",
                "youtube:watch/some.one",
            ]
        );
        for any in ["any:#both", "both"] {
            let names = names([any].into_iter());
            assert_eq!(names[..3], ["both", "kick:both", "youtube:@both"]);
        }
        let names = names(["youtube:@한국", "youtube:l·l", "youtube:a\"b"].into_iter());
        assert_eq!(names.len(), 6);
        assert!(names.contains(&"youtube:@한국".to_owned()));
    }

    /// The highlights for one entry of `list` in Moltorino's settings.
    fn read_one(list: &str, entry: Value) -> Highlights {
        let mut settings = Settings::in_memory();
        settings.set_raw(list, json!([entry]));
        let dir = std::path::PathBuf::new();
        read(&Source { dir, settings })
    }

    /// Whether `highlight` is set off by what `login` writes in `channel`.
    fn matches(highlight: &Highlight, channel: &str, login: &str, text: &str) -> bool {
        use chatterino_core::highlights::{CheckParams, HighlightController};
        let settings = HighlightSettings {
            highlights: vec![highlight.clone()],
            blacklist: Vec::new(),
            block_domain: None,
        };
        let mut message = chatterino_core::Message::system(text);
        message.channel = channel.into();
        message.set_sender(Some(login), "Name", None);
        let own = login == "me";
        HighlightController::new(&settings, Some("me"))
            .check(&CheckParams {
                sender_login: login,
                text,
                badges: &[],
                traits: Default::default(),
                is_self: own,
                subscription_color: None,
                filter_context: Some(&chatterino_core::filters::MessageContext {
                    message: &message,
                    channel_live: false,
                    watching: None,
                    own,
                }),
            })
            .is_some()
    }

    #[test]
    fn highlights_for_some_channels() {
        let phrase = |more: Value| {
            let mut entry = json!({ "pattern": "give.away" });
            entry
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            read_one("/highlighting/highlights", entry)
        };
        let only = phrase(json!({ "channelScope": "only", "channelTargets": ["twitch:Forsen"] }));
        let only = &only.phrases[0];
        assert!(matches(only, "forsen", "a", "a Give.Away now"));
        assert!(!matches(only, "forsen", "a", "a giveXaway"));
        assert!(!matches(only, "nymn", "a", "give.away"));
        assert!(!matches(only, "forsen", "me", "give.away"), "ours");
        assert!(!matches(only, "kick:forsen", "a", "give.away"));
        let targets = ["twitch:forsen", "kick:xqc", "any:nymn"];
        for scope in ["only", "except"] {
            let some = phrase(json!({ "channelScope": scope, "channelTargets": targets }));
            for (chat, listed) in [
                ("forsen", true),
                ("kick:forsen", false),
                ("xqc", false),
                ("kick:xqc", true),
                ("nymn", true),
                ("kick:nymn", true),
                ("youtube:@nymn", true),
            ] {
                let sets_off = matches(&some.phrases[0], chat, "a", "give.away");
                assert_eq!(sets_off, listed == (scope == "only"), "{scope} {chat}");
            }
        }
        let except =
            phrase(json!({ "channelScope": "except", "channelTargets": ["youtube:some.one"] }));
        let except = &except.phrases[0];
        assert!(matches(except, "forsen", "a", "give.away"));
        assert!(!matches(except, "youtube:@some.one", "a", "give.away"));
        let except =
            phrase(json!({ "channelScope": "except", "channelTargets": ["youtube:한국"] }));
        let except = &except.phrases[0];
        assert!(matches(except, "forsen", "a", "give.away"));
        assert!(!matches(except, "youtube:@한국", "a", "give.away"));
        let elsewhere =
            phrase(json!({ "channelScope": "only", "channelTargets": ["tiktok:forsen"] }));
        assert!(elsewhere.phrases.is_empty());
        assert_eq!(elsewhere.left_out, ["the highlight \"give.away\""]);

        let user = json!({ "pattern": "^forsen$", "regex": true });
        let user = &read_one("/highlighting/users", user).users[0];
        assert!(matches(user, "nymn", "forsen", "hi") && !matches(user, "nymn", "a", "hi"));
    }

    /// The texts are those of version 0.4.1, when a name without a site was
    /// only the chat on Twitch.
    #[test]
    fn highlights_of_an_older_import_stay_in_their_chat() {
        let list = HighlightSettings::HIGHLIGHTS_PATH;
        let text = r#"!author.self && message.content match ri"(?:\b|\s|^)(?:give)(?:\b|\s|$)""#;
        let user = r#"author.login match ri"^a$""#;
        let own = r#"({"forsen"} contains channel.name) && message.content contains "x""#;
        let old = [
            format!(r#"({{"forsen"}} contains channel.name) && {text}"#),
            format!(r#"!({{"kick:xqc", "forsen"}} contains channel.name) && {text}"#),
            format!(r#"({{"forsen"}} contains channel.name) && {user}"#),
            // No longer there, but in the same chat.
            format!(
                r#"({{"forsen"}} contains channel.name) && {}"#,
                text.replace("give", "x")
            ),
            // The user's own.
            own.to_owned(),
        ];
        let mut settings = Settings::in_memory();
        let saved: Vec<_> = (0..old.len())
            .map(|i| json!({ "id": i.to_string(), "type": "filter", "filterText": old[i] }))
            .collect();
        settings.set_raw(list, json!(saved));

        let mut theirs = Settings::in_memory();
        let of = |pattern: &str, scope: &str, targets: &[&str]| json!({ "pattern": pattern, "channelScope": scope, "channelTargets": targets });
        theirs.set_raw(
            "/highlighting/highlights",
            json!([
                of("give", "only", &["twitch:forsen"]),
                of("give", "except", &["kick:xqc", "twitch:forsen"]),
            ]),
        );
        theirs.set_raw(
            "/highlighting/users",
            json!([of("a", "only", &["twitch:forsen"])]),
        );
        let dir = std::path::PathBuf::new();
        let theirs = read(&Source {
            dir,
            settings: theirs,
        });
        update_imported(&mut settings);
        let here = HighlightSettings::from_values(settings.get_raw(list), None).highlights;
        let text_of = |h: &Highlight| match &h.kind {
            Kind::Filter { filter_text } => Some(filter_text.clone()),
            _ => None,
        };
        let here: Vec<_> = here.iter().filter(|h| text_of(h).is_some()).collect();
        let texts: Vec<_> = here.iter().filter_map(|h| text_of(h)).collect();
        assert_eq!(texts[0], text_of(&theirs.phrases[0]).unwrap());
        assert_eq!(texts[1], text_of(&theirs.phrases[1]).unwrap());
        assert_eq!(texts[2], text_of(&theirs.users[0]).unwrap());
        assert_eq!(texts[4..], old[4..]);
        for (i, chat, text, expected) in [
            (0, "forsen", "give", true),
            (0, "kick:forsen", "give", false),
            (1, "forsen", "give", false),
            (1, "kick:forsen", "give", true),
            (1, "kick:xqc", "give", false),
            (2, "forsen", "hi", true),
            (2, "kick:forsen", "hi", false),
            (3, "forsen", "x", true),
            (3, "kick:forsen", "x", false),
        ] {
            assert_eq!(matches(here[i], chat, "a", text), expected, "{i} {chat}");
        }
        // The import knows them.
        let merged = theirs.merge(&mut settings);
        assert_eq!((merged.added, merged.filled, merged.kept), (0, 0, 0));

        // From another copy of this app that is still at that version.
        let mut other = Settings::in_memory();
        other.set_raw(list, json!(saved[..1]));
        let dir = std::path::PathBuf::new();
        let other = read(&Source {
            dir,
            settings: other,
        });
        assert_eq!(other.merge(&mut settings).added, 0);
        assert!(!matches(&other.phrases[0], "kick:forsen", "a", "give"));

        // The user wants one in both chats after all.
        settings.set_raw(list, json!(saved[..1]));
        update_imported(&mut settings);
        assert_eq!(settings.get_raw(list), Some(&json!(saved[..1])));
    }

    #[test]
    fn word_lists() {
        let list = |channels: &[&str], terms: &[&str]| {
            read_one(
                "/highlighting/wordLists",
                json!({ "name": "Spam", "regex": true, "terms": terms, "channels": channels }),
            )
        };
        for channels in [&[][..], &["forsen"]] {
            let found = list(channels, &["(foo|bar)baz", r"(.)\1{4,}", "[z-a]", r"\d{5}"]);
            let sets_off = |text: &str| {
                let mut all = found.phrases.iter();
                all.any(|h| matches(h, "forsen", "a", text))
            };
            assert_eq!(found.phrases.len(), 2);
            assert!(found.phrases.iter().all(|h| h.name == "Spam"));
            assert!(sets_off("a barbaz") && sets_off("aaaaaa") && sets_off("12345"));
            assert!(!sets_off("abcde"));
            assert_eq!(found.left_out, ["1 regex of the word list \"Spam\""]);
        }
        // Too much for one regex, and one that doesn't end where it seems to.
        let mut terms: Vec<_> = (0..300).map(|i| format!(r"buy\s+\w+{i}\s+now")).collect();
        terms.push("(?x) free \\s+ nitro # scam".to_owned());
        terms.push(r"(.)\1{4,}".to_owned());
        let terms: Vec<_> = terms.iter().map(String::as_str).collect();
        for channels in [&[][..], &["forsen"]] {
            let found = list(channels, &terms);
            assert_eq!(found.left_out, [""; 0]);
            assert!(found.phrases.len() < 20, "{}", found.phrases.len());
            for text in ["buy x0 now", "buy x299 now", "free  nitro", "aaaaa"] {
                let mut all = found.phrases.iter();
                assert!(all.any(|h| matches(h, "forsen", "a", text)), "{text}");
            }
        }
        let none = list(&[], &["[z-a]"]);
        assert!(none.phrases.is_empty());
        assert_eq!(none.left_out, ["the highlight \"Spam\""]);
    }
}
