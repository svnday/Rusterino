//! `c2.Channel`, ported from `api/ChannelRef.cpp`.

use chatterino_core::{Channel, ChatState};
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

    /// `ChannelRef::strong`.
    fn strong<R>(&self, lua: &Lua, f: impl FnOnce(&Channel) -> R) -> mlua::Result<R> {
        with_host(lua, |host| self.find(host.state()).map(f))?.ok_or_else(|| {
            mlua::Error::runtime(
                "Expired c2.Channel used - use c2.Channel:is_valid() to check validity",
            )
        })
    }
}

/// `cleanChannelName`: lowercase, without a `#`.
fn clean_channel_name(name: &str) -> String {
    name.strip_prefix('#').unwrap_or(name).to_lowercase()
}

impl UserData for ChannelRef {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(mlua::MetaMethod::ToString, |lua, this, ()| {
            let open = with_host(lua, |host| this.find(host.state()).is_some())?;
            Ok(if open {
                format!("<c2.Channel {}>", this.name)
            } else {
                "<c2.Channel expired>".to_owned()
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
            this.strong(lua, |channel| channel.name.clone())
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

        methods.add_function("by_name", |lua, name: String| {
            let name = clean_channel_name(&name);
            with_host(lua, |host| host.state().channel(&name).map(ChannelRef::of))
        });
    }
}

pub(super) fn install(lua: &Lua, c2: &Table) -> mlua::Result<()> {
    c2.set("Channel", lua.create_proxy::<ChannelRef>()?)
}
