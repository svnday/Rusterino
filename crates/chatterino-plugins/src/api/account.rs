//! `c2.current_account` and `c2.TwitchAccount`, ported from
//! `api/Accounts.cpp` and `api/TwitchAccountRef.cpp`.
//!
//! The token and the client ID stay out of reach.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value};

use crate::Account;
use crate::lend::with_host;
use crate::sandbox::function;

/// `ANONYMOUS_USERNAME`
const ANONYMOUS_LOGIN: &str = "justinfan64537";

/// The C++ class holds a weak pointer to an account of the user's list, or
/// to the one without a login (`None`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct AccountRef(Option<Account>);

impl AccountRef {
    fn is_valid(&self, lua: &Lua) -> mlua::Result<bool> {
        let Some(account) = &self.0 else {
            return Ok(true);
        };
        with_host(lua, |host| {
            // One from the environment isn't in the list.
            host.account().as_ref() == Some(account) || host.has_account(&account.login)
        })
    }

    /// `TwitchAccountRef::shared`.
    fn shared(&self, lua: &Lua) -> mlua::Result<Option<&Account>> {
        if self.is_valid(lua)? {
            Ok(self.0.as_ref())
        } else {
            Err(mlua::Error::runtime("Expired account"))
        }
    }

    fn login(&self, lua: &Lua) -> mlua::Result<String> {
        let account = self.shared(lua)?;
        Ok(account
            .map_or(ANONYMOUS_LOGIN, |account| &account.login)
            .to_owned())
    }
}

impl UserData for AccountRef {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |lua, this, ()| this.login(lua));
        methods.add_meta_method(MetaMethod::Eq, |_, this, other: Value| {
            let other = other.as_userdata();
            Ok(other
                .and_then(|other| other.borrow::<AccountRef>().ok())
                .is_some_and(|other| *other == *this))
        });

        methods.add_method("is_valid", |lua, this, ()| this.is_valid(lua));
        methods.add_method("login", |lua, this, ()| this.login(lua));
        methods.add_method("id", |lua, this, ()| {
            let account = this.shared(lua)?;
            Ok(account
                .map(|account| account.id.clone())
                .unwrap_or_default())
        });
        methods.add_method("is_anon", |lua, this, ()| Ok(this.shared(lua)?.is_none()));
        // As Chatterino's: known once one of the account's own messages
        // was read.
        methods.add_method("color", |lua, this, ()| {
            let Some(account) = this.shared(lua)? else {
                return Ok(None);
            };
            with_host(lua, |host| {
                let color = host.state().color_of(&account.login)?;
                Some(format!("#ff{:02x}{:02x}{:02x}", color.0, color.1, color.2))
            })
        });
    }
}

pub(super) fn install(lua: &Lua, c2: &Table) -> mlua::Result<()> {
    c2.set("TwitchAccount", lua.create_proxy::<AccountRef>()?)?;
    c2.set(
        "current_account",
        function(lua, |lua, _, ()| {
            with_host(lua, |host| AccountRef(host.account()))
        })?,
    )
}
