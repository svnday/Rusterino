//! Commands in the chats of sites other than Twitch.
//!
//! The mod commands do there what they do on Twitch, through the site's own
//! file. Commands that would act on whoever has the typed name on Twitch are
//! refused.

use std::borrow::Cow;

use chatterino_core::commands::Command;
use chatterino_core::platform::Platform;
use chatterino_core::seen_names::plain_name;

use super::{CommandContext, CommandHost, kick, youtube};
use crate::people;

/// The commands each site has a version of its own of.
const MOD_COMMANDS: [&str; 6] = [
    "/timeout",
    "/untimeout",
    "/ban",
    "/banid",
    "/unban",
    "/delete",
];

/// What else goes by a name alone, on every site.
const HIDE_COMMANDS: [&str; 2] = ["/hide", "/unhide"];

/// Whether `word` is a mod command with a dot, such as ".ban", which Twitch
/// takes for "/ban".
fn is_dotted_mod_command(word: &str) -> bool {
    word.strip_prefix('.').is_some_and(|name| {
        MOD_COMMANDS
            .iter()
            .any(|c| c[1..].eq_ignore_ascii_case(name))
    })
}

/// `text` as it was typed in the chat `channel`: on other sites everyone
/// would get to read a [mod command with a dot](is_dotted_mod_command).
pub(super) fn typed<'a>(channel: &str, text: &'a str) -> Cow<'a, str> {
    let text = text.trim_start();
    let (name, rest) = text.split_at(text.find(' ').unwrap_or(text.len()));
    if Platform::of(channel) != Platform::Twitch && is_dotted_mod_command(name) {
        format!("/{}{rest}", name[1..].to_lowercase()).into()
    } else {
        text.into()
    }
}

/// Refuses `text`, which is to be sent on `site`, if it looks like a command
/// that there is none of there: everyone would get to read it.
pub(crate) fn check_no_command(site: Platform, text: &str) -> Result<(), String> {
    let command = text.split_whitespace().next().unwrap_or_default();
    // Twitch takes ".ban" for "/ban", but "..." and ".5" are chat.
    let dotted = command.strip_prefix('.');
    if command.starts_with('/') || dotted.is_some_and(|c| c.starts_with(char::is_alphabetic)) {
        let site = site.name();
        return Err(format!(
            "\"{command}\" isn't a command for {site} chats, so nothing was sent."
        ));
    }
    Ok(())
}

/// Runs a built-in command if it is different on the site of the chat it
/// was typed in. Returns whether it was.
pub(super) fn run(host: &mut dyn CommandHost, ctx: &CommandContext) -> bool {
    let site = Platform::of(&ctx.channel);
    let Some(name) = ctx.words.first().filter(|_| site != Platform::Twitch) else {
        return false;
    };
    match name.as_str() {
        "/usercard" => open_user_card(host, ctx),
        "/block" | "/unblock" | "/ignore" | "/unignore" => {
            let text = format!("The {name} command only works in Twitch channels.");
            host.add_system_message(&ctx.channel, &text);
            true
        }
        "/w" | ".w" => refuse_whisper(host, ctx),
        // "--channel" names a Twitch channel. It is only one before the
        // rest: what comes later can be a message someone wrote.
        name if MOD_COMMANDS.contains(&name)
            && ctx.words.get(1).is_none_or(|w| w != "--channel") =>
        {
            match site {
                Platform::YouTube => {
                    youtube::run(host, ctx);
                    true
                }
                Platform::Kick => {
                    kick::run(host, ctx);
                    true
                }
                Platform::Twitch => false,
            }
        }
        _ => false,
    }
}

/// `/w` goes to whoever has the name on Twitch, which must not happen when
/// someone in this chat is meant. Returns whether that is so.
fn refuse_whisper(host: &mut dyn CommandHost, ctx: &CommandContext) -> bool {
    let Some(channel) = host.session().state.channel(&ctx.channel) else {
        return false;
    };
    if !people::is_known(channel, &ctx.words[1..]) {
        return false;
    }
    let site = channel.platform().name();
    let text = format!(
        "Whispers go to people on Twitch, and someone in this {site} chat has that name, so \
         nothing was sent."
    );
    host.add_system_message(&ctx.channel, &text);
    true
}

/// Why `text`, typed in the chat `channel`, is refused: it runs one of the
/// user's own commands that is a mod command, or hides someone, without some
/// of the words. A name on Twitch or Kick is one word, but on YouTube
/// "/t Bob Smith" must not time out Bob.
pub(super) fn left_out(custom: &[Command], channel: &str, text: &str) -> Option<String> {
    let mut words = text.split(' ').filter(|word| !word.is_empty());
    let name = words.next()?;
    let command = (custom.iter()).find(|c| c.name == name)?;
    let runs = command.func.trim_start().split(' ').next()?;
    let words: Vec<&str> = words.collect();
    let clicked = words.first().is_some_and(|word| word.starts_with("id:"));
    let about_someone = MOD_COMMANDS.contains(&runs) || HIDE_COMMANDS.contains(&runs);
    if Platform::of(channel) != Platform::YouTube || !about_someone || clicked {
        return None;
    }
    let used = words_used(&command.func)?;
    let left = words.get(used..).filter(|left| !left.is_empty())?;
    Some(format!(
        "\"{name}\" leaves out \"{}\", so nothing was done: names in this chat can have spaces.",
        left.join(" ")
    ))
}

/// How many of the words after its name a custom command uses; `None` if
/// that is all of them (`{1+}`).
fn words_used(func: &str) -> Option<usize> {
    let mut used = 0;
    for part in func.split('{').skip(1) {
        let digits = part.bytes().take_while(u8::is_ascii_digit).count();
        let (number, rest) = part.split_at(digits);
        if let Ok(number) = number.parse::<usize>() {
            if rest.starts_with('+') {
                return None;
            }
            used = used.max(number);
        }
    }
    Some(used)
}

/// `/usercard <name>`, for the one person here who has that name.
fn open_user_card(host: &mut dyn CommandHost, ctx: &CommandContext) -> bool {
    let words = &ctx.words[1..];
    let Some(channel) = host.session().state.channel(&ctx.channel) else {
        return false;
    };
    if words.is_empty() {
        // The usage.
        return false;
    }
    // The card's own "Copy ID" gives the number alone.
    if channel.platform() == Platform::Kick
        && let Some(id) = words[0].strip_prefix("id:")
    {
        match kick::user_id(id) {
            Some(id) => {
                let user = format!("id:{}", Platform::Kick.key(&id.to_string()));
                host.open_user_card(ctx.split, &user, &ctx.channel);
            }
            None => {
                let text = format!("\"{id}\" isn't the ID of someone on Kick.");
                host.add_system_message(&ctx.channel, &text);
            }
        }
        return true;
    }
    match people::find(channel, words, &[]) {
        Ok((person, n)) if n == words.len() => {
            host.open_user_card(ctx.split, &format!("id:{}", person.id), &ctx.channel);
        }
        // The other word is the channel.
        Ok(_) => return false,
        // Nobody shares names on Kick, so it can say who that is.
        Err(_) if words.len() == 1 && channel.platform() == Platform::Kick => {
            host.open_user_card(ctx.split, &plain_name(&words[0]), &ctx.channel);
        }
        Err(why) => host.add_system_message(&ctx.channel, &why),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_commands_that_drop_words_are_refused() {
        let custom = [
            Command::new("/t", "/timeout {1} 10m"),
            Command::new("/t2", "/timeout {1} {2;10m}"),
            Command::new("/b", "/ban {1+}"),
            Command::new("/hi", "hello {1}"),
            Command::new("/h", "/hide {1}"),
            Command::new("/uh", "/unhide {1}"),
        ];
        let refused = |channel: &str, text: &str| left_out(&custom, channel, text).is_some();
        let key = "youtube:@owner";
        assert!(refused(key, "/t Bob Smith"));
        assert!(refused(key, "/t2 Bob Smith 5m"));
        assert!(refused(key, "/h Bob Smith"));
        assert!(refused(key, "/uh Bob Smith"));
        for text in [
            "/t Bob",
            "/t2 Bob 5m",
            "/b Bob Smith",
            "/hi Bob Smith",
            "/h Bob",
            "/t id:UC1 what they wrote",
            "/timeout Bob Smith",
            "hi there",
            "",
        ] {
            assert!(!refused(key, text), "{text}");
        }
        assert!(!refused("owner", "/t bob spam"));
        assert!(!refused("owner", "/h bob spam"));
        assert!(!refused("kick:owner", "/t bob spam"));
    }
}
