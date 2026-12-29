use std::path::{Path, PathBuf};

use chatterino_core::highlights::{HighlightSettings, Kind};
use chatterino_core::tab_groups::chosen_color;
use chatterino_settings::hotkeys::{Hotkeys, KeySequence};

use super::*;

/// A folder with another app's files and one for this app.
struct Folders {
    root: PathBuf,
    theirs: PathBuf,
    own: Paths,
}

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Folders {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("rusterino-import-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let theirs = root.join("Chatterino2");
        std::fs::create_dir_all(theirs.join("Settings")).unwrap();
        std::fs::create_dir_all(theirs.join("Themes")).unwrap();
        let own = Paths::at(root.join("Rusterino"), false).unwrap();
        Self { root, theirs, own }
    }

    fn write(&self, file: &str, value: &Value) {
        let text = serde_json::to_string_pretty(value).unwrap();
        std::fs::write(self.theirs.join(file), text).unwrap();
    }

    /// Everything someone who uses Moltorino a lot has.
    fn moltorino(name: &str) -> Self {
        let folders = Self::new(name);
        folders.write("Settings/settings.json", &settings());
        folders.write(
            "Settings/commands.json",
            &json!({ "commands": [
                { "name": "/hype", "func": "PogChamp {1+}", "showInMsgContextMenu": true },
                { "name": "/raidoff", "func": "/raidcancel", "showInMsgContextMenu": false },
                { "name": "/clean", "func": "/nuke {1} 10m 60", "usercardLabel": "Clean" },
            ]}),
        );
        folders.write(
            "Settings/user-data.json",
            &json!({ "users": {
                "22484632": { "color": "#ff0000", "notes": "says forsen" },
                "1": { "notes": "" },
                "tiktok:5": { "notes": "elsewhere" },
            }}),
        );
        folders.write(
            "Settings/chat-automations.json",
            &json!({ "rules": [{ "name": "a" }, { "name": "b" }] }),
        );
        folders.write(
            "Settings/window-layout.json",
            &json!({ "windows": [{
                "type": "main",
                "tabGroups": [
                    { "id": "g1", "name": "Mods", "color": "#ff2020" },
                    { "id": "g2", "name": "Quiet", "muted": true },
                ],
                "tabs": [{
                    "groupId": "g1",
                    "splits2": {
                        "type": "split",
                        "data": { "type": "twitch", "name": "forsen" },
                    },
                }, {
                    "groupId": "g2",
                    "splits2": {
                        "type": "split",
                        "data": { "type": "twitch", "name": "nymn", "anonymous": true },
                    },
                }],
            }]}),
        );
        folders.write(
            "Themes/Mine.json",
            &json!({ "colors": {
                "splits": { "background": "#ff101010" },
                "messages": { "backgrounds": { "regular": "#80ffffff" } },
            }}),
        );
        folders
    }

    fn open(&self) -> Import {
        Import::open(&self.theirs, Some(&self.own)).unwrap()
    }

    fn files(&self) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
        fn walk(dir: &Path, all: &mut Vec<(PathBuf, Vec<u8>, std::time::SystemTime)>) {
            for file in std::fs::read_dir(dir).unwrap().flatten() {
                if file.path().is_dir() {
                    walk(&file.path(), all);
                } else {
                    let changed = file.metadata().unwrap().modified().unwrap();
                    all.push((file.path(), std::fs::read(file.path()).unwrap(), changed));
                }
            }
        }
        let mut all = Vec::new();
        walk(&self.theirs, &mut all);
        all.sort();
        all
    }
}

fn settings() -> Value {
    json!({
        "accounts": {
            "current": "somebody",
            "uid22484632": { "oauthToken": "SECRET", "clientID": "SECRET", "username": "somebody" },
        },
        "kickAccounts": { "uid1": { "accessToken": "SECRET" } },
        "moltorino": {
            "auth": { "accounts": { "a": { "token": "SECRET" } } },
            "pinnedMessages": { "customAuthToken": "SECRET", "defaultDuration": 600 },
            "chat": { "enableTwitchGifs": false },
            "client": {
                "clientDetectionDisplayMode": "icon",
                "recentMessagesProvider": "zneix",
            },
            "notifications": { "youtube": ["@a", "@b"] },
        },
        "misc": { "currentVersion": "7.5.4", "settingsVersion": 5 },
        "external": {
            "urlShortener": { "headers": "SECRET" },
            "imageUploader": { "enabled": true, "url": "SECRET", "headers": "SECRET" },
            "streamlink": { "options": "SECRET", "quality": "Best" },
        },
        "timeouts": {
            "timeoutButtons": [["s", 1], ["s", 30], ["m", 10], ["h", 1], ["d", 1], ["w", 2]],
            "timeoutButtonReasons": ["", "spam", "", ""],
        },
        "moderation": { "actions": [
            { "pattern": "/ban {user.name}", "icon": "" },
            { "pattern": "/pin", "icon": "" },
            { "pattern": "/nuke {msg.text}", "icon": "" },
        ]},
        "appearance": {
            "theme": { "name": "Mine.json" },
            "messages": { "separateMessages": true, "timestampFormat": "hh:mm" },
        },
        "highlighting": {
            "highlights": [
                { "pattern": "somebody", "regex": false, "case": false, "alert": true, "sound": false },
            ],
            "users": [{ "pattern": "forsen", "color": "#7f7f3f49" }],
            "blacklist": [{ "pattern": "nightbot", "regex": false }],
            "whisperHighlight": { "whispersHighlighted": false },
        },
        "ignore": { "phrases": [{ "pattern": "buy followers", "regex": false, "isBlock": true }] },
        "filtering": { "filters": [
            { "name": "Subs", "filter": "author.subbed", "id": "{6b9b7b8c-41a3-4e3f-8f6f-3a1fb2d6a001}" },
            { "name": "New", "filter": "moltorino.something == 1", "id": "{6b9b7b8c-41a3-4e3f-8f6f-3a1fb2d6a002}" },
        ]},
        "nicknames": [{ "name": "forsen", "replace": "baj", "isRegex": false, "isCaseSensitive": false }],
        "hotkeys": {
            "addedDefaults": ["create clip", "reconnect"],
            "reconnect": {
                "action": "reconnect", "arguments": [], "category": "split",
                "keySequence": "Ctrl+F8",
            },
            "say hi": {
                "action": "runCommand", "arguments": ["/raidcancel"], "category": "split",
                "keySequence": "Ctrl+Shift+F9",
            },
        },
    })
}

/// The JSON file `name` of this app.
fn own_file(folders: &Folders, name: &str) -> Value {
    let text = std::fs::read_to_string(folders.own.settings.join(name)).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn everything_comes_over_on_the_first_start() {
    let folders = Folders::moltorino("first");
    let before = folders.files();
    let (mut settings, err) = Settings::load(&folders.own.settings);
    assert!(err.is_none());
    first_start_from(&folders.theirs, &folders.own, &mut settings);

    let buttons: Vec<_> = (settings.get(&keys::TIMEOUT_BUTTONS).iter())
        .map(|button| format!("{}{}", button.amount, button.unit))
        .collect();
    assert_eq!(buttons, ["1s", "30s", "10m", "1h", "1d", "2w"]);
    assert_eq!(settings.get(&keys::THEME_NAME), "Mine.json");
    assert!(settings.get(&keys::SEPARATE_MESSAGES));
    assert!(!settings.get(&keys::SHOW_TWITCH_GIFS));
    assert!(settings.get(&keys::CLIENT_DETECTION));
    assert!(!settings.get(&keys::CLIENT_DETECTION_HIGHLIGHTS));
    assert!(
        settings
            .get(&keys::MESSAGE_HISTORY_URL)
            .contains("zneix.eu")
    );
    let patterns: Vec<_> = as_list(settings.get_raw(keys::MODERATION_ACTIONS))
        .iter()
        .map(|button| Entry(button).text("pattern"))
        .collect();
    assert_eq!(
        patterns,
        ["/ban {user.name}", "/pin --id {msg.id} --duration 600"]
    );

    let saved = settings.get_raw(HighlightSettings::HIGHLIGHTS_PATH);
    let highlights = HighlightSettings::from_values(saved, None).highlights;
    assert!(
        highlights
            .iter()
            .any(|h| matches!(&h.kind, Kind::Message { pattern, .. } if pattern == "somebody"))
    );
    assert!(
        highlights
            .iter()
            .any(|h| matches!(&h.kind, Kind::User { username } if username == "forsen"))
    );
    assert_eq!(settings.get(&keys::MUTED_CHANNELS), ["nymn"]);
    assert_eq!(settings.get(&keys::STREAMLINK_OPTS), "");
    let whisper = highlights.iter().find(|h| h.kind == Kind::Whispers);
    assert_eq!(whisper.unwrap().enabled, Some(false));

    let hotkeys = Hotkeys::load(&mut settings);
    assert_eq!(
        hotkeys.by_name("say hi").unwrap().arguments,
        ["/unraid".to_owned()]
    );
    assert_eq!(
        hotkeys.by_name("reconnect").unwrap().key_sequence,
        KeySequence::parse("Ctrl+F8")
    );
    assert!(hotkeys.by_name("create clip").is_none());
    assert!(hotkeys.by_name("reload emotes").is_some());

    // On disk, and with nothing in it that's secret.
    let commands = own_file(&folders, "commands.json");
    assert_eq!(commands["commands"][0]["func"], "PogChamp {1+}");
    assert_eq!(commands["commands"][0]["showInMsgContextMenu"], true);
    assert_eq!(commands["commands"][1]["func"], "/unraid");
    assert_eq!(as_list(commands.get("commands")).len(), 2);
    let notes = own_file(&folders, USER_DATA);
    assert_eq!(
        notes,
        json!({ "users": { "22484632": { "color": "#ff0000", "notes": "says forsen" } } })
    );
    let theme = std::fs::read_to_string(folders.own.themes.join("Mine.json")).unwrap();
    assert!(theme.contains("\"#878787\""), "{theme}");
    let saved = own_file(&folders, "settings.json");
    for hidden in ["SECRET", "somebody\"", "7.5.4"] {
        let text = saved.to_string().replace("\"pattern\":\"somebody\"", "");
        assert!(!text.contains(hidden), "{hidden}");
    }
    assert!(chosen_color(&settings.get(&keys::TAB_GROUP_COLORS), "Mods").is_some());

    assert_eq!(before, folders.files(), "the other app's files changed");
}

#[test]
fn an_app_that_was_used_is_left_alone() {
    for file in ["settings.json", "commands.json.bkp-1", "window-layout.json"] {
        let folders = Folders::moltorino("used");
        std::fs::write(folders.own.settings.join(file), "{}").unwrap();
        let (mut settings, _) = Settings::load(&folders.own.settings);
        first_start_from(&folders.theirs, &folders.own, &mut settings);
        assert!(!settings.is_set(keys::TIMEOUT_BUTTONS.path), "{file}");
        assert!(!folders.own.settings.join(USER_DATA).exists(), "{file}");
    }
}

#[test]
fn what_is_set_up_here_stays() {
    let folders = Folders::moltorino("stays");
    let mut settings = Settings::in_memory();
    settings.set_raw(keys::TIMEOUT_BUTTONS.path, json!([["m", 5]]));
    settings.set_raw(keys::THEME_NAME.path, json!("Light"));
    settings.set_raw(keys::SEPARATE_MESSAGES.path, json!(false));
    settings.set_raw(keys::CLIENT_DETECTION.path, json!(false));
    settings.set_raw(
        keys::MODERATION_ACTIONS,
        json!([{ "pattern": "/ban {user.name}", "icon": "mine.png" }]),
    );
    settings.set_raw(
        keys::NICKNAMES,
        json!([
            { "name": "forsen", "replace": "mine", "isRegex": false, "isCaseSensitive": false },
        ]),
    );
    let mut hotkeys = Hotkeys::load(&mut settings);
    let index = hotkeys.all().iter().position(|h| h.name == "reconnect");
    let mut mine = hotkeys.all()[index.unwrap()].clone();
    hotkeys.remove_at(index.unwrap());
    mine.key_sequence = KeySequence::parse("Ctrl+F7");
    hotkeys.append(mine.clone());
    hotkeys.save(&mut settings);

    let import = folders.open();
    assert_eq!(import.app(), "Moltorino");
    let commands = [Command::new("/hype", "mine")];
    let preview = import.preview(&settings, &commands, &UserDataStore::default());
    // Timeout buttons, theme, separators, client detection and the hotkey.
    assert_eq!(preview.kept, 5, "{preview:?}");
    assert_eq!(preview.added[&Part::ModerationButtons], 1);
    assert_eq!(preview.added[&Part::Commands], 1);
    assert!(!preview.added.contains_key(&Part::TimeoutButtons));
    assert!(!preview.added.contains_key(&Part::Nicknames));

    let report = import.merge_settings(&mut settings, false);
    assert_eq!(report.kept, preview.kept);
    assert_eq!(settings.get(&keys::TIMEOUT_BUTTONS).len(), 1);
    assert_eq!(settings.get(&keys::THEME_NAME), "Light");
    assert!(!settings.get(&keys::CLIENT_DETECTION));
    let buttons = as_list(settings.get_raw(keys::MODERATION_ACTIONS));
    assert_eq!(buttons.len(), 2);
    assert_eq!(buttons[0]["icon"], "mine.png");
    let hotkeys = Hotkeys::load(&mut settings);
    assert_eq!(hotkeys.by_name("reconnect"), Some(&mine));

    // Once more there is nothing left to add.
    let again = import.merge_settings(&mut settings, false);
    assert!(again.is_empty(), "{again:?}");
}

#[test]
fn settings_that_belong_together_come_together() {
    let folders = Folders::new("groups");
    folders.write(
        "Settings/settings.json",
        &json!({
            "logging": { "onlyLogListedChannels": true, "channels": [{ "channelName": "a" }] },
            "similarity": { "similarityEnabled": true, "hideSimilar": true },
            "appearance": { "theme": { "name": "Light", "darkSystem": "Black" } },
        }),
    );
    let import = folders.open();
    let here = [
        (keys::ENABLE_LOGGING.path, json!(true)),
        (keys::SIMILARITY_ENABLED.path, json!(true)),
        (keys::THEME_NAME.path, json!("System")),
    ];
    let mut settings = Settings::in_memory();
    for (path, value) in here {
        settings.set_raw(path, value);
    }
    let report = import.merge_settings(&mut settings, false);
    assert_eq!(report.kept, 3, "{report:?}");
    // Every chat is still logged, and nothing that was gray is gone.
    assert!(!settings.get(&keys::ONLY_LOG_LISTED_CHANNELS));
    assert!(!settings.get(&keys::HIDE_SIMILAR));
    assert!(!settings.is_set(keys::DARK_SYSTEM_THEME_NAME.path));

    let mut settings = Settings::in_memory();
    assert_eq!(import.merge_settings(&mut settings, false).kept, 0);
    assert!(settings.get(&keys::ONLY_LOG_LISTED_CHANNELS) && settings.get(&keys::HIDE_SIMILAR));
    assert_eq!(settings.get(&keys::THEME_NAME), "Light");

    // Light text of the user's own on a light theme can't be read.
    let mut settings = Settings::in_memory();
    settings.set(
        &keys::GPUI_CUSTOM_COLORS,
        r##"{"chat":"#101010"}"##.to_owned(),
    );
    assert_eq!(import.merge_settings(&mut settings, false).kept, 1);
    assert!(!settings.is_set(keys::THEME_NAME.path));
}

#[test]
fn a_removed_hotkey_only_goes_in_a_new_app() {
    let folders = Folders::moltorino("removed");
    let import = folders.open();
    for is_new in [true, false] {
        let mut settings = Settings::in_memory();
        import.merge_settings(&mut settings, is_new);
        let hotkeys = Hotkeys::load(&mut settings);
        assert_eq!(hotkeys.by_name("create clip").is_none(), is_new);
        assert!(hotkeys.by_name("say hi").is_some());
    }
}

#[test]
fn theme_files_keep_apart() {
    let folders = Folders::new("themes");
    let theme = |color: &str| json!({ "colors": { "accent": color } });
    folders.write(
        "Settings/settings.json",
        &json!({ "appearance": { "theme": { "name": "Mine.json" } } }),
    );
    folders.write("Themes/Mine-2.json", &theme("#000002"));
    let text = format!("\u{feff}{}", theme("#000001"));
    std::fs::write(folders.theirs.join("Themes/Mine.json"), text).unwrap();
    std::fs::create_dir_all(&folders.own.themes).unwrap();
    std::fs::write(folders.own.themes.join("Mine.json"), "{}").unwrap();

    let import = folders.open();
    import.copy_themes(&folders.own.themes);
    let mut settings = Settings::in_memory();
    import.merge_settings(&mut settings, false);
    assert_eq!(settings.get(&keys::THEME_NAME), "Mine-3.json");
    let read = |name: &str| std::fs::read_to_string(folders.own.themes.join(name)).unwrap();
    assert_eq!(read("Mine.json"), "{}");
    assert!(read("Mine-2.json").contains("#000002"));
    assert_eq!(read("Mine-3.json"), theme("#000001").to_string());
}

#[test]
fn another_folder_of_this_app() {
    let folders = Folders::new("own");
    folders.write(
        "Settings/settings.json",
        &json!({
            "moltorino": { "hiddenUsers": ["somebody"] },
            "highlighting": { "highlights2": [
                { "id": "x", "type": "user", "username": "forsen" },
            ]},
        }),
    );
    let import = folders.open();
    assert_eq!(import.app(), "Chatterino");
    let report = import.merge_settings(&mut Settings::in_memory(), false);
    assert_eq!(report.added[&Part::HiddenUsers], 1);
    assert_eq!(report.added[&Part::Highlights], 1, "{report:?}");
}

#[test]
fn cancel_keeps_what_was_imported() {
    let folders = Folders::moltorino("cancel");
    let import = folders.open();
    let mut settings = Settings::in_memory();
    settings.save_snapshot();
    settings.set(&keys::SHOW_TIMESTAMPS, false);
    settings.change_for_good(|settings| import.merge_settings(settings, false));
    settings.restore_snapshot();
    assert!(settings.get(&keys::SHOW_TIMESTAMPS));
    assert_eq!(settings.get(&keys::TIMEOUT_BUTTONS).len(), 6);
    assert!(Hotkeys::load(&mut settings).by_name("say hi").is_some());
}

#[test]
fn says_what_it_does() {
    let folders = Folders::moltorino("text");
    let import = folders.open();
    let settings = Settings::in_memory();
    let report = import.preview(&settings, &[], &UserDataStore::default());
    assert_eq!(
        report.text(import.app()),
        "This adds 6 timeout buttons, 2 moderation buttons, 2 commands, 2 hotkey changes, \
         2 highlights, 1 user excluded from highlights, 1 ignored phrase, 1 filter, \
         1 nickname, 1 note about a user, 1 theme and 8 settings.\n\n\
         What you've already set up in Rusterino stays as it is.\n\n\
         Rusterino can't use the moderation button \"/nuke {msg.text}\", \
         the command \"/clean\", the filter \"New\", 1 saved timeout or ban reason, \
         1 command as a button on user cards, 2 live notifications for YouTube channels, \
         1 chat that is joined anonymously and 2 chat automations.\n\n\
         Accounts, the image uploader and Streamlink's options aren't copied, because they \
         can hold passwords. Set them up here."
    );
    let nothing = Report::default();
    assert_eq!(
        nothing.text("Chatterino"),
        "There is nothing to add: what Chatterino has and Rusterino can use is already \
         here, or set up differently here.\n\n\
         Accounts aren't copied: sign in to them here."
    );
}

/// A new version changes something in the settings at its first start.
#[test]
fn a_second_open_copy_of_the_app_leaves_what_the_first_saved() {
    let folders = Folders::new("two-copies");
    let dir = &folders.own.settings;
    let list = "/moltorino/hiddenUsers";
    std::fs::write(dir.join("settings.json"), r#"{ "a": 1 }"#).unwrap();
    let open = || {
        let (mut settings, err) = Settings::load(dir);
        assert!(err.is_none());
        update_imported(&mut settings);
        settings
    };
    let (mut first, mut second) = (open(), open());
    first.set_raw(list, json!(["somebody"]));
    first.save();
    // It is closed without having changed anything.
    second.save();
    assert_eq!(open().get_raw(list), Some(&json!(["somebody"])));
    assert_eq!(open().get_raw("/a"), Some(&json!(1)));
}

#[test]
fn folders_without_settings() {
    let folders = Folders::new("none");
    let open = |folder: &Path| Import::open(folder, Some(&folders.own)).unwrap_err();
    assert_eq!(open(&folders.theirs), OpenError::NotFound);
    assert_eq!(open(&folders.root.join("nowhere")), OpenError::NotFound);
    std::fs::write(folders.own.settings.join("settings.json"), "{}").unwrap();
    assert_eq!(open(&folders.own.root), OpenError::Own);
    assert_eq!(open(&folders.own.settings), OpenError::Own);
    let file = folders.theirs.join("Settings/settings.json");
    std::fs::write(&file, "{ \"a\": ").unwrap();
    assert_eq!(open(&folders.theirs), OpenError::Unreadable);
    // A backup does too, and so does the inner folder.
    std::fs::write(file.with_extension("json.bkp-1"), "{}").unwrap();
    let import = Import::open(&folders.theirs.join("Settings"), Some(&folders.own)).unwrap();
    assert_eq!(import.app(), "Chatterino");
}

#[test]
fn chatterinos_own_commands_come_over_as_they_are() {
    let folders = Folders::new("plain");
    let commands = [
        ("!rules", "/pin Please read the rules"),
        ("/say", "/pin {1+}"),
        ("/won", "/completeprediction {1}"),
    ];
    let hotkey = |command: &str, keys: &str| {
        json!({
            "action": "runCommand", "arguments": [command], "category": "split",
            "keySequence": keys,
        })
    };
    let settings = |extra: &str, value: Value| {
        let buttons = ["!rules", "/pin be nice", "/pin"];
        let buttons = buttons.map(|pattern| json!({ "pattern": pattern, "icon": "" }));
        let mut settings = json!({
            "moderation": { "actions": buttons },
            "hotkeys": {
                "rules": hotkey("!rules", "Ctrl+Shift+F9"),
                "nice": hotkey("/pin be nice", "Ctrl+Shift+F10"),
            },
        });
        settings[extra] = value;
        settings
    };
    let all = commands.map(|(name, func)| json!({ "name": name, "func": func }));
    folders.write("Settings/commands.json", &json!({ "commands": all }));

    folders.write("Settings/settings.json", &settings("misc", json!({})));
    let import = folders.open();
    assert_eq!(import.app(), "Chatterino");
    assert!(import.left_out.is_empty(), "{:?}", import.left_out);
    let here: Vec<_> = (import.commands.iter())
        .map(|c| (c.name.as_str(), c.func.as_str()))
        .collect();
    assert_eq!(here, commands);
    let mut own = Settings::in_memory();
    import.merge_settings(&mut own, true);
    let hotkeys = Hotkeys::load(&mut own);
    assert_eq!(hotkeys.by_name("rules").unwrap().arguments, ["!rules"]);
    assert_eq!(hotkeys.by_name("nice").unwrap().arguments, ["/pin be nice"]);
    let buttons: Vec<_> = as_list(own.get_raw(keys::MODERATION_ACTIONS))
        .iter()
        .map(|button| Entry(button).text("pattern").to_owned())
        .collect();
    assert_eq!(buttons, ["!rules", "/pin be nice", "/pin"]);

    // There the same texts are about a message's ID.
    let molto = json!({ "chat": { "enableTwitchGifs": false } });
    folders.write("Settings/settings.json", &settings("moltorino", molto));
    let import = folders.open();
    assert_eq!(import.app(), "Moltorino");
    assert!(import.commands.is_empty());
    assert_eq!(import.left_out.len(), 7, "{:?}", import.left_out);
}

#[test]
fn commands_only_moltorino_has_say_how_the_others_are_meant() {
    let folders = Folders::new("signs");
    // What the button "/pin" does here, and how the app is called.
    let read = |theme: &str, buttons: &[&str], commands: &[(&str, &str)]| {
        let buttons = ["/pin"].iter().chain(buttons);
        let buttons: Vec<_> = buttons.map(|b| json!({ "pattern": b })).collect();
        folders.write(
            "Settings/settings.json",
            &json!({
                "appearance": { "theme": { "moltorinoSelection": theme } },
                "moderation": { "actions": buttons },
                "moltorino": { "hiddenUsers": ["somebody"], "activityFeed": {} },
                "highlighting": { "highlights2": [
                    { "id": "x", "type": "user", "username": "forsen" },
                ]},
            }),
        );
        let commands = commands.iter();
        let commands: Vec<_> = commands
            .map(|(name, func)| json!({ "name": name, "func": func }))
            .collect();
        folders.write("Settings/commands.json", &json!({ "commands": commands }));
        let import = folders.open();
        // Nothing else goes by these signs: the folder can be shared with
        // another Chatterino, whose highlights are in the new list.
        assert_eq!(import.app(), "Chatterino");
        let mut settings = Settings::in_memory();
        let report = import.merge_settings(&mut settings, true);
        assert_eq!(report.added[&Part::Highlights], 1);
        let buttons = as_list(settings.get_raw(keys::MODERATION_ACTIONS));
        Entry(&buttons[0]).text("pattern").to_owned()
    };
    let pins_the_message = "/pin --id {msg.id}";
    assert_eq!(read("Violet Dusk", &[], &[]), pins_the_message);
    for text in [
        "/nuke {msg.text} 10m",
        "/raidcancel",
        "/pin {msg.id}",
        "/pin {msg-id} 10m",
    ] {
        assert_eq!(read("", &[text], &[]), pins_the_message, "{text}");
        assert_eq!(read("", &[], &[("!x", text)]), pins_the_message, "{text}");
    }
    assert_eq!(read("", &[], &[]), "/pin");
    for text in [
        "/pin be nice",
        "/pin --id {msg.id}",
        "/ban {user.name}",
        // Chatterino has these too.
        "/test-chatters",
        "/unstable-set-user-color {user.name} red",
        "/debug-test",
    ] {
        assert_eq!(read("", &[text], &[]), "/pin", "{text}");
        assert_eq!(read("", &[], &[("!x", text)]), "/pin", "{text}");
    }
    // The user's own command by the same name.
    let own = [("/nuke", "/timeout {1} 600")];
    assert_eq!(read("", &["/nuke {user.name}"], &own), "/pin");
}
