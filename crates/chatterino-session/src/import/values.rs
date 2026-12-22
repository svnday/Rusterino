//! The settings that hold one value: most have the same path and the same
//! meaning in both apps, and Moltorino keeps some under names of its own.

use std::collections::BTreeMap;

use chatterino_core::theme::parse_color;
use chatterino_settings::keys;
use serde_json::{Value, json};

use super::source::{Entry, Source, as_list};

pub(super) type Values = BTreeMap<&'static str, Value>;

/// Settings that only mean something in the app that saved them: what it
/// remembers about itself, folders both apps would write to, and the
/// account. Also the ones people put passwords in: the image uploader's
/// headers and address, and Streamlink's options.
const NOT_COPIED: &[&str] = &[
    "/accounts/current",
    "/appearance/lastPopup/size",
    "/behaviour/autorun",
    "/cache/path",
    "/external/imageUploader/deletionLink",
    "/external/imageUploader/enabled",
    "/external/imageUploader/formField",
    "/external/imageUploader/headers",
    "/external/imageUploader/link",
    "/external/imageUploader/url",
    keys::STREAMLINK_OPTS.path,
    "/logging/path",
    "/misc/beta",
    "/misc/currentVersion",
    "/misc/extension/customManifestFormat",
    "/misc/extension/customManifestPath",
    "/misc/overlayKnowledgeLevel",
    "/misc/settingsVersion",
    "/misc/startUpNotification",
    "/notifications/createShortcutForToasts",
    "/plugins/enabledPlugins",
    "/plugins/repl/enabled",
    "/plugins/repl/fontFamily",
    "/plugins/repl/fontSize",
    "/plugins/repl/fontStyle",
    "/plugins/supportEnabled",
];

/// Settings read somewhere else: lists that are added to, and the theme,
/// which can be a file.
const ELSEWHERE: &[&str] = &[
    keys::FAVOURITE_EMOTES.path,
    keys::FAVOURITE_EMOJIS.path,
    keys::MUTED_CHANNELS.path,
    keys::THEME_NAME.path,
    keys::LIGHT_SYSTEM_THEME_NAME.path,
    keys::DARK_SYSTEM_THEME_NAME.path,
];

/// How many messages a chat may keep in Chatterino.
const SCROLLBACK: std::ops::RangeInclusive<i64> = 100..=100_000;

/// Collects settings in the form this app stores them.
#[derive(Default)]
struct Collected(Values);

impl Collected {
    /// The first value for a setting counts. One this app can't read is
    /// left out.
    fn add(&mut self, path: &'static str, value: impl Into<Value>) {
        if let Some(value) = keys::normalized(path, &value.into()) {
            self.0.entry(path).or_insert(value);
        }
    }

    /// The values that differ from what this app does anyway.
    fn finish(mut self) -> Values {
        self.0
            .retain(|path, value| keys::default_value(path).as_ref() != Some(value));
        self.0
    }
}

/// The settings that stand on their own.
pub(super) fn single(source: &Source) -> Values {
    let mut found = Collected::default();
    moltorino(source, &mut found);
    activity_feed(source, &mut found);
    for path in keys::ALL_PATHS {
        if NOT_COPIED.contains(path)
            || ELSEWHERE.contains(path)
            || LOGGING.contains(path)
            || path.starts_with(SIMILARITY)
            || *path == keys::TIMEOUT_BUTTONS.path
        {
            continue;
        }
        let Some(value) = source.get(path) else {
            continue;
        };
        if *path == keys::TWITCH_READ_CONNECTION_MODE.path
            && value.as_str() == Some("anonymousparallel")
        {
            // Moltorino's spelling.
            found.add(path, "Anonymous (parallel)");
        } else if (*path == keys::SCROLLBACK_SPLIT_LIMIT.path
            || *path == keys::SCROLLBACK_USERCARD_LIMIT.path)
            && let Some(limit) = value.as_i64()
        {
            found.add(path, limit.clamp(*SCROLLBACK.start(), *SCROLLBACK.end()));
        } else {
            found.add(path, value.clone());
        }
    }
    found.finish()
}

/// Settings that only make sense together: they come over at once, or not at
/// all when any of them is set here.
pub(super) struct Group {
    /// All of them, also those the other app has as this one starts with.
    pub paths: Vec<&'static str>,
    /// What to set.
    pub values: Values,
}

const LOGGING: [&str; 2] = [
    keys::ENABLE_LOGGING.path,
    keys::ONLY_LOG_LISTED_CHANNELS.path,
];

/// What happens to messages that repeat others.
const SIMILARITY: &str = "/similarity/";

pub(super) fn groups(source: &Source) -> Vec<Group> {
    let same = |paths: Vec<&'static str>| {
        let mut found = Collected::default();
        for path in &paths {
            if let Some(value) = source.get(path) {
                found.add(path, value.clone());
            }
        }
        (paths, found)
    };
    // The channels are a list, which is added to on its own.
    let mut logging = same(LOGGING.to_vec());
    logging.0.push(keys::LOGGED_CHANNELS);
    let similarity = keys::ALL_PATHS.iter().copied();
    let similarity = same(similarity.filter(|p| p.starts_with(SIMILARITY)).collect());

    let detection = [
        keys::CLIENT_DETECTION.path,
        keys::CLIENT_DETECTION_HIGHLIGHTS.path,
        keys::CLIENT_DETECTION_ICON.path,
    ];
    let mut found = Collected::default();
    // Without a mode, the switch from before there were modes.
    let mode = source
        .text("/moltorino/client/clientDetectionDisplayMode")
        .or_else(|| {
            source
                .flag("/moltorino/client/showDetectionHighlights")?
                .then_some("highlight")
        });
    if let Some(mode @ ("highlight" | "icon" | "both")) = mode {
        for (path, on) in detection
            .into_iter()
            .zip([true, mode != "icon", mode != "highlight"])
        {
            found.add(path, on);
        }
    }
    [logging, similarity, (detection.to_vec(), found)]
        .into_iter()
        .map(|(paths, found)| Group {
            paths,
            values: found.finish(),
        })
        .filter(|group| !group.values.is_empty())
        .collect()
}

/// What Moltorino, or an older Chatterino, keeps under another name.
fn moltorino(source: &Source, found: &mut Collected) {
    for (from, to) in [
        (
            "/moltorino/chat/enableTwitchGifs",
            keys::SHOW_TWITCH_GIFS.path,
        ),
        (
            "/moltorino/showInputPlaceholder",
            keys::SHOW_TEXT_INPUT_PLACEHOLDER.path,
        ),
        (
            "/appearance/messages/linkChannelNames",
            keys::CHANNEL_LINKS.path,
        ),
        (
            "/usercard/showSevenTVButton",
            keys::STV_USERCARD_BUTTON.path,
        ),
        (
            "/appearance/badges/homies",
            keys::SHOW_BADGES_HOMIES_SUPPORTER.path,
        ),
        (
            "/appearance/badges/homies",
            keys::SHOW_BADGES_HOMIES_CUSTOM.path,
        ),
    ] {
        if let Some(on) = source.flag(from) {
            found.add(to, on);
        }
    }
    for (from, to) in [
        ("/usercard/actions/logs", keys::SHOW_USERCARD_LOGS_VIEW.path),
        ("/usercard/actions/seventv", keys::STV_USERCARD_BUTTON.path),
    ] {
        if source.text(from) == Some("hidden") {
            found.add(to, false);
        }
    }
    if source.flag("/emotes/showUnlistedEmotes") == Some(true) {
        found.add(keys::SHOW_UNLISTED_SEVEN_TV_EMOTES.path, true);
    }
    // One switch here for both.
    if source.flag("/moltorino/polls/enabled") == Some(false)
        && source.flag("/moltorino/predictions/enabled") == Some(false)
    {
        found.add(keys::SHOW_POLL_BANNERS.path, false);
    }
    for (from, to) in [
        (
            "/moltorino/client/webHighlightColor",
            keys::WEBCHAT_COLOR.path,
        ),
        (
            "/moltorino/client/androidHighlightColor",
            keys::ANDROID_COLOR.path,
        ),
        ("/moltorino/client/iosHighlightColor", keys::IOS_COLOR.path),
    ] {
        if let Some(color) = source.text(from).filter(|c| parse_color(c).is_some()) {
            found.add(to, color);
        }
    }
    let history = match source.text("/moltorino/client/recentMessagesProvider") {
        Some("zneix") => "https://recent-messages.zneix.eu/api/v2/recent-messages/%1",
        Some("lilb") => "https://rm.lilb.dev/api/v2/recent-messages/%1",
        Some("zonian") => "https://logs.zonian.dev/rm/%1",
        _ => return,
    };
    found.add(keys::MESSAGE_HISTORY_URL.path, history);
}

/// Moltorino's activity feeds each have their own options, saved with the
/// tabs; here there is one set for all of them. With several different ones
/// none is the right one. The settings from before they had their own are
/// only right without any feed open.
fn activity_feed(source: &Source, found: &mut Collected) {
    let mut feeds = Vec::new();
    let layout = source.file(crate::WINDOW_LAYOUT_FILENAME);
    find_activity(&layout, &mut feeds);
    let Some(first) = feeds.first() else {
        return;
    };
    // What's added first counts, so the old settings don't come over.
    let mut set = |path, value: Value| found.add(path, value);
    if feeds.iter().any(|feed| feed != first) {
        for path in keys::ALL_PATHS {
            if path.starts_with("/moltorino/activityFeed/") {
                set(path, keys::default_value(path).unwrap_or_default());
            }
        }
        return;
    }
    let feed = Entry(first);
    let off: Vec<_> = feed.texts("disabled").collect();
    for (event, path) in [
        ("Sub", keys::ACTIVITY_FEED_SUBS.path),
        ("GiftSub", keys::ACTIVITY_FEED_GIFT_SUBS.path),
        ("Paid", keys::ACTIVITY_FEED_BITS.path),
        ("Raid", keys::ACTIVITY_FEED_RAIDS.path),
        ("Redemption", keys::ACTIVITY_FEED_REDEMPTIONS.path),
        ("Milestone", keys::ACTIVITY_FEED_WATCH_STREAKS.path),
    ] {
        set(path, json!(!off.contains(&event)));
    }
    let bits = first.pointer("/minimum/bits").and_then(Value::as_i64);
    set(
        keys::ACTIVITY_FEED_MIN_BITS.path,
        json!(bits.unwrap_or(0).max(0)),
    );
    // Typed in the feed's options, or picked in the menu of an alert.
    let accounts = feed.list("hiddenAccounts").iter().map(Entry);
    let accounts = accounts.filter(|user| user.text("platform") == "Twitch");
    let accounts = accounts.map(|user| user.text("login").trim());
    let mut hidden: Vec<_> = feed.texts("hiddenUsers").collect();
    for login in accounts.filter(|login| !login.is_empty()) {
        if !hidden.iter().any(|name| name.eq_ignore_ascii_case(login)) {
            hidden.push(login);
        }
    }
    set(
        keys::ACTIVITY_FEED_HIDDEN_USERS.path,
        json!(hidden.join(", ")),
    );
    let channels: Vec<_> = if feed.flag("allOpen") == Some(false) {
        feed.list("channels")
            .iter()
            .filter(|c| Entry(c).text("platform") == "Twitch")
            .map(|c| Entry(c).text("channel"))
            .filter(|name| !name.is_empty())
            .collect()
    } else {
        first
            .get("openChatFilter")
            .map(|filter| Entry(filter).texts("names").collect())
            .unwrap_or_default()
    };
    set(
        keys::ACTIVITY_FEED_CHANNELS.path,
        json!(channels.join(", ")),
    );
}

/// The options of every activity feed in a saved layout.
fn find_activity<'a>(value: &'a Value, found: &mut Vec<&'a Value>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| find_activity(item, found)),
        Value::Object(fields) => {
            if value.get("type").and_then(Value::as_str) == Some("activity")
                && let Some(options) = fields.get("activity")
                && options.as_object().is_some_and(|o| !o.is_empty())
            {
                found.push(options);
                return;
            }
            fields
                .values()
                .for_each(|field| find_activity(field, found));
        }
        _ => {}
    }
}

/// The user card's timeout buttons. Their order matters, to the hotkeys
/// that press one by its number too, so they come over as a whole.
pub(super) fn timeout_buttons(source: &Source) -> Option<Value> {
    let path = keys::TIMEOUT_BUTTONS.path;
    let buttons = keys::normalized(path, source.get(path)?)?;
    (!as_list(Some(&buttons)).is_empty() && keys::default_value(path).as_ref() != Some(&buttons))
        .then_some(buttons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_secret_is_ever_copied() {
        for path in keys::ALL_PATHS {
            let copied = !NOT_COPIED.contains(path);
            let lower = path.to_lowercase();
            let secret = [
                "account",
                "apikey",
                "/auth",
                "clientid",
                "cookie",
                "credential",
                "headers",
                "imageuploader",
                "oauth",
                "password",
                "secret",
                "token",
            ]
            .iter()
            .any(|word| lower.contains(word));
            assert!(!(copied && secret), "{path} looks like a secret");
        }
    }

    #[test]
    fn the_paths_left_out_exist() {
        for path in NOT_COPIED.iter().chain(ELSEWHERE).chain(&LOGGING) {
            assert!(keys::ALL_PATHS.contains(path), "{path}");
        }
    }
}
