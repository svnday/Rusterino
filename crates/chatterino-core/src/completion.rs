//! Tab completion and the `:emote` / `@user` completion popup.
//!
//! Ported from `controllers/completion/**` (`TabCompletionModel`, the
//! emote/user/command sources and their strategies), `common/ChatterSet.cpp`,
//! the completion parts of `widgets/helper/ResizingTextEdit.cpp` and
//! `widgets/splits/SplitInput.cpp`, and helpers from `util/Helpers.cpp`.
//!
//! Everything works on plain text and character indices so the egui widget
//! only has to move the cursor.

use std::cmp::Ordering;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use chatterino_providers::{Emote, EmoteMap};

use crate::Channel;

/// Twitch's own commands, offered after the Chatterino ones
/// (`TWITCH_DEFAULT_COMMANDS`).
pub const TWITCH_DEFAULT_COMMANDS: &[&str] = &[
    "/help",
    "/w",
    "/me",
    "/disconnect",
    "/mods",
    "/vips",
    "/color",
    "/commercial",
    "/mod",
    "/unmod",
    "/vip",
    "/unvip",
    "/ban",
    "/unban",
    "/timeout",
    "/untimeout",
    "/slow",
    "/slowoff",
    "/r9kbeta",
    "/r9kbetaoff",
    "/emoteonly",
    "/emoteonlyoff",
    "/clear",
    "/subscribers",
    "/subscribersoff",
    "/followers",
    "/followersoff",
    "/host",
    "/unhost",
    "/raid",
    "/unraid",
    "/delete",
    "/announce",
    "/requests",
    "/warn",
];

/// The popup shows at most this many entries (`MAX_ENTRY_COUNT`).
pub const POPUP_MAX_ENTRIES: usize = 200;

/// The completion settings from `Settings.hpp`, with their C++ defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionSettings {
    /// `/behaviour/autocompletion/prefixOnlyCompletion`
    pub prefix_only_emote_completion: bool,
    /// `/behaviour/autocompletion/userCompletionOnlyWithAt`
    pub user_completion_only_with_at: bool,
    /// `/behaviour/autocompletion/emoteCompletionWithColon`
    pub emote_completion_with_colon: bool,
    /// `/behaviour/autocompletion/showUsernameCompletionMenu`
    pub show_username_completion_menu: bool,
    /// `/behaviour/autocompletion/alwaysIncludeBroadcasterInUserCompletions`
    pub always_include_broadcaster: bool,
    /// `/experiments/useSmartEmoteCompletion`
    pub use_smart_emote_completion: bool,
    /// `/behaviour/mentionUsersWithComma`
    pub mention_users_with_comma: bool,
}

impl Default for CompletionSettings {
    fn default() -> Self {
        Self {
            prefix_only_emote_completion: true,
            user_completion_only_with_at: false,
            emote_completion_with_colon: true,
            show_username_completion_menu: true,
            always_include_broadcaster: true,
            use_smart_emote_completion: false,
            mention_users_with_comma: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Chatters

/// Recent chatters of a channel, most recent first, keyed by lowercase login
/// (`ChatterSet`, an LRU cache of 2000 names).
#[derive(Debug, Clone, Default)]
pub struct ChatterSet {
    /// (lowercase name, name as shown), most recent first.
    items: VecDeque<(String, String)>,
}

impl ChatterSet {
    /// `ChatterSet::CHATTER_LIMIT`.
    pub const LIMIT: usize = 2000;

    /// `addRecentChatter`: moves the user to the front, with the casing
    /// they were seen with last.
    pub fn add_recent_chatter(&mut self, user_name: &str) {
        let lower = user_name.to_lowercase();
        if let Some(i) = self.items.iter().position(|(l, _)| *l == lower) {
            self.items.remove(i);
        }
        self.items.push_front((lower, user_name.to_owned()));
        self.items.truncate(Self::LIMIT);
    }

    pub fn contains(&self, user_name: &str) -> bool {
        let lower = user_name.to_lowercase();
        self.items.iter().any(|(l, _)| *l == lower)
    }

    /// All chatters as (lowercase, shown) pairs, most recent first.
    pub fn all(&self) -> impl Iterator<Item = &(String, String)> {
        self.items.iter()
    }
}

// ---------------------------------------------------------------------------
// Emote items

/// An emote that can be completed (`EmoteItem`).
#[derive(Debug, Clone)]
pub struct EmoteItem {
    pub emote: Arc<Emote>,
    /// Name to match against the query.
    pub search_name: String,
    /// Text inserted by tab completion.
    pub tab_completion_name: String,
    /// Name shown in the popup.
    pub display_name: String,
    /// E.g. "Channel BetterTTV", shown in the popup.
    pub provider_name: &'static str,
    pub is_emoji: bool,
}

fn add_emotes(out: &mut Vec<EmoteItem>, map: &EmoteMap, provider_name: &'static str) {
    // The C++ map is unordered; sort for a stable order.
    let mut names: Vec<&String> = map.keys().collect();
    names.sort();
    for name in names {
        let emote = &map[name];
        out.push(EmoteItem {
            emote: emote.clone(),
            search_name: name.clone(),
            tab_completion_name: name.clone(),
            display_name: emote.name.clone(),
            provider_name,
            is_emoji: false,
        });
    }
}

/// The emotes usable in a channel, in the order of
/// `EmoteSource::initializeFromChannel`.
pub fn emote_items(channel: &Channel) -> Vec<EmoteItem> {
    let mut out = Vec::new();
    if channel.is_twitch() {
        add_emotes(&mut out, &channel.follower_emotes, "Local Twitch Emotes");
        if let Ok(own) = channel.own_twitch_emotes.read() {
            add_emotes(&mut out, &own.emotes, "Twitch Emote");
        }
        for set in crate::personal_emotes::own_sets(&channel.personal_emotes) {
            add_emotes(&mut out, &set, "Personal 7TV");
        }
    }
    // Only Kick's are known so far.
    add_emotes(&mut out, &channel.site_emotes, "Kick Emote");
    add_emotes(&mut out, &channel.emotes.bttv, "Channel BetterTTV");
    add_emotes(&mut out, &channel.emotes.ffz, "Channel FrankerFaceZ");
    add_emotes(&mut out, &channel.emotes.seventv, "Channel 7TV");
    add_emotes(&mut out, &channel.global_emotes.bttv, "Global BetterTTV");
    add_emotes(&mut out, &channel.global_emotes.ffz, "Global FrankerFaceZ");
    add_emotes(&mut out, &channel.global_emotes.seventv, "Global 7TV");
    add_emojis(&mut out);
    out
}

/// `addEmojis`: every short code of every emoji, completed as `:code:`.
fn add_emojis(out: &mut Vec<EmoteItem>) {
    let style = crate::emoji::style();
    for emoji in crate::emoji::emojis().emojis() {
        for code in &emoji.short_codes {
            out.push(EmoteItem {
                emote: emoji.emote(style),
                search_name: code.clone(),
                tab_completion_name: format!(":{code}:"),
                display_name: code.clone(),
                provider_name: "Emoji",
                is_emoji: true,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// String helpers (util/Helpers.cpp)

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn starts_with_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().starts_with(&needle.to_lowercase())
}

/// `startsWithOrContains`.
fn starts_with_or_contains(s: &str, query: &str, case_sensitive: bool, starts_with: bool) -> bool {
    match (case_sensitive, starts_with) {
        (true, true) => s.starts_with(query),
        (true, false) => s.contains(query),
        (false, true) => starts_with_ci(s, query),
        (false, false) => contains_ci(s, query),
    }
}

/// `QString::compare(a, b, Qt::CaseInsensitive)`.
fn compare_ci(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase())
}

/// `compareEmoteStrings`: case-insensitive, and for names that only differ
/// in case, lowercase first (so `LuL` comes before `LUL`).
fn compare_emote_strings(a: &str, b: &str) -> Ordering {
    match compare_ci(a, b) {
        Ordering::Equal => b.cmp(a),
        k => k,
    }
}

/// `formatUserMention`: adds a comma to a name at the start of a message.
pub fn format_user_mention(
    user_name: &str,
    is_first_word: bool,
    mention_with_comma: bool,
) -> String {
    if is_first_word && mention_with_comma {
        format!("{user_name},")
    } else {
        user_name.to_owned()
    }
}

// ---------------------------------------------------------------------------
// Emote strategies

/// `ClassicEmoteStrategy` (the popup): contains-match, then an exact match
/// (searched from the second result, as in C++) moves to the front.
pub fn classic_emote(items: &[EmoteItem], query: &str) -> Vec<EmoteItem> {
    let mut query = query.strip_prefix(':').unwrap_or(query);
    let zero_width_only = query.starts_with('~');
    if zero_width_only {
        query = &query[1..];
    }
    let mut output: Vec<EmoteItem> = items
        .iter()
        .filter(|i| !zero_width_only || i.emote.zero_width)
        .filter(|i| contains_ci(&i.search_name, query))
        .cloned()
        .collect();
    let colon_query = format!(":{query}");
    if let Some(i) = (1..output.len()).find(|&i| {
        let name = &output[i].search_name;
        compare_ci(name, query).is_eq() || compare_ci(name, &colon_query).is_eq()
    }) {
        let emote = output.remove(i);
        output.insert(0, emote);
    }
    output
}

/// `ClassicTabEmoteStrategy`: prefix (or contains) match, sorted by name,
/// one entry per name.
pub fn classic_tab_emote(items: &[EmoteItem], query: &str, prefix_only: bool) -> Vec<EmoteItem> {
    let colon_start = query.starts_with(':');
    let normalized = if colon_start { &query[1..] } else { query };
    let mut output: Vec<EmoteItem> = Vec::new();
    for item in items {
        let item_query = if item.is_emoji {
            if !colon_start {
                continue; // Emojis need the `:`.
            }
            normalized
        } else {
            query
        };
        if starts_with_or_contains(&item.search_name, item_query, false, prefix_only) {
            output.push(item.clone());
        }
    }
    // A std::set ordered by compareEmoteStrings: sort and drop equal names.
    output.sort_by(|a, b| compare_emote_strings(&a.search_name, &b.search_name));
    output.dedup_by(|a, b| compare_emote_strings(&a.search_name, &b.search_name).is_eq());
    output
}

/// `costOfEmote`: how far `emote` is from `query`; lower is better.
fn cost_of_emote(query: &str, emote: &str, prioritize_upper: bool) -> i64 {
    let mut score: i64 = 0;
    if prioritize_upper {
        score += emote.chars().filter(|c| !c.is_uppercase()).count() as i64;
    } else {
        for (q, e) in query.chars().zip(emote.chars()) {
            score += i64::from(q.is_uppercase() ^ e.is_uppercase());
        }
    }
    if score == 0 {
        score = -10;
    }
    let diff = emote.chars().count() as i64 - query.chars().count() as i64;
    if diff > 0 {
        score += diff * 100;
    }
    score
}

/// `completeEmotes` from `SmartEmoteStrategy.cpp`. A query with uppercase
/// letters is matched case-sensitively first; if that finds nothing, the
/// case-insensitive results are ranked with uppercase-heavy names first.
fn complete_emotes(
    items: &[EmoteItem],
    query: &str,
    ignore_colon_for_cost: bool,
    ignore_tilde_for_cost: bool,
    matches: impl Fn(&EmoteItem, bool) -> bool,
) -> Vec<EmoteItem> {
    let have_upper = query.chars().any(char::is_uppercase);
    let mut output: Vec<EmoteItem> = items
        .iter()
        .filter(|i| matches(i, have_upper))
        .cloned()
        .collect();
    let mut prioritize_upper = false;
    if output.is_empty() {
        if !have_upper {
            return output;
        }
        prioritize_upper = true;
        output = items
            .iter()
            .filter(|i| matches(i, false))
            .cloned()
            .collect();
        if output.is_empty() {
            return output;
        }
    }
    let strip = |name: &str| -> String {
        let mut name = name;
        if ignore_colon_for_cost {
            name = name.strip_prefix(':').unwrap_or(name);
        }
        if ignore_tilde_for_cost {
            name = name.strip_prefix('~').unwrap_or(name);
        }
        name.to_owned()
    };
    output.sort_by(|a, b| {
        let (ta, tb) = (strip(&a.search_name), strip(&b.search_name));
        let (ca, cb) = (
            cost_of_emote(query, &ta, prioritize_upper),
            cost_of_emote(query, &tb, prioritize_upper),
        );
        ca.cmp(&cb).then_with(|| compare_ci(&ta, &tb))
    });
    output
}

/// `SmartEmoteStrategy` (the popup with the smart setting).
pub fn smart_emote(items: &[EmoteItem], query: &str) -> Vec<EmoteItem> {
    let mut query = query;
    let mut ignore_colon = false;
    if let Some(q) = query.strip_prefix(':') {
        query = q;
        ignore_colon = true;
    }
    let zero_width_only = query.starts_with('~');
    let filtered: Vec<EmoteItem>;
    let items = if zero_width_only {
        query = &query[1..];
        filtered = items
            .iter()
            .filter(|i| i.emote.zero_width)
            .cloned()
            .collect();
        &filtered[..]
    } else {
        items
    };
    complete_emotes(items, query, ignore_colon, zero_width_only, |item, cs| {
        starts_with_or_contains(&item.search_name, query, cs, false)
    })
}

/// `SmartTabEmoteStrategy`.
pub fn smart_tab_emote(items: &[EmoteItem], query: &str, prefix_only: bool) -> Vec<EmoteItem> {
    let colon_start = query.starts_with(':');
    let normalized = if colon_start { &query[1..] } else { query };
    complete_emotes(items, normalized, false, false, |item, cs| {
        let item_query = if item.is_emoji {
            if !colon_start {
                return false;
            }
            normalized
        } else {
            query
        };
        starts_with_or_contains(&item.search_name, item_query, cs, prefix_only)
    })
}

// ---------------------------------------------------------------------------
// Users and commands

/// (lowercase login, name as shown).
pub type UserItem = (String, String);

/// The users a channel can complete (`UserSource::initializeFromChannel`).
/// The whispers channel's chatters are the users you whispered with
/// (`TwitchAccount::whisperUsers`).
pub fn user_items(channel: &Channel, settings: &CompletionSettings) -> Vec<UserItem> {
    let mut items: Vec<UserItem> = channel.chatters.all().cloned().collect();
    if channel.name == crate::WHISPERS_CHANNEL {
        return items;
    }
    if settings.always_include_broadcaster && !items.iter().any(|(l, _)| *l == channel.name) {
        items.push((channel.name.clone(), channel.name.clone()));
    }
    items
}

/// `ClassicUserStrategy`: lowercase prefix match on the login.
pub fn classic_user(items: &[UserItem], query: &str) -> Vec<UserItem> {
    let lower = query.to_lowercase();
    let lower = lower.strip_prefix('@').unwrap_or(&lower);
    items
        .iter()
        .filter(|(login, _)| login.starts_with(lower))
        .cloned()
        .collect()
}

/// A command as completed: the name without its `/` or `.` prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandItem {
    pub name: String,
    pub prefix: String,
}

impl CommandItem {
    fn new(command: &str) -> Self {
        match command.chars().next() {
            Some(p @ ('/' | '.')) => Self {
                name: command[1..].to_owned(),
                prefix: p.to_string(),
            },
            _ => Self {
                name: command.to_owned(),
                prefix: String::new(),
            },
        }
    }
}

/// Plugin commands, custom commands, then Chatterino's built-ins, then
/// Twitch's (`CommandSource::initializeItems`).
pub fn command_items<'a>(
    plugins: impl IntoIterator<Item = &'a str>,
    custom: impl IntoIterator<Item = &'a str>,
    builtins: impl IntoIterator<Item = &'a str>,
) -> Vec<CommandItem> {
    plugins
        .into_iter()
        .chain(custom)
        .chain(builtins)
        .chain(TWITCH_DEFAULT_COMMANDS.iter().copied())
        .map(CommandItem::new)
        .collect()
}

/// `CommandStrategy(startsWithOnly = true)`.
pub fn command_strategy(items: &[CommandItem], query: &str) -> Vec<CommandItem> {
    let query = query.strip_prefix(['/', '.']).unwrap_or(query);
    items
        .iter()
        .filter(|i| starts_with_ci(&i.name, query))
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// Tab completion (TabCompletionModel)

/// Everything tab completion draws from.
pub struct CompletionSources<'a> {
    pub channel: &'a Channel,
    pub commands: &'a [CommandItem],
    pub settings: CompletionSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Emote,
    User,
    Command,
    EmoteUser,
    EmoteCommand,
    EmoteUserCommand,
}

/// `TabCompletionModel::deduceSourceKind`.
fn deduce_source_kind(
    query: &str,
    is_first_word: bool,
    settings: &CompletionSettings,
) -> Option<SourceKind> {
    if query.chars().count() < 2 {
        return None;
    }
    if query.starts_with('@') {
        return Some(SourceKind::User);
    }
    if query.starts_with(':') {
        return Some(SourceKind::Emote);
    }
    if is_first_word && query.starts_with(['/', '.']) {
        return Some(SourceKind::Command);
    }
    Some(
        match (is_first_word, settings.user_completion_only_with_at) {
            (true, true) => SourceKind::EmoteCommand,
            (true, false) => SourceKind::EmoteUserCommand,
            (false, true) => SourceKind::Emote,
            (false, false) => SourceKind::EmoteUser,
        },
    )
}

/// The list Tab cycles through for `query` (the word before the cursor),
/// like `TabCompletionModel::updateResults`. Each entry ends with a space.
pub fn tab_completions(
    query: &str,
    is_first_word: bool,
    sources: &CompletionSources,
) -> Vec<String> {
    let Some(kind) = deduce_source_kind(query, is_first_word, &sources.settings) else {
        return Vec::new();
    };
    let settings = &sources.settings;
    let emotes = || {
        let items = emote_items(sources.channel);
        let found = if settings.use_smart_emote_completion {
            smart_tab_emote(&items, query, settings.prefix_only_emote_completion)
        } else {
            classic_tab_emote(&items, query, settings.prefix_only_emote_completion)
        };
        found
            .into_iter()
            .map(|e| format!("{} ", e.tab_completion_name))
            .collect::<Vec<_>>()
    };
    let users = |prepend_at: bool| {
        let items = user_items(sources.channel, settings);
        classic_user(&items, query)
            .into_iter()
            .map(|(_, name)| {
                let mention =
                    format_user_mention(&name, is_first_word, settings.mention_users_with_comma);
                if prepend_at {
                    format!("@{mention} ")
                } else {
                    format!("{mention} ")
                }
            })
            .collect::<Vec<_>>()
    };
    let commands = || {
        command_strategy(sources.commands, query)
            .into_iter()
            .map(|c| format!("{}{} ", c.prefix, c.name))
            .collect::<Vec<_>>()
    };
    let mut results = match kind {
        SourceKind::Emote => emotes(),
        SourceKind::User => users(true),
        SourceKind::Command => commands(),
        SourceKind::EmoteUser => [emotes(), users(false)].concat(),
        SourceKind::EmoteCommand => [emotes(), commands()].concat(),
        SourceKind::EmoteUserCommand => [emotes(), users(false), commands()].concat(),
    };
    // std::unique: drops adjacent duplicates only.
    results.dedup();
    results
}

// ---------------------------------------------------------------------------
// The completion popup (InputCompletionPopup)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    Emote,
    User,
}

/// One row of the popup (`InputCompletionItem`).
#[derive(Debug, Clone)]
pub struct PopupItem {
    pub emote: Option<Arc<Emote>>,
    /// What the row shows, e.g. "Kappa - Global BetterTTV".
    pub text: String,
    /// What accepting the row inserts (before mention formatting).
    pub insertion: String,
}

/// The popup rows for `text` (starting with `:` or `@`), at most
/// [`POPUP_MAX_ENTRIES`] (`InputCompletionPopup::updateCompletion`).
pub fn popup_completions(
    kind: CompletionKind,
    text: &str,
    channel: &Channel,
    settings: &CompletionSettings,
) -> Vec<PopupItem> {
    match kind {
        CompletionKind::Emote => {
            let items = emote_items(channel);
            let found = if settings.use_smart_emote_completion {
                smart_emote(&items, text)
            } else {
                classic_emote(&items, text)
            };
            found
                .into_iter()
                .take(POPUP_MAX_ENTRIES)
                .map(|e| PopupItem {
                    text: format!("{} - {}", e.display_name, e.provider_name),
                    insertion: e.emote.name.clone(),
                    emote: Some(e.emote),
                })
                .collect()
        }
        CompletionKind::User => {
            let items = user_items(channel, settings);
            classic_user(&items, text)
                .into_iter()
                .take(POPUP_MAX_ENTRIES)
                .map(|(_, name)| PopupItem {
                    emote: None,
                    text: name.clone(),
                    insertion: name,
                })
                .collect()
        }
    }
}

/// `InputCompletionPopup::selectedCompletions`: the popup's rows as tab
/// completions, so Tab can keep cycling after accepting one. Returns the
/// list and the selected row's index in it.
pub fn popup_as_tab_completions(
    kind: CompletionKind,
    items: &[PopupItem],
    selected: usize,
    is_first_word: bool,
    mention_with_comma: bool,
) -> Option<(Vec<String>, usize)> {
    if selected >= items.len() {
        return None;
    }
    let mut completions: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let mut selected_index = 0;
    for (row, item) in items.iter().enumerate() {
        let mut text = match kind {
            CompletionKind::User => format!(
                "@{}",
                format_user_mention(&item.insertion, is_first_word, mention_with_comma)
            ),
            CompletionKind::Emote => item.insertion.clone(),
        };
        text.push(' ');
        if seen.insert(text.clone()) {
            completions.push(text.clone());
        }
        if row == selected {
            selected_index = completions.iter().position(|c| *c == text).unwrap_or(0);
        }
    }
    Some((completions, selected_index))
}

/// `SplitInput::updateCompletionPopup`: the popup to show for the text
/// before `cursor` (a char index), as the kind and the `:`/`@` word.
pub fn popup_query(
    text: &str,
    cursor: usize,
    settings: &CompletionSettings,
) -> Option<(CompletionKind, String)> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() || cursor == 0 {
        return None;
    }
    let position = cursor.min(chars.len()) - 1;
    for i in (0..=position).rev() {
        let c = chars[i];
        if c == ' ' {
            return None;
        }
        let kind = match c {
            ':' if settings.emote_completion_with_colon => CompletionKind::Emote,
            '@' if settings.show_username_completion_menu => CompletionKind::User,
            _ => continue,
        };
        if i == 0 || chars[i - 1].is_whitespace() {
            return Some((kind, chars[i..=position].iter().collect()));
        }
        return None;
    }
    None
}

/// `SplitInput::insertCompletionText`: replaces the `:word` or `@word`
/// before the cursor with the accepted completion. Returns the new text and
/// cursor.
pub fn insert_popup_completion(
    text: &str,
    cursor: usize,
    insertion: &str,
    is_first_word: bool,
    mention_with_comma: bool,
) -> Option<(String, usize)> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let position = cursor.min(chars.len()).saturating_sub(1);
    for i in (0..=position).rev() {
        let input = match chars[i] {
            ':' => format!("{insertion} "),
            '@' => format!(
                "@{} ",
                format_user_mention(insertion, is_first_word, mention_with_comma)
            ),
            _ => continue,
        };
        let mut out: String = chars[..i].iter().collect();
        out.push_str(&input);
        let new_cursor = out.chars().count();
        out.extend(&chars[(position + 1).min(chars.len())..]);
        return Some((out, new_cursor));
    }
    None
}

// ---------------------------------------------------------------------------
// Text helpers from ResizingTextEdit

/// `ResizingTextEdit::textUnderCursor`: the word before the cursor (a char
/// index), skipping one space right before it. Returns the word and whether
/// a space was skipped.
pub fn text_under_cursor(text: &str, cursor: usize) -> (String, bool) {
    let chars: Vec<char> = text.chars().take(cursor).collect();
    let mut end = chars.len();
    let mut had_space = false;
    if end > 0 && chars[end - 1] == ' ' {
        end -= 1;
        had_space = true;
    }
    let mut start = end;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    (chars[start..end].iter().collect(), had_space)
}

/// `ResizingTextEdit::isFirstWord`: no space before the cursor, not counting
/// an ignored prefix (the `@user ` of an inline reply).
pub fn is_first_word(text: &str, cursor: usize, ignored_prefix: &str) -> bool {
    let before: String = text.chars().take(cursor).collect();
    let prefix_len = ignored_prefix.chars().count();
    let rest = if before.chars().count() > prefix_len && before.starts_with(ignored_prefix) {
        &before[ignored_prefix.len()..]
    } else {
        &before[..]
    };
    !rest.contains(' ')
}

/// `ResizingTextEdit::insertCompletion`: replaces the word under the cursor
/// (and the space after it, if any) with `completion`. Returns the new text
/// and cursor.
pub fn insert_tab_completion(text: &str, cursor: usize, completion: &str) -> (String, usize) {
    let (prefix, had_space) = text_under_cursor(text, cursor);
    let mut prefix_size = prefix.chars().count();
    if had_space {
        prefix_size += 1;
    }
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor.min(chars.len());
    let start = cursor - prefix_size;
    let mut out: String = chars[..start].iter().collect();
    out.push_str(completion);
    let new_cursor = out.chars().count();
    out.extend(&chars[cursor..]);
    (out, new_cursor)
}

/// A running tab completion: the list and which entry is shown. Typing or
/// moving the cursor ends it (`completionInProgress_`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TabCompletion {
    pub completions: Vec<String>,
    pub row: usize,
}

impl TabCompletion {
    /// Tab (forward) or Shift+Tab, wrapping around.
    pub fn step(&mut self, forward: bool) {
        let n = self.completions.len();
        if n == 0 {
            return;
        }
        self.row = if forward {
            (self.row + 1) % n
        } else {
            (self.row + n - 1) % n
        };
    }

    pub fn current(&self) -> Option<&str> {
        self.completions.get(self.row).map(String::as_str)
    }
}

/// What a Tab press asks for when it starts a completion. Plugins are asked
/// with it (`CompletionEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionRequest {
    /// The word before the cursor.
    pub query: String,
    pub full_text: String,
    /// In UTF-16 units, as Qt counts.
    pub cursor: usize,
    pub is_first_word: bool,
}

/// What plugins add to a completion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginCompletions {
    pub values: Vec<String>,
    /// Only `values`, nothing of ours.
    pub hide_others: bool,
}

/// What a Tab press with the cursor at `cursor` (a char index) asks for.
/// `None` when it steps the running completion `tab`, or when there is too
/// little to complete. `ignored_prefix` is the `@user ` of an inline reply.
pub fn completion_request(
    text: &str,
    cursor: usize,
    tab: Option<&TabCompletion>,
    ignored_prefix: &str,
) -> Option<CompletionRequest> {
    if tab.is_some() {
        return None;
    }
    let (query, _) = text_under_cursor(text, cursor);
    if query.chars().count() <= 1 {
        return None;
    }
    Some(CompletionRequest {
        query,
        full_text: text.to_owned(),
        cursor: text.chars().take(cursor).map(char::len_utf16).sum(),
        is_first_word: is_first_word(text, cursor, ignored_prefix),
    })
}

/// One Tab (`forward`) or Shift+Tab press: starts the completion `request`
/// ([`completion_request`]) asks for, with what `plugins` answered to it
/// first, or steps the running one. Returns the new text and cursor (a char
/// index) when there is a match.
pub fn press_tab(
    text: &str,
    cursor: usize,
    tab: &mut Option<TabCompletion>,
    forward: bool,
    request: Option<&CompletionRequest>,
    plugins: PluginCompletions,
    sources: &CompletionSources<'_>,
) -> Option<(String, usize)> {
    match (tab.as_mut(), request) {
        (Some(tab), _) => tab.step(forward),
        (None, None) => return None,
        (None, Some(request)) => {
            let mut completions = plugins.values;
            if !plugins.hide_others {
                completions.extend(tab_completions(
                    &request.query,
                    request.is_first_word,
                    sources,
                ));
            }
            // std::unique: drops adjacent duplicates only.
            completions.dedup();
            // An empty list still counts as a completion in progress.
            *tab = Some(TabCompletion {
                completions,
                row: 0,
            });
        }
    }
    let current = tab.as_ref()?.current()?;
    Some(insert_tab_completion(text, cursor, current))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_providers::{ImageSet, Provider};

    #[test]
    fn whispers_complete_whispered_users_only() {
        let mut whispers = Channel::new(crate::WHISPERS_CHANNEL);
        whispers.chatters.add_recent_chatter("bob");
        let items = user_items(&whispers, &CompletionSettings::default());
        assert_eq!(items, [("bob".to_owned(), "bob".to_owned())]);
    }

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

    /// The emotes from the C++ `InputCompletionTest` fixture (without
    /// emojis, which aren't ported yet).
    fn channel() -> Channel {
        let mut c = Channel::new("icelys");
        c.global_emotes.bttv = map(&[
            "FeelsGoodMan",
            "FeelsBadMan",
            "FeelsBirthdayMan",
            "Aware",
            "Clueless",
            "SaltyCorn",
            ":)",
            ":-)",
            "B-)",
            "Clap",
            ":tf:",
        ]);
        c.global_emotes.ffz = map(&["LilZ", "ManChicken", "CatBag"]);
        c.global_emotes.seventv = map(&["Clap", "Clap2", "pajaW", "PAJAW"]);
        c
    }

    /// The fixture's emotes without emojis (the C++ fixture has a few of
    /// its own).
    fn items(c: &Channel) -> Vec<EmoteItem> {
        emote_items(c).into_iter().filter(|i| !i.is_emoji).collect()
    }

    #[test]
    fn completes_own_twitch_emotes_first() {
        let c = channel();
        c.own_twitch_emotes.write().unwrap().emotes.insert(
            "Kappa".to_owned(),
            Arc::new(chatterino_providers::twitch::emote("25", "Kappa")),
        );
        let mut c = c;
        c.follower_emotes.insert(
            "fFollow".to_owned(),
            Arc::new(chatterino_providers::twitch::emote("9", "fFollow")),
        );
        let all = items(&c);
        assert_eq!(all[0].provider_name, "Local Twitch Emotes");
        assert_eq!(all[1].search_name, "Kappa");
        assert_eq!(all[1].provider_name, "Twitch Emote");
    }

    #[test]
    fn completes_emojis_with_a_colon() {
        let c = channel();
        let all = emote_items(&c);
        let tab = |q: &str| -> Vec<String> {
            classic_tab_emote(&all, q, true)
                .into_iter()
                .map(|e| e.tab_completion_name)
                .collect()
        };
        assert!(tab(":grinn").contains(&":grinning:".to_owned()));
        // Without the colon, emojis aren't offered.
        assert!(!tab("grinn").iter().any(|n| n.starts_with(':')));
    }

    fn names(items: &[EmoteItem]) -> Vec<&str> {
        items.iter().map(|i| i.display_name.as_str()).collect()
    }

    fn tab(query: &str) -> Vec<String> {
        let c = channel();
        classic_tab_emote(&items(&c), query, true)
            .into_iter()
            .map(|e| format!("{} ", e.tab_completion_name))
            .collect()
    }

    #[test]
    fn classic_emote_name_filtering() {
        let items = items(&channel());
        let c = classic_emote(&items, ":feels");
        assert_eq!(c.len(), 3);
        let c = classic_emote(&items, ":)");
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].display_name, ":)");
        let c = classic_emote(&items, ":cat");
        assert_eq!(names(&c), ["CatBag"]);
    }

    #[test]
    fn classic_emote_provider_ordering() {
        // The exact-match search starts at the second result, so the 7TV
        // Clap jumps ahead of the BTTV one (kept from C++ on purpose).
        let c = classic_emote(&items(&channel()), ":clap");
        assert_eq!(names(&c), ["Clap", "Clap", "Clap2"]);
        assert_eq!(c[0].provider_name, "Global 7TV");
        assert_eq!(c[1].provider_name, "Global BetterTTV");
    }

    #[test]
    fn classic_emote_case() {
        let items = items(&channel());
        assert_eq!(classic_emote(&items, ":pajaw").len(), 2);
        assert_eq!(classic_emote(&items, ":PA").len(), 2);
        assert_eq!(classic_emote(&items, ":NOTHING").len(), 0);
    }

    #[test]
    fn classic_tab_completion_emote() {
        assert!(tab(":feels").is_empty()); // The `:` matters here.
        assert_eq!(
            tab("feels"),
            ["FeelsBadMan ", "FeelsBirthdayMan ", "FeelsGoodMan "]
        );
        assert_eq!(tab("cla"), ["Clap ", "Clap2 "]);
        assert!(tab("peepoHappy").is_empty());
        assert_eq!(tab("Aware"), ["Aware "]);
        assert_eq!(tab(":tf"), [":tf: "]);
        assert_eq!(tab(":)"), [":) "]);
    }

    #[test]
    fn classic_tab_completion_case() {
        assert_eq!(tab("pajaw"), ["pajaW ", "PAJAW "]);
        assert_eq!(tab("PA"), ["pajaW ", "PAJAW "]);
        assert_eq!(tab("Pajaw"), ["pajaW ", "PAJAW "]);
        assert!(tab("NOTHING").is_empty());
        assert!(tab("nothing").is_empty());
    }

    #[test]
    fn smart_emote_filtering_and_case() {
        let items = items(&channel());
        assert_eq!(
            names(&smart_emote(&items, ":feels")),
            ["FeelsBadMan", "FeelsGoodMan", "FeelsBirthdayMan"]
        );
        assert_eq!(names(&smart_emote(&items, ":)")), [":)", ":-)", "B-)"]);
        assert_eq!(
            names(&smart_emote(&items, ":clap")),
            ["Clap", "Clap", "Clap2"]
        );
        assert_eq!(
            smart_emote(&items, ":clap")[0].provider_name,
            "Global BetterTTV"
        );
        assert_eq!(names(&smart_emote(&items, ":pajaw")), ["pajaW", "PAJAW"]);
        assert_eq!(names(&smart_emote(&items, ":PA")), ["PAJAW"]);
        assert_eq!(names(&smart_emote(&items, ":Pajaw")), ["PAJAW", "pajaW"]);
        assert!(smart_emote(&items, ":NOTHING").is_empty());
        assert!(smart_emote(&items, ":nothing").is_empty());
    }

    #[test]
    fn smart_tab_completion() {
        let items = items(&channel());
        let tab = |q: &str| names(&smart_tab_emote(&items, q, true)).join(",");
        assert_eq!(tab(":feels"), "");
        assert_eq!(tab("feels"), "FeelsBadMan,FeelsGoodMan,FeelsBirthdayMan");
        assert_eq!(tab("Pajaw"), "PAJAW,pajaW");
    }

    #[test]
    fn chatters_are_most_recent_first() {
        let mut set = ChatterSet::default();
        set.add_recent_chatter("pajlada");
        set.add_recent_chatter("Forsen");
        set.add_recent_chatter("PAJLADA");
        let all: Vec<_> = set.all().map(|(_, n)| n.as_str()).collect();
        assert_eq!(all, ["PAJLADA", "Forsen"]);
        assert!(set.contains("forsen"));
    }

    fn sources_channel() -> Channel {
        let mut c = channel();
        c.chatters.add_recent_chatter("Pajlada");
        c.chatters.add_recent_chatter("pajaSWA");
        c
    }

    #[test]
    fn tab_completion_kinds() {
        let c = sources_channel();
        let commands = command_items(["/plugin"], ["/hello"], ["/copy", "/clearmessages"]);
        let sources = CompletionSources {
            channel: &c,
            commands: &commands,
            settings: CompletionSettings::default(),
        };
        // Too short.
        assert!(tab_completions("p", false, &sources).is_empty());
        // @ completes users, with a comma at the start of the message.
        assert_eq!(
            tab_completions("@paj", true, &sources),
            ["@pajaSWA, ", "@Pajlada, "]
        );
        assert_eq!(
            tab_completions("@paj", false, &sources),
            ["@pajaSWA ", "@Pajlada "]
        );
        // Without a prefix: emotes first, then users.
        assert_eq!(
            tab_completions("paj", false, &sources),
            ["pajaW ", "PAJAW ", "pajaSWA ", "Pajlada "]
        );
        // Commands only as the first word.
        assert_eq!(
            tab_completions("/cl", true, &sources),
            ["/clearmessages ", "/clear "]
        );
        assert_eq!(
            tab_completions(".he", true, &sources),
            ["/hello ", "/help "]
        );
        // The broadcaster is always there.
        assert_eq!(tab_completions("@ice", false, &sources), ["@icelys "]);
    }

    #[test]
    fn popup_query_and_insert() {
        let s = CompletionSettings::default();
        assert_eq!(
            popup_query("hi :Kap", 7, &s),
            Some((CompletionKind::Emote, ":Kap".into()))
        );
        assert_eq!(
            popup_query("@for", 4, &s),
            Some((CompletionKind::User, "@for".into()))
        );
        assert_eq!(popup_query("a:b", 3, &s), None);
        assert_eq!(popup_query("hi :Kap there", 13, &s), None);

        assert_eq!(
            insert_popup_completion("hi :Kap", 7, "Kappa", false, true),
            Some(("hi Kappa ".into(), 9))
        );
        assert_eq!(
            insert_popup_completion("@for rest", 4, "forsen", true, true),
            Some(("@forsen,  rest".into(), 9))
        );
    }

    #[test]
    fn cursor_word_helpers() {
        assert_eq!(text_under_cursor("hello wor", 9), ("wor".into(), false));
        assert_eq!(text_under_cursor("hello wor ", 10), ("wor".into(), true));
        assert!(is_first_word("hello", 5, ""));
        assert!(!is_first_word("hello wor", 9, ""));
        assert!(is_first_word("@forsen hel", 11, "@forsen "));
        assert_eq!(
            insert_tab_completion("say Kap", 7, "Kappa "),
            ("say Kappa ".into(), 10)
        );
        // Cycling replaces the previous completion and its space.
        assert_eq!(
            insert_tab_completion("say Kappa ", 10, "KappaPride "),
            ("say KappaPride ".into(), 15)
        );
    }

    #[test]
    fn tab_completion_cycles() {
        let mut t = TabCompletion {
            completions: vec!["a ".into(), "b ".into(), "c ".into()],
            row: 0,
        };
        t.step(false);
        assert_eq!(t.current(), Some("c "));
        t.step(true);
        assert_eq!(t.current(), Some("a "));
    }

    #[test]
    fn tab_cycles_through_the_matching_commands() {
        let channel = Channel::new("forsen");
        let commands: Vec<CommandItem> = ["ban", "banid", "me"]
            .iter()
            .map(|name| CommandItem {
                name: (*name).to_owned(),
                prefix: "/".to_owned(),
            })
            .collect();
        let sources = CompletionSources {
            channel: &channel,
            commands: &commands,
            settings: CompletionSettings::default(),
        };
        let press = |text: &str, cursor, tab: &mut Option<TabCompletion>, forward, prefix: &str| {
            let request = completion_request(text, cursor, tab.as_ref(), prefix);
            let none = PluginCompletions::default();
            press_tab(text, cursor, tab, forward, request.as_ref(), none, &sources)
        };
        let mut tab = None;
        let (first, cursor) = press("/ba", 3, &mut tab, true, "").unwrap();
        assert!(first.starts_with("/ban"), "{first}");
        let (second, cursor) = press(&first, cursor, &mut tab, true, "").unwrap();
        assert_ne!(first, second);
        assert!(second.starts_with("/ban"), "{second}");
        let (back, _) = press(&second, cursor, &mut tab, false, "").unwrap();
        assert_eq!(back, first);

        // After a reply's `@name `, a command still counts as the first word.
        let mut tab = None;
        let reply = press("@Bob /ba", 8, &mut tab, true, "@Bob ");
        assert!(reply.unwrap().0.starts_with("@Bob /ban"));
        let mut tab = None;
        assert_eq!(press("hi /ba", 6, &mut tab, true, ""), None);
        assert!(tab.is_some(), "nothing found, but Tab was pressed");
    }

    #[test]
    fn plugins_are_asked_once_and_come_first() {
        let channel = channel();
        let sources = CompletionSources {
            channel: &channel,
            commands: &[],
            settings: CompletionSettings::default(),
        };
        let request = completion_request("😀 !Cla", 6, None, "").unwrap();
        assert_eq!(
            request,
            CompletionRequest {
                query: "!Cla".to_owned(),
                full_text: "😀 !Cla".to_owned(),
                cursor: 7,
                is_first_word: false,
            }
        );
        let request = completion_request("Clap", 4, None, "").unwrap();
        assert!(request.is_first_word);
        let plugins = |hide_others| PluginCompletions {
            values: vec!["!join ".into(), "!join ".into(), "Clap ".into()],
            hide_others,
        };

        let mut tab = None;
        let first = press_tab(
            "Clap",
            4,
            &mut tab,
            true,
            Some(&request),
            plugins(false),
            &sources,
        );
        assert_eq!(first, Some(("!join ".to_owned(), 6)));
        // Neighbors that repeat are dropped, also where both lists meet.
        assert_eq!(
            tab.as_ref().unwrap().completions,
            ["!join ", "Clap ", "Clap2 "]
        );
        // The next press only steps.
        assert_eq!(completion_request("!join ", 6, tab.as_ref(), ""), None);
        let none = PluginCompletions::default();
        let second = press_tab("!join ", 6, &mut tab, true, None, none, &sources);
        assert_eq!(second, Some(("Clap ".to_owned(), 5)));

        let mut tab = None;
        press_tab(
            "Clap",
            4,
            &mut tab,
            true,
            Some(&request),
            plugins(true),
            &sources,
        );
        assert_eq!(tab.unwrap().completions, ["!join ", "Clap "]);
    }

    #[test]
    fn one_letter_does_not_complete() {
        let channel = Channel::new("forsen");
        let sources = CompletionSources {
            channel: &channel,
            commands: &[],
            settings: CompletionSettings::default(),
        };
        let request = completion_request("a", 1, None, "");
        assert_eq!(request, None);
        let mut tab = None;
        let none = PluginCompletions::default();
        assert_eq!(
            press_tab("a", 1, &mut tab, true, None, none, &sources),
            None
        );
        assert!(tab.is_none());
    }
}
