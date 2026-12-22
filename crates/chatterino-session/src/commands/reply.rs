//! Ported from `controllers/commands/builtin/twitch/SendReply.cpp`.

use chatterino_core::commands::strip_channel_name;

use super::CommandContext;
use super::CommandHost;

/// `/reply <username> <message>`: replies to that user's newest message in
/// this channel.
pub fn send_reply(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let is_twitch = app
        .session()
        .state
        .channel(&ctx.channel)
        .is_some_and(chatterino_core::Channel::is_twitch);
    if !is_twitch {
        app.add_system_message(
            &ctx.channel,
            "The /reply command only works in Twitch channels.",
        );
        return String::new();
    }
    if ctx.words.len() < 3 {
        app.add_system_message(&ctx.channel, "Usage: /reply <username> <message>");
        return String::new();
    }
    let username = strip_channel_name(&ctx.words[1]);
    let Some(channel) = app.session().state.channel(&ctx.channel) else {
        return String::new();
    };
    let found = channel
        .messages
        .iter()
        .rev()
        .find(|m| {
            m.sender
                .login
                .as_deref()
                .is_some_and(|login| login.eq_ignore_ascii_case(username))
        })
        .cloned();
    let Some(msg) = found else {
        app.add_system_message(&ctx.channel, "A message from that user wasn't found.");
        return String::new();
    };
    let Some(id) = msg.id.as_ref().map(ToString::to_string) else {
        return String::new();
    };
    // The C++ prepares a thread here, but only holds it weakly, so it is
    // gone again at once: the thread is made when the reply comes back and
    // finds its root in the channel.
    let reply = ctx.words[2..].join(" ");
    app.send_reply(&ctx.channel, &reply, Some(&id));
    String::new()
}
