//! The browser extension's docked splits (`AttachedWindow`): a split
//! over Twitch's chat in the browser window. Each is a popup window with
//! `docked` set; `chatterino_session::browser` says when to open, change
//! and close one, and keeps it in place.

use chatterino_core::layout::Docked;
use chatterino_core::popup_window;
use chatterino_session::browser::BrowserEvent;
use gpui::Context;

use super::ChatWindow;

impl ChatWindow {
    /// The browser extension's requests since the last tick.
    pub(super) fn browser_extension_events(&mut self, cx: &mut Context<Self>) {
        for event in self.session.browser.poll(&self.session.settings) {
            match event {
                BrowserEvent::Dock {
                    key,
                    title,
                    channel,
                } => {
                    if let Some(index) = self.session.layout.docked_index(key) {
                        let window = &mut self.session.layout.windows[index];
                        if let Some(channel) = channel
                            && let Some(split) = popup_window::show_in_docked(window, &channel)
                        {
                            // Its view starts over, and a reply to
                            // someone in the other chat ends.
                            self.splits.remove(&split);
                            self.set_reply(split, None, cx);
                            self.layout_changed(cx);
                        }
                        continue;
                    }
                    // Its OS window opens on the next draw
                    // (`open_popups`), without taking the focus.
                    let window = popup_window::docked(
                        channel.as_deref().unwrap_or_default(),
                        Docked { key, title },
                        &mut self.session.ids,
                    );
                    self.session.layout.windows.push(window);
                    self.layout_changed(cx);
                }
                BrowserEvent::Undock { key } => {
                    let Some(index) = self.session.layout.docked_index(key) else {
                        continue;
                    };
                    let uid = self.session.layout.windows[index].uid;
                    let handle = self.popup_handle(uid);
                    self.popup_closed(uid, cx);
                    if let Some(handle) = handle {
                        cx.defer(move |cx| {
                            handle
                                .update(cx, |_, window, _| window.remove_window())
                                .ok();
                        });
                    }
                }
            }
        }
    }
}
