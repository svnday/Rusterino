//! Commands for the logged-in user, ported from
//! `controllers/commands/builtin/twitch/`: `SendWhisper.cpp` (`/w`),
//! `Block.cpp` (`/block`, `/unblock`, `/ignore`, `/unignore`),
//! `UpdateColor.cpp` (`/color`) and `Chatters.cpp` (`/chatters`).
//!
//! Not ported: `/test-chatters`, a debug command.

use chatterino_core::commands::strip_channel_name;
use chatterino_helix::{Error, ErrorKind};

use super::CommandContext;
use super::CommandHost;
use crate::twitch_services::CommandOutput;

const MISSING_SCOPE: &str = "Missing required scope. Re-login with your account and try again.";
const UNKNOWN: &str = "An unknown error has occurred.";

/// Twitch's chat colors for `/color` (`VALID_HELIX_COLORS`).
pub const VALID_HELIX_COLORS: [&str; 15] = [
    "blue",
    "blue_violet",
    "cadet_blue",
    "chocolate",
    "coral",
    "dodger_blue",
    "firebrick",
    "golden_rod",
    "green",
    "hot_pink",
    "orange_red",
    "red",
    "sea_green",
    "spring_green",
    "yellow_green",
];

/// `cleanHelixColorName`: lowercases and turns the old names, like
/// `blueviolet`, into Helix's (`blue_violet`).
pub fn clean_helix_color_name(color: &str) -> String {
    let color = color.to_lowercase();
    match color.as_str() {
        "blueviolet" => "blue_violet",
        "cadetblue" => "cadet_blue",
        "dodgerblue" => "dodger_blue",
        "goldenrod" => "golden_rod",
        "hotpink" => "hot_pink",
        "orangered" => "orange_red",
        "seagreen" => "sea_green",
        "springgreen" => "spring_green",
        "yellowgreen" => "yellow_green",
        _ => return color,
    }
    .to_owned()
}

/// `formatWhisperError`.
pub fn format_whisper_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::NoVerifiedPhone => {
            "Due to Twitch restrictions, you are now required to have a verified phone number to \
send whispers. You can add a phone number in Twitch settings. \
https://www.twitch.tv/settings/security"
                .to_owned()
        }
        ErrorKind::RecipientBlockedUser => {
            "The recipient doesn't allow whispers from strangers or you directly.".to_owned()
        }
        ErrorKind::WhisperSelf => "You cannot whisper yourself.".to_owned(),
        ErrorKind::Forwarded => error.message.clone(),
        ErrorKind::Ratelimited => "You may only whisper a maximum of 40 unique recipients per \
day. Within the per day limit, you may whisper a maximum of 3 whispers per second and a maximum \
of 100 whispers per minute."
            .to_owned(),
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::UserNotAuthorized => {
            "You don't have permission to perform that action.".to_owned()
        }
        _ => UNKNOWN.to_owned(),
    };
    format!("Failed to send whisper - {reason}")
}

/// `formatChattersError` of `Chatters.cpp`.
fn format_chatters_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::Forwarded => error.message.clone(),
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::UserNotAuthorized => {
            "You must have moderator permissions to use this command.".to_owned()
        }
        _ => UNKNOWN.to_owned(),
    };
    format!("Failed to get chatter count - {reason}")
}

/// Whether the channel is a Twitch channel with a room (not `/mentions`
/// and the like): `ctx.twitchChannel != nullptr`.
fn is_real_channel(app: &dyn CommandHost, name: &str) -> bool {
    app.session()
        .state
        .channel(name)
        .is_some_and(chatterino_core::Channel::is_twitch)
}

fn room_id(app: &dyn CommandHost, name: &str) -> String {
    app.session()
        .state
        .channel(name)
        .and_then(|c| c.room_state.room_id.clone())
        .unwrap_or_default()
}

/// `/w <username> <message>` (and `.w`).
pub fn send_whisper(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    if ctx.words.len() < 3 {
        app.add_system_message(&ctx.channel, "Usage: /w <username> <message>");
        return String::new();
    }
    let Some((me, my_login)) = app
        .session()
        .account
        .as_ref()
        .map(|a| (a.user_id.clone(), a.login.clone()))
    else {
        app.add_system_message(&ctx.channel, "You must be logged in to send a whisper!");
        return String::new();
    };
    let shown_target = ctx.words[1].clone();
    let target = strip_channel_name(&ctx.words[1]).to_owned();
    let text = ctx.words[2..].join(" ");
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command_outputs(ctx.channel.clone(), async move {
            let Ok(user) = helix.get_user_by_name(&target).await else {
                return vec![CommandOutput::System(
                    "No user matching that username.".to_owned(),
                )];
            };
            match helix.send_whisper(&me, &user.id, &text).await {
                Ok(()) => vec![CommandOutput::SentWhisper {
                    sender: my_login,
                    target: shown_target,
                    target_login: user.login,
                    text,
                }],
                Err(error) => vec![CommandOutput::System(format_whisper_error(&error))],
            }
        });
    String::new()
}

/// `/block` and `/unblock`, shared.
fn block_command(app: &mut dyn CommandHost, ctx: &CommandContext, block: bool) -> String {
    let (name, verb) = if block {
        ("/block", "block")
    } else {
        ("/unblock", "unblock")
    };
    if !is_real_channel(app, &ctx.channel) {
        app.add_system_message(
            &ctx.channel,
            &format!("The {name} command only works in Twitch channels."),
        );
        return String::new();
    }
    if ctx.words.len() < 2 {
        app.add_system_message(&ctx.channel, &format!("Usage: {name} <user>"));
        return String::new();
    }
    if app.session().account.is_none() {
        app.add_system_message(
            &ctx.channel,
            &format!("You must be logged in to {verb} someone!"),
        );
        return String::new();
    }
    let target = strip_channel_name(&ctx.words[1]).to_owned();
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command_outputs(ctx.channel.clone(), async move {
            let Ok(user) = helix.get_user_by_name(&target).await else {
                return vec![CommandOutput::System(format!(
                    "User {target} couldn't be {verb}ed, no user with that name found!"
                ))];
            };
            let result = if block {
                helix.block_user(&user.id).await
            } else {
                helix.unblock_user(&user.id).await
            };
            match result {
                Ok(()) => vec![
                    CommandOutput::Blocked {
                        id: user.id,
                        login: user.login,
                        blocked: block,
                    },
                    CommandOutput::System(format!("You successfully {verb}ed user {target}")),
                ],
                Err(_) => vec![CommandOutput::System(format!(
                    "User {target} couldn't be {verb}ed, an unknown error occurred!"
                ))],
            }
        });
    String::new()
}

pub fn block_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    block_command(app, ctx, true)
}

pub fn unblock_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    block_command(app, ctx, false)
}

pub fn ignore_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    app.add_system_message(
        &ctx.channel,
        "Ignore command has been renamed to /block, please use it from now on as /ignore is going \
to be removed soon.",
    );
    block_user(app, ctx)
}

pub fn unignore_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    app.add_system_message(
        &ctx.channel,
        "Unignore command has been renamed to /unblock, please use it from now on as /unignore is \
going to be removed soon.",
    );
    unblock_user(app, ctx)
}

/// `/color <color>`.
pub fn update_user_color(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    // `isTwitchChannel()`: true for /whispers, /mentions and the like too.
    if app.session().state.channel(&ctx.channel).is_none() {
        app.add_system_message(
            &ctx.channel,
            "The /color command only works in Twitch channels.",
        );
        return String::new();
    }
    let valid = VALID_HELIX_COLORS.join(", ");
    let Some(user_id) = app.session().account.as_ref().map(|a| a.user_id.clone()) else {
        app.add_system_message(
            &ctx.channel,
            "You must be logged in to use the /color command.",
        );
        return String::new();
    };
    let Some(color) = ctx.words.get(1).filter(|c| !c.is_empty()) else {
        app.add_system_message(
            &ctx.channel,
            &format!(
                "Usage: /color <color> - Color must be one of Twitch's supported colors \
({valid}) or a hex code (#000000) if you have Turbo or Prime."
            ),
        );
        return String::new();
    };
    let color = clean_helix_color_name(color);
    let helix = app.session().helix.clone();
    app.session().services.spawn_command(ctx.channel.clone(), async move {
        Some(match helix.update_user_chat_color(&user_id, &color).await {
            Ok(()) => format!("Your color has been changed to {color}."),
            Err(error) => {
                let reason = match error.kind {
                    ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
                    ErrorKind::InvalidColor => format!(
                        "Color must be one of Twitch's supported colors ({valid}) or a hex code \
(#000000) if you have Turbo or Prime."
                    ),
                    ErrorKind::Forwarded => format!("{}.", error.message),
                    _ => UNKNOWN.to_owned(),
                };
                format!("Failed to change color to {color} - {reason}")
            }
        })
    });
    String::new()
}

/// `/chatters`: the number of chatters, for moderators.
pub fn chatters(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    if !is_real_channel(app, &ctx.channel) {
        app.add_system_message(
            &ctx.channel,
            "The /chatters command only works in Twitch Channels.",
        );
        return String::new();
    }
    let room = room_id(app, &ctx.channel);
    let me = app
        .session()
        .account
        .as_ref()
        .map(|a| a.user_id.clone())
        .unwrap_or_default();
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            Some(match helix.get_chatters(&room, &me, 1).await {
                Ok(result) => format!(
                    "Chatter count: {}.",
                    chatterino_core::split_header::localize_number(result.total)
                ),
                Err(error) => format_chatters_error(&error),
            })
        });
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(kind: ErrorKind, message: &str) -> Error {
        Error {
            kind,
            status: Some(400),
            message: message.to_owned(),
        }
    }

    #[test]
    fn color_names_are_cleaned() {
        assert_eq!(clean_helix_color_name("HotPink"), "hot_pink");
        assert_eq!(clean_helix_color_name("#FF00AA"), "#ff00aa");
        assert_eq!(clean_helix_color_name("red"), "red");
        for c in VALID_HELIX_COLORS {
            assert_eq!(clean_helix_color_name(c), c);
        }
    }

    #[test]
    fn whisper_errors_read_like_cpp() {
        assert_eq!(
            format_whisper_error(&err(ErrorKind::WhisperSelf, "")),
            "Failed to send whisper - You cannot whisper yourself."
        );
        assert_eq!(
            format_whisper_error(&err(ErrorKind::Forwarded, "No such user")),
            "Failed to send whisper - No such user"
        );
        assert_eq!(
            format_whisper_error(&err(ErrorKind::RecipientBlockedUser, "")),
            "Failed to send whisper - The recipient doesn't allow whispers from strangers or you directly."
        );
        assert!(
            format_whisper_error(&err(ErrorKind::Unknown, ""))
                .ends_with("An unknown error has occurred.")
        );
    }
}
