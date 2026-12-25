//! The search popup: a window that searches a snapshot of one split's
//! messages (Ctrl+F, "Search…") or every split's (Ctrl+Shift+F).
//!
//! Ported from `widgets/helper/SearchPopup.cpp` and `Split::showSearch`.

use std::hash::{Hash, Hasher};

use chatterino_core::{Channel, Message, search};
use chatterino_session::merged::Searched;
use chatterino_session::names::Names;
use eframe::egui;

use crate::chat_view::{ChatAction, ChatView};
use crate::emotes::Badges;
use crate::images::ImageStore;

/// View ids for popups, kept apart from splits and user cards.
const VIEW_ID_BASE: u64 = u64::MAX / 4;

struct Popup {
    id: u64,
    title: String,
    /// The split actions such as opening a user card go to.
    split: u64,
    snapshot: Channel,
    view: ChatView,
    query: String,
    predicates: Vec<search::Predicate>,
    focus: bool,
    open: bool,
    /// Its own window (`SearchPopup` is a top-level window in C++).
    window: crate::popup_viewport::DialogWindow,
}

#[derive(Default)]
pub struct SearchPopups {
    popups: Vec<Popup>,
    next_id: u64,
    /// `/appearance/messages/hideSimilar`.
    hide_similar: bool,
    /// The nicknames messages are found by.
    names: Names,
}

impl SearchPopups {
    /// Whether none is open.
    pub fn is_empty(&self) -> bool {
        self.popups.is_empty()
    }

    /// `Split::showSearch`. `initial` is the selected text, if any.
    pub fn open(&mut self, searched: &Searched<'_>, initial: &str) {
        self.next_id += 1;
        let one_chat = searched.one_chat();
        let snapshot = match searched.channels.as_slice() {
            // Shares the channel's scrollback, including the part kept on
            // disk, which is then only read as the popup searches it.
            [channel] if one_chat => {
                let mut snapshot = Channel::new(&searched.names[0]);
                snapshot.share_messages_of(channel);
                snapshot
            }
            // Messages from several channels aren't in the order of their
            // seqs; the view keys them by position instead
            // (`view.search`). All of them are in memory here, shared
            // with their channels except the ones those keep on disk.
            _ => {
                let mut snapshot = Channel::new("multichannel");
                snapshot.messages = searched.snapshot().into();
                snapshot
            }
        };
        let mut view = ChatView::default();
        view.search = Some(!one_chat);
        let query = initial.trim().to_owned();
        self.popups.push(Popup {
            id: self.next_id,
            title: search::window_title(&searched.names),
            split: searched.split,
            snapshot,
            view,
            predicates: search::parse_predicates(&query),
            query,
            focus: true,
            open: true,
            window: Default::default(),
        });
    }

    pub fn set_badge_options(&mut self, options: crate::chat_view::BadgeOptions) {
        for p in &mut self.popups {
            p.view.set_badge_options(options);
        }
    }

    pub fn set_timestamp_options(&mut self, options: &crate::chat_view::TimestampOptions) {
        for p in &mut self.popups {
            p.view.set_timestamp_options(options);
        }
    }

    pub fn set_header_options(&mut self, options: crate::chat_view::HeaderOptions) {
        for p in &mut self.popups {
            p.view.set_header_options(options);
        }
    }

    /// `MessageLayout`: `hideSimilar` hides similar messages in every view.
    pub fn set_hide_similar(&mut self, hide: bool) {
        self.hide_similar = hide;
    }

    pub fn set_hidden_messages(&mut self, hidden: crate::chat_view::HiddenMessages) {
        for p in &mut self.popups {
            p.view.set_hidden_messages(hidden);
        }
    }

    pub fn set_element_options(&mut self, options: &crate::chat_view::ElementOptions) {
        self.names = options.names.clone();
        for p in &mut self.popups {
            p.view.set_element_options(options);
        }
    }

    pub fn set_paint_options(&mut self, options: crate::chat_view::PaintOptions) {
        for p in &mut self.popups {
            p.view.paint = options;
        }
    }

    pub fn set_fade_history(&mut self, fade: bool) {
        for p in &mut self.popups {
            p.view.fade_history = fade;
        }
    }

    /// Draws every popup; returns the chat actions with the split they
    /// belong to.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        images: &mut ImageStore,
        badges: &Badges,
        badge_generation: u64,
    ) -> Vec<(u64, ChatAction)> {
        let mut actions = Vec::new();
        let hide_similar = self.hide_similar;
        let names = &self.names;
        for popup in &mut self.popups {
            let mut window = std::mem::take(&mut popup.window);
            let title = popup.title.clone();
            let shown = crate::popup_viewport::show(
                ctx,
                ("search-popup", popup.id),
                &title,
                egui::vec2(400.0, 600.0),
                egui::vec2(250.0, 200.0),
                &mut window,
                |ui| {
                    let input = ui.add(
                        egui::TextEdit::singleline(&mut popup.query)
                            .hint_text("Type to search")
                            .desired_width(f32::INFINITY),
                    );
                    if popup.focus {
                        input.request_focus();
                        popup.focus = false;
                    }
                    if input.changed() {
                        popup.predicates = search::parse_predicates(&popup.query);
                        popup.view.clear_selection(VIEW_ID_BASE - popup.id);
                    }
                    // The "delete" popup hotkey (Escape) closes it.
                    if input.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        popup.open = false;
                    }
                    ui.add_space(4.0);
                    let generation = {
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        popup.query.hash(&mut h);
                        hide_similar.hash(&mut h);
                        h.finish()
                    };
                    let predicates = &popup.predicates;
                    let include = |m: &Message| {
                        let nickname = names.nickname(m);
                        !(hide_similar && m.similar)
                            && search::matches(predicates, m, nickname.as_deref())
                    };
                    let size = ui.available_size().max(egui::vec2(300.0, 200.0));
                    ui.allocate_ui(size, |ui| {
                        let chat = popup.view.show(
                            ui,
                            VIEW_ID_BASE - popup.id,
                            &popup.snapshot,
                            images,
                            badges,
                            badge_generation,
                            Some((&include, generation)),
                        );
                        actions.extend(chat.into_iter().map(|a| (popup.split, a)));
                    });
                },
            );
            popup.window = window;
            popup.open &= !shown.close();
        }
        self.popups.retain(|p| p.open);
        actions
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn msg(channel: &str, id: &str, secs: i64) -> Arc<Message> {
        let mut m = Message::system(id);
        m.id = Some(id.to_owned().into());
        m.channel = channel.to_owned().into();
        m.time = chrono::DateTime::from_timestamp(secs, 0).unwrap().into();
        Arc::new(m)
    }

    fn channel(name: &str, messages: &[&Arc<Message>]) -> Channel {
        let mut channel = Channel::new(name);
        channel.messages = messages.iter().map(|m| Arc::clone(m)).collect();
        channel
    }

    fn searched<'a>(channels: &[&'a Channel]) -> Searched<'a> {
        Searched {
            split: 1,
            names: channels.iter().map(|c| c.name.clone()).collect(),
            channels: channels.to_vec(),
        }
    }

    #[test]
    fn opens_with_a_title_and_query() {
        let a1 = msg("forsen", "1", 10);
        let mut popups = SearchPopups::default();
        popups.open(&searched(&[&channel("forsen", &[&a1])]), "  from:x ");
        let p = &popups.popups[0];
        assert_eq!(p.title, "Searching in forsen's history");
        assert_eq!(p.query, "from:x");
        assert_eq!(p.snapshot.messages.len(), 1);
        assert_eq!(p.view.search, Some(false));
    }

    #[test]
    fn several_channels_share_their_messages() {
        let (a1, a2, b1) = (msg("a", "1", 10), msg("a", "2", 30), msg("b", "3", 20));
        let mut popups = SearchPopups::default();
        let (a, b) = (channel("a", &[&a1, &a2]), channel("b", &[&b1]));
        popups.open(&searched(&[&a, &b]), "");
        let p = &popups.popups[0];
        assert_eq!(p.view.search, Some(true));
        let shown: Vec<_> = p.snapshot.messages.iter().collect();
        assert_eq!(shown.len(), 3);
        for (shown, source) in shown.iter().zip([&a1, &b1, &a2]) {
            assert!(Arc::ptr_eq(shown, source));
        }
    }
}
