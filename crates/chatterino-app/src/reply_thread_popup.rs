//! The reply thread popup: a thread's root and replies, with a box that
//! replies to the thread.
//!
//! Ported from `widgets/dialogs/ReplyThreadPopup.cpp` and
//! `ChannelView::showReplyThreadPopup`.

use std::sync::Arc;

use chatterino_core::completion::{CommandItem, CompletionSettings};
use chatterino_core::{Channel, Message, platform};
use chatterino_session::hotkeys::{PopupHotkey, Sequence};
use chatterino_settings::hotkeys::Hotkey;
use eframe::egui;

use crate::chat_view::{ChatAction, ChatView, ReplyViewOptions};
use crate::emotes::Badges;
use crate::images::ImageStore;
use crate::popup_viewport::take_hotkeys;
use crate::split_input::{CompletionInput, InputAction, ReplyTarget, SplitInput, plain_hint};

/// View ids for thread popups, apart from splits, user cards and searches.
const VIEW_ID_BASE: u64 = u64::MAX / 8;

struct Popup {
    id: u64,
    /// The split it was opened from; replies go to its channel.
    split: u64,
    channel: String,
    root: Arc<Message>,
    root_id: String,
    view: ChatView,
    input: SplitInput,
    pinned: bool,
    /// The popup window hotkeys' keys pressed so far.
    sequence: Sequence,
    /// Its own window (`ReplyThreadPopup` is a top-level window in C++).
    window: crate::popup_viewport::DialogWindow,
    focus: bool,
    open: bool,
}

/// What a popup asks the app to do.
pub enum PopupEvent {
    /// A click in the thread, for the split it came from.
    /// `writing`: its box holds text.
    Chat {
        split: u64,
        action: ChatAction,
        writing: bool,
    },
    /// Send what the popup's box holds as a reply to the thread.
    Send { popup: u64, keep_input: bool },
    /// The "Subscribe to thread" checkbox.
    Subscribe {
        channel: String,
        root: Arc<Message>,
        subscribed: bool,
    },
}

pub type ThreadMessages<'a> = dyn Fn(u64, &Channel, &Arc<Message>, &str) -> Vec<Arc<Message>> + 'a;

/// What the popups draw from.
pub struct PopupContext<'a> {
    pub channel_of: &'a dyn Fn(&str) -> Option<&'a Channel>,
    /// The messages of a thread (its root and that one's id) in a channel,
    /// for a popup opened from this split.
    pub messages: &'a ThreadMessages<'a>,
    pub commands: &'a [CommandItem],
    pub completion: CompletionSettings,
    pub images: &'a mut ImageStore,
    pub favourites: &'a mut Vec<String>,
    pub badges: &'a Badges,
    pub badge_generation: u64,
    /// The hint in the input box, by the chat's key.
    pub placeholder: &'a dyn Fn(&str) -> String,
    /// `isSubscribedThreadHighlightEnabled`: show "Subscribe to thread".
    pub subscribe_checkbox: bool,
    /// `/behaviour/autoCloseThreadPopup`.
    pub auto_close: bool,
    pub replies: ReplyViewOptions,
    /// `/appearance/messages/hideSimilar` (`MessageLayout` hides them in
    /// every view).
    pub hide_similar: bool,
    /// The popup window hotkeys that mean something here.
    pub hotkeys: &'a [Hotkey],
}

#[derive(Default)]
pub struct ReplyThreadPopups {
    popups: Vec<Popup>,
    next_id: u64,
}

/// The thread's messages, which are from `source`, as a channel of its own.
fn thread_channel(source: &Channel, messages: Vec<Arc<Message>>) -> Channel {
    let mut virtual_channel = Channel::with_limit(&source.name, usize::MAX);
    virtual_channel.share_replacements_of(source);
    virtual_channel.messages = messages.into();
    virtual_channel
}

impl ReplyThreadPopups {
    /// Whether none is open.
    pub fn is_empty(&self) -> bool {
        self.popups.is_empty()
    }

    /// `ChannelView::showReplyThreadPopup` for the thread whose root is
    /// `root`.
    pub fn open(&mut self, ctx: &egui::Context, split: u64, channel: &str, root: &Arc<Message>) {
        let Some(target) = ReplyTarget::new(root) else {
            return;
        };
        self.next_id += 1;
        let mut view = ChatView::default();
        view.thread_view = true;
        let mut input = SplitInput::for_thread_popup();
        // setThread: the box replies to the root.
        input.set_reply(ctx, Some(target));
        self.popups.push(Popup {
            id: self.next_id,
            split,
            channel: channel.to_owned(),
            root_id: root
                .id
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            root: root.clone(),
            view,
            input,
            pinned: false,
            sequence: Sequence::default(),
            focus: true,
            open: true,
            // showAndMoveTo(QCursor::pos() - QPoint(150, 70)).
            window: crate::popup_viewport::DialogWindow::at_cursor(ctx, egui::vec2(150.0, 70.0)),
        });
    }

    /// The popup's box, for sending.
    /// The input settings, for every popup's box.
    pub fn set_input_style(
        &mut self,
        style: crate::split_input::InputStyle,
        hotkeys: &Arc<[Hotkey]>,
    ) {
        for popup in &mut self.popups {
            popup.input.hotkeys = hotkeys.clone();
            popup.input.style = crate::split_input::InputStyle {
                limit: chatterino_session::message_limit(&popup.channel),
                ..style
            };
        }
    }

    pub fn input_mut(&mut self, popup: u64) -> Option<(&mut SplitInput, u64, &str)> {
        self.popups
            .iter_mut()
            .find(|p| p.id == popup)
            .map(|p| (&mut p.input, p.split, p.channel.as_str()))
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

    pub fn set_hidden_messages(&mut self, hidden: crate::chat_view::HiddenMessages) {
        for p in &mut self.popups {
            p.view.set_hidden_messages(hidden);
        }
    }

    pub fn set_element_options(&mut self, options: &crate::chat_view::ElementOptions) {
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

    pub fn show(&mut self, ctx: &egui::Context, deps: PopupContext<'_>) -> Vec<PopupEvent> {
        let PopupContext {
            channel_of,
            messages,
            commands,
            completion,
            images,
            favourites,
            badges,
            badge_generation,
            placeholder,
            subscribe_checkbox,
            auto_close,
            replies,
            hide_similar,
            hotkeys,
        } = deps;
        let include = |m: &Message| !(hide_similar && m.similar);
        let mut events = Vec::new();
        for popup in &mut self.popups {
            let Some(channel) = channel_of(&popup.channel) else {
                popup.open = false;
                continue;
            };
            popup.view.set_reply_options(replies);
            popup.view.fixed_rows = 1;
            let thread = channel.threads.get(&popup.root_id);
            let root = thread.map_or(&popup.root, |t| &t.root);
            let messages = messages(popup.split, channel, root, &popup.root_id);
            let snapshot = thread_channel(channel, messages);
            let title = format!(
                "Reply Thread - @{} in {}",
                root.sender.login.as_deref().unwrap_or_default(),
                platform::tag(&channel.name)
            );
            let mut window = std::mem::take(&mut popup.window);
            let shown = crate::popup_viewport::show(
                ctx,
                ("reply-thread-popup", popup.id),
                &title,
                egui::vec2(400.0, 400.0),
                egui::vec2(300.0, 150.0),
                &mut window,
                |ui| {
                    // The keys close a menu or the box's list first.
                    if egui::Popup::is_any_open(ui.ctx()) || popup.input.has_list_open() {
                        popup.sequence.reset();
                    } else {
                        for hotkey in take_hotkeys(ui, hotkeys, &mut popup.sequence) {
                            match hotkey {
                                PopupHotkey::Close => popup.open = false,
                                PopupHotkey::Pin => popup.pinned = !popup.pinned,
                                PopupHotkey::Moderate(_) | PopupHotkey::ScrollPage { .. } => {}
                            }
                        }
                    }
                    if subscribe_checkbox || auto_close {
                        ui.horizontal(|ui| {
                            if subscribe_checkbox {
                                let mut subscribed = thread.is_some_and(|t| t.subscribed());
                                if ui
                                    .checkbox(&mut subscribed, "Subscribe to thread")
                                    .changed()
                                {
                                    events.push(PopupEvent::Subscribe {
                                        channel: channel.name.clone(),
                                        root: Arc::clone(root),
                                        subscribed,
                                    });
                                }
                            }
                            if auto_close {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.toggle_value(&mut popup.pinned, "📌")
                                            .on_hover_text("Pin window");
                                    },
                                );
                            }
                        });
                    }
                    // The thread view, then the reply box under it.
                    let writable = !channel.is_special();
                    // The reply box grows with its text.
                    let input_height = if writable {
                        (popup.input.text_height + 4.0).max(36.0)
                    } else {
                        0.0
                    };
                    let view_size = egui::vec2(
                        ui.available_width(),
                        (ui.available_height() - input_height).max(100.0),
                    );
                    ui.allocate_ui(view_size, |ui| {
                        let actions = popup.view.show(
                            ui,
                            VIEW_ID_BASE - popup.id,
                            &snapshot,
                            images,
                            badges,
                            badge_generation,
                            hide_similar.then_some((&include, 1)),
                        );
                        let writing = !popup.input.text.trim().is_empty();
                        // The click took the keys from the box.
                        popup.focus |=
                            writing && actions.iter().any(|a| matches!(a, ChatAction::Mention(_)));
                        events.extend(actions.into_iter().map(|action| PopupEvent::Chat {
                            split: popup.split,
                            action,
                            writing,
                        }));
                    });
                    if !writable {
                        return;
                    }
                    let hint = plain_hint(placeholder(&channel.name));
                    let id = ui.make_persistent_id(("reply-thread-input", popup.id));
                    let completion = CompletionInput {
                        channel,
                        commands,
                        settings: completion,
                        images,
                        favourites,
                    };
                    let action = popup.input.show(ui, id, &hint, Some(completion));
                    if popup.focus {
                        ui.ctx().memory_mut(|m| m.request_focus(id));
                        popup.focus = false;
                    }
                    if let Some(InputAction::Send { keep_input }) = action {
                        events.push(PopupEvent::Send {
                            popup: popup.id,
                            keep_input,
                        });
                    }
                },
            );
            popup.window = window;
            let mut open = !shown.close_requested;
            // autoCloseThreadPopup: an unpinned popup closes when it loses
            // the focus (DraggablePopup's focus-out).
            // The emote picker's window taking the focus doesn't count.
            if auto_close && !popup.pinned && shown.focus_lost && !popup.input.emote_picker_open() {
                open = false;
            }
            popup.open &= open;
        }
        self.popups.retain(|p| p.open);
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_twitch::TwitchEvent;
    use chatterino_twitch::irc::IrcMessage;

    fn line(id: &str, login: &str, tags: &str, text: &str) -> TwitchEvent {
        TwitchEvent::from_irc(
            IrcMessage::parse(&format!(
                "@id={id};display-name={login}{tags} :{login}!{login}@{login} PRIVMSG #c :{text}"
            ))
            .unwrap(),
        )
    }

    #[test]
    fn shows_the_root_then_its_replies() {
        let mut c = Channel::new("c");
        let tags = ";reply-parent-msg-id=r;reply-parent-display-name=bob;reply-parent-user-login=bob;reply-thread-parent-msg-id=r";
        c.apply(&line("r", "bob", "", "root"));
        c.apply(&line("x", "x", "", "other"));
        c.apply(&line("a", "amy", tags, "@bob one"));
        c.apply(&line("b", "cat", tags, "@bob two"));
        let root = c.messages[0].clone();
        let snapshot = thread_channel(&c, c.thread_messages(&root, "r"));
        let texts: Vec<_> = snapshot.messages.iter().map(|m| &*m.text).collect();
        assert_eq!(texts, ["root", "one", "two"]);
        assert!(Arc::ptr_eq(&snapshot.messages[0], &root));
        assert!(Arc::ptr_eq(&snapshot.messages[1], &c.messages[2]));

        let mut popups = ReplyThreadPopups::default();
        popups.open(&egui::Context::default(), 7, "c", &root);
        let (input, split, channel) = popups.input_mut(1).unwrap();
        assert_eq!((split, channel), (7, "c"));
        // The box replies to the root, without an @name prefix.
        assert_eq!(input.reply_target().unwrap().id, "r");
        assert_eq!(input.text, "");
    }
}
