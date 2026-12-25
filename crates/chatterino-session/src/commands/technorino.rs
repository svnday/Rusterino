//! Technorino's chatter commands: `/mods` and `/vips` for channels you
//! don't own (through the IVR API), `/founders` and `/logs`.
//!
//! Ported from Technorino's `controllers/commands/builtin/twitch/
//! GetModerators.cpp`, `GetVIPs.cpp`, `CommandController.cpp` (`/founders`)
//! and `builtin/Misc.cpp` (`openLogs`), with chatterino7's error texts.

use chatterino_core::commands::{strip_channel_name, strip_user_name};
use chatterino_core::highlights::{Highlight, HighlightSettings, Kind};
use chatterino_core::platform::{Platform, is_twitch_name};
use chatterino_helix::ChannelUser;
use chatterino_providers::ivr::{self, IvrUser};
use chatterino_settings::{Settings, keys};

use super::CommandContext;
use super::CommandHost;
use super::moderation::{format_mods_error, format_vips_error};

/// A `(display name, login)` for `spawn_user_list`.
type ListedUser = (String, String);

fn from_helix(users: Vec<ChannelUser>) -> Vec<ListedUser> {
    users
        .into_iter()
        .map(|u| (u.user_name, u.user_login))
        .collect()
}

fn from_ivr(users: Vec<IvrUser>) -> Vec<ListedUser> {
    users
        .into_iter()
        .map(|u| (u.display_name, u.login))
        .collect()
}

/// The list message's prefix and users, or `empty` when there is nobody
/// to list.
fn list_or(
    users: Vec<ListedUser>,
    what: &str,
    empty: &str,
) -> Result<(String, Vec<ListedUser>), String> {
    if users.is_empty() {
        return Err(empty.to_owned());
    }
    Ok((
        format!("The {what} ({}) of this channel are", users.len()),
        users,
    ))
}

/// Which list `/mods` or `/vips` shows.
#[derive(Clone, Copy)]
enum Roles {
    Mods,
    Vips,
}

/// `/mods` and `/vips`: Helix for the broadcaster, IVR for everyone else.
fn list_roles(app: &mut dyn CommandHost, ctx: &CommandContext, roles: Roles) -> String {
    let Some(channel) = app
        .session()
        .state
        .channel(&ctx.channel)
        .filter(|c| c.is_twitch())
    else {
        let text = match roles {
            Roles::Mods => "The /mods command only works in Twitch Channels.",
            Roles::Vips => "The /vips command only works in Twitch channels.",
        };
        app.add_system_message(&ctx.channel, text);
        return String::new();
    };
    let broadcaster = channel.is_broadcaster() && app.session().account.is_some();
    let room = channel.room_state.room_id.clone().unwrap_or_default();
    let name = channel.name.clone();
    let (helix, http) = (
        app.session().helix.clone(),
        app.session().services.http().clone(),
    );
    let (what, empty) = match roles {
        Roles::Mods => ("moderators", "This channel does not have any moderators."),
        Roles::Vips => ("VIPs", "This channel does not have any VIPs."),
    };
    app.session()
        .services
        .spawn_user_list(ctx.channel.clone(), async move {
            if broadcaster {
                let result = match roles {
                    Roles::Mods => helix.get_moderators(&room, 500).await,
                    Roles::Vips => helix.get_channel_vips(&room).await,
                };
                return match result {
                    Ok(users) => list_or(from_helix(users), what, empty),
                    Err(error) => Err(match roles {
                        Roles::Mods => format_mods_error(&error),
                        Roles::Vips => format_vips_error(&error),
                    }),
                };
            }
            match ivr::get_mod_vip(&http, &name).await {
                Ok(modvip) => {
                    let users = match roles {
                        Roles::Mods => modvip.mods,
                        Roles::Vips => modvip.vips,
                    };
                    list_or(from_ivr(users), what, empty)
                }
                Err(err) => {
                    tracing::warn!(%err, "IVR modvip");
                    Err(match roles {
                        Roles::Mods => "Could not get moderators list!",
                        Roles::Vips => "Could not get VIPs list!",
                    }
                    .to_owned())
                }
            }
        });
    String::new()
}

/// `/mods`.
pub fn get_moderators(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    list_roles(app, ctx, Roles::Mods)
}

/// `/vips`.
pub fn get_vips(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    list_roles(app, ctx, Roles::Vips)
}

/// `/founders [channel]`.
pub fn get_founders(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    if app
        .session()
        .state
        .channel(&ctx.channel)
        .is_none_or(|c| !c.is_twitch())
    {
        app.add_system_message(
            &ctx.channel,
            "The /founders command only works in Twitch Channels",
        );
        return String::new();
    }
    let target = match ctx.words.get(1) {
        Some(word) if !strip_channel_name(word).is_empty() => {
            strip_channel_name(word).to_lowercase()
        }
        _ => ctx.channel.clone(),
    };
    let http = app.session().services.http().clone();
    app.session()
        .services
        .spawn_user_list(ctx.channel.clone(), async move {
            match ivr::get_founders(&http, &target).await {
                Ok(founders) => Ok((
                    format!("The founders ({}) of {target} are", founders.len()),
                    from_ivr(founders),
                )),
                Err(err) => {
                    tracing::warn!(%err, "IVR founders");
                    Err("Could not get founders list!".to_owned())
                }
            }
        });
    String::new()
}

/// `/logs <user> [channel]`: opens the user's logs in the browser.
pub fn open_logs(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let user = ctx
        .words
        .get(1)
        .map(|user| strip_user_name(user).to_owned())
        .unwrap_or_default();
    let channel = match ctx.words.get(2) {
        Some(channel) => strip_channel_name(channel).to_owned(),
        // Special splits (/mentions, /whispers) have no channel to look in,
        // and the log sites only know Twitch.
        None if !is_twitch_name(&ctx.channel) => String::new(),
        None => ctx.channel.clone(),
    };
    if user.is_empty() || channel.is_empty() {
        app.add_system_message(&ctx.channel, "Usage: /logs <user> [channel]");
        return String::new();
    }
    let url = super::logs_url(
        &app.session().settings.get(&keys::LOGS_URL),
        &channel,
        &user,
    );
    if webbrowser::open(&url).is_err() {
        app.add_system_message(&ctx.channel, "Could not open URL.");
    }
    String::new()
}

/// Moltorino's `/hide <user>`: hide a user's messages, and messages tagging
/// them, on this device only.
pub fn hide_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    set_hidden(app, ctx, true)
}

/// Moltorino's `/unhide <user>`.
pub fn unhide_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    set_hidden(app, ctx, false)
}

/// Whom `words`, typed after `/hide` in the chat `channel`, are about, as
/// the list of hidden users has them.
fn hidden_name(channel: &str, words: &[String]) -> String {
    // Names on YouTube can have spaces: "/hide Bob Smith" must not hide Bob.
    let name = match Platform::of(channel) {
        Platform::YouTube => words.join(" "),
        _ => words[0].clone(),
    };
    strip_user_name(strip_channel_name(&name)).to_lowercase()
}

fn set_hidden(app: &mut dyn CommandHost, ctx: &CommandContext, hide: bool) -> String {
    let name = if hide { "/hide" } else { "/unhide" };
    if ctx.words.len() < 2 {
        app.add_system_message(&ctx.channel, &format!("Usage: {name} <user>"));
        return String::new();
    }
    let login = hidden_name(&ctx.channel, &ctx.words[1..]);
    let text = set_user_hidden(&mut app.session_mut().settings, &login, hide);
    app.add_system_message(&ctx.channel, &text);
    String::new()
}

/// Returns what to say about it. Cancel in the settings doesn't undo it, or
/// the chat would have said something wrong.
fn set_user_hidden(settings: &mut Settings, login: &str, hide: bool) -> String {
    settings.change_for_good(|s| change_hidden(s, login, hide))
}

fn change_hidden(settings: &mut Settings, login: &str, hide: bool) -> String {
    let mut users: Vec<String> = settings.get_serde(keys::HIDDEN_USERS);
    let present = users.iter().any(|u| u.eq_ignore_ascii_case(login));
    match (hide, present) {
        (true, true) => format!("{login} is already hidden."),
        (true, false) => {
            users.push(login.to_owned());
            settings.set_serde(keys::HIDDEN_USERS, &users);
            format!("Hid {login}. Their messages, and messages tagging them, are hidden.")
        }
        (false, false) => format!("{login} is not hidden."),
        (false, true) => {
            users.retain(|u| !u.eq_ignore_ascii_case(login));
            settings.set_serde(keys::HIDDEN_USERS, &users);
            format!("{login} is no longer hidden.")
        }
    }
}

/// Moltorino's Chatty import as a command: `/importchatty <file>` reads a
/// Chatty highlight list and adds each rule as a regex message highlight.
pub fn import_chatty(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    use chatterino_core::chatty_import;

    if ctx.words.len() < 2 {
        app.add_system_message(
            &ctx.channel,
            "Usage: /importchatty <path to a Chatty highlight file>",
        );
        return String::new();
    }
    let path = ctx.words[1..].join(" ");
    let path = path.trim().trim_matches('"');
    let text = match std::fs::metadata(path) {
        Ok(m) if m.len() as usize > chatty_import::MAX_SOURCE_BYTES => {
            app.add_system_message(
                &ctx.channel,
                "That file is too large to import (4 MiB max).",
            );
            return String::new();
        }
        Ok(_) => match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                app.add_system_message(&ctx.channel, &format!("Could not read {path}: {e}"));
                return String::new();
            }
        },
        Err(e) => {
            app.add_system_message(&ctx.channel, &format!("Could not open {path}: {e}"));
            return String::new();
        }
    };
    let result = chatty_import::import(&text);
    if !result.regexes.is_empty() {
        add_highlights(&mut app.session_mut().settings, &result.regexes);
    }
    let mut summary = format!(
        "Imported {} Chatty highlight(s) ({} exact, {} adjusted); skipped {} duplicate(s), {} unsupported, {} invalid.",
        result.regexes.len(),
        result.exact,
        result.adjusted,
        result.duplicates,
        result.unsupported,
        result.invalid
    );
    for issue in result.issues.iter().take(5) {
        summary.push_str(&format!("\nLine {}: {}", issue.line, issue.reason));
    }
    if result.issues.len() > 5 {
        summary.push_str(&format!("\n...and {} more.", result.issues.len() - 5));
    }
    app.add_system_message(&ctx.channel, &summary);
    String::new()
}

/// Adds a message highlight for each regex. Cancel in the settings doesn't
/// undo it: the chat says that they were imported.
fn add_highlights(settings: &mut Settings, regexes: &[String]) {
    let added: Vec<Highlight> = regexes
        .iter()
        .map(|regex| {
            Highlight::user_defined(Kind::Message {
                pattern: regex.clone(),
                regex: Some(true),
                case_sensitive: Some(true),
            })
        })
        .collect();
    let add = |settings: &mut Settings| {
        let mut current = HighlightSettings::from_values(
            settings.get_raw(HighlightSettings::HIGHLIGHTS_PATH),
            settings.get_raw(HighlightSettings::BLACKLIST_PATH),
        );
        current.highlights.extend(added.iter().cloned());
        settings.set_raw(
            HighlightSettings::HIGHLIGHTS_PATH,
            current.highlights_value(),
        );
    };
    settings.change_for_good(add);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_say_how_many() {
        let users = vec![("A".to_owned(), "a".to_owned())];
        let (prefix, _) = list_or(users, "VIPs", "none").unwrap();
        assert_eq!(prefix, "The VIPs (1) of this channel are");
        assert_eq!(list_or(Vec::new(), "VIPs", "none"), Err("none".to_owned()));
    }

    #[test]
    fn hiding_takes_a_youtube_name_with_all_its_words() {
        let name = |channel: &str, text: &str| {
            let words: Vec<String> = text.split(' ').map(str::to_owned).collect();
            hidden_name(channel, &words)
        };
        assert_eq!(name("youtube:@owner", "Bob Smith"), "bob smith");
        assert_eq!(name("youtube:@owner", "@Bob Smith,"), "bob smith");
        assert_eq!(name("youtube:@owner", "@Bob"), "bob");
        // Names have no spaces there.
        assert_eq!(name("owner", "@Bob, for a while"), "bob");
        assert_eq!(name("kick:owner", "Bob for a while"), "bob");

        let hidden = chatterino_core::ignores::IgnoreSettings {
            hidden_users: [name("youtube:@owner", "Bob Smith")].into(),
            ..Default::default()
        };
        assert!(hidden.hides_user("Bob Smith", "hi"));
        assert!(!hidden.hides_user("bob", "hi"));
        assert!(!hidden.hides_user("al", "hi @bob"));
    }

    #[test]
    fn cancel_in_the_settings_leaves_imported_highlights() {
        let highlights = |settings: &Settings| -> Vec<String> {
            let highlights = settings.get_raw(HighlightSettings::HIGHLIGHTS_PATH);
            let highlights = HighlightSettings::from_values(highlights, None).highlights;
            let patterns = highlights.into_iter().filter_map(|h| match h.kind {
                Kind::Message { pattern, .. } => Some(pattern),
                _ => None,
            });
            patterns.collect()
        };
        let mut settings = Settings::in_memory();
        settings.save_snapshot();
        add_highlights(&mut settings, &["typed in the dialog".to_owned()]);
        settings.save_snapshot();
        settings.set(&keys::SHOW_JOINS, true);
        add_highlights(&mut settings, &["one".to_owned(), "two".to_owned()]);
        settings.restore_snapshot();
        assert!(!settings.get(&keys::SHOW_JOINS));
        assert_eq!(highlights(&settings), ["typed in the dialog", "one", "two"]);
    }

    #[test]
    fn cancel_in_the_settings_leaves_hidden_users() {
        let mut settings = Settings::in_memory();
        set_user_hidden(&mut settings, "old", true);
        settings.save_snapshot();
        settings.set(&keys::SHOW_JOINS, true);
        set_user_hidden(&mut settings, "old", false);
        let text = set_user_hidden(&mut settings, "someone", true);
        assert!(text.starts_with("Hid someone."));
        settings.restore_snapshot();

        assert!(!settings.get(&keys::SHOW_JOINS));
        let users: Vec<String> = settings.get_serde(keys::HIDDEN_USERS);
        assert_eq!(users, ["someone"]);
    }
}
