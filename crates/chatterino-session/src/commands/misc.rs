//! Ported from `controllers/commands/builtin/Misc.cpp`.
//!
//! Not ported here yet: `/marker`, `/clip`, `/settitle`, `/setgame`.

use chatterino_core::Channel;
use chatterino_core::commands::{strip_channel_name, strip_user_name};
use chatterino_core::platform::is_twitch_name;
use chatterino_twitch::irc::IrcMessage;
use chatterino_twitch::{ClientEvent, TwitchEvent};

use super::{CommandContext, CommandHost, card_split};

const FOLLOW_REMOVED: &str = "Twitch has removed the ability to follow users through \
third-party applications. For more information, see \
https://github.com/Chatterino/chatterino2/issues/3076";
const UNFOLLOW_REMOVED: &str = "Twitch has removed the ability to unfollow users through \
third-party applications. For more information, see \
https://github.com/Chatterino/chatterino2/issues/3076";

pub fn follow(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    app.add_system_message(&ctx.channel, FOLLOW_REMOVED);
    String::new()
}

pub fn unfollow(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    app.add_system_message(&ctx.channel, UNFOLLOW_REMOVED);
    String::new()
}

/// The Twitch channel the command was typed in.
fn current_twitch_channel(ctx: &CommandContext) -> Option<String> {
    is_twitch_name(&ctx.channel).then(|| ctx.channel.clone())
}

/// The first argument, or the current Twitch channel's name. `None` (after
/// showing `usage`) when there is neither.
fn target_or_current(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    usage: &str,
) -> Option<String> {
    let target = ctx.words.get(1).cloned();
    let Some(target) = target.or_else(|| current_twitch_channel(ctx)) else {
        app.add_system_message(&ctx.channel, usage);
        return None;
    };
    Some(strip_channel_name(&target).to_owned())
}

fn open_link(app: &mut dyn CommandHost, channel: &str, url: &str) {
    if webbrowser::open(url).is_err() {
        app.add_system_message(channel, "Could not open URL.");
    }
}

/// `/uptime`.
pub fn uptime(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(channel) = app
        .session()
        .state
        .channel(&ctx.channel)
        .filter(|c| c.is_twitch())
    else {
        app.add_system_message(
            &ctx.channel,
            "The /uptime command only works in Twitch Channels.",
        );
        return String::new();
    };
    let status = &channel.live.status;
    let text = if status.live {
        status.uptime.clone()
    } else {
        "Channel is not live.".to_owned()
    };
    app.add_system_message(&ctx.channel, &text);
    String::new()
}

/// `/user <user> [channel]`: Twitch's own viewer card, in the browser.
pub fn user(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    if ctx.words.len() < 2 {
        app.add_system_message(&ctx.channel, "Usage: /user <user> [channel]");
        return String::new();
    }
    let user = strip_user_name(&ctx.words[1]);
    let named = ctx.words.get(2).map(|c| strip_channel_name(c).to_owned());
    let Some(channel) = named.or_else(|| current_twitch_channel(ctx)) else {
        app.add_system_message(&ctx.channel, "Usage: /user <user> [channel]");
        return String::new();
    };
    open_link(
        app,
        &ctx.channel,
        &format!("https://www.twitch.tv/popout/{channel}/viewercard/{user}"),
    );
    String::new()
}

/// `/usercard <username> [channel]` or `/usercard id:<id> [channel]`.
pub fn open_usercard(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    if ctx.words.len() < 2 {
        app.add_system_message(
            &ctx.channel,
            "Usage: /usercard <username> [channel] or /usercard id:<id> [channel]",
        );
        return String::new();
    }
    let user = strip_user_name(&ctx.words[1]).to_owned();
    let mut channel = ctx.channel.clone();
    let mut split = card_split(app, ctx, &channel);
    if let Some(other) = ctx.words.get(2) {
        let other = Channel::normalize_name(strip_channel_name(other));
        if app.session().state.channel(&other).is_none() {
            app.add_system_message(
                &ctx.channel,
                "A usercard can only be displayed for a channel that is currently opened in \
Chatterino.",
            );
            return String::new();
        }
        // Link it to a split that shows the channel, if there is one.
        split = app.split_showing(&other).or(split);
        channel = other;
    }
    if let Some(split) = split {
        app.open_user_card(split, &user, &channel);
    }
    String::new()
}

pub fn requests(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    const USAGE: &str = "Usage: /requests [channel]. You can also use the command without \
arguments in any Twitch channel to open its channel points requests queue. Only the \
broadcaster and moderators have permission to view the queue.";
    if let Some(target) = target_or_current(app, ctx, USAGE) {
        open_link(
            app,
            &ctx.channel,
            &format!("https://www.twitch.tv/popout/{target}/reward-queue"),
        );
    }
    String::new()
}

pub fn lowtrust(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    const USAGE: &str = "Usage: /lowtrust [channel]. You can also use the command without \
arguments in any Twitch channel to open its suspicious user activity feed. Only the \
broadcaster and moderators have permission to view this feed.";
    if let Some(target) = target_or_current(app, ctx, USAGE) {
        open_link(
            app,
            &ctx.channel,
            &format!("https://www.twitch.tv/popout/moderator/{target}/low-trust-users"),
        );
    }
    String::new()
}

pub fn popout(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    const USAGE: &str = "Usage: /popout <channel>. You can also use the command without \
arguments in any Twitch channel to open its popout chat.";
    if let Some(target) = target_or_current(app, ctx, USAGE) {
        open_link(
            app,
            &ctx.channel,
            &format!("https://www.twitch.tv/popout/{target}/chat?popout="),
        );
    }
    String::new()
}

/// `/streamlink [channel/URL]`: the channel or link in Streamlink, or
/// without one the current Twitch channel.
pub fn streamlink(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    const USAGE: &str = "/streamlink [channel/URL]. Open specified Twitch channel or URL in \
streamlink. If no argument is specified, open the current Twitch channel instead.";
    let target = match ctx.words.get(1).filter(|t| !t.is_empty()) {
        Some(target) => target.clone(),
        None => match app
            .session()
            .state
            .channel(&ctx.channel)
            .filter(|c| c.is_twitch() && !ctx.channel.is_empty())
        {
            Some(_) => ctx.channel.clone(),
            None => {
                app.add_system_message(&ctx.channel, USAGE);
                return String::new();
            }
        },
    };
    app.open_streamlink(strip_channel_name(&target));
    String::new()
}

/// `/popup [channel]`: the channel in a new popup window, or without one
/// the main window's selected split.
pub fn popup(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    const USAGE: &str = "Usage: /popup [channel]. Open specified Twitch channel in a new \
window. If no channel argument is specified, open the currently selected split instead.";
    match ctx
        .words
        .get(1)
        .map(|t| Channel::normalize_name(strip_channel_name(t)))
    {
        Some(target) if !target.is_empty() => app.open_in_popup(&target),
        _ => match app.main_selected_split() {
            Some(split) => app.popup_split(split),
            None => app.add_system_message(&ctx.channel, USAGE),
        },
    }
    String::new()
}

/// Clears the split's view, leaving the channel and other splits alone. For
/// a plugin that is the selected split.
pub fn clearmessages(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    if let Some(split) = ctx.split.or_else(|| app.main_selected_split()) {
        app.clear_messages(split);
    }
    String::new()
}

/// What `/openurl` was asked to do.
#[derive(Debug, PartialEq, Eq)]
enum OpenUrl {
    Usage,
    Conflict,
    Open { url: String, private: Option<bool> },
}

/// Parses `/openurl <URL> [--private|--incognito|--no-private|--no-incognito]`
/// like the C++ `QCommandLineParser` setup: options may come anywhere until
/// the first positional argument; everything after it is the URL.
fn parse_open_url(words: &[String]) -> OpenUrl {
    let mut force_private = false;
    let mut force_normal = false;
    let mut positional: Vec<&str> = Vec::new();
    for word in words.iter().skip(1) {
        if positional.is_empty() {
            match word.as_str() {
                "--private" | "--incognito" => {
                    force_private = true;
                    continue;
                }
                "--no-private" | "--no-incognito" => {
                    force_normal = true;
                    continue;
                }
                _ => {}
            }
        }
        positional.push(word);
    }
    if positional.is_empty() {
        return OpenUrl::Usage;
    }
    if force_private && force_normal {
        return OpenUrl::Conflict;
    }
    let url = from_user_input(&positional.join(" "));
    let private = if force_normal {
        Some(false)
    } else if force_private {
        Some(true)
    } else {
        None
    };
    OpenUrl::Open { url, private }
}

/// A small `QUrl::fromUserInput`: text without a scheme is taken as an
/// http address.
fn from_user_input(text: &str) -> String {
    let text = text.trim();
    let has_scheme = text.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && text.contains("://")
    });
    if has_scheme {
        text.to_owned()
    } else {
        format!("http://{text}")
    }
}

fn is_web_address(url: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        (url.get(..scheme.len())).is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

/// `/openurl`: private with `--incognito` or `openLinksIncognito`, when
/// the browser has a private mode.
pub fn open_url(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    match parse_open_url(&ctx.words) {
        OpenUrl::Usage => app.add_system_message(
            &ctx.channel,
            "Usage: /openurl <URL> [--incognito/--no-incognito]",
        ),
        OpenUrl::Conflict => app.add_system_message(
            &ctx.channel,
            "Error: /openurl may only be called with --incognito or --no-incognito, not both at the same time.",
        ),
        // Anything else can start a program, or be a switch for the browser.
        OpenUrl::Open { url, .. } if ctx.from_plugin() && !is_web_address(&url) => {
            app.add_system_message(
                &ctx.channel,
                "Plugins can only open links that start with http:// or https://.",
            );
        }
        OpenUrl::Open { url, private } => {
            let private = private.unwrap_or_else(crate::incognito::links_are_private);
            if !crate::incognito::open(&url, private) {
                app.add_system_message(&ctx.channel, "Could not open URL.");
            }
        }
    }
    String::new()
}

/// `/raw <irc line>` sends a raw IRC line on the write connection.
pub fn send_raw_message(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let line = ctx.words[1..].join(" ");
    match IrcMessage::parse(&line) {
        Ok(msg) => {
            if let Err(err) = app.session().client.send_raw(msg) {
                app.add_system_message(&ctx.channel, &format!("Could not send: {err}"));
            }
        }
        Err(err) => app.add_system_message(&ctx.channel, &format!("Invalid IRC message: {err}")),
    }
    String::new()
}

/// `/fakemsg <irc line>` (debug builds only) handles raw IRC text as if
/// Twitch had sent it.
#[cfg(debug_assertions)]
pub fn inject_fake_message(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    if ctx.words.len() < 2 {
        app.add_system_message(
            &ctx.channel,
            "Usage: /fakemsg (raw irc text) - injects raw irc text as if it was a message received from TMI",
        );
        return String::new();
    }
    let line = ctx.words[1..].join(" ");
    match IrcMessage::parse(&line) {
        Ok(msg) => app
            .session_mut()
            .state
            .apply(&ClientEvent::Event(TwitchEvent::from_irc(msg))),
        Err(err) => app.add_system_message(&ctx.channel, &format!("Invalid IRC message: {err}")),
    }
    String::new()
}

pub fn copy_to_clipboard(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    if ctx.words.len() < 2 {
        app.add_system_message(
            &ctx.channel,
            "Usage: /copy <text> - copies provided text to clipboard.",
        );
        return String::new();
    }
    let text = ctx.words[1..].join(" ");
    app.copy_text(text);
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn parses_openurl() {
        assert_eq!(parse_open_url(&words("/openurl")), OpenUrl::Usage);
        assert_eq!(parse_open_url(&words("/openurl --private")), OpenUrl::Usage);
        assert_eq!(
            parse_open_url(&words("/openurl --private --no-incognito x.com")),
            OpenUrl::Conflict
        );
        assert_eq!(
            parse_open_url(&words("/openurl https://twitch.tv/forsen --private")),
            OpenUrl::Open {
                url: "https://twitch.tv/forsen --private".into(),
                private: None
            }
        );
        assert_eq!(
            parse_open_url(&words("/openurl --incognito twitch.tv/forsen")),
            OpenUrl::Open {
                url: "http://twitch.tv/forsen".into(),
                private: Some(true)
            }
        );
    }
}
