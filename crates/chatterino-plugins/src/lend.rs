//! Lending the running app to Lua for the length of one call.
//!
//! The renderer owns the chats, the layout and everything else plugins work
//! on, and calls into Lua from the middle of its own code with `&mut self`.
//! `Lua::scope` takes that reference as a value that expires when the call
//! ends. Every function of the API borrows it from there, for as long as it
//! needs it and no longer: the app may call other plugins, or the same one
//! again, while it is borrowed, and that call lends the same thing further.

use std::cell::RefCell;
use std::rc::Rc;

use mlua::{AnyUserData, Lua};

use crate::PluginHost;
use crate::state::{Plugin, plugin_of};

/// Turns the renderer into the host plugins work with.
pub type Adapt<H> = fn(&mut H, &mut dyn FnMut(&mut dyn PluginHost));

/// A renderer on its way into Lua. Without its type, so that what calls
/// plugins isn't compiled once per renderer.
pub(crate) trait Lend {
    /// Runs `call` with this lent to `plugin`.
    fn lend(
        &mut self,
        plugin: &Plugin,
        call: &mut dyn FnMut(&Lua) -> mlua::Result<()>,
    ) -> mlua::Result<()>;

    /// The host, for our own use between calls into Lua.
    fn host(&mut self, f: &mut dyn FnMut(&mut dyn PluginHost));
}

pub(crate) struct Renderer<'a, H> {
    pub renderer: &'a mut H,
    pub adapt: Adapt<H>,
}

type With = dyn Fn(&AnyUserData, &mut dyn FnMut(&mut dyn PluginHost)) -> mlua::Result<()>;

/// What a plugin's functions find the host with.
pub(crate) struct Lent {
    renderer: AnyUserData,
    with: Box<With>,
}

/// Puts back what was lent before, also when a panic comes through.
struct Restore<'a> {
    lent: &'a RefCell<Option<Rc<Lent>>>,
    before: Option<Rc<Lent>>,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        self.lent.replace(self.before.take());
    }
}

impl<H: 'static> Lend for Renderer<'_, H> {
    fn lend(
        &mut self,
        plugin: &Plugin,
        call: &mut dyn FnMut(&Lua) -> mlua::Result<()>,
    ) -> mlua::Result<()> {
        let adapt = self.adapt;
        let renderer = &mut *self.renderer;
        let lua = plugin.lua();
        lua.scope(|scope| {
            let renderer = scope.create_any_userdata_ref_mut(renderer)?;
            let with = move |renderer: &AnyUserData, f: &mut dyn FnMut(&mut dyn PluginHost)| {
                renderer.borrow_mut_scoped::<H, _>(|renderer| adapt(renderer, f))
            };
            let _restore = Restore {
                before: plugin.lent.replace(Some(Rc::new(Lent {
                    renderer,
                    with: Box::new(with),
                }))),
                lent: &plugin.lent,
            };
            call(lua)
        })
    }

    fn host(&mut self, f: &mut dyn FnMut(&mut dyn PluginHost)) {
        (self.adapt)(self.renderer, f);
    }
}

fn unreachable() -> mlua::Error {
    mlua::Error::runtime("Chatterino can't be reached right now")
}

/// Runs `f` with the host the plugin of `lua` was lent. Lua must not be
/// called from `f`: the host is taken meanwhile.
pub(crate) fn with_host<R>(lua: &Lua, f: impl FnOnce(&mut dyn PluginHost) -> R) -> mlua::Result<R> {
    let plugin = plugin_of(lua)?;
    plugin.check()?;
    let lent = plugin.lent.borrow().clone().ok_or_else(unreachable)?;
    let mut f = Some(f);
    let mut result = None;
    (lent.with)(&lent.renderer, &mut |host| {
        if let Some(f) = f.take() {
            result = Some(f(host));
        }
    })
    .map_err(|_| unreachable())?;
    result.ok_or_else(unreachable)
}
