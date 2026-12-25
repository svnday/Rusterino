//! Built-in commands and the glue between the input box and
//! [`CommandController`].
//!
//! The commands reach the renderer they run in through [`CommandHost`],
//! so both renderers run the same ones.
//!
//! Ported from `controllers/commands/CommandController.cpp`. Each group of
//! built-ins lives in its own file, like `controllers/commands/builtin/**`
//! in C++; add a file and register its commands in [`register_builtins`].

mod channel;
mod chat_settings;
mod kick;
mod misc;
mod moderation;
mod participation;
pub mod pin;
mod reply;
mod site;
mod technorino;
mod twitch;
mod youtube;

use std::path::Path;

use chatterino_core::Channel;
use chatterino_core::commands::{Command, CommandController, CommandEnv, CommandsFile, Execution};
use chatterino_core::layout::SplitId;
use chatterino_core::platform::Platform;
use chatterino_settings::files::{self, Loaded};
use chatterino_settings::keys;

use crate::Session;
pub(crate) use site::check_no_command;

/// The renderer a built-in runs in: the session every command works on,
/// and the few things only a UI can do. A hook the renderer has no UI for
/// keeps its default, which does nothing.
pub trait CommandHost {
    fn session(&self) -> &Session;

    fn session_mut(&mut self) -> &mut Session;

    /// The command controller [`run_input`] looks typed text up in.
    fn commands(&self) -> &Commands;

    /// Adds a system message to a channel (`Channel::addSystemMessage`).
    fn add_system_message(&mut self, channel: &str, text: &str) {
        if let Some(channel) = self.session_mut().state.channel_mut(channel) {
            channel.push(chatterino_core::Message::system(text));
        }
    }

    /// `TwitchChannel::sendMessage` and `TwitchChannel::sendReply`: sends
    /// `message` to the channel, as a reply when `reply_to` names a
    /// message.
    fn send_reply(&mut self, channel: &str, message: &str, reply_to: Option<&str>) {
        self.session_mut().send_reply(channel, message, reply_to);
    }

    /// A split showing this channel: the focused one if it does.
    fn split_showing(&self, _channel: &str) -> Option<SplitId> {
        None
    }

    /// The main window's selected split
    /// (`SplitContainer::getSelectedSplit` of its selected tab).
    fn main_selected_split(&mut self) -> Option<SplitId> {
        None
    }

    /// Opens `user`'s card for `channel`, linked to `split`.
    fn open_user_card(&mut self, _split: SplitId, _user: &str, _channel: &str) {}

    /// `WindowManager::openInPopup`: the channel in a new popup window.
    fn open_in_popup(&mut self, _channel: &str) {}

    /// `Split::popup`: the split's channel in a new popup window.
    fn popup_split(&mut self, _split: SplitId) {}

    /// `openStreamlinkForChannelOrUrl` for a Twitch channel or any link.
    fn open_streamlink(&mut self, _channel_or_url: &str) {}

    /// Puts `text` on the clipboard (`crossPlatformCopy`).
    fn copy_text(&mut self, _text: String) {}

    /// Hides the messages `split` shows now; new ones still appear
    /// (`ChannelView::clearMessages`).
    fn clear_messages(&mut self, _split: SplitId) {}
}

/// What a built-in gets, like the C++ `CommandContext`.
pub struct CommandContext {
    /// The typed words, the command name first.
    pub words: Vec<String>,
    /// The channel the command was typed in.
    pub channel: String,
    /// The split whose input box it was typed in.
    pub split: SplitId,
}

/// A built-in command. Returns text to send as a chat message, usually
/// empty.
pub type Builtin = fn(&mut dyn CommandHost, &CommandContext) -> String;

pub type Commands = CommandController<Builtin>;

/// `TWITCH_WHISPER_COMMANDS`.
const TWITCH_WHISPER_COMMANDS: [&str; 2] = ["/w", ".w"];

/// Registers the built-in commands, in the order of the C++ constructor
/// (that order is also the tab completion order).
pub fn register_builtins(commands: &mut Commands) {
    // Deprecated commands.
    commands.register("/ignore", twitch::ignore_user);
    commands.register("/unignore", twitch::unignore_user);
    commands.register("/follow", misc::follow);
    commands.register("/unfollow", misc::unfollow);

    // Supported commands.
    commands.register("/uptime", misc::uptime);
    commands.register("/block", twitch::block_user);
    commands.register("/unblock", twitch::unblock_user);
    commands.register("/importchatty", technorino::import_chatty);
    commands.register("/hide", technorino::hide_user);
    commands.register("/unhide", technorino::unhide_user);
    commands.register("/user", misc::user);
    commands.register("/usercard", misc::open_usercard);
    commands.register("/requests", misc::requests);
    commands.register("/lowtrust", misc::lowtrust);
    commands.register("/logs", technorino::open_logs);
    commands.register("/chatters", twitch::chatters);
    commands.register("/mods", technorino::get_moderators);
    commands.register("/clip", channel::clip);
    commands.register("/marker", channel::marker);
    commands.register("/popout", misc::popout);
    commands.register("/popup", misc::popup);
    commands.register("/streamlink", misc::streamlink);
    commands.register("/clearmessages", misc::clearmessages);
    commands.register("/settitle", channel::set_title);
    commands.register("/setgame", channel::set_game);
    commands.register("/openurl", misc::open_url);
    commands.register("/raw", misc::send_raw_message);
    #[cfg(debug_assertions)]
    commands.register("/fakemsg", misc::inject_fake_message);
    commands.register("/reply", reply::send_reply);
    commands.register("/copy", misc::copy_to_clipboard);
    commands.register("/color", twitch::update_user_color);
    commands.register("/clear", moderation::delete_all_messages);
    commands.register("/delete", moderation::delete_one_message);
    commands.register("/mod", moderation::add_moderator);
    commands.register("/unmod", moderation::remove_moderator);
    commands.register("/announce", channel::announce);
    commands.register("/announceblue", channel::announce_blue);
    commands.register("/announcegreen", channel::announce_green);
    commands.register("/announceorange", channel::announce_orange);
    commands.register("/announcepurple", channel::announce_purple);
    commands.register("/vip", moderation::add_vip);
    commands.register("/unvip", moderation::remove_vip);
    commands.register("/founders", technorino::get_founders);
    commands.register("/unban", moderation::unban_user);
    commands.register("/untimeout", moderation::unban_user);
    commands.register("/raid", channel::start_raid);
    commands.register("/unraid", channel::cancel_raid);
    commands.register("/emoteonly", chat_settings::emote_only);
    commands.register("/emoteonlyoff", chat_settings::emote_only_off);
    commands.register("/subscribers", chat_settings::subscribers);
    commands.register("/subscribersoff", chat_settings::subscribers_off);
    commands.register("/slow", chat_settings::slow);
    commands.register("/slowoff", chat_settings::slow_off);
    commands.register("/followers", chat_settings::followers);
    commands.register("/followersoff", chat_settings::followers_off);
    commands.register("/uniquechat", chat_settings::unique_chat);
    commands.register("/r9kbeta", chat_settings::unique_chat);
    commands.register("/uniquechatoff", chat_settings::unique_chat_off);
    commands.register("/r9kbetaoff", chat_settings::unique_chat_off);
    commands.register("/timeout", moderation::send_timeout);
    commands.register("/ban", moderation::send_ban);
    commands.register("/banid", moderation::send_ban_by_id);
    commands.register("/warn", moderation::send_warn);
    commands.register("/monitor", moderation::monitor_user);
    commands.register("/restrict", moderation::restrict_user);
    commands.register("/unmonitor", moderation::unmonitor_user);
    commands.register("/unrestrict", moderation::unrestrict_user);
    for name in TWITCH_WHISPER_COMMANDS {
        commands.register(name, twitch::send_whisper);
    }
    commands.register("/vips", technorino::get_vips);
    commands.register("/commercial", channel::start_commercial);
    commands.register("/shield", moderation::shield_mode_on);
    commands.register("/shieldoff", moderation::shield_mode_off);
    commands.register("/shoutout", channel::send_shoutout);
    commands.register("/poll", participation::create_poll);
    commands.register("/cancelpoll", participation::cancel_poll);
    commands.register("/endpoll", participation::end_poll_command);
    commands.register("/prediction", participation::create_prediction);
    commands.register("/lockprediction", participation::lock_prediction);
    commands.register("/cancelprediction", participation::cancel_prediction);
    commands.register("/completeprediction", participation::complete_prediction);
    commands.register("/pin", pin::pin);
    commands.register("/unpin", pin::unpin);
}

/// Builds the command controller with the built-ins and the user's custom
/// commands from `commands.json`.
pub fn load() -> Commands {
    let mut commands = Commands::default();
    register_builtins(&mut commands);
    if let Some(custom) = crate::settings_dir().and_then(|dir| read(&dir)) {
        commands.set_custom_commands(custom);
    }
    commands
}

/// The commands in `commands.json` in the settings folder `dir`.
fn read(dir: &Path) -> Option<Vec<Command>> {
    match files::load(&dir.join(FILE_NAME), parse) {
        Loaded::Found(file) => Some(file.commands),
        Loaded::Missing | Loaded::Damaged(_) => None,
    }
}

fn parse(text: &str) -> Result<CommandsFile, String> {
    serde_json::from_str(text).map_err(|err| err.to_string())
}

/// `CommandController::save`: writes the custom commands to
/// `commands.json`.
pub fn save(commands: &Commands) {
    if let Some(dir) = crate::settings_dir() {
        write(&dir, commands.custom_commands());
    }
}

/// Writes `commands.json` in the settings folder `dir`, if it changes
/// (`SaveMethod::OnlySaveIfChanged`). The old one becomes a backup.
pub(crate) fn write(dir: &Path, commands: &[Command]) {
    let path = dir.join(FILE_NAME);
    let file = CommandsFile {
        commands: commands.to_vec(),
    };
    let json = match serde_json::to_string_pretty(&file) {
        Ok(json) => json,
        Err(err) => {
            tracing::warn!("could not serialize the commands: {err}");
            return;
        }
    };
    if let Err(err) = files::save(&path, &json, |old| parse(old).is_ok()) {
        tracing::warn!("could not write {}: {err}", path.display());
    }
}

/// Lives next to `settings.json`, like `Paths::settingsDirectory`. The file
/// has the C++ format, so a `commands.json` copied from Chatterino works as
/// is.
pub(crate) const FILE_NAME: &str = "commands.json";

/// The commands tab completion offers: custom, then built-in, then
/// Twitch's (`CommandSource::initializeItems`).
pub fn completion_items(commands: &Commands) -> Vec<chatterino_core::completion::CommandItem> {
    chatterino_core::completion::command_items(
        commands.custom_commands().iter().map(|c| c.name.as_str()),
        commands.builtin_names().iter().map(String::as_str),
    )
}

/// `{stream.game}` and `{stream.title}` of a channel, while it is live.
fn stream_of(channel: Option<&Channel>) -> (Option<String>, Option<String>) {
    let status = channel.map(|c| &c.live.status).filter(|s| s.live);
    // Not every site says all of it.
    let known = |text: &str| Some(text.to_owned()).filter(|text| !text.is_empty());
    (
        status.and_then(|s| known(&s.game)),
        status.and_then(|s| known(&s.title)),
    )
}

/// The values custom command `{variables}` refer to.
pub fn command_env(session: &Session, channel_name: &str) -> CommandEnv {
    let channel = session.state.channel(channel_name);
    // Who the user is on the chat's site.
    let me = match Platform::of(channel_name) {
        Platform::Twitch => {
            (session.account.as_ref()).map(|a| (a.user_id.clone(), a.login.clone()))
        }
        Platform::Kick => {
            let me = session.kick_account.me();
            me.map(|me| (me.user_id.to_string(), me.name.clone()))
        }
        Platform::YouTube => {
            let me = session.youtube_account.channel();
            me.map(|me| (me.id.clone(), me.title.clone()))
        }
    };
    let (my_id, my_name) = me.unwrap_or_default();
    let (stream_game, stream_title) = stream_of(channel);
    CommandEnv {
        channel_name: channel_name.to_owned(),
        channel_id: channel.and_then(|c| c.room_state.room_id.clone()),
        stream_game,
        stream_title,
        my_id,
        my_name,
        message: None,
    }
}

/// `execCommand` then `sendMessage`: runs `text` as it was typed in
/// `split`'s input box for `channel`. A built-in runs on the host; what it
/// returns, or the text itself when it is no built-in, is then sent to the
/// channel, as a reply when `reply_to` names a message
/// (`SplitInput::handleSendMessage`).
pub fn run_input(
    host: &mut dyn CommandHost,
    channel: &str,
    split: SplitId,
    text: &str,
    reply_to: Option<&str>,
) {
    let env = command_env(host.session(), channel);
    let text = site::typed(channel, text);
    if let Some(why) = site::left_out(host.commands().custom_commands(), channel, &text) {
        host.add_system_message(channel, &why);
        return;
    }
    let send = match host.commands().exec_command(&text, &env, false) {
        Execution::Send(text) => text,
        Execution::Builtin { command, words } => {
            let ctx = CommandContext {
                words,
                channel: channel.to_owned(),
                split,
            };
            if site::run(host, &ctx) {
                return;
            }
            command(host, &ctx)
        }
    };
    host.send_reply(channel, &send, reply_to);
}

/// The logs page for `user` in `channel` (Technorino's Logs button and
/// `/logs`), from the `/misc/logsUrl` template with `{channel}` and
/// `{user}`; an empty template means [`keys::DEFAULT_LOGS_URL`].
pub fn logs_url(template: &str, channel: &str, user: &str) -> String {
    let template = if template.trim().is_empty() {
        keys::DEFAULT_LOGS_URL
    } else {
        template.trim()
    };
    let encode = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    template
        .replace("{channel}", &encode(channel))
        .replace("{user}", &encode(user))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_can_name_the_stream() {
        let mut channel = Channel::new("streamer");
        let expand = |channel: &Channel, text: &str| {
            let (stream_game, stream_title) = stream_of(Some(channel));
            let env = CommandEnv {
                stream_game,
                stream_title,
                ..CommandEnv::default()
            };
            let mut commands = Commands::default();
            commands.set_custom_commands(vec![Command::new("!game", text)]);
            match commands.exec_command("!game", &env, false) {
                Execution::Send(text) => text,
                Execution::Builtin { .. } => panic!("not a built-in"),
            }
        };
        let status = &mut channel.live.status;
        status.game = "Chess".to_owned();
        status.title = "Blitz".to_owned();
        // The last one stays known while the channel is offline.
        assert_eq!(
            expand(&channel, "{stream.game;nothing} {stream.title}"),
            "nothing "
        );
        channel.live.status.live = true;
        let playing = "Playing {stream.game}: {stream.title;nothing}";
        assert_eq!(expand(&channel, playing), "Playing Chess: Blitz");
        // Not every site says what is played.
        channel.live.status.game = String::new();
        assert_eq!(expand(&channel, "{stream.game;something}"), "something");
        assert_eq!(stream_of(None), (None, None));
    }

    #[test]
    fn a_damaged_file_is_kept_and_its_backup_used() {
        let dir = std::env::temp_dir().join(format!("commands-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let command = |name: &str| Command {
            name: name.to_owned(),
            func: "text".to_owned(),
            ..Command::default()
        };
        let names = || -> Vec<String> {
            let commands = read(&dir).unwrap_or_default();
            commands.into_iter().map(|c| c.name).collect()
        };
        // Edited by hand: a comma too many. Ok in the settings saves the
        // empty list.
        let broken = r#"{"commands":[{"name":"/x","func":"y"},]}"#;
        std::fs::write(&path, broken).unwrap();
        assert!(names().is_empty());
        write(&dir, &[]);
        let aside = dir.join("commands.unreadable.json");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), broken);

        write(&dir, &[command("/a")]);
        write(&dir, &[command("/a"), command("/b")]);
        assert_eq!(names(), ["/a", "/b"]);
        std::fs::write(&path, "").unwrap();
        assert_eq!(names(), ["/a"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logs_urls_fill_the_template() {
        assert_eq!(
            logs_url("", "forsen", "a b"),
            "https://lurkology.com/logs?c=forsen&u=a%20b"
        );
        assert_eq!(
            logs_url("https://x.test/{channel}/{user}", "#c", "u"),
            "https://x.test/%23c/u"
        );
    }
}
