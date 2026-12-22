//! Channel commands for broadcasters, editors and moderators:
//! `/announce` (and its colors), `/raid`, `/unraid`, `/shoutout`,
//! `/commercial`, `/clip`, `/marker`, `/settitle` and `/setgame`.
//!
//! Ported from `controllers/commands/builtin/twitch/Announce.cpp`,
//! `Raid.cpp`, `Shoutout.cpp`, `StartCommercial.cpp`, `UpdateChannel.cpp`,
//! `builtin/Misc.cpp` (`clip`, `marker`) and
//! `TwitchChannel::createClip`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chatterino_core::command_line::{self, AfterPositional};
use chatterino_core::commands::strip_channel_name;
use chatterino_core::{Button, Message, Word, WordAction, format_duration};
use chatterino_helix::{Clip, Error, ErrorKind};

use super::CommandContext;
use super::CommandHost;
use super::moderation::{
    MISSING_SCOPE, NOT_AUTHORIZED, RATELIMITED, UNKNOWN, my_user_id, twitch_room_id,
    twitch_room_id_named,
};

/// `formatTime`: empty for zero.
fn format_time(secs: i64) -> String {
    u64::try_from(secs)
        .ok()
        .filter(|&s| s > 0)
        .map(format_duration)
        .unwrap_or_default()
}

// ------------------------------------------------------------ announce

fn announce_color(app: &mut dyn CommandHost, ctx: &CommandContext, color: &str) -> String {
    let Some(room_id) = twitch_room_id_named(
        app,
        ctx,
        "This command can only be used in Twitch channels.",
    ) else {
        return String::new();
    };
    // `primary` is spelled without a suffix.
    let suffix = if color == "primary" { "" } else { color };
    if ctx.words.len() < 2 {
        let usage = if suffix.is_empty() {
            "Usage: /announce <message> - Call attention to your message with a highlight."
                .to_owned()
        } else {
            format!(
                "Usage: /announce{suffix} <message> - Call attention to your message with a \
{suffix} highlight."
            )
        };
        app.add_system_message(&ctx.channel, &usage);
        return String::new();
    }
    let Some(moderator) = my_user_id(app) else {
        app.add_system_message(
            &ctx.channel,
            &format!("You must be logged in to use the /announce{suffix} command."),
        );
        return String::new();
    };
    let text = ctx.words[1..].join(" ");
    let color = color.to_owned();
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            helix
                .send_chat_announcement(&room_id, &moderator, &text, &color)
                .await
                .err()
                .map(|e| format_announcement_error(&e))
        });
    String::new()
}

pub fn format_announcement_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::Forwarded => error.message.clone(),
        _ => UNKNOWN.to_owned(),
    };
    format!("Failed to send announcement - {reason}")
}

pub fn announce(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    announce_color(app, ctx, "primary")
}

pub fn announce_blue(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    announce_color(app, ctx, "blue")
}

pub fn announce_green(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    announce_color(app, ctx, "green")
}

pub fn announce_orange(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    announce_color(app, ctx, "orange")
}

pub fn announce_purple(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    announce_color(app, ctx, "purple")
}

// ---------------------------------------------------------------- raids

pub fn format_start_raid_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::UserNotAuthorized => "You must be the broadcaster to start a raid.".to_owned(),
        ErrorKind::CantRaidYourself => "A channel cannot raid itself.".to_owned(),
        ErrorKind::Ratelimited => RATELIMITED.to_owned(),
        ErrorKind::Forwarded => error.message.clone(),
        _ => UNKNOWN.to_owned(),
    };
    format!("Failed to start a raid - {reason}")
}

pub fn format_cancel_raid_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::UserNotAuthorized => {
            "You must be the broadcaster to cancel the raid.".to_owned()
        }
        ErrorKind::NoRaidPending => "You don't have an active raid.".to_owned(),
        ErrorKind::Ratelimited => RATELIMITED.to_owned(),
        ErrorKind::Forwarded => error.message.clone(),
        _ => UNKNOWN.to_owned(),
    };
    format!("Failed to cancel the raid - {reason}")
}

pub fn start_raid(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = twitch_room_id(app, ctx, "/raid") else {
        return String::new();
    };
    if ctx.words.len() < 2 {
        app.add_system_message(
            &ctx.channel,
            "Usage: \"/raid <username>\" - Raid a user. Only the broadcaster can start a raid.",
        );
        return String::new();
    }
    if app.session().account.is_none() {
        app.add_system_message(&ctx.channel, "You must be logged in to start a raid!");
        return String::new();
    }
    let target = strip_channel_name(&ctx.words[1]).to_owned();
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            let Ok(user) = helix.get_user_by_name(&target).await else {
                // Equivalent error from IRC.
                return Some(format!("Invalid username: {target}"));
            };
            helix
                .start_raid(&room_id, &user.id)
                .await
                .err()
                .map(|e| format_start_raid_error(&e))
        });
    String::new()
}

pub fn cancel_raid(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = twitch_room_id(app, ctx, "/unraid") else {
        return String::new();
    };
    if ctx.words.len() != 1 {
        app.add_system_message(
            &ctx.channel,
            "Usage: \"/unraid\" - Cancel the current raid. Only the broadcaster can cancel the \
raid.",
        );
        return String::new();
    }
    if app.session().account.is_none() {
        app.add_system_message(&ctx.channel, "You must be logged in to cancel the raid!");
        return String::new();
    }
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            helix
                .cancel_raid(&room_id)
                .await
                .err()
                .map(|e| format_cancel_raid_error(&e))
        });
    String::new()
}

// ------------------------------------------------------------- shoutout

pub fn format_shoutout_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::UserNotAuthorized => NOT_AUTHORIZED.to_owned(),
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::Ratelimited => RATELIMITED.to_owned(),
        ErrorKind::UserIsBroadcaster => {
            "The broadcaster may not give themselves a Shoutout.".to_owned()
        }
        ErrorKind::BroadcasterNotLive => {
            "The broadcaster is not streaming live or does not have one or more viewers.".to_owned()
        }
        _ => error.message.clone(),
    };
    format!("Failed to send shoutout - {reason}")
}

pub fn send_shoutout(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = twitch_room_id(app, ctx, "/shoutout") else {
        return String::new();
    };
    let Some(moderator) = my_user_id(app) else {
        app.add_system_message(&ctx.channel, "You must be logged in to send shoutout.");
        return String::new();
    };
    if ctx.words.len() < 2 {
        app.add_system_message(
            &ctx.channel,
            "Usage: \"/shoutout <username>\" - Sends a shoutout to the specified twitch user",
        );
        return String::new();
    }
    let target = strip_channel_name(&ctx.words[1]).to_owned();
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            let Ok(user) = helix.get_user_by_name(&target).await else {
                return Some(format!("Invalid username: {target}"));
            };
            Some(
                match helix.send_shoutout(&room_id, &user.id, &moderator).await {
                    Ok(()) => format!("Sent shoutout to {}", user.login),
                    Err(e) => format_shoutout_error(&e),
                },
            )
        });
    String::new()
}

// ----------------------------------------------------------- commercial

pub fn format_commercial_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::TokenMustMatchBroadcaster => {
            "Only the broadcaster of the channel can run commercials.".to_owned()
        }
        ErrorKind::BroadcasterNotStreaming => {
            "You must be streaming live to run commercials.".to_owned()
        }
        ErrorKind::MissingLengthParameter => "Command must include a desired commercial break \
length that is greater than zero."
            .to_owned(),
        ErrorKind::Ratelimited => "You must wait until your cooldown period expires before you \
can run another commercial."
            .to_owned(),
        ErrorKind::Forwarded => error.message.clone(),
        _ => format!("An unknown error has occurred ({}).", error.message),
    };
    format!("Failed to start commercial - {reason}")
}

/// Qt's `toInt`: the whole word as a 32-bit number, else 0.
fn to_int(word: &str) -> Option<i32> {
    word.trim().parse().ok()
}

pub fn start_commercial(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = twitch_room_id(app, ctx, "/commercial") else {
        return String::new();
    };
    if ctx.words.len() < 2 {
        app.add_system_message(
            &ctx.channel,
            "Usage: \"/commercial <length>\" - Starts a commercial with the specified duration \
for the current channel. Valid length options are 30, 60, 90, 120, 150, and 180 seconds.",
        );
        return String::new();
    }
    if app.session().account.is_none() {
        app.add_system_message(
            &ctx.channel,
            "You must be logged in to use the /commercial command.",
        );
        return String::new();
    }
    let length = to_int(&ctx.words[1]).unwrap_or(0);
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            Some(match helix.start_commercial(&room_id, length).await {
                Ok(ad) => format!(
                    "Starting {} second long commercial break. Keep in mind you are still live and \
not all viewers will receive a commercial. You may run another commercial in {} seconds.",
                    ad.length, ad.retry_after
                ),
                Err(e) => format_commercial_error(&e),
            })
        });
    String::new()
}

// ----------------------------------------------------------------- clip

/// `CLIP_CREATION_COOLDOWN`.
const CLIP_COOLDOWN: Duration = Duration::from_secs(5);

/// When each channel last started a clip (`clipCreationTimer_`).
static CLIP_TIMERS: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// `/clip [title] [-d|--duration <seconds>]`, parsed like the C++
/// `QCommandLineParser`: options only before the title.
fn parse_clip_args(words: &[String]) -> Result<(String, Option<i32>), ()> {
    let parsed = command_line::parse(
        words,
        &[&["d", "duration"]],
        AfterPositional::ParseAsPositionalArguments,
    );
    let duration = if parsed.is_set(0) {
        Some(to_int(parsed.value(0)).ok_or(())?)
    } else {
        None
    };
    Ok((parsed.positionals.join(" "), duration))
}

const CLIPS_LINK: &str = "https://clips.twitch.tv/";

/// The "Clip created!" line with its copy and edit links.
pub fn clip_created_message(clip: &Clip) -> Message {
    let mut msg = Message::system("Clip created! Copy link to clipboard or edit it in browser.");
    // One link word per word, so the links wrap like `TextElement`s.
    fn link(text: &str, action: WordAction) -> Vec<Word> {
        text.split(' ')
            .map(|word| {
                Word::Button(Box::new(Button {
                    text: word.to_owned(),
                    color: [0, 0, 0],
                    action: action.clone(),
                }))
            })
            .collect()
    }
    let mut words = vec![Word::text("Clip"), Word::text("created!")];
    words.extend(link(
        "Copy link to clipboard",
        WordAction::CopyToClipboard(format!("{CLIPS_LINK}{}", clip.id)),
    ));
    words.push(Word::text("or"));
    words.extend(link(
        "edit it in browser.",
        WordAction::Url(clip.edit_url.clone()),
    ));
    msg.words = words;
    msg
}

/// The failure text of `createClip`.
pub fn clip_error_text(error: &Error) -> String {
    match error.kind {
        ErrorKind::ClipsUnavailable => format!(
            "Failed to create a clip - clips are temporarily unavailable: {}",
            error.message
        ),
        ErrorKind::ClipsDisabled => {
            "Failed to create a clip - the streamer has clips disabled in their channel.".to_owned()
        }
        ErrorKind::ClipsRestricted => "Failed to create a clip - the streamer has restricted \
clip creation to subscribers, or followers of an unknown duration."
            .to_owned(),
        ErrorKind::ClipsRestrictedCategory => {
            "Failed to create a clip - the streamer has disabled clips while in this category."
                .to_owned()
        }
        // The C++ adds "Click here to add your account again.", linked to
        // the accounts page, which has no link action here yet.
        ErrorKind::UserNotAuthenticated => {
            "Failed to create a clip - you need to re-authenticate.".to_owned()
        }
        _ => format!("Failed to create a clip: {}", error.message),
    }
}

pub fn clip(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) =
        twitch_room_id_named(app, ctx, "The /clip command only works in Twitch Channels.")
    else {
        return String::new();
    };
    let (title, duration) = match parse_clip_args(&ctx.words) {
        Ok(args) => args,
        Err(()) => {
            app.add_system_message(&ctx.channel, "Could not parse clip duration to an integer.");
            return String::new();
        }
    };

    // TwitchChannel::createClip
    let live = app
        .session()
        .state
        .channel(&ctx.channel)
        .is_some_and(|c| c.live.status.live);
    if !live {
        app.add_system_message(
            &ctx.channel,
            "Cannot create clip while the channel is offline!",
        );
        return String::new();
    }
    {
        let mut timers = CLIP_TIMERS.lock().unwrap_or_else(|e| e.into_inner());
        let timers = timers.get_or_insert_default();
        let now = Instant::now();
        if timers
            .get(&ctx.channel)
            .is_some_and(|t| now.duration_since(*t) < CLIP_COOLDOWN)
        {
            return String::new();
        }
        timers.insert(ctx.channel.clone(), now);
    }
    app.add_system_message(&ctx.channel, "Creating clip...");
    let helix = app.session().helix.clone();
    let channel = ctx.channel.clone();
    app.session()
        .services
        .spawn_command_message(ctx.channel.clone(), async move {
            let msg = match helix.create_clip(&room_id, &title, duration).await {
                Ok(clip) => clip_created_message(&clip),
                Err(e) => Message::system(&clip_error_text(&e)),
            };
            // The cooldown starts again when the request ends.
            CLIP_TIMERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_default()
                .insert(channel, Instant::now());
            Some(msg)
        });
    String::new()
}

// --------------------------------------------------------------- marker

pub fn marker(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = twitch_room_id(app, ctx, "/marker") else {
        return String::new();
    };
    if app.session().account.is_none() {
        app.add_system_message(
            &ctx.channel,
            "You need to be logged in to create stream markers!",
        );
        return String::new();
    }
    let live = app
        .session()
        .state
        .channel(&ctx.channel)
        .is_some_and(|c| c.live.status.live);
    if !live {
        // Same message as webchat.
        app.add_system_message(
            &ctx.channel,
            "You can only add stream markers during live streams. Try again when the channel is \
live streaming.",
        );
        return String::new();
    }
    // Webchat cuts descriptions to 140 characters.
    let description: String = ctx.words[1..].join(" ").chars().take(140).collect();
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            Some(
                match helix.create_stream_marker(&room_id, &description).await {
                    Ok(marker) => format!(
                        "Successfully added a stream marker at {}{}",
                        format_time(marker.position_seconds),
                        if marker.description.is_empty() {
                            String::new()
                        } else {
                            format!(": \"{}\"", marker.description)
                        }
                    ),
                    Err(e) => format!(
                        "Failed to create stream marker - {}",
                        match e.kind {
                            ErrorKind::UserNotAuthorized =>
                                "you don't have permission to perform that action.",
                            ErrorKind::UserNotAuthenticated => "you need to re-authenticate.",
                            _ => "an unknown error occurred.",
                        }
                    ),
                },
            )
        });
    String::new()
}

// ------------------------------------------------------ title and game

pub fn format_update_channel_error(update: &str, error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::UserNotAuthorized => format!("You must be the broadcaster to set the {update}."),
        ErrorKind::Ratelimited => RATELIMITED.to_owned(),
        ErrorKind::Forwarded => error.message.clone(),
        _ => format!("An unknown error has occurred ({}).", error.message),
    };
    format!("Failed to set {update} - {reason}")
}

/// The room ID for `/settitle` and `/setgame`, which check the usage
/// before the channel.
fn editable_room_id(app: &mut dyn CommandHost, ctx: &CommandContext, what: &str) -> Option<String> {
    let channel = app.session().state.channel(&ctx.channel)?;
    if ctx.words.len() < 2 {
        let usage = if what == "title" {
            "Usage: /settitle <stream title>"
        } else {
            "Usage: /setgame <stream game>"
        };
        app.add_system_message(&ctx.channel, usage);
        return None;
    }
    if !channel.is_twitch() {
        app.add_system_message(
            &ctx.channel,
            &format!("Unable to set {what} of non-Twitch channel."),
        );
        return None;
    }
    Some(channel.room_state.room_id.clone().unwrap_or_default())
}

pub fn set_title(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = editable_room_id(app, ctx, "title") else {
        return String::new();
    };
    let title = ctx.words[1..].join(" ");
    if title.is_empty() {
        // `updateChannel` sends nothing and calls back nothing.
        return String::new();
    }
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            Some(match helix.update_channel(&room_id, "", "", &title).await {
                Ok(()) => format!("Updated title to {title}"),
                Err(e) => format_update_channel_error("title", &e),
            })
        });
    String::new()
}

pub fn set_game(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = editable_room_id(app, ctx, "game") else {
        return String::new();
    };
    let name = ctx.words[1..].join(" ");
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            let Ok(games) = helix.search_games(&name).await else {
                return Some("Failed to look up game.".to_owned());
            };
            // The first exact (case-insensitive) match, else the first result.
            let lower = name.to_lowercase();
            let Some(game) = games
                .iter()
                .find(|g| g.name.to_lowercase() == lower)
                .or_else(|| games.first())
            else {
                return Some("Game not found.".to_owned());
            };
            Some(
                match helix.update_channel(&room_id, &game.id, "", "").await {
                    Ok(()) => format!("Updated game to {}", game.name),
                    Err(e) => format_update_channel_error("game", &e),
                },
            )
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

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn clip_arguments_parse_like_qcommandlineparser() {
        assert_eq!(parse_clip_args(&words("/clip")), Ok((String::new(), None)));
        assert_eq!(
            parse_clip_args(&words("/clip -d 30 nice play")),
            Ok(("nice play".to_owned(), Some(30)))
        );
        assert_eq!(
            parse_clip_args(&words("/clip --duration=60 x")),
            Ok(("x".to_owned(), Some(60)))
        );
        assert_eq!(
            parse_clip_args(&words("/clip title -d 30")),
            Ok(("title -d 30".to_owned(), None)),
            "options after the title are part of it"
        );
        assert_eq!(parse_clip_args(&words("/clip -d abc")), Err(()));
        assert_eq!(parse_clip_args(&words("/clip -d")), Err(()));
    }

    #[test]
    fn errors_read_like_cpp() {
        assert_eq!(
            format_start_raid_error(&err(ErrorKind::CantRaidYourself, "")),
            "Failed to start a raid - A channel cannot raid itself."
        );
        assert_eq!(
            format_cancel_raid_error(&err(ErrorKind::NoRaidPending, "")),
            "Failed to cancel the raid - You don't have an active raid."
        );
        assert_eq!(
            format_shoutout_error(&err(ErrorKind::Unknown, "Twitch internal server error")),
            "Failed to send shoutout - Twitch internal server error"
        );
        assert_eq!(
            format_commercial_error(&err(ErrorKind::Unknown, "x")),
            "Failed to start commercial - An unknown error has occurred (x)."
        );
        assert_eq!(
            format_update_channel_error("game", &err(ErrorKind::UserNotAuthorized, "")),
            "Failed to set game - You must be the broadcaster to set the game."
        );
        assert_eq!(
            format_announcement_error(&err(ErrorKind::Forwarded, "Nope")),
            "Failed to send announcement - Nope"
        );
    }

    #[test]
    fn clip_message_has_copy_and_edit_links() {
        let msg = clip_created_message(&Clip {
            id: "Slug".to_owned(),
            edit_url: "https://edit".to_owned(),
        });
        let actions: Vec<_> = msg
            .words
            .iter()
            .filter_map(|w| match w {
                Word::Button(b) => Some(b.action.clone()),
                _ => None,
            })
            .collect();
        let copy = WordAction::CopyToClipboard("https://clips.twitch.tv/Slug".to_owned());
        let edit = WordAction::Url("https://edit".to_owned());
        assert_eq!(
            actions,
            [
                copy.clone(),
                copy.clone(),
                copy.clone(),
                copy,
                edit.clone(),
                edit.clone(),
                edit.clone(),
                edit,
            ]
        );
    }
}
