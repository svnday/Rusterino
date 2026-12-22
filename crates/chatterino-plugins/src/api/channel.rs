//! `c2.Channel`, ported from `api/ChannelRef.cpp`.

use chatterino_core::live::StreamStatus;
use chatterino_core::platform::{Platform, split_key};
use chatterino_core::{
    AUTOMOD_CHANNEL, Channel, ChatState, LIVE_CHANNEL, MENTIONS_CHANNEL, WHISPERS_CHANNEL,
};
use mlua::{Lua, Table, UserData, UserDataMethods, Value, Variadic};

use crate::lend::with_host;

/// `Channel::Type`, with the C++ order (plugins see the numbers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ChannelType {
    #[default]
    None,
    Direct,
    Twitch,
    TwitchWhispers,
    TwitchWatching,
    TwitchMentions,
    TwitchLive,
    TwitchAutomod,
    TwitchEnd,
    Kick,
    Misc,
    Multi,
}

impl ChannelType {
    /// Every type with its `c2.ChannelType` key.
    pub const ALL: [(&'static str, ChannelType); 12] = [
        ("None", ChannelType::None),
        ("Direct", ChannelType::Direct),
        ("Twitch", ChannelType::Twitch),
        ("TwitchWhispers", ChannelType::TwitchWhispers),
        ("TwitchWatching", ChannelType::TwitchWatching),
        ("TwitchMentions", ChannelType::TwitchMentions),
        ("TwitchLive", ChannelType::TwitchLive),
        ("TwitchAutomod", ChannelType::TwitchAutomod),
        ("TwitchEnd", ChannelType::TwitchEnd),
        ("Kick", ChannelType::Kick),
        ("Misc", ChannelType::Misc),
        ("Multi", ChannelType::Multi),
    ];

    fn of(channel: &Channel) -> Self {
        match (channel.name.as_str(), channel.platform()) {
            (WHISPERS_CHANNEL, _) => Self::TwitchWhispers,
            (MENTIONS_CHANNEL, _) => Self::TwitchMentions,
            (LIVE_CHANNEL, _) => Self::TwitchLive,
            (AUTOMOD_CHANNEL, _) => Self::TwitchAutomod,
            (_, Platform::Kick) => Self::Kick,
            (_, Platform::Twitch) if channel.is_twitch() => Self::Twitch,
            // The activity feed and YouTube, which C++ doesn't have.
            _ => Self::Misc,
        }
    }

    /// `Channel::isTwitchChannel`: also Twitch's special chats.
    fn is_twitch(self) -> bool {
        (Self::Twitch as u8..Self::TwitchEnd as u8).contains(&(self as u8))
    }
}

/// The C++ class holds a weak pointer. This is what that comes to: the name,
/// and the number of the channel that had it, because one that is closed and
/// opened again is another channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChannelRef {
    name: String,
    /// 0, which no channel has, if there was none.
    number: u64,
}

impl ChannelRef {
    fn of(channel: &Channel) -> Self {
        Self {
            name: channel.name.clone(),
            number: channel.message_log().channel,
        }
    }

    /// The open channel `name`, or an expired one of that name.
    pub fn open(lua: &Lua, name: &str) -> mlua::Result<Self> {
        with_host(lua, |host| {
            host.state().channel(name).map_or_else(
                || Self {
                    name: name.to_owned(),
                    number: 0,
                },
                Self::of,
            )
        })
    }

    fn find<'a>(&self, state: &'a ChatState) -> Option<&'a Channel> {
        let channel = state.channel(&self.name)?;
        (channel.message_log().channel == self.number).then_some(channel)
    }

    /// `ChannelRef::twitch`.
    fn twitch<R>(&self, lua: &Lua, f: impl FnOnce(&Channel) -> R) -> mlua::Result<R> {
        let channel = |state| self.find(state).filter(|channel| channel.is_twitch());
        with_host(lua, |host| channel(host.state()).map(f))?.ok_or_else(|| {
            mlua::Error::runtime(
                "Expired or non-twitch c2.Channel used - use c2.Channel:is_valid() and \
                 c2.Channe:is_twitch_channel()",
            )
        })
    }

    /// `ChannelRef::strong`.
    fn strong<R>(&self, lua: &Lua, f: impl FnOnce(&Channel) -> R) -> mlua::Result<R> {
        with_host(lua, |host| self.find(host.state()).map(f))?.ok_or_else(|| {
            mlua::Error::runtime(
                "Expired c2.Channel used - use c2.Channel:is_valid() to check validity",
            )
        })
    }
}

/// `Channel::getName`: without the site, which C++ doesn't put there.
fn name(channel: &Channel) -> &str {
    split_key(&channel.name).1
}

/// `TwitchChannel::getDisplayName`: the login, in the letter case its owner
/// chose. A name in another script isn't shown here.
fn display_name(channel: &Channel) -> &str {
    let (name, shown) = (name(channel), channel.live.display_name.as_str());
    let other_script = channel.is_twitch() && !shown.eq_ignore_ascii_case(name);
    if shown.is_empty() || other_script {
        name
    } else {
        shown
    }
}

/// `toTable(TwitchChannel::RoomModes)`
fn room_modes(lua: &Lua, modes: &RoomState) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.raw_set("subscriber_only", modes.subs_only.unwrap_or(false))?;
    table.raw_set("unique_chat", modes.r9k.unwrap_or(false))?;
    table.raw_set("emotes_only", modes.emote_only.unwrap_or(false))?;
    let follower_only = modes.followers_only.filter(|minutes| *minutes >= 0);
    table.raw_set("follower_only", follower_only)?;
    // Its docs say nil when off, but it is 0.
    table.raw_set("slow_mode", modes.slow.unwrap_or(0))?;
    Ok(table)
}

/// `toTable(TwitchChannel::StreamStatus)`
fn stream_status(lua: &Lua, status: &StreamStatus) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.raw_set("live", status.live)?;
    table.raw_set("viewer_count", status.viewer_count)?;
    table.raw_set("title", status.title.as_str())?;
    table.raw_set("game_name", status.game.as_str())?;
    table.raw_set("game_id", status.game_id.as_str())?;
    table.raw_set("uptime", status.uptime_seconds)?;
    Ok(table)
}

/// `cleanChannelName`: lowercase, without a `#`.
fn clean_channel_name(name: &str) -> String {
    name.strip_prefix('#').unwrap_or(name).to_lowercase()
}

impl UserData for ChannelRef {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(mlua::MetaMethod::ToString, |lua, this, ()| {
            with_host(lua, |host| match this.find(host.state()) {
                Some(channel) => format!("<c2.Channel {}>", name(channel)),
                None => "<c2.Channel expired>".to_owned(),
            })
        });
        methods.add_meta_method(mlua::MetaMethod::Eq, |_, this, other: Value| {
            let other = other.as_userdata();
            Ok(other
                .and_then(|other| other.borrow::<ChannelRef>().ok())
                .is_some_and(|other| *other == *this))
        });

        methods.add_method("is_valid", |lua, this, ()| {
            with_host(lua, |host| this.find(host.state()).is_some())
        });
        methods.add_method("get_name", |lua, this, ()| {
            this.strong(lua, |channel| name(channel).to_owned())
        });
        methods.add_method("get_type", |lua, this, ()| {
            this.strong(lua, |channel| ChannelType::of(channel) as i64)
        });
        methods.add_method("get_display_name", |lua, this, ()| {
            this.strong(lua, |channel| display_name(channel).to_owned())
        });
        methods.add_method("is_twitch_channel", |lua, this, ()| {
            this.strong(lua, |channel| ChannelType::of(channel).is_twitch())
        });

        methods.add_method(
            "send_message",
            |lua, this, (text, rest): (mlua::LuaString, Variadic<bool>)| {
                this.strong(lua, |_| ())?;
                let text = text.to_string_lossy().replace('\n', " ");
                let execute = rest.first().copied().unwrap_or(false);
                with_host(lua, |host| host.send_message(&this.name, &text, execute))
            },
        );
        methods.add_method("add_system_message", |lua, this, text: mlua::LuaString| {
            this.strong(lua, |_| ())?;
            let text = text.to_string_lossy().replace('\n', " ");
            with_host(lua, |host| host.add_system_message(Some(&this.name), &text))
        });

        methods.add_method("get_room_modes", |lua, this, ()| {
            let modes = this.twitch(lua, |channel| channel.room_state.clone())?;
            room_modes(lua, &modes)
        });
        methods.add_method("get_stream_status", |lua, this, ()| {
            let status = this.twitch(lua, |channel| channel.live.status.clone())?;
            stream_status(lua, &status)
        });
        methods.add_method("get_twitch_id", |lua, this, ()| {
            this.twitch(lua, |channel| {
                channel.room_state.room_id.clone().unwrap_or_default()
            })
        });
        methods.add_method("is_broadcaster", |lua, this, ()| {
            this.twitch(lua, |channel| channel.is_broadcaster)
        });
        methods.add_method("is_mod", |lua, this, ()| {
            this.twitch(lua, |channel| channel.is_mod)
        });
        methods.add_method("is_vip", |lua, this, ()| {
            this.twitch(lua, |channel| channel.is_vip)
        });

        methods.add_function("by_name", |lua, name: String| {
            // `getChannelOrEmpty` knows Twitch's chats only.
            let name = clean_channel_name(&name);
            with_host(lua, |host| {
                let channel = host.state().channel(&name);
                let twitch = channel.filter(|channel| ChannelType::of(channel).is_twitch());
                twitch.map(ChannelRef::of)
            })
        });
        methods.add_function("by_twitch_id", |lua, id: String| {
            with_host(lua, |host| {
                let mut twitch = host.state().channels.iter().filter(|c| c.is_twitch());
                let channel = twitch.find(|c| c.room_state.room_id.as_ref() == Some(&id));
                channel.map(ChannelRef::of)
            })
        });
    }
}

pub(super) fn install(lua: &Lua, c2: &Table) -> mlua::Result<()> {
    c2.set("Channel", lua.create_proxy::<ChannelRef>()?)
}
