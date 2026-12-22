//! `/pin` and `/unpin`: pin a chat message, show the pinned one, or unpin
//! it.
//!
//! Ported from `controllers/commands/builtin/twitch/Pin.cpp`,
//! `TwitchChannel::pinOrUpdateMessage` and `unpinMessageAs`, and
//! `MessageBuilder::makePinSuccessMessage` and `makeCurrentPinnedMessage`.

use std::collections::HashMap;

use chatterino_core::channel_action::parse_duration_to_seconds;
use chatterino_core::command_line::{self, AfterPositional};
use chatterino_core::{Mention, Message, Rgb, Word, format_duration};
use chatterino_helix::{Error, ErrorKind, Helix, PinnedChatMessage};
use chrono::{DateTime, Utc};

use super::CommandContext;
use super::CommandHost;
use super::moderation::{my_user_id, twitch_room_id_named};

/// `SEND_CHAT_MESSAGE_PIN_DURATION`: how long Send Chat Message pins.
const SEND_CHAT_MESSAGE_PIN_SECS: i64 = 20 * 60;

const PIN_HELP: &str = "Pin a chat message or show the currently pinned one.Usage: /pin [--duration <seconds|until-end|none>] [message]... OR /pin --id <message-id> [--duration <seconds|until-end|none>]";

/// What `/pin` with arguments does (`Action`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinAction {
    /// Send `text` as a pinned message.
    Send { text: String, duration: Option<i64> },
    /// Pin an existing message by ID.
    Id { id: String, duration: Option<i64> },
}

/// `parseAction`: `--id`, `-d`/`--duration` (seconds with an optional
/// unit, or `until-end`/`none`), and the message words.
pub fn parse_action(words: &[String]) -> Result<PinAction, String> {
    const ID: usize = 0;
    const DURATION: usize = 1;
    let parsed = command_line::parse(
        words,
        &[&["id"], &["d", "duration"]],
        AfterPositional::ParseAsOptions,
    );
    let duration_text = parsed.value(DURATION);
    let until_end = duration_text == "until-end" || duration_text == "none";
    let mut duration = None;
    if !duration_text.is_empty() && !until_end {
        let secs = parse_duration_to_seconds(duration_text, 1);
        if secs <= 0 {
            return Err("Duration must be positive.".to_owned());
        }
        duration = Some(secs);
    }
    let positionals = parsed.positionals.join(" ");
    // An empty --id sends an empty message instead (`pin` checks
    // `messageID.isEmpty()`), without the default duration.
    if parsed.is_set(ID) && parsed.value(ID).is_empty() && positionals.is_empty() {
        return Ok(PinAction::Send {
            text: String::new(),
            duration,
        });
    }
    if parsed.is_set(ID) {
        if !positionals.is_empty() {
            return Err("No positional arguments can be specified when using --id.".to_owned());
        }
        return Ok(PinAction::Id {
            id: parsed.value(ID).to_owned(),
            duration,
        });
    }
    if duration.is_none() && !until_end {
        duration = Some(SEND_CHAT_MESSAGE_PIN_SECS);
    }
    Ok(PinAction::Send {
        text: positionals,
        duration,
    })
}

/// `QString::left(50) + "…"` for longer text.
fn shorten(text: &str) -> String {
    if text.chars().count() > 50 {
        let mut short: String = text.chars().take(50).collect();
        short.push('…');
        short
    } else {
        text.to_owned()
    }
}

/// `makePinSuccessMessage`: "Pinned <text>", or "Pinned message with ID
/// <id>" without a text.
pub fn pin_success_message(text: &str, id: &str) -> Message {
    let text = if text.is_empty() {
        format!("message with ID {}", shorten(id))
    } else {
        shorten(text)
    };
    let mut msg = Message::system(&format!("Pinned {text}"));
    // Plain words: the text isn't searched for links. The pinned text
    // scrolls to the message (`Link::JumpToMessage`).
    msg.words = std::iter::once(Word::text("Pinned"))
        .chain(chatterino_core::words::jump_to_message_words(&text, id))
        .collect();
    msg.moderation_action = true;
    msg
}

/// `makeCurrentPinnedMessage`: "mod pinned a message 5m ago (15m
/// remaining) from user: text".
pub fn current_pinned_message(
    pin: &PinnedChatMessage,
    colors: &HashMap<String, Rgb>,
    now: DateTime<Utc>,
) -> Message {
    let parse = |t: &str| {
        DateTime::parse_from_rfc3339(t)
            .ok()
            .map(|t| t.with_timezone(&Utc))
    };
    let secs = |from: DateTime<Utc>, to: DateTime<Utc>| {
        // formatTime: empty for zero or less.
        u64::try_from((to - from).num_seconds())
            .ok()
            .filter(|s| *s > 0)
            .map(format_duration)
            .unwrap_or_default()
    };
    let started = parse(&pin.starts_at)
        .map(|t| secs(t, now))
        .unwrap_or_default();
    let ends = match pin.ends_at.as_deref().and_then(parse) {
        Some(end) => format!("({} remaining)", secs(now, end)),
        None => "until the stream ends".to_owned(),
    };
    let mention = |name: &str, login: &str, trailing_space: bool| {
        Word::Mention(Box::new(Mention {
            text: name.to_owned(),
            login: login.to_owned(),
            user: None,
            color: colors.get(login).copied(),
            text_fallback: false,
            trailing_space,
        }))
    };
    let text = shorten(&pin.message.text);
    let mut msg = Message::system(&text);
    let mut words = vec![mention(
        &pin.pinned_by_user_name,
        &pin.pinned_by_user_login,
        true,
    )];
    let system = |words: &mut Vec<Word>, t: &str| {
        words.extend(t.split(' ').filter(|w| !w.is_empty()).map(Word::text));
    };
    system(
        &mut words,
        &format!("pinned a message {started} ago {ends} from"),
    );
    words.push(mention(
        &pin.sender_user_name,
        &pin.sender_user_login,
        false,
    ));
    system(&mut words, ":");
    words.extend(chatterino_core::words::jump_to_message_words(
        &text,
        &pin.message_id,
    ));
    msg.words = words;
    msg
}

/// The failure text of pinning by ID (`pinOrUpdateMessage`).
pub fn pin_error_text(error: &Error, id: &str) -> String {
    let message = if error.message.is_empty() {
        "(empty message)"
    } else {
        &error.message
    };
    match error.kind {
        ErrorKind::BadRequest => format!("Failed to pin message: {message}"),
        ErrorKind::UserMissingScope => {
            "Missing required scope. Re-login with your account and try again.".to_owned()
        }
        ErrorKind::Forbidden => "You are not allowed to pin messages in this channel.".to_owned(),
        ErrorKind::MessageNotFound => format!("Failed to find message with id \"{id}\"."),
        ErrorKind::AlreadyPinned => "The message is already pinned.".to_owned(),
        ErrorKind::Forwarded => message.to_owned(),
        _ => format!("Unknown error: {message}"),
    }
}

/// The failure text of `/pin <text>` (`sendPinnedMessage`).
pub fn send_error_text(error: &Error) -> String {
    let message = if error.message.is_empty() {
        "(empty message)"
    } else {
        &error.message
    };
    match error.kind {
        ErrorKind::BadRequest => format!("Failed to pin message: {message}"),
        ErrorKind::Forbidden => "You are not allowed to pin messages in this channel.".to_owned(),
        ErrorKind::MessageTooLarge => "Your message was too long.".to_owned(),
        ErrorKind::UserMissingScope => {
            "Missing required scope. Re-login with your account and try again.".to_owned()
        }
        ErrorKind::Forwarded => message.to_owned(),
        _ => format!("Unknown error: {message}"),
    }
}

/// The failure text of `/unpin` (`unpinMessageAs`).
pub fn unpin_error_text(error: &Error, id: &str) -> String {
    let message = if error.message.is_empty() {
        "(empty message)"
    } else {
        &error.message
    };
    match error.kind {
        ErrorKind::UserMissingScope => {
            "Missing required scope. Re-login with your account and try again.".to_owned()
        }
        ErrorKind::Forbidden => "You are not allowed to unpin messages in this channel.".to_owned(),
        ErrorKind::MessageNotFound => format!("Failed to find message with id \"{id}\"."),
        ErrorKind::Forwarded => message.to_owned(),
        _ => format!("Unknown error: {message}"),
    }
}

/// `pinOrUpdateMessage`.
async fn pin_by_id(
    helix: &Helix,
    (room, me): (&str, &str),
    id: &str,
    duration: Option<i64>,
    update: bool,
    text_hint: &str,
) -> Message {
    match helix.pin_chat_message(room, me, id, duration, update).await {
        Ok(()) => pin_success_message(text_hint, id),
        Err(error) => Message::system(&pin_error_text(&error, id)),
    }
}

/// `/pin`.
pub fn pin(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room) =
        twitch_room_id_named(app, ctx, "The /pin command only works in Twitch channels")
    else {
        return String::new();
    };
    let Some(me) = my_user_id(app) else {
        app.add_system_message(&ctx.channel, "You must be logged in to pin messages!");
        return String::new();
    };
    if ctx.words.len() == 2 && matches!(ctx.words[1].as_str(), "-h" | "--help") {
        app.add_system_message(&ctx.channel, PIN_HELP);
        return String::new();
    }
    let helix = app.session().helix.clone();
    if ctx.words.len() <= 1 {
        // showCurrentlyPinnedMessage
        let colors = app
            .session()
            .state
            .channel(&ctx.channel)
            .map(|c| c.user_colors.clone())
            .unwrap_or_default();
        app.session()
            .services
            .spawn_command_message(ctx.channel.clone(), async move {
                Some(match helix.get_pinned_chat_message(&room, &me).await {
                    Ok(Some(pin)) => current_pinned_message(&pin, &colors, Utc::now()),
                    Ok(None) => Message::system("There is no pinned message."),
                    Err(error) => {
                        Message::system(&format!("Failed to get pinned message: {}", error.message))
                    }
                })
            });
        return String::new();
    }
    let action = match parse_action(&ctx.words) {
        Ok(action) => action,
        Err(error) => {
            app.add_system_message(&ctx.channel, &error);
            return String::new();
        }
    };
    let (notifier, channel) = (
        app.session().services.pinned_notifier(),
        ctx.channel.clone(),
    );
    app.session()
        .services
        .spawn_command_message(ctx.channel.clone(), async move {
            let message = match action {
                PinAction::Id { id, duration } => {
                    pin_by_id(&helix, (&room, &me), &id, duration, false, "").await
                }
                // sendPinnedMessage
                PinAction::Send { text, duration } => {
                    match helix.send_chat_message(&room, &me, &text, true, None).await {
                        Ok(sent) if !sent.is_sent => Message::system(
                            &sent
                                .drop_reason
                                .map(|r| r.message)
                                .unwrap_or_else(|| "Your message was not pinned.".to_owned()),
                        ),
                        // Pinned for the default time already.
                        Ok(sent) if duration == Some(SEND_CHAT_MESSAGE_PIN_SECS) => {
                            pin_success_message(&text, &sent.id)
                        }
                        Ok(sent) => {
                            pin_by_id(&helix, (&room, &me), &sent.id, duration, true, &text).await
                        }
                        Err(error) => Message::system(&send_error_text(&error)),
                    }
                }
            };
            // A pin success message is a moderation line.
            if message.moderation_action {
                notifier.refresh(&channel);
            }
            Some(message)
        });
    String::new()
}

/// The banner's "Unpin this Message" (`unpinCurrentMessage`): quiet,
/// failures only go to the log.
pub fn unpin_current(app: &mut dyn CommandHost, channel: &str) {
    let (Some(room), Some(me), Some(pin)) = (
        app.session()
            .state
            .channel(channel)
            .and_then(|c| c.room_state.room_id.clone()),
        my_user_id(app),
        app.session()
            .services
            .pinned(channel)
            .map(|p| p.message_id.clone()),
    ) else {
        return;
    };
    let (helix, notifier, channel) = (
        app.session().helix.clone(),
        app.session().services.pinned_notifier(),
        channel.to_owned(),
    );
    app.session()
        .services
        .spawn_command_message(channel.clone(), async move {
            match helix.unpin_chat_message(&room, &me, &pin).await {
                Ok(()) => notifier.clear(&channel),
                Err(error) => tracing::warn!("Failed to unpin message: {}", error.message),
            }
            None
        });
}

/// The banner's "Unpin After" (`updatePinnedMessageAs`): `None` keeps it
/// until the stream ends.
pub fn update_pinned(app: &mut dyn CommandHost, channel: &str, duration: Option<i64>) {
    let (Some(room), Some(me), Some(pin)) = (
        app.session()
            .state
            .channel(channel)
            .and_then(|c| c.room_state.room_id.clone()),
        my_user_id(app),
        app.session().services.pinned(channel).cloned(),
    ) else {
        return;
    };
    let (helix, notifier, name) = (
        app.session().helix.clone(),
        app.session().services.pinned_notifier(),
        channel.to_owned(),
    );
    app.session()
        .services
        .spawn_command_message(channel.to_owned(), async move {
            let message = pin_by_id(
                &helix,
                (&room, &me),
                &pin.message_id,
                duration,
                true,
                &pin.message.text,
            )
            .await;
            if message.moderation_action {
                notifier.refresh(&name);
            }
            Some(message)
        });
}

/// `/unpin [message-id]`: without an ID, the pinned message.
pub fn unpin(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room) =
        twitch_room_id_named(app, ctx, "The /unpin command only works in Twitch channels")
    else {
        return String::new();
    };
    let Some(me) = my_user_id(app) else {
        app.add_system_message(&ctx.channel, "You must be logged in to unpin messages!");
        return String::new();
    };
    let helix = app.session().helix.clone();
    let given = ctx.words.get(1).cloned();
    let (notifier, channel) = (
        app.session().services.pinned_notifier(),
        ctx.channel.clone(),
    );
    app.session()
        .services
        .spawn_command_message(ctx.channel.clone(), async move {
            let id = match given {
                Some(id) => id,
                None => match helix.get_pinned_chat_message(&room, &me).await {
                    Ok(Some(pin)) => pin.message_id,
                    Ok(None) => return Some(Message::system("There is no pinned message")),
                    Err(error) => {
                        return Some(Message::system(&format!(
                            "Failed to get pinned message: {}",
                            error.message
                        )));
                    }
                },
            };
            Some(match helix.unpin_chat_message(&room, &me, &id).await {
                Ok(()) => {
                    // Forget the pin now; the refresh brings it back if
                    // another message was unpinned.
                    notifier.clear(&channel);
                    notifier.refresh(&channel);
                    Message::system("Unpinned message.")
                }
                Err(error) => Message::system(&unpin_error_text(&error, &id)),
            })
        });
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_core::WordAction;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn parses_like_cpp() {
        assert_eq!(
            parse_action(&words("/pin hello chat")),
            Ok(PinAction::Send {
                text: "hello chat".to_owned(),
                duration: Some(1200),
            })
        );
        assert_eq!(
            parse_action(&words("/pin -d 5m hello")),
            Ok(PinAction::Send {
                text: "hello".to_owned(),
                duration: Some(300),
            })
        );
        assert_eq!(
            parse_action(&words("/pin hello --duration until-end")),
            Ok(PinAction::Send {
                text: "hello".to_owned(),
                duration: None,
            })
        );
        assert_eq!(
            parse_action(&words("/pin -id abc -d 30")),
            Ok(PinAction::Id {
                id: "abc".to_owned(),
                duration: Some(30),
            })
        );
        assert_eq!(
            parse_action(&words("/pin --id abc")),
            Ok(PinAction::Id {
                id: "abc".to_owned(),
                duration: None,
            })
        );
        assert_eq!(
            parse_action(&words("/pin --id abc text")),
            Err("No positional arguments can be specified when using --id.".to_owned())
        );
        assert_eq!(
            parse_action(&words("/pin -d 5m --id")),
            Ok(PinAction::Send {
                text: String::new(),
                duration: Some(300),
            })
        );
        assert_eq!(
            parse_action(&words("/pin -d 0 x")),
            Err("Duration must be positive.".to_owned())
        );
    }

    #[test]
    fn messages_like_cpp() {
        assert_eq!(pin_success_message("hi", "id1").text.as_ref(), "Pinned hi");
        assert_eq!(
            pin_success_message("", "id1").text.as_ref(),
            "Pinned message with ID id1"
        );
        let long = "x".repeat(60);
        assert_eq!(
            pin_success_message(&long, "id").text.as_ref(),
            format!("Pinned {}…", "x".repeat(50))
        );

        let pin = PinnedChatMessage {
            sender_user_login: "bob".into(),
            sender_user_name: "Bob".into(),
            pinned_by_user_login: "mod".into(),
            pinned_by_user_name: "Mod".into(),
            message_id: "m".into(),
            message: chatterino_helix::PinnedText {
                text: "hello".into(),
            },
            starts_at: "2026-01-01T00:00:00Z".into(),
            ends_at: Some("2026-01-01T00:20:00Z".into()),
            ..PinnedChatMessage::default()
        };
        let now = DateTime::parse_from_rfc3339("2026-01-01T00:05:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let msg = current_pinned_message(&pin, &HashMap::new(), now);
        let texts: Vec<String> = msg
            .words
            .iter()
            .map(|w| match w {
                Word::Mention(m) => m.text.clone(),
                // The pinned text scrolls to the message.
                Word::Button(b) => {
                    assert_eq!(b.action, WordAction::JumpToMessage("m".into()));
                    b.text.clone()
                }
                other => other.plain_words(&msg.text).collect::<Vec<_>>().join(" "),
            })
            .collect();
        assert_eq!(
            texts.join(" "),
            "Mod pinned a message 5m ago (15m remaining) from Bob : hello"
        );
    }
}
