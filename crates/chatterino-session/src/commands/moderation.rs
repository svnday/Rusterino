//! Moderation commands that go through Helix: `/ban`, `/banid`,
//! `/timeout`, `/unban` (`/untimeout`), `/warn`, `/mod`, `/unmod`, `/vip`,
//! `/unvip`, `/mods`, `/vips`, `/clear`, `/delete`, `/shield`,
//! `/shieldoff`, `/monitor`, `/unmonitor`, `/restrict`, `/unrestrict`.
//!
//! Ported from `controllers/commands/builtin/twitch/Ban.cpp`, `Unban.cpp`,
//! `Warn.cpp`, `AddModerator.cpp`, `RemoveModerator.cpp`, `AddVIP.cpp`,
//! `RemoveVIP.cpp`, `GetModerators.cpp`, `GetVIPs.cpp`,
//! `DeleteMessages.cpp`, `ShieldMode.cpp` and `LowTrust.cpp`. Like the
//! C++, a successful ban, timeout, unban, warn or deletion adds nothing: it
//! shows up through IRC or EventSub.

use chatterino_core::channel_action::{ChannelAction, IncompleteUser, parse_channel_action};
use chatterino_core::commands::strip_channel_name;
use chatterino_helix::{Error, ErrorKind, Helix};

use super::CommandContext;
use super::CommandHost;

pub(super) const MISSING_SCOPE: &str =
    "Missing required scope. Re-login with your account and try again.";
pub(super) const NOT_AUTHORIZED: &str = "You don't have permission to perform that action.";
pub(super) const RATELIMITED: &str =
    "You are being ratelimited by Twitch. Try again in a few seconds.";
pub(super) const UNKNOWN: &str = "An unknown error has occurred.";

/// `formatBanTimeoutError`.
pub fn format_ban_timeout_error(operation: &str, error: &Error, user_target: &str) -> String {
    let reason = match error.kind {
        ErrorKind::ConflictingOperation => {
            "There was a conflicting ban operation on this user. Please try again.".to_owned()
        }
        ErrorKind::Forwarded => error.message.clone(),
        ErrorKind::Ratelimited => RATELIMITED.to_owned(),
        ErrorKind::TargetBanned => format!("{user_target} is already banned in this channel."),
        ErrorKind::CannotBanUser => format!("You cannot {operation} {user_target}."),
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::UserNotAuthorized => NOT_AUTHORIZED.to_owned(),
        _ => UNKNOWN.to_owned(),
    };
    format!("Failed to {operation} user - {reason}")
}

/// The failure message of `unbanUserByID`.
pub fn format_unban_error(error: &Error, display_name: &str) -> String {
    let prefix = "Failed to unban user - ";
    match error.kind {
        ErrorKind::ConflictingOperation => {
            format!("{prefix}There was a conflicting ban operation on this user. Please try again.")
        }
        ErrorKind::Forwarded => format!("{prefix}{}", error.message),
        ErrorKind::Ratelimited => format!("{prefix}{RATELIMITED}"),
        // Equivalent IRC error, without the prefix.
        ErrorKind::TargetNotBanned => format!("{display_name} is not banned from this channel."),
        ErrorKind::UserMissingScope => format!("{prefix}{MISSING_SCOPE}"),
        ErrorKind::UserNotAuthorized => format!("{prefix}{NOT_AUTHORIZED}"),
        _ => format!("{prefix}{UNKNOWN}"),
    }
}

/// The failure message of `warnUserByID`.
pub fn format_warn_error(error: &Error, display_name: &str) -> String {
    let reason = match error.kind {
        ErrorKind::ConflictingOperation => {
            "There was a conflicting warn operation on this user. Please try again.".to_owned()
        }
        ErrorKind::Forwarded => error.message.clone(),
        ErrorKind::Ratelimited => RATELIMITED.to_owned(),
        ErrorKind::CannotWarnUser => format!("You cannot warn {display_name}."),
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::UserNotAuthorized => NOT_AUTHORIZED.to_owned(),
        _ => UNKNOWN.to_owned(),
    };
    format!("Failed to warn user - {reason}")
}

/// The failure message of `TwitchChannel::deleteMessagesAs`.
pub fn format_delete_error(error: &Error, message_id: &str) -> String {
    let prefix = "Failed to delete chat messages - ";
    match error.kind {
        ErrorKind::UserMissingScope => format!("{prefix}{MISSING_SCOPE}"),
        ErrorKind::UserNotAuthorized => {
            format!("{prefix}you don't have permission to perform that action.")
        }
        // Matches the IRC message, without the prefix.
        ErrorKind::MessageUnavailable => format!(
            "The message {message_id} does not exist, was deleted, or is too old to be deleted."
        ),
        ErrorKind::UserNotAuthenticated => format!("{prefix}you need to re-authenticate."),
        ErrorKind::Forwarded => format!("{prefix}{}", error.message),
        _ => format!("{prefix}{UNKNOWN}"),
    }
}

/// `formatModsError`.
pub fn format_mods_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::Forwarded => error.message.clone(),
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::UserNotAuthorized => "Due to Twitch restrictions, this command can only be \
used by the broadcaster. To see the list of mods you must use the Twitch website."
            .to_owned(),
        _ => UNKNOWN.to_owned(),
    };
    format!("Failed to get moderators - {reason}")
}

const VIPS_BROADCASTER_ONLY: &str = "Due to Twitch restrictions, this command can only be used \
by the broadcaster. To see the list of VIPs you must use the Twitch website.";

/// `formatGetVIPsError`.
pub fn format_vips_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::Forwarded => error.message.clone(),
        ErrorKind::Ratelimited => RATELIMITED.to_owned(),
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::UserNotAuthorized => NOT_AUTHORIZED.to_owned(),
        ErrorKind::UserNotBroadcaster => VIPS_BROADCASTER_ONLY.to_owned(),
        _ => UNKNOWN.to_owned(),
    };
    format!("Failed to list VIPs - {reason}")
}

/// The failure message of `/shield` and `/shieldoff`.
pub fn format_shield_error(error: &Error) -> String {
    let reason = match error.kind {
        ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
        ErrorKind::MissingPermission => "You must be a moderator of the channel.".to_owned(),
        ErrorKind::Forwarded => error.message.clone(),
        _ => format!("An unknown error has occurred ({}).", error.message),
    };
    format!("Failed to update shield mode - {reason}")
}

/// Which moderator/VIP change, for its messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleChange {
    AddModerator,
    RemoveModerator,
    AddVip,
    RemoveVip,
}

impl RoleChange {
    fn command(self) -> &'static str {
        match self {
            Self::AddModerator => "/mod",
            Self::RemoveModerator => "/unmod",
            Self::AddVip => "/vip",
            Self::RemoveVip => "/unvip",
        }
    }

    fn usage(self) -> &'static str {
        match self {
            Self::AddModerator => {
                "Usage: \"/mod <username>\" - Grant moderator status to a user. Use \"/mods\" to \
list the moderators of this channel."
            }
            Self::RemoveModerator => {
                "Usage: \"/unmod <username>\" - Revoke moderator status from a user. Use \"/mods\" \
to list the moderators of this channel."
            }
            Self::AddVip => {
                "Usage: \"/vip <username>\" - Grant VIP status to a user. Use \"/vips\" to list \
the VIPs of this channel."
            }
            Self::RemoveVip => {
                "Usage: \"/unvip <username>\" - Revoke VIP status from a user. Use \"/vips\" to \
list the VIPs of this channel."
            }
        }
    }

    fn anonymous(self) -> &'static str {
        match self {
            Self::AddModerator => "You must be logged in to mod someone!",
            Self::RemoveModerator => "You must be logged in to unmod someone!",
            Self::AddVip => "You must be logged in to VIP someone!",
            Self::RemoveVip => "You must be logged in to UnVIP someone!",
        }
    }

    /// The success message.
    pub fn success(self, display_name: &str) -> String {
        match self {
            Self::AddModerator => {
                format!("You have added {display_name} as a moderator of this channel.")
            }
            Self::RemoveModerator => {
                format!("You have removed {display_name} as a moderator of this channel.")
            }
            Self::AddVip => format!("You have added {display_name} as a VIP of this channel."),
            Self::RemoveVip => format!("You have removed {display_name} as a VIP of this channel."),
        }
    }

    /// The failure message.
    pub fn failure(self, error: &Error, display_name: &str) -> String {
        let prefix = match self {
            Self::AddModerator => "Failed to add channel moderator - ",
            Self::RemoveModerator => "Failed to remove channel moderator - ",
            Self::AddVip => "Failed to add VIP - ",
            Self::RemoveVip => "Failed to remove VIP - ",
        };
        let reason = match error.kind {
            ErrorKind::UserMissingScope => MISSING_SCOPE.to_owned(),
            ErrorKind::UserNotAuthorized => NOT_AUTHORIZED.to_owned(),
            ErrorKind::Ratelimited => RATELIMITED.to_owned(),
            ErrorKind::Forwarded => error.message.clone(),
            ErrorKind::TargetIsVIP => format!(
                "{display_name} is currently a VIP, \"/unvip\" them and retry this command."
            ),
            // Equivalent IRC error, without the prefix.
            ErrorKind::TargetAlreadyModded => {
                return format!("{display_name} is already a moderator of this channel.");
            }
            ErrorKind::TargetNotModded => {
                format!("{display_name} is not a moderator of this channel.")
            }
            _ => UNKNOWN.to_owned(),
        };
        format!("{prefix}{reason}")
    }

    async fn apply(self, helix: &Helix, broadcaster_id: &str, user_id: &str) -> Result<(), Error> {
        match self {
            Self::AddModerator => helix.add_channel_moderator(broadcaster_id, user_id).await,
            Self::RemoveModerator => {
                helix
                    .remove_channel_moderator(broadcaster_id, user_id)
                    .await
            }
            Self::AddVip => helix.add_channel_vip(broadcaster_id, user_id).await,
            Self::RemoveVip => helix.remove_channel_vip(broadcaster_id, user_id).await,
        }
    }
}

/// What `parseChannelAction` knows about the current channel: `None`
/// without one, `Some(None)` when it isn't a Twitch channel.
fn channel_context(app: &dyn CommandHost, name: &str) -> Option<Option<IncompleteUser>> {
    let channel = app.session().state.channel(name)?;
    if !channel.is_twitch() {
        return Some(None);
    }
    Some(Some(IncompleteUser {
        id: channel.room_state.room_id.clone().unwrap_or_default(),
        login: channel.name.clone(),
        display_name: if channel.live.display_name.is_empty() {
            channel.name.clone()
        } else {
            channel.live.display_name.clone()
        },
    }))
}

/// The current channel's room ID, or `None` (after saying so) when it
/// isn't a Twitch channel.
pub(super) fn twitch_room_id(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    command: &str,
) -> Option<String> {
    match channel_context(app, &ctx.channel) {
        None => None,
        Some(None) => {
            app.add_system_message(
                &ctx.channel,
                &format!("The {command} command only works in Twitch channels."),
            );
            None
        }
        Some(Some(channel)) => Some(channel.id),
    }
}

/// [`twitch_room_id`] with the whole "only works in Twitch channels"
/// line given, for commands whose wording differs.
pub(super) fn twitch_room_id_named(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    not_twitch: &str,
) -> Option<String> {
    match channel_context(app, &ctx.channel) {
        None => None,
        Some(None) => {
            app.add_system_message(&ctx.channel, not_twitch);
            None
        }
        Some(Some(channel)) => Some(channel.id),
    }
}

pub(super) fn my_user_id(app: &dyn CommandHost) -> Option<String> {
    app.session().account.as_ref().map(|a| a.user_id.clone())
}

/// Which kind of ban an action performs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BanKind {
    Ban,
    Timeout,
    Unban,
    Warn,
}

impl BanKind {
    fn name(self) -> &'static str {
        match self {
            Self::Ban => "ban",
            Self::Timeout => "timeout",
            // The C++ says "timeout" in /unban's lookup errors too.
            Self::Unban => "timeout",
            Self::Warn => "warn",
        }
    }
}

/// Resolves the action's channel and target, then bans, times out or
/// unbans. Returns the message to show, if any.
async fn perform(
    helix: Helix,
    kind: BanKind,
    mut action: ChannelAction,
    source_user_id: String,
) -> Option<String> {
    let mut logins = Vec::new();
    let mut ids = Vec::new();
    for user in [&action.target, &action.channel] {
        if user.id.is_empty() {
            logins.push(user.login.clone());
        } else {
            ids.push(user.id.clone());
        }
    }

    let display_name = if logins.is_empty() {
        // Both IDs are known: no lookup, the ID is the display name.
        action.target.id.clone()
    } else {
        let op = kind.name();
        let ids_ref: Vec<&str> = ids.iter().map(String::as_str).collect();
        let logins_ref: Vec<&str> = logins.iter().map(String::as_str).collect();
        let Ok(users) = helix.fetch_users(&ids_ref, &logins_ref).await else {
            return Some(format!(
                "Failed to {op}, bad username(s): {}",
                logins.join(", ")
            ));
        };
        let tuples = || {
            users
                .iter()
                .map(|u| (u.id.as_str(), u.login.as_str(), u.display_name.as_str()))
        };
        if !action.channel.hydrate_from(tuples()) {
            return Some(format!(
                "Failed to {op}, bad channel name: {}",
                action.channel.login
            ));
        }
        if !action.target.hydrate_from(tuples()) {
            return Some(format!(
                "Failed to {op}, bad target name: {}",
                action.target.login
            ));
        }
        action.target.display_name.clone()
    };

    let channel_id = &action.channel.id;
    let target_id = &action.target.id;
    match kind {
        BanKind::Ban => helix
            .ban_user(channel_id, &source_user_id, target_id, None, &action.reason)
            .await
            .err()
            .map(|e| format_ban_timeout_error("ban", &e, &display_name)),
        BanKind::Timeout => {
            let duration = u32::try_from(action.duration).unwrap_or(u32::MAX);
            helix
                .ban_user(
                    channel_id,
                    &source_user_id,
                    target_id,
                    Some(duration),
                    &action.reason,
                )
                .await
                .err()
                .map(|e| format_ban_timeout_error("timeout", &e, &display_name))
        }
        BanKind::Unban => helix
            .unban_user(channel_id, &source_user_id, target_id)
            .await
            .err()
            .map(|e| format_unban_error(&e, &display_name)),
        BanKind::Warn => helix
            .warn_user(channel_id, &source_user_id, target_id, &action.reason)
            .await
            .err()
            .map(|e| format_warn_error(&e, &display_name)),
    }
}

/// The shared body of `/ban`, `/timeout` and `/unban`.
fn channel_action_command(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    kind: BanKind,
    command: &str,
    usage: &str,
    anonymous: &str,
) -> String {
    let (with_duration, with_reason) = match kind {
        BanKind::Ban => (false, true),
        BanKind::Timeout => (true, true),
        BanKind::Unban => (false, false),
        BanKind::Warn => (false, true),
    };
    let context = channel_context(app, &ctx.channel);
    let actions = match parse_channel_action(
        &ctx.words,
        context.as_ref().map(Option::as_ref),
        command,
        usage,
        with_duration,
        with_reason,
    ) {
        Ok(actions) => actions,
        Err(error) => {
            if context.is_some() {
                app.add_system_message(&ctx.channel, &error);
            } else {
                tracing::warn!("Error parsing command: {error}");
            }
            return String::new();
        }
    };

    let Some(source_user_id) = my_user_id(app) else {
        app.add_system_message(&ctx.channel, anonymous);
        return String::new();
    };

    for action in actions {
        if kind == BanKind::Warn && action.reason.is_empty() {
            app.add_system_message(&ctx.channel, "Failed to warn, you must specify a reason");
            break;
        }
        let helix = app.session().helix.clone();
        let source = source_user_id.clone();
        app.session()
            .services
            .spawn_command(ctx.channel.clone(), perform(helix, kind, action, source));
    }
    String::new()
}

pub fn send_ban(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    const USAGE: &str = r#"Usage: "/ban [options...] <username> [reason]" - Permanently prevent a user from chatting via their username. Reason is optional and will be shown to the target user and other moderators. Options: --channel <channel> to override which channel the ban takes place in (can be specified multiple times)."#;
    channel_action_command(
        app,
        ctx,
        BanKind::Ban,
        "/ban",
        USAGE,
        "You must be logged in to ban someone!",
    )
}

pub fn send_timeout(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    const USAGE: &str = r#"Usage: "/timeout [options...] <username> [duration][time unit] [reason]" - Temporarily prevent a user from chatting. Duration (optional, default=10 minutes) must be a positive integer; time unit (optional, default=s) must be one of s, m, h, d, w; maximum duration is 2 weeks. Combinations like 1d2h are also allowed. Reason is optional and will be shown to the target user and other moderators. Use "/untimeout" to remove a timeout. Options: --channel <channel> to override which channel the timeout takes place in (can be specified multiple times)."#;
    channel_action_command(
        app,
        ctx,
        BanKind::Timeout,
        "/timeout",
        USAGE,
        "You must be logged in to timeout someone!",
    )
}

/// `/unban` and `/untimeout`.
pub fn unban_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let command = ctx
        .words
        .first()
        .map(|w| w.to_lowercase())
        .unwrap_or_default();
    let usage = format!(
        r#"Usage: "{command} <username> - Removes a ban on a user. Options: --channel <channel> to override which channel the unban takes place in (can be specified multiple times)."#
    );
    channel_action_command(
        app,
        ctx,
        BanKind::Unban,
        &command,
        &usage,
        "You must be logged in to unban someone!",
    )
}

pub fn send_warn(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    const USAGE: &str = r#"Usage: "/warn [options...] <username> <reason>" - Warn a user via their username. Reason is required and will be shown to the target user and other moderators. Options: --channel <channel> to override which channel the warn takes place in (can be specified multiple times)."#;
    channel_action_command(
        app,
        ctx,
        BanKind::Warn,
        "/warn",
        USAGE,
        "You must be logged in to warn someone!",
    )
}

pub fn send_ban_by_id(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    const USAGE: &str = "Usage: \"/banid <userID> [reason]\" - Permanently prevent a user from \
chatting via their user ID. Reason is optional and will be shown to the target user and other \
moderators.";
    let Some(room_id) = twitch_room_id(app, ctx, "/banid") else {
        return String::new();
    };
    if ctx.words.len() < 2 {
        app.add_system_message(&ctx.channel, USAGE);
        return String::new();
    }
    let Some(source) = my_user_id(app) else {
        app.add_system_message(&ctx.channel, "You must be logged in to ban someone!");
        return String::new();
    };
    let target = ctx.words[1].clone();
    let reason = ctx.words[2..].join(" ");
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            helix
                .ban_user(&room_id, &source, &target, None, &reason)
                .await
                .err()
                .map(|e| format_ban_timeout_error("ban", &e, &target))
        });
    String::new()
}

/// The shared body of `/mod`, `/unmod`, `/vip` and `/unvip`.
fn role_command(app: &mut dyn CommandHost, ctx: &CommandContext, change: RoleChange) -> String {
    let Some(room_id) = twitch_room_id(app, ctx, change.command()) else {
        return String::new();
    };
    if ctx.words.len() < 2 {
        app.add_system_message(&ctx.channel, change.usage());
        return String::new();
    }
    if app.session().account.is_none() {
        app.add_system_message(&ctx.channel, change.anonymous());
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
            Some(match change.apply(&helix, &room_id, &user.id).await {
                Ok(()) => change.success(&user.display_name),
                Err(error) => change.failure(&error, &user.display_name),
            })
        });
    String::new()
}

pub fn add_moderator(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    role_command(app, ctx, RoleChange::AddModerator)
}

pub fn remove_moderator(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    role_command(app, ctx, RoleChange::RemoveModerator)
}

pub fn add_vip(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    role_command(app, ctx, RoleChange::AddVip)
}

pub fn remove_vip(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    role_command(app, ctx, RoleChange::RemoveVip)
}

/// `QUuid(text).isNull()` in reverse: `8-4-4-4-12` hex digits, braces
/// allowed, not all zero.
fn is_uuid(text: &str) -> bool {
    let inner = text
        .strip_prefix('{')
        .and_then(|t| t.strip_suffix('}'))
        .unwrap_or(text);
    let groups: Vec<&str> = inner.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, len)| g.len() == len && g.chars().all(|c| c.is_ascii_hexdigit()))
        && inner.chars().any(|c| c != '0' && c != '-')
}

/// `deleteMessages`: `/clear` without a message ID.
fn delete_messages(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    room_id: String,
    message_id: Option<String>,
) {
    let command = if message_id.is_some() {
        "/delete"
    } else {
        "/clear"
    };
    let Some(moderator) = my_user_id(app) else {
        app.add_system_message(
            &ctx.channel,
            &format!("You must be logged in to use the {command} command."),
        );
        return;
    };
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            helix
                .delete_chat_messages(&room_id, &moderator, message_id.as_deref())
                .await
                .err()
                .map(|e| format_delete_error(&e, message_id.as_deref().unwrap_or_default()))
        });
}

/// `/clear`.
pub fn delete_all_messages(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    if let Some(room_id) = twitch_room_id(app, ctx, "/clear") {
        delete_messages(app, ctx, room_id, None);
    }
    String::new()
}

/// `/delete <msg-id>`.
pub fn delete_one_message(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = twitch_room_id(app, ctx, "/delete") else {
        return String::new();
    };
    let Some(message_id) = ctx.words.get(1).cloned() else {
        app.add_system_message(
            &ctx.channel,
            "Usage: /delete <msg-id> - Deletes the specified message.",
        );
        return String::new();
    };
    if !is_uuid(&message_id) {
        app.add_system_message(&ctx.channel, &format!("Invalid msg-id: \"{message_id}\""));
        return String::new();
    }
    if let Some(channel) = app.session().state.channel(&ctx.channel) {
        let broadcasters = channel.messages.iter().any(|m| {
            m.has_id(&message_id) && m.sender.login.as_deref() == Some(channel.name.as_str())
        });
        if broadcasters && !channel.is_broadcaster() {
            app.add_system_message(
                &ctx.channel,
                "You cannot delete the broadcaster's messages unless you are the broadcaster.",
            );
            return String::new();
        }
    }
    delete_messages(app, ctx, room_id, Some(message_id));
    String::new()
}

/// `toggleShieldMode`.
fn toggle_shield_mode(app: &mut dyn CommandHost, ctx: &CommandContext, activate: bool) -> String {
    let command = if activate { "/shield" } else { "/shieldoff" };
    let Some(room_id) = twitch_room_id(app, ctx, command) else {
        return String::new();
    };
    let Some(moderator) = my_user_id(app) else {
        app.add_system_message(
            &ctx.channel,
            &format!("You must be logged in to use the {command} command."),
        );
        return String::new();
    };
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            Some(
                match helix
                    .update_shield_mode(&room_id, &moderator, activate)
                    .await
                {
                    Ok(true) => "Shield mode was activated.".to_owned(),
                    Ok(false) => "Shield mode was deactivated.".to_owned(),
                    Err(error) => format_shield_error(&error),
                },
            )
        });
    String::new()
}

pub fn shield_mode_on(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    toggle_shield_mode(app, ctx, true)
}

pub fn shield_mode_off(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    toggle_shield_mode(app, ctx, false)
}

/// What `/monitor`, `/restrict`, `/unmonitor` and `/unrestrict` do.
#[derive(Clone, Copy)]
enum Treatment {
    Monitor,
    Restrict,
    Remove,
}

/// `addSuspiciousTreatment` / `removeSuspiciousTreatment`.
fn suspicious_treatment(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    command: &'static str,
    usage: &str,
    treatment: Treatment,
) -> String {
    // No period, unlike the other "only works in Twitch channels" lines.
    let Some(room_id) = twitch_room_id_named(
        app,
        ctx,
        &format!("The {command} command only works in Twitch channels"),
    ) else {
        return String::new();
    };
    if ctx.words.len() < 2 {
        app.add_system_message(&ctx.channel, usage);
        return String::new();
    }
    let Some(moderator) = my_user_id(app) else {
        app.add_system_message(
            &ctx.channel,
            &format!("You must be logged in to {command} someone!"),
        );
        return String::new();
    };
    let target = strip_channel_name(&ctx.words[1]).to_owned();
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            let Ok(user) = helix.get_user_by_name(&target).await else {
                return Some(format!("Failed to query user to {command}"));
            };
            let result = match treatment {
                Treatment::Monitor => {
                    helix
                        .add_suspicious_user(&room_id, &moderator, &user.id, false)
                        .await
                }
                Treatment::Restrict => {
                    helix
                        .add_suspicious_user(&room_id, &moderator, &user.id, true)
                        .await
                }
                Treatment::Remove => {
                    helix
                        .remove_suspicious_user(&room_id, &moderator, &user.id)
                        .await
                }
            };
            // Success shows up through EventSub.
            result
                .err()
                .map(|e| format!("Failed to {command} user - {}", e.message))
        });
    String::new()
}

pub fn monitor_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    suspicious_treatment(
        app,
        ctx,
        "/monitor",
        r#"Usage: "/monitor <username>" - Mark a user as monitored."#,
        Treatment::Monitor,
    )
}

pub fn restrict_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    suspicious_treatment(
        app,
        ctx,
        "/restrict",
        r#"Usage: "/restrict <username>" - Mark a user as restricted."#,
        Treatment::Restrict,
    )
}

pub fn unmonitor_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    suspicious_treatment(
        app,
        ctx,
        "/unmonitor",
        r#"Usage: "/unmonitor <username>" - Remove a user from suspicious treatment."#,
        Treatment::Remove,
    )
}

pub fn unrestrict_user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    suspicious_treatment(
        app,
        ctx,
        "/unrestrict",
        r#"Usage: "/unrestrict <username>" - Remove a user from suspicious treatment."#,
        Treatment::Remove,
    )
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
    fn ban_errors_read_like_cpp() {
        assert_eq!(
            format_ban_timeout_error("ban", &err(ErrorKind::TargetBanned, ""), "Forsen"),
            "Failed to ban user - Forsen is already banned in this channel."
        );
        assert_eq!(
            format_ban_timeout_error("timeout", &err(ErrorKind::CannotBanUser, ""), "Forsen"),
            "Failed to timeout user - You cannot timeout Forsen."
        );
        assert_eq!(
            format_ban_timeout_error("ban", &err(ErrorKind::Forwarded, "Bad thing"), "x"),
            "Failed to ban user - Bad thing"
        );
        assert_eq!(
            format_unban_error(&err(ErrorKind::TargetNotBanned, ""), "Forsen"),
            "Forsen is not banned from this channel."
        );
        assert_eq!(
            format_unban_error(&err(ErrorKind::UserMissingScope, ""), "Forsen"),
            "Failed to unban user - Missing required scope. Re-login with your account and try again."
        );
    }

    #[test]
    fn role_messages_read_like_cpp() {
        assert_eq!(
            RoleChange::AddModerator.success("Forsen"),
            "You have added Forsen as a moderator of this channel."
        );
        assert_eq!(
            RoleChange::AddModerator.failure(&err(ErrorKind::TargetAlreadyModded, ""), "Forsen"),
            "Forsen is already a moderator of this channel."
        );
        assert_eq!(
            RoleChange::AddModerator.failure(&err(ErrorKind::TargetIsVIP, ""), "Forsen"),
            "Failed to add channel moderator - Forsen is currently a VIP, \"/unvip\" them and retry this command."
        );
        assert_eq!(
            RoleChange::RemoveModerator.failure(&err(ErrorKind::TargetNotModded, ""), "Forsen"),
            "Failed to remove channel moderator - Forsen is not a moderator of this channel."
        );
        assert_eq!(
            RoleChange::RemoveVip.failure(&err(ErrorKind::Ratelimited, ""), "Forsen"),
            "Failed to remove VIP - You are being ratelimited by Twitch. Try again in a few seconds."
        );
        assert_eq!(
            RoleChange::AddVip.success("Forsen"),
            "You have added Forsen as a VIP of this channel."
        );
    }

    #[test]
    fn new_errors_read_like_cpp() {
        assert_eq!(
            format_warn_error(&err(ErrorKind::CannotWarnUser, ""), "Forsen"),
            "Failed to warn user - You cannot warn Forsen."
        );
        assert_eq!(
            format_delete_error(&err(ErrorKind::MessageUnavailable, ""), "abc"),
            "The message abc does not exist, was deleted, or is too old to be deleted."
        );
        assert_eq!(
            format_mods_error(&err(ErrorKind::UserNotAuthorized, "")),
            "Failed to get moderators - Due to Twitch restrictions, this command can only be used by the broadcaster. To see the list of mods you must use the Twitch website."
        );
        assert_eq!(
            format_vips_error(&err(ErrorKind::UserNotBroadcaster, "")),
            "Failed to list VIPs - Due to Twitch restrictions, this command can only be used by the broadcaster. To see the list of VIPs you must use the Twitch website."
        );
        assert_eq!(
            format_shield_error(&err(ErrorKind::Unknown, "boom")),
            "Failed to update shield mode - An unknown error has occurred (boom)."
        );
    }

    #[test]
    fn delete_wants_a_uuid() {
        assert!(is_uuid("6b8b4567-327b-4c23-a2d1-62b9a6b5f9a1"));
        assert!(is_uuid("{6B8B4567-327B-4C23-A2D1-62B9A6B5F9A1}"));
        assert!(!is_uuid("00000000-0000-0000-0000-000000000000"));
        assert!(!is_uuid("hello"));
        assert!(!is_uuid("6b8b4567-327b-4c23-a2d1-62b9a6b5f9a"));
    }
}
