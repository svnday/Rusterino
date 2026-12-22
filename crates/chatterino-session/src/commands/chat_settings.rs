//! Room mode commands: `/emoteonly`, `/subscribers`, `/slow`,
//! `/followers`, `/uniquechat` (`/r9kbeta`) and their `off` variants.
//!
//! Ported from `controllers/commands/builtin/twitch/ChatSettings.cpp`. A
//! successful change adds nothing: the new `ROOMSTATE` arrives over IRC.

use chatterino_core::channel_action::parse_duration_to_seconds;
use chatterino_core::format_duration;
use chatterino_helix::{Error, ErrorKind};
use chatterino_twitch::RoomState;

use super::CommandContext;
use super::CommandHost;

/// `formatTime`: like [`format_duration`], but empty for zero.
fn format_time(secs: u64) -> String {
    if secs == 0 {
        String::new()
    } else {
        format_duration(secs)
    }
}

const NOT_LOGGED_IN: &str = "You must be logged in to update chat settings!";

/// `formatError`: `unit` is the multiplier from the setting's unit to
/// seconds, for the "out of the valid range" text.
pub fn format_error(error: &Error, unit: u64) -> String {
    let prefix = "Failed to update - ";
    match error.kind {
        ErrorKind::UserMissingScope => {
            format!("{prefix}Missing required scope. Re-login with your account and try again.")
        }
        ErrorKind::UserNotAuthorized | ErrorKind::Forbidden => {
            format!("{prefix}You don't have permission to perform that action.")
        }
        ErrorKind::Ratelimited => {
            format!("{prefix}You are being ratelimited by Twitch. Try again in a few seconds.")
        }
        ErrorKind::OutOfRange => match out_of_range(&error.message) {
            Some((from, to)) => {
                let fmt = |n: u64| {
                    if n == 0 {
                        "0s".to_owned()
                    } else {
                        format_time(n * unit)
                    }
                };
                format!(
                    "{prefix}The duration is out of the valid range: {} through {}.",
                    fmt(from),
                    fmt(to)
                )
            }
            None => format!("{prefix}{}", error.message),
        },
        ErrorKind::Forwarded => error.message.clone(),
        _ => format!("{prefix}An unknown error has occurred."),
    }
}

/// The `(\d+) through (\d+)` of Twitch's range error.
fn out_of_range(message: &str) -> Option<(u64, u64)> {
    let (before, after) = message.split_once(" through ")?;
    let from = before.rsplit(|c: char| !c.is_ascii_digit()).next()?;
    let to = after.split(|c: char| !c.is_ascii_digit()).next()?;
    Some((from.parse().ok()?, to.parse().ok()?))
}

/// The change a command asks for.
#[derive(Clone, Copy)]
enum Change {
    EmoteOnly(bool),
    Subscribers(bool),
    /// Seconds, `None` to turn it off.
    Slow(Option<i64>),
    /// Minutes, `None` to turn it off.
    Followers(Option<i64>),
    UniqueChat(bool),
}

/// The checks every command shares: logged in, a Twitch channel. Returns
/// the room ID, the moderator's ID and the current room modes.
fn prepare(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    command: &str,
) -> Option<(String, String, RoomState)> {
    let Some(moderator) = app.session().account.as_ref().map(|a| a.user_id.clone()) else {
        app.add_system_message(&ctx.channel, NOT_LOGGED_IN);
        return None;
    };
    let channel = app.session().state.channel(&ctx.channel)?;
    if !channel.is_twitch() {
        app.add_system_message(
            &ctx.channel,
            &format!("The {command} command only works in Twitch channels."),
        );
        return None;
    }
    let room_id = channel.room_state.room_id.clone().unwrap_or_default();
    Some((room_id, moderator, channel.room_state.clone()))
}

fn apply(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    room_id: String,
    moderator: String,
    change: Change,
) {
    let helix = app.session().helix.clone();
    let unit = if matches!(change, Change::Followers(Some(_))) {
        60
    } else {
        1
    };
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            let (room, me) = (room_id.as_str(), moderator.as_str());
            let result = match change {
                Change::EmoteOnly(on) => helix.update_emote_mode(room, me, on).await,
                Change::Subscribers(on) => helix.update_subscriber_mode(room, me, on).await,
                Change::Slow(secs) => helix.update_slow_mode(room, me, secs).await,
                Change::Followers(mins) => helix.update_follower_mode(room, me, mins).await,
                Change::UniqueChat(on) => helix.update_unique_chat_mode(room, me, on).await,
            };
            result.err().map(|e| format_error(&e, unit))
        });
}

/// The on/off commands: refuse when the room is already in that state.
fn toggle(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    command: &str,
    is_on: fn(&RoomState) -> bool,
    turn_on: bool,
    already: &str,
    change: Change,
) -> String {
    let Some((room_id, moderator, modes)) = prepare(app, ctx, command) else {
        return String::new();
    };
    if is_on(&modes) == turn_on {
        app.add_system_message(&ctx.channel, already);
        return String::new();
    }
    apply(app, ctx, room_id, moderator, change);
    String::new()
}

fn emote_only_on(m: &RoomState) -> bool {
    m.emote_only.unwrap_or(false)
}

fn subs_only_on(m: &RoomState) -> bool {
    m.subs_only.unwrap_or(false)
}

fn r9k_on(m: &RoomState) -> bool {
    m.r9k.unwrap_or(false)
}

pub fn emote_only(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    toggle(
        app,
        ctx,
        "/emoteonly",
        emote_only_on,
        true,
        "This room is already in emote-only mode.",
        Change::EmoteOnly(true),
    )
}

pub fn emote_only_off(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    toggle(
        app,
        ctx,
        "/emoteonlyoff",
        emote_only_on,
        false,
        "This room is not in emote-only mode.",
        Change::EmoteOnly(false),
    )
}

pub fn subscribers(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    toggle(
        app,
        ctx,
        "/subscribers",
        subs_only_on,
        true,
        "This room is already in subscribers-only mode.",
        Change::Subscribers(true),
    )
}

pub fn subscribers_off(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    toggle(
        app,
        ctx,
        "/subscribersoff",
        subs_only_on,
        false,
        "This room is not in subscribers-only mode.",
        Change::Subscribers(false),
    )
}

pub fn unique_chat(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    toggle(
        app,
        ctx,
        "/uniquechat",
        r9k_on,
        true,
        "This room is already in unique-chat mode.",
        Change::UniqueChat(true),
    )
}

pub fn unique_chat_off(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    toggle(
        app,
        ctx,
        "/uniquechatoff",
        r9k_on,
        false,
        "This room is not in unique-chat mode.",
        Change::UniqueChat(false),
    )
}

/// `/slow [seconds]`, 30 by default.
pub fn slow(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some((room_id, moderator, modes)) = prepare(app, ctx, "/slow") else {
        return String::new();
    };
    let mut duration: i64 = 30;
    if let Some(arg) = ctx.words.get(1) {
        // `toInt`: 32 bits.
        match arg.parse::<i32>() {
            Ok(n) if n > 0 => duration = i64::from(n),
            _ => {
                app.add_system_message(
                    &ctx.channel,
                    "Usage: \"/slow [duration]\" - Enables slow mode (limit how often users may \
send messages). Duration (optional, default=30) must be a positive number of seconds. Use \
\"slowoff\" to disable.",
                );
                return String::new();
            }
        }
    }
    if modes.slow.and_then(|s| i64::try_from(s).ok()) == Some(duration) {
        app.add_system_message(
            &ctx.channel,
            &format!("This room is already in {duration}-second slow mode."),
        );
        return String::new();
    }
    apply(app, ctx, room_id, moderator, Change::Slow(Some(duration)));
    String::new()
}

pub fn slow_off(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some((room_id, moderator, modes)) = prepare(app, ctx, "/slowoff") else {
        return String::new();
    };
    if modes.slow.unwrap_or(0) == 0 {
        app.add_system_message(&ctx.channel, "This room is not in slow mode.");
        return String::new();
    }
    apply(app, ctx, room_id, moderator, Change::Slow(None));
    String::new()
}

/// `/followers [duration]`: minutes of follow age, 0 by default.
pub fn followers(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some((room_id, moderator, modes)) = prepare(app, ctx, "/followers") else {
        return String::new();
    };
    let mut duration: i64 = 0;
    if ctx.words.len() >= 2 {
        let parsed = parse_duration_to_seconds(&ctx.words[1..].join(" "), 60);
        if parsed < 0 {
            app.add_system_message(
                &ctx.channel,
                "Usage: \"/followers [duration]\" - Enables followers-only mode (only users who \
have followed for 'duration' may chat). Examples: \"30m\", \"1 week\", \"5 days 12 hours\". Must \
be less than 3 months.",
            );
            return String::new();
        }
        duration = parsed / 60;
    }
    if modes.followers_only == Some(duration) {
        app.add_system_message(
            &ctx.channel,
            &format!(
                "This room is already in {} followers-only mode.",
                format_time(u64::try_from(duration * 60).unwrap_or(0))
            ),
        );
        return String::new();
    }
    apply(
        app,
        ctx,
        room_id,
        moderator,
        Change::Followers(Some(duration)),
    );
    String::new()
}

pub fn followers_off(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some((room_id, moderator, modes)) = prepare(app, ctx, "/followersoff") else {
        return String::new();
    };
    if modes.followers_only.unwrap_or(-1) < 0 {
        // The C++ message ends with a space.
        app.add_system_message(&ctx.channel, "This room is not in followers-only mode. ");
        return String::new();
    }
    apply(app, ctx, room_id, moderator, Change::Followers(None));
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
    fn errors_read_like_cpp() {
        assert_eq!(
            format_error(
                &err(
                    ErrorKind::OutOfRange,
                    "The value in follower_mode_duration must be in the range 0 through 129600."
                ),
                60
            ),
            "Failed to update - The duration is out of the valid range: 0s through 90d."
        );
        assert_eq!(
            format_error(
                &err(
                    ErrorKind::OutOfRange,
                    "slow_mode_wait_time must be in the range 3 through 120."
                ),
                1
            ),
            "Failed to update - The duration is out of the valid range: 3s through 2m."
        );
        assert_eq!(
            format_error(&err(ErrorKind::OutOfRange, "must be in the range"), 1),
            "Failed to update - must be in the range"
        );
        assert_eq!(
            format_error(&err(ErrorKind::Forwarded, "Nope."), 1),
            "Nope."
        );
        assert_eq!(
            format_error(&err(ErrorKind::UserNotAuthorized, ""), 1),
            "Failed to update - You don't have permission to perform that action."
        );
    }
}
