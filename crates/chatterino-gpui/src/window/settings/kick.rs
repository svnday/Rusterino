//! The Kick page: signing in and out. What it says and does is the shared
//! [`chatterino_session::settings_pages::kick`]; this draws it.

use chatterino_session::settings_pages::kick::{self, Action};
use gpui::{AnyElement, ClipboardItem, Context, div, prelude::*};

use super::SettingsWindow;
use super::site_page::column;

impl SettingsWindow {
    pub(super) fn kick_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(chat) = self.chat.upgrade() else {
            return div().into_any_element();
        };
        let parts = kick::parts(&chat.read(cx).session.kick_account, &self.kick);
        let mut column = column();
        for (n, part) in parts.into_iter().enumerate() {
            column = column.child(self.site_part("kick", n, part, Self::run_kick, cx));
        }
        div()
            .id("kick-page")
            .size_full()
            .overflow_y_scroll()
            .child(column)
            .into_any_element()
    }

    /// Does what a button of the page says; the main window shows it right
    /// away.
    fn run_kick(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(chat) = self.chat.upgrade() else {
            return;
        };
        let state = &mut self.kick;
        let copy = chat.update(cx, |chat, cx| {
            let copy = state.run(&mut chat.session.kick_account, action);
            chat.tick(cx);
            copy
        });
        if let Some(text) = copy {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        cx.notify();
    }
}
