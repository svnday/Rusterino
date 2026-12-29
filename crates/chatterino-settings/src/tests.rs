use std::fs;
use std::path::PathBuf;

use serde_json::json;

use super::*;
use crate::enums::*;

/// A fresh empty directory under the system temp dir.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "chatterino-settings-test-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn defaults_match_cpp() {
    let s = Settings::in_memory();
    assert!(s.get(&keys::SHOW_TIMESTAMPS));
    assert_eq!(s.get(&keys::TIMESTAMP_FORMAT), "h:mm");
    assert_eq!(s.get(&keys::UI_SCALE), 1.0);
    assert_eq!(s.get(&keys::BOLD_SCALE), 63.0);
    assert_eq!(s.get(&keys::CUSTOM_THEME_MULTIPLIER), -0.5);
    assert_eq!(s.get(&keys::LAST_MESSAGE_COLOR), "#7f2026");
    assert_eq!(
        s.get(&keys::LAST_MESSAGE_PATTERN),
        LastMessageLineStyle::Solid
    );
    assert_eq!(
        s.get(&keys::USERNAME_DISPLAY_MODE),
        UsernameDisplayMode::UsernameAndLocalizedName
    );
    assert_eq!(
        s.get(&keys::USERNAME_RIGHT_CLICK_MODIFIER),
        KeyboardModifier::Shift
    );
    assert_eq!(
        s.get(&keys::LAST_POPUP_SIZE),
        Size {
            width: 300,
            height: 500
        }
    );
    assert_eq!(s.get(&keys::TIMEOUT_BUTTONS).len(), 8);
    assert_eq!(s.get(&keys::TWITCH_MESSAGE_HISTORY_LIMIT), 800);
    assert_eq!(
        s.get(&keys::PREFERRED_QUALITY),
        StreamLinkPreferredQuality::Choose
    );
    assert_eq!(s.get(&keys::THEME_NAME), "Dark");
    assert!(!s.get(&keys::OPEN_LINKS_INCOGNITO));
    assert!(!s.has_unsaved_changes());
}

#[test]
fn paths_are_unique() {
    let mut seen = std::collections::HashSet::new();
    for path in keys::ALL_PATHS {
        assert!(path.starts_with('/'), "{path}");
        assert!(seen.insert(path), "duplicate setting path {path}");
    }
    // Every typed setting from Settings.hpp (231), plus the five from other
    // C++ classes, plus chatterino7's animateSevenTVBadges,
    // enableSevenTVPersonalEmotes and three paint settings, displaySevenTVAnimatedProfile, allowAvifImages and
    // twitchReadConnectionMode, plus Technorino's channelLinks,
    // showTextInputPlaceholder, logsUrl, stvUsercardButton, client
    // detection (8 keys), markdownParsing and fakeWebChat, plus our own
    // renderer setting, Moltorino's poll/prediction banner toggle, seven extra
    // badge toggles, three small options (hideConnectionMessagesAfter,
    // blockDomainHighlights, yourDomain), nine activity feed settings and
    // four usercard settings (name history button, banners, logs view,
    // streamer-mode banner hiding) and fourteen GPUI-only ones (Mica, reduce motion, smooth wheel, emotes at full frame rate, density, system emoji, look, custom colors, saved looks, transparency on, amount and backdrop, rounded message box, separated tabs, rounded popups), plus showTimeoutInInput, the tabs' platform logo and centered names, the tab group colors' switch and five for YouTube.
    assert_eq!(keys::ALL_PATHS.len(), 312);
}

#[test]
fn read_connection_mode_uses_the_customized_name() {
    let mut s = Settings::in_memory();
    s.set_raw(
        "/misc/x-7tv/twitchReadConnectionMode",
        json!("anonymous (parallel)"),
    );
    assert_eq!(
        s.get(&keys::TWITCH_READ_CONNECTION_MODE),
        TwitchReadConnectionMode::AnonymousParallel
    );
}

#[test]
fn set_writes_nested_objects() {
    let mut s = Settings::in_memory();
    s.set(&keys::SHOW_TIMESTAMPS, false);
    assert_eq!(
        s.get_raw("/appearance"),
        Some(&json!({ "messages": { "showTimestamps": false } }))
    );
    assert!(s.has_unsaved_changes());
}

#[test]
fn setting_same_value_is_not_a_change() {
    let mut s = Settings::in_memory();
    s.set(&keys::SHOW_JOINS, true);
    let generation = s.generation();
    s.set(&keys::SHOW_JOINS, true);
    assert_eq!(s.generation(), generation);
}

#[test]
fn reads_values_like_pajlada() {
    let mut s = Settings::in_memory();
    // pajlada reads the int 1 as true and any other int as false.
    s.set_raw("/behaviour/showJoins", json!(1));
    assert!(s.get(&keys::SHOW_JOINS));
    s.set_raw("/behaviour/showJoins", json!(2));
    assert!(!s.get(&keys::SHOW_JOINS));
    // Ints may be stored as doubles.
    s.set_raw("/appearance/currentFontSize", json!(14.0));
    assert_eq!(s.get(&keys::CHAT_FONT_SIZE), 14);
    // Wrong types fall back to the default.
    s.set_raw("/appearance/messages/timestampFormat", json!(5));
    assert_eq!(s.get(&keys::TIMESTAMP_FORMAT), "h:mm");
}

#[test]
fn enum_string_settings_are_lower_case_and_case_insensitive() {
    let mut s = Settings::in_memory();
    s.set(
        &keys::PREFERRED_QUALITY,
        StreamLinkPreferredQuality::AudioOnly,
    );
    assert_eq!(
        s.get_raw("/external/streamlink/quality"),
        Some(&json!("audio only"))
    );
    s.set_raw("/misc/chatSendProtocol", json!("HeLiX"));
    assert!(should_send_helix_chat(&s));
    s.set_raw("/misc/chatSendProtocol", json!("bogus"));
    assert_eq!(s.get(&keys::CHAT_SEND_PROTOCOL), ChatSendProtocol::Default);
}

#[test]
fn int_enum_settings_store_cpp_values() {
    let mut s = Settings::in_memory();
    s.set(&keys::LAST_MESSAGE_PATTERN, LastMessageLineStyle::Dotted);
    assert_eq!(
        s.get_raw("/appearance/messages/lastMessagePattern"),
        Some(&json!(10))
    );
    s.set(&keys::PAUSE_CHAT_MODIFIER, KeyboardModifier::Control);
    assert_eq!(
        s.get_raw("/behaviour/pauseChatModifier"),
        Some(&json!(0x0400_0000))
    );
}

#[test]
fn timeout_buttons_are_pairs() {
    let s = Settings::in_memory();
    let mut s2 = Settings::in_memory();
    s2.set(&keys::TIMEOUT_BUTTONS, s.get(&keys::TIMEOUT_BUTTONS));
    let raw = s2.get_raw("/timeouts/timeoutButtons").unwrap();
    assert_eq!(raw[0], json!(["s", 1]));
    assert_eq!(raw[7], json!(["w", 1]));
}

#[test]
fn snapshot_restores_values() {
    let mut s = Settings::in_memory();
    s.set(&keys::SHOW_PARTS, true);
    s.save_snapshot();
    s.set(&keys::SHOW_PARTS, false);
    s.set(&keys::EMOTE_SCALE, 2.0);
    s.restore_snapshot();
    assert!(s.get(&keys::SHOW_PARTS));
    assert_eq!(s.get(&keys::EMOTE_SCALE), 1.0);
}

#[test]
fn muted_channels() {
    let mut s = Settings::in_memory();
    assert!(toggle_muted_channel(&mut s, "Forsen"));
    assert!(is_muted_channel(&s, "forsen"));
    mute_channel(&mut s, "FORSEN");
    assert_eq!(s.get(&keys::MUTED_CHANNELS), vec!["Forsen".to_owned()]);
    assert!(!toggle_muted_channel(&mut s, "forsen"));
    assert!(s.get(&keys::MUTED_CHANNELS).is_empty());
}

#[test]
fn ui_scale_is_clamped() {
    let mut s = Settings::in_memory();
    set_clamped_ui_scale(&mut s, 50.0);
    assert_eq!(clamped_ui_scale(&s), 10.0);
    s.set(&keys::UI_SCALE, 0.0);
    assert_eq!(clamped_ui_scale(&s), 0.2);
}

#[test]
fn zooming_steps_like_cpp_and_stays_in_range() {
    let mut s = Settings::in_memory();
    let zoom = |s: &mut Settings, x, y| {
        if let Some(step) = wheel_zoom_step(x, y) {
            zoom_ui(s, clamped_ui_scale(s) + step);
        }
        clamped_ui_scale(s)
    };
    // A notch and a touchpad's small move are one step each.
    assert_eq!(zoom(&mut s, 0.0, 3.0), 1.1);
    assert_eq!(zoom(&mut s, 0.0, 0.25), 1.2);
    assert_eq!(zoom(&mut s, 0.0, 120.0), 1.3);
    assert_eq!(zoom(&mut s, 0.0, -3.0), 1.2);
    // Sideways isn't zooming.
    assert_eq!(zoom(&mut s, 3.0, 0.0), 1.2);
    assert_eq!(zoom(&mut s, 3.0, 3.0), 1.2);
    // From the dialog's 2.33x the steps stay 0.1.
    s.set(&keys::UI_SCALE, 2.33);
    assert_eq!(zoom(&mut s, 0.0, 1.0), 2.43);
    for _ in 0..200 {
        zoom(&mut s, 0.0, 1.0);
    }
    assert_eq!(s.get(&keys::UI_SCALE), 10.0);
    for _ in 0..200 {
        zoom(&mut s, 0.0, -1.0);
    }
    assert_eq!(s.get(&keys::UI_SCALE), 0.2);
}

#[test]
fn zooming_survives_the_settings_dialogs_cancel_and_a_restart() {
    let dir = temp_dir("zoom");
    let (mut s, _) = Settings::load(&dir);
    s.save_snapshot();
    // Tried out in the dialog, then zoomed in the main window.
    s.set(&keys::UI_SCALE, 2.0);
    s.set(&keys::EMOTE_SCALE, 3.0);
    zoom_ui(&mut s, 2.1);
    zoom_overlay(&mut s, 1.3);
    s.restore_snapshot();
    assert_eq!(s.get(&keys::EMOTE_SCALE), 1.0);
    assert_eq!(clamped_ui_scale(&s), 2.1);
    assert_eq!(clamped_overlay_scale(&s), 1.3);
    assert_eq!(s.save(), SaveResult::Success);
    let (s, _) = Settings::load(&dir);
    assert_eq!(clamped_ui_scale(&s), 2.1);
}

#[test]
fn missing_file_is_a_first_launch() {
    let dir = temp_dir("missing");
    let (s, err) = Settings::load(&dir);
    assert!(err.is_none());
    assert!(s.get(&keys::SHOW_TIMESTAMPS));
}

#[test]
fn keeps_unknown_keys_and_order() {
    let dir = temp_dir("unknown");
    let original = r#"{
    "highlighting": {
        "highlights2": [
            {
                "pattern": "abc"
            }
        ]
    },
    "appearance": {
        "messages": {
            "showTimestamps": false
        }
    }
}"#;
    fs::write(dir.join(FILE_NAME), original).unwrap();
    let (mut s, err) = Settings::load(&dir);
    assert!(err.is_none());
    assert!(!s.get(&keys::SHOW_TIMESTAMPS));

    // No change: no save.
    assert_eq!(s.save(), SaveResult::Skipped);

    s.set(&keys::SHOW_JOINS, true);
    assert_eq!(s.save(), SaveResult::Success);
    let saved = fs::read_to_string(dir.join(FILE_NAME)).unwrap();
    // Same 4-space layout and key order as rapidjson; the new key at the end.
    assert!(
        saved.starts_with(&original[..original.len() - 2]),
        "{saved}"
    );
    assert!(saved.contains(
        r#""behaviour": {
        "showJoins": true
    }"#
    ));
    assert_eq!(s.save(), SaveResult::Skipped);
}

#[test]
fn save_rotates_nine_backups() {
    let dir = temp_dir("backups");
    let (mut s, _) = Settings::load(&dir);
    for i in 0..12 {
        s.set(&keys::CHAT_FONT_SIZE, i);
        assert_eq!(s.save(), SaveResult::Success);
    }
    let read = |name: &str| -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(dir.join(name)).unwrap()).unwrap()
    };
    assert_eq!(read("settings.json")["appearance"]["currentFontSize"], 11);
    assert_eq!(
        read("settings.json.bkp-1")["appearance"]["currentFontSize"],
        10
    );
    assert_eq!(
        read("settings.json.bkp-9")["appearance"]["currentFontSize"],
        2
    );
    assert!(!dir.join("settings.json.bkp-10").exists());
    assert!(!dir.join("settings.json.tmp").exists());

    let backups = find_backups(&dir);
    assert_eq!(backups.len(), 9);
    assert!(backups.iter().all(|b| b.state == BackupState::Ok));
}

#[test]
fn recovers_from_tmp_file() {
    let dir = temp_dir("tmp");
    fs::write(dir.join(FILE_NAME), "{ broken").unwrap();
    fs::write(
        dir.join("settings.json.tmp"),
        r#"{"behaviour": {"showParts": true}}"#,
    )
    .unwrap();
    let (s, err) = Settings::load(&dir);
    assert!(err.is_none());
    assert!(s.get(&keys::SHOW_PARTS));
    assert!(!dir.join("settings.json.tmp").exists());
    let fixed = fs::read_to_string(dir.join(FILE_NAME)).unwrap();
    assert!(fixed.contains("showParts"));
}

#[test]
fn a_damaged_file_loads_from_the_newest_good_backup() {
    let dir = temp_dir("broken");
    fs::write(dir.join(FILE_NAME), "{ broken").unwrap();
    fs::write(dir.join("settings.json.bkp-1"), "nope").unwrap();
    fs::write(
        dir.join("settings.json.bkp-2"),
        r#"{"behaviour": {"showJoins": true}}"#,
    )
    .unwrap();
    let backups = find_backups(&dir);
    assert_eq!(backups.len(), 2);
    assert!(backups.iter().any(|b| b.state == BackupState::Ok));
    assert!(backups.iter().any(|b| b.state == BackupState::BadContents));

    // `renderer()` in `main.rs` and the session both load it.
    for _ in 0..2 {
        let (s, err) = Settings::load(&dir);
        assert!(err.is_none());
        assert!(s.get(&keys::SHOW_JOINS));
    }
    let (mut s, _) = Settings::load(&dir);
    s.set(&keys::SHOW_PARTS, true);
    assert_eq!(s.save(), SaveResult::Success);
    let (s, _) = Settings::load(&dir);
    assert!(s.get(&keys::SHOW_JOINS) && s.get(&keys::SHOW_PARTS));
    assert_eq!(
        fs::read_to_string(dir.join("settings.unreadable.json")).unwrap(),
        "{ broken"
    );
}

#[test]
fn a_damaged_file_without_backups_is_kept() {
    let dir = temp_dir("broken-alone");
    fs::write(dir.join(FILE_NAME), "{ broken").unwrap();
    let (mut s, err) = Settings::load(&dir);
    assert!(matches!(err, Some(LoadError::Json(_))));
    assert_eq!(err.unwrap().to_string(), "File contained malformed JSON");
    // More saves than there are backups.
    for size in 0..12 {
        s.set(&keys::CHAT_FONT_SIZE, size);
        assert_eq!(s.save(), SaveResult::Success);
    }
    assert_eq!(
        fs::read_to_string(dir.join("settings.unreadable.json")).unwrap(),
        "{ broken"
    );
    assert!(
        find_backups(&dir)
            .iter()
            .all(|b| b.state == BackupState::Ok)
    );
}

#[test]
fn a_chosen_backup_can_be_restored() {
    let dir = temp_dir("restore");
    fs::write(dir.join(FILE_NAME), "{}").unwrap();
    fs::write(
        dir.join("settings.json.bkp-1"),
        r#"{"behaviour": {"showJoins": true}}"#,
    )
    .unwrap();
    let (mut s, _) = Settings::load(&dir);
    assert!(!s.get(&keys::SHOW_JOINS));
    restore_backup(&find_backups(&dir)[0].path, &dir).unwrap();
    s.reload().unwrap();
    assert!(s.get(&keys::SHOW_JOINS));
}

#[test]
fn migrations_run_once() {
    let dir = temp_dir("migrate");
    let (mut s, _) = Settings::load(&dir);
    let mut runs = 0;
    s.migrate_with(1, |_| runs += 1);
    s.migrate_with(1, |_| runs += 1);
    assert_eq!(runs, 1);
    assert_eq!(s.get(&keys::SETTINGS_VERSION), 1);
    // Saved after migrating.
    assert!(
        fs::read_to_string(dir.join(FILE_NAME))
            .unwrap()
            .contains("settingsVersion")
    );
}

#[test]
fn disabled_save_skips() {
    let dir = temp_dir("disabled");
    let (mut s, _) = Settings::load(&dir);
    s.set(&keys::SHOW_JOINS, true);
    s.disable_save();
    assert_eq!(s.save(), SaveResult::Skipped);
    assert!(!dir.join(FILE_NAME).exists());
}

#[test]
fn serde_helpers_round_trip() {
    #[derive(serde::Serialize, serde::Deserialize, Default, PartialEq, Debug)]
    struct Nickname {
        name: String,
        replace: String,
    }
    let mut s = Settings::in_memory();
    let v = vec![Nickname {
        name: "a".into(),
        replace: "b".into(),
    }];
    s.set_serde(keys::NICKNAMES, &v);
    let back: Vec<Nickname> = s.get_serde(keys::NICKNAMES);
    assert_eq!(back, v);
    s.set_raw(keys::NICKNAMES, json!("garbage"));
    let back: Vec<Nickname> = s.get_serde(keys::NICKNAMES);
    assert!(back.is_empty());
}

#[test]
fn nicknames_match_like_cpp() {
    use crate::nicknames::{Nickname, Nicknames, load, store};

    // Plain names compare case-insensitively unless case-sensitive is on.
    let plain = Nickname::new("Forsen", "Forsenn", false, false);
    assert_eq!(plain.matches("forsen").as_deref(), Some("Forsenn"));
    assert_eq!(plain.matches("forsenx"), None);
    let cs = Nickname::new("Forsen", "x", false, true);
    assert_eq!(cs.matches("forsen"), None);
    assert_eq!(cs.matches("Forsen").as_deref(), Some("x"));

    // Regexes replace every match, with Qt's \1 captures; no change = no match.
    let re = Nickname::new("^(\\w+)bot$", "\\1 (bot) $5 \\\\", true, false);
    assert_eq!(re.matches("NightBot").as_deref(), Some("Night (bot) $5 \\"));
    assert_eq!(re.matches("nightbo"), None);
    assert_eq!(Nickname::new("(", "x", true, false).matches("("), None);
    assert_eq!(Nickname::new("", "x", true, false).matches("a"), None);
    let re_cs = Nickname::new("a", "b", true, true);
    assert_eq!(re_cs.matches("AaA").as_deref(), Some("AbA"));

    // Stored like the C++ app; ints read as bools; the first match wins.
    let mut settings = Settings::in_memory();
    settings.set_raw(
        keys::NICKNAMES,
        json!([
            {"name": "a", "replace": "first", "isRegex": 1, "isCaseSensitive": false},
            {"name": "abc", "replace": "second", "isRegex": false, "isCaseSensitive": false}
        ]),
    );
    let mut list = load(&settings);
    let nicknames = Nicknames::new(list.clone());
    // The second time, the answer is a remembered one.
    for _ in 0..2 {
        assert_eq!(nicknames.match_nickname("abc").as_deref(), Some("firstbc"));
        assert_eq!(nicknames.match_nickname("xyz"), None);
    }
    assert!(nicknames.is_of(&list));
    assert!(list[0].is_regex);
    list.remove(0);
    store(&mut settings, &list);
    assert!(!nicknames.is_of(&list));
    let nicknames = Nicknames::new(load(&settings));
    assert_eq!(nicknames.match_nickname("ABC").as_deref(), Some("second"));
    assert_eq!(
        settings.get_raw(keys::NICKNAMES).unwrap(),
        &json!([{"name": "abc", "replace": "second", "isRegex": false, "isCaseSensitive": false}])
    );
}

#[test]
fn snapshot_leaves_accounts_alone_and_remove_works() {
    let mut s = Settings::in_memory();
    s.set_raw("/accounts/uid1/username", json!("a"));
    s.set(&keys::SHOW_TIMESTAMPS, false);
    s.save_snapshot();
    s.set(&keys::SHOW_TIMESTAMPS, true);
    s.set_raw("/accounts/uid2/username", json!("b"));
    s.remove_raw("/accounts/uid1");
    s.set(&keys::CURRENT_ACCOUNT, "b".to_owned());
    s.restore_snapshot();
    assert!(!s.get(&keys::SHOW_TIMESTAMPS));
    assert_eq!(s.object_keys("/accounts"), ["uid2", "current"]);
    assert_eq!(s.get(&keys::CURRENT_ACCOUNT), "b");
    s.remove_raw("/missing/path");
    s.remove_raw("/accounts");
    assert!(s.object_keys("/accounts").is_empty());
}

#[test]
fn values_are_checked_by_the_type_of_their_setting() {
    let normalized = keys::normalized;
    // pajlada reads the int 1 as true.
    assert_eq!(
        normalized("/appearance/messages/showTimestamps", &json!(1)),
        Some(json!(true))
    );
    assert_eq!(
        normalized("/appearance/messages/showTimestamps", &json!("yes")),
        None
    );
    assert_eq!(
        normalized("/timeouts/timeoutButtons", &json!([["m", 10], ["d", 3]])),
        Some(json!([["m", 10], ["d", 3]]))
    );
    // An enum value this app doesn't have.
    assert_eq!(normalized("/appearance/tabDirection", &json!(99)), None);
    assert_eq!(
        normalized("/appearance/tabDirection", &json!(1)),
        Some(json!(1))
    );
    assert_eq!(normalized("/moltorino/auth/accounts", &json!("x")), None);
    for path in keys::ALL_PATHS {
        let default = keys::default_value(path).unwrap();
        assert_eq!(normalized(path, &default), Some(default), "{path}");
    }
    assert_eq!(keys::default_value("/moltorino/auth/accounts"), None);
}

#[test]
fn foreign_settings_are_never_written() {
    let dir = temp_dir("foreign");
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{"behaviour": {"showJoins": true}}"#).unwrap();
    let mut s = Settings::read_foreign(&path).unwrap();
    assert!(s.get(&keys::SHOW_JOINS));
    s.set(&keys::SHOW_JOINS, false);
    assert_eq!(s.save(), SaveResult::Skipped);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        r#"{"behaviour": {"showJoins": true}}"#
    );
    assert!(matches!(
        Settings::read_foreign(&dir.join("nope.json")),
        Err(LoadError::Io(_))
    ));
}

#[test]
fn cancel_keeps_what_was_changed_for_good() {
    let mut s = Settings::in_memory();
    s.set(&keys::SHOW_JOINS, false);
    s.save_snapshot();
    s.set(&keys::SHOW_JOINS, true);
    s.change_for_good(|s| s.set(&keys::SHOW_PARTS, true));
    assert!(s.get(&keys::SHOW_JOINS) && s.get(&keys::SHOW_PARTS));
    s.restore_snapshot();
    assert!(!s.get(&keys::SHOW_JOINS), "Cancel undoes the edit");
    assert!(s.get(&keys::SHOW_PARTS), "but not the import");

    let copy = s.scratch_copy();
    assert_eq!(copy.get_raw("/behaviour"), s.get_raw("/behaviour"));
    assert!(copy.file().is_none());
}
