//! The reply thread popup (`ReplyThreadPopup`), in a window of its own:
//! a thread's root and its replies still in the channel, "Subscribe to
//! thread", a pin, and a box that replies to the thread.

use std::sync::Arc;

use chatterino_core::Message;
use chatterino_core::completion::{CompletionSources, TabCompletion};
use chatterino_core::input_history::InputHistory;
use chatterino_core::layout::SplitId;
use chatterino_session::commands;
use chatterino_settings::keys;
use gpui::{
    AnyElement, Context, Entity, Focusable, FollowMode, ListAlignment, ListState, SharedString,
    Subscription, Window, div, list, prelude::*, px,
};

use super::ChatWindow;
use super::dialogs::Dialog;
use super::selection::LocalSelection;
use super::typing::complete;
use crate::input::{Cancelled, ChatInput, InputEvent, Submit};
use crate::message::{Assets, message_row, theme_color};

const THREAD_SIZE: (f32, f32) = (400.0, 400.0);

pub(super) struct ThreadDialog {
    /// The split it was opened from, and the channel replies go to.
    split: SplitId,
    channel: String,
    root: Arc<Message>,
    root_id: String,
    /// What the list shows, by message number.
    shown: Vec<Arc<Message>>,
    list: ListState,
    input: Entity<ChatInput>,
    /// The completion Tab is cycling through, until the text changes, and
    /// what was sent from the box (Up / Down).
    tab: Option<TabCompletion>,
    history: InputHistory,
    pinned: bool,
    focus: bool,
    selection: LocalSelection,
    _events: [Subscription; 3],
}

impl ThreadDialog {
    pub(super) fn title(&self) -> String {
        format!(
            "Reply Thread - @{} in #{}",
            self.root.sender.login.as_deref().unwrap_or_default(),
            self.channel
        )
    }

    /// `autoCloseThreadPopup` closes it when it loses the focus, unless
    /// it is pinned.
    pub(super) fn closes_on_focus_loss(&self) -> bool {
        !self.pinned
    }
}

impl ChatWindow {
    /// The channel of `split` that keeps the thread `root_id`: in a multi
    /// split, the child channel it is in.
    fn thread_channel(&self, split: SplitId, root_id: &str) -> Option<String> {
        let multi = self
            .find_split(split)
            .filter(|s| s.kind == "multi")
            .and_then(|s| s.multi.as_ref());
        if let Some(multi) = multi {
            let has = |name: &&String| {
                self.session
                    .state
                    .channel(name)
                    .is_some_and(|c| c.threads.contains_key(root_id))
            };
            if let Some(found) = multi.children.iter().find(has) {
                return Some(found.clone());
            }
        }
        self.split_channel_name(split)
    }

    /// `ChannelView::showReplyThreadPopup` for the thread `root_id`.
    pub(super) fn open_reply_thread(
        &mut self,
        split: SplitId,
        root_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.thread_channel(split, root_id) else {
            return;
        };
        let Some(root) = self
            .session
            .state
            .channel(&name)
            .and_then(|c| c.threads.get(root_id))
            .map(|t| Arc::clone(&t.root))
        else {
            return;
        };
        let id = self.dialogs.next_id();
        let input = cx.new(|cx| ChatInput::new(self.input_colors(), cx));
        let submitted = cx.subscribe(&input, move |this, _, Submit(text), cx| {
            let text = text.clone();
            this.send_thread_reply(id, &text, cx);
        });
        let cancelled = cx.subscribe(&input, move |this, _, _: &Cancelled, cx| {
            this.close_dialog(id, cx);
        });
        let keys = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
            this.thread_input_event(id, *event, cx);
        });
        let list = ListState::new(0, ListAlignment::Bottom, px(200.0));
        list.set_follow_mode(FollowMode::Tail);
        let dialog = ThreadDialog {
            split,
            channel: name,
            root,
            root_id: root_id.to_owned(),
            shown: Vec::new(),
            list,
            input,
            tab: None,
            history: InputHistory::default(),
            pinned: false,
            focus: true,
            selection: LocalSelection::default(),
            _events: [submitted, cancelled, keys],
        };
        self.open_dialog(id, Dialog::Thread(Box::new(dialog)), THREAD_SIZE, cx);
    }

    /// The box's text, as a reply to the thread's root.
    fn send_thread_reply(&mut self, id: u64, text: &str, cx: &mut Context<Self>) {
        let Some(Dialog::Thread(thread)) = self.dialogs.get_mut(id) else {
            return;
        };
        let (split, channel, root_id) =
            (thread.split, thread.channel.clone(), thread.root_id.clone());
        if self.session.state.channel(&channel).is_none() {
            return;
        }
        if let Some(Dialog::Thread(thread)) = self.dialogs.get_mut(id) {
            thread.history.push(text);
            thread.history.clear_draft();
            thread.tab = None;
        }
        self.command_channel.clone_from(&channel);
        commands::run_input(self, &channel, split, text, Some(&root_id));
        if let Some(text) = self.copied.take() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
        self.open_requested_dialogs(cx);
        self.sync_views(cx);
        cx.notify();
    }

    /// Tab completion and the sent lines (Up / Down) in the box, as in a
    /// split's input.
    fn thread_input_event(&mut self, id: u64, event: InputEvent, cx: &mut Context<Self>) {
        let Some(Dialog::Thread(thread)) = self.dialogs.open.get_mut(&id).map(|o| &mut o.dialog)
        else {
            return;
        };
        match event {
            InputEvent::Edited => thread.tab = None,
            InputEvent::Copy => self.copy_thread_selection(id, cx),
            InputEvent::Complete(forward) => {
                let Some(channel) = self.session.state.channel(&thread.channel) else {
                    return;
                };
                let (text, cursor) = {
                    let input = thread.input.read(cx);
                    (input.text().to_owned(), input.cursor_chars())
                };
                let sources = CompletionSources {
                    channel,
                    commands: &commands::completion_items(&self.commands),
                    settings: chatterino_session::completion_settings(&self.session.settings),
                };
                if let Some((text, cursor)) =
                    complete(&text, cursor, &mut thread.tab, forward, "", &sources)
                {
                    thread
                        .input
                        .update(cx, |input, cx| input.set_text_and_cursor(&text, cursor, cx));
                }
            }
            InputEvent::History(up) => {
                let text = thread.input.read(cx).text().to_owned();
                let step = if up {
                    thread.history.previous(&text)
                } else {
                    thread.history.next(&text)
                };
                let Some(step) = step else {
                    return;
                };
                let Some(text) = step.text else {
                    return;
                };
                thread.tab = None;
                thread.input.update(cx, |input, cx| {
                    let cursor = if step.cursor_to_end {
                        usize::MAX
                    } else {
                        input.cursor_chars()
                    };
                    input.set_text_and_cursor(&text, cursor, cx);
                });
            }
            _ => {}
        }
    }

    fn thread_selection_end(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(Dialog::Thread(t)) = self.dialogs.get_mut(id) {
            t.selection.release();
            cx.notify();
        }
    }

    /// Ctrl+C in the thread's box with nothing selected there: the
    /// thread's selected text.
    fn copy_thread_selection(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(Dialog::Thread(thread)) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return;
        };
        if thread.selection.is_empty() {
            return;
        }
        let channel = thread.channel.clone();
        let on_action = Self::dialog_on_action(Some(thread.split), cx);
        let mut assets = Assets {
            on_action: &on_action,
            on_layout: None,
            selection: None,
            can_reply: false,
            images: &mut self.images,
            badges: &self.session.emotes.badges,
            channel: &channel,
        };
        let reply_context = std::mem::replace(&mut self.style.reply_context, false);
        let text = thread
            .selection
            .text(&thread.shown, &self.style, &mut assets);
        self.style.reply_context = reply_context;
        if let Some(text) = text {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }

    /// "Subscribe to thread".
    fn toggle_thread_subscription(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(Dialog::Thread(thread)) = self.dialogs.get_mut(id) else {
            return;
        };
        let (channel, root) = (thread.channel.clone(), Arc::clone(&thread.root));
        if let Some(thread) = self
            .session
            .state
            .channel_mut(&channel)
            .and_then(|c| c.get_or_create_thread(&root))
        {
            if thread.subscribed() {
                thread.mark_unsubscribed();
            } else {
                thread.mark_subscribed();
            }
        }
        cx.notify();
    }

    /// The thread's message at `index`.
    fn thread_message(&mut self, id: u64, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(Dialog::Thread(thread)) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return div().into_any_element();
        };
        let Some(message) = thread.shown.get(index).cloned() else {
            return div().into_any_element();
        };
        let channel = thread.channel.clone();
        let on_action = Self::dialog_on_action(Some(thread.split), cx);
        let on_layout = thread.selection.on_layout();
        let selection = thread.selection.items(&thread.shown, index);
        let mut assets = Assets {
            on_action: &on_action,
            can_reply: false,
            on_layout: Some(&on_layout),
            selection,
            images: &mut self.images,
            badges: &self.session.emotes.badges,
            channel: &channel,
        };
        // In the thread, replies don't say what they reply to.
        let reply_context = std::mem::replace(&mut self.style.reply_context, false);
        let row = message_row(message.seq, &message, &self.style, &mut assets);
        self.style.reply_context = reply_context;
        row
    }

    pub(super) fn render_reply_thread(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.style.pixels_per_point = window.scale_factor();
        let subscribe_checkbox = self
            .session
            .state
            .highlight_settings()
            .subscribed_thread_highlight_enabled();
        let auto_close = self.session.settings.get(&keys::AUTO_CLOSE_THREAD_POPUP);
        let login = self.session.account.as_ref().map(|a| a.login.clone());
        let Some(Dialog::Thread(thread)) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return div().into_any_element();
        };
        let Some(channel) = self.session.state.channel(&thread.channel) else {
            // The channel was left: nothing to show any more.
            self.close_dialog(id, cx);
            return div().into_any_element();
        };
        let live = channel.threads.get(&thread.root_id);
        let root = live.map_or(&thread.root, |t| &t.root);
        let messages = channel.thread_messages(root, &thread.root_id);
        let subscribed = live.is_some_and(|t| t.subscribed());
        let writable = !channel.is_special();
        let Some(Dialog::Thread(thread)) = self.dialogs.get_mut(id) else {
            return div().into_any_element();
        };
        // Replies only arrive at the end; anything else starts over.
        let same = |a: &Arc<Message>, b: &Arc<Message>| a.seq == b.seq && a.id == b.id;
        let kept = thread.shown.len();
        let appended =
            messages.len() >= kept && messages.iter().zip(&thread.shown).all(|(a, b)| same(a, b));
        if appended {
            if messages.len() > kept {
                thread.list.splice(kept..kept, messages.len() - kept);
            }
        } else {
            thread.list.reset(messages.len());
        }
        // The rows show the latest copies (deletions, edits).
        thread.shown = messages;
        if std::mem::take(&mut thread.focus) && writable {
            window.focus(&thread.input.focus_handle(cx), cx);
        }
        let Some(Dialog::Thread(thread)) = self.dialogs.open.get(&id).map(|o| &o.dialog) else {
            return div().into_any_element();
        };
        let text = theme_color(self.theme.window.text);
        let border = theme_color(self.theme.splits.header.border);
        let bar = (subscribe_checkbox || auto_close).then(|| {
            let check = if subscribed { "☑" } else { "☐" };
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .px(px(6.0))
                .py(px(4.0))
                .child(div().when(subscribe_checkbox, |d| {
                    d.child(
                        div()
                            .id("thread-subscribe")
                            .cursor_pointer()
                            .child(format!("{check} Subscribe to thread"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_thread_subscription(id, cx);
                            })),
                    )
                }))
                .when(auto_close, |d| {
                    d.child(
                        div()
                            .id("thread-pin")
                            .px(px(4.0))
                            .rounded(px(3.0))
                            .cursor_pointer()
                            .when(thread.pinned, |d| d.bg(border))
                            .child("📌")
                            .tooltip(self.tip("Pin window"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Dialog::Thread(t)) = this.dialogs.get_mut(id) {
                                    t.pinned = !t.pinned;
                                    cx.notify();
                                }
                            })),
                    )
                })
        });
        let this = cx.weak_entity();
        let messages = div()
            .id(("thread-messages", id))
            .flex_1()
            .overflow_hidden()
            // Dragging selects text.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    if let Some(Dialog::Thread(t)) = this.dialogs.get_mut(id) {
                        t.selection.press(event.position);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    let held = event.pressed_button == Some(gpui::MouseButton::Left);
                    if let Some(Dialog::Thread(t)) = this.dialogs.get_mut(id)
                        && t.selection.drag(event.position, held)
                    {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.thread_selection_end(id, cx)),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.thread_selection_end(id, cx)),
            )
            .bg(theme_color(self.theme.messages.backgrounds.regular))
            .font_family(self.style.font.clone())
            .text_size(self.style.font_size)
            .child(
                list(thread.list.clone(), move |index, _, cx| {
                    this.upgrade().map_or_else(
                        || div().into_any_element(),
                        |this| this.update(cx, |this, cx| this.thread_message(id, index, cx)),
                    )
                })
                .size_full(),
            );
        // `updateInputUI`'s placeholder.
        let placeholder = match &login {
            Some(login) => format!("Reply as {login}..."),
            None => "Log in to send messages...".to_owned(),
        };
        let empty = thread.input.read(cx).text().is_empty();
        let input = writable.then(|| {
            div()
                .relative()
                .flex_none()
                .px(px(8.0))
                .py(px(6.0))
                .border_t_1()
                .border_color(border)
                .bg(theme_color(self.theme.splits.input.background))
                .font_family(self.style.font.clone())
                .text_size(self.style.font_size)
                .line_height(self.style.font_size * 1.3)
                .child(thread.input.clone())
                .when(empty, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(8.0))
                            .top(px(6.0))
                            .text_color(theme_color(
                                self.theme.messages.text_colors.chat_placeholder,
                            ))
                            .child(SharedString::from(placeholder)),
                    )
                })
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.0))
            .bg(theme_color(self.theme.window.background))
            .text_color(text)
            .children(bar)
            .child(messages)
            .children(input)
            .into_any_element()
    }
}
