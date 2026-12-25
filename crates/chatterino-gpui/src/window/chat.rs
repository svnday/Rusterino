//! What clicks in the chat do (`ChannelView::handleLinkClick`) and the
//! right-click menu (`ChannelView::addContextMenuItems`).

use std::collections::HashMap;
use std::rc::Rc;

use chatterino_core::layout::SplitId;
use chatterino_core::{Channel, Message, threads};
use gpui::{
    ClipboardItem, Context, MouseButton, Pixels, Point, SharedString, Window, deferred, div,
    prelude::*, px,
};

use chatterino_core::commands::Command;
use chatterino_session::message_menu::ImageMenu;
use chatterino_session::names::Names;
use chatterino_session::people::Sender;
use chatterino_session::{commands, link_info, message_menu};

use super::manage::PromptKind;

use super::{ChatWindow, merged, split_channel_name};
use crate::message::{ChatAction, OnAction, theme_color};

/// The open right-click menu.
pub(super) struct Menu {
    split: SplitId,
    /// The dialog whose window it is in; the main window's when `None`.
    pub(super) dialog: Option<u64>,
    at: Point<Pixels>,
    /// Label, what it does, and whether it can be picked.
    items: Vec<(SharedString, Item, bool)>,
}

#[derive(Clone)]
enum Item {
    OpenLink(String),
    Copy(String),
    Reply(String),
    /// Adds an emote to the favourites or removes it.
    Favourite(String),
    OpenIncognito(String),
    /// "Search with …": the search engine's URL for the selection.
    Search(String),
    /// "Open player in browser".
    OpenStream(String),
    /// "Open in new split" or, with `new_tab`, "Open in new tab".
    OpenChannel {
        name: String,
        new_tab: bool,
    },
    Streamlink(String),
    /// To the message with this ID and number.
    GoToMessage(String, u64),
    ViewThread(String),
    /// "Hide alerts from …" or "Hide all …" on an activity feed line.
    HideActivity(chatterino_session::activity::Hide),
    /// Opens these entries in the menu's place (a submenu).
    Submenu(Vec<(SharedString, Item, bool)>),
    /// A moderation action ("Moderate") or a custom command ("Execute
    /// command") with the message's variables, run in `channel`.
    Run(Box<RunCommand>),
}

#[derive(Clone)]
struct RunCommand {
    channel: String,
    command: Command,
    words: Vec<String>,
    sender: Sender,
    id: String,
    text: String,
    /// `element.copytext`.
    element_text: String,
}

/// "Copy message" (`CopyMode::OnlyTextAndEmotes`) or, with `full`,
/// "Copy full message": the name too, as `names` shows it, after the time
/// in `time_format` when timestamps are shown.
fn copy_text(msg: &Message, full: Option<&Names>, time_format: Option<&str>) -> String {
    // What the row shows in the text's place.
    let text = if msg.deleted {
        "<message deleted>"
    } else {
        msg.text.trim()
    };
    let Some(names) = full else {
        return text.to_owned();
    };
    let name = names.shown(msg);
    let line = if let Some(to) = &msg.rare.whisper_to {
        format!("{name} -> {to}: {text}")
    } else if name.is_empty() {
        text.to_owned()
    } else if msg.is_action {
        format!("{name} {text}")
    } else {
        format!("{name}: {text}")
    };
    match time_format {
        Some(format) => {
            let time = chatterino_core::logging::format_qt_time(msg.time, format);
            format!("{time} {line}")
        }
        None => line,
    }
}

/// `formatUserMention` with `mentionUsersWithComma`: `@user` joins the
/// input's end, with a comma when it is the first word.
pub(super) fn add_mention(input: &str, user: &str) -> String {
    let mut text = input.to_owned();
    let first_word = text.trim().is_empty();
    if !text.is_empty() && !text.ends_with(' ') {
        text.push(' ');
    }
    text.push('@');
    text.push_str(user.trim_start_matches('@'));
    if first_word {
        text.push(',');
    }
    text.push(' ');
    text
}

impl ChatWindow {
    /// Where the clicks in `split`'s messages go.
    pub(super) fn on_action(split: SplitId, cx: &mut Context<Self>) -> OnAction {
        let this = cx.weak_entity();
        Rc::new(move |action, window, cx| {
            if let Some(this) = this.upgrade() {
                this.update(cx, |this, cx| this.chat_action(split, action, window, cx));
            }
        })
    }

    /// Whether `channel` is live, for `hideMessageTimestampsWhenLive`.
    pub(super) fn channel_live(&self, channel: &str) -> bool {
        self.session
            .state
            .channel(channel)
            .is_some_and(|c| c.live.status.live)
    }

    /// Whether the channel `split` is about is live; the context channel
    /// of a multi-channel split.
    pub(super) fn split_live(&self, split: SplitId) -> bool {
        self.split_channel(split)
            .is_some_and(|c| c.live.status.live)
    }

    /// Whether `split` is in moderation mode (`Split::moderationMode`).
    pub(super) fn split_moderation(&self, split: SplitId) -> bool {
        self.session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .any(|s| s.id == split && s.moderation_mode)
    }

    /// The channel whose messages `split` shows: the merged one of a
    /// multi-channel split, or what passed the split's filters.
    pub(super) fn shown_channel(&self, split: SplitId) -> Option<&Channel> {
        self.merged
            .shown(self.split_by_id(split)?, &self.session.state)
    }

    /// The chat an action on message `id` of `split` is about.
    pub(super) fn message_channel(&self, split: SplitId, id: &str) -> Option<String> {
        self.merged
            .message_channel(self.split_by_id(split)?, &self.session.state, id)
    }

    /// The channel `split` is about: the context of a multi-channel split.
    pub(super) fn split_channel(&self, split: SplitId) -> Option<&Channel> {
        let name = self
            .session
            .layout
            .windows
            .iter()
            .flat_map(|window| &window.tabs)
            .flat_map(|tab| tab.splits.splits())
            .find(|s| s.id == split)
            .and_then(split_channel_name)?;
        self.session.state.channel(&name)
    }

    fn split_message(&self, split: SplitId, seq: u64) -> Option<std::sync::Arc<Message>> {
        let channel = self.shown_channel(split)?;
        let view = self.splits.get(&split)?;
        view.index.message(channel, view.index.find(seq)?)
    }

    /// The reply entries of `addMessageContextMenuItems`, where replying
    /// is possible (`ChannelView::canReplyToMessages`).
    fn reply_items(&self, split: SplitId, msg: &Message) -> Vec<(SharedString, Item, bool)> {
        let mut items = Vec::new();
        // In a multi-channel split, the chat that holds the message.
        let own = match &msg.id {
            Some(id) => self.message_channel(split, &id.text()),
            None => self.split_channel_name(split),
        };
        let Some(channel) = own.and_then(|name| self.session.state.channel(&name)) else {
            return items;
        };
        if channel.is_special() {
            return items;
        }
        let root = msg.reply.as_ref().and_then(|r| {
            let id = r.thread.as_deref()?;
            self.merged.thread_root(split, channel, id)
        });
        let root = root.as_deref();
        let status = threads::reply_status(msg, root);
        // Shown greyed out where the message can't be answered: also in a
        // user card, when it is from a chat that `split` doesn't show.
        let id = |msg: &Message| msg.id.as_ref().map(ToString::to_string);
        let target = id(msg);
        let at_hand = target.as_deref().is_some_and(|id| {
            let split = self.split_by_id(split);
            split.is_some_and(|s| self.merged.message(s, &self.session.state, id).is_some())
        });
        items.push((
            "Reply to message".into(),
            Item::Reply(target.unwrap_or_default()),
            status.can_reply() && at_hand,
        ));
        if status.has_thread()
            && let Some(root) = root.and_then(id)
        {
            let enabled = status != threads::ReplyStatus::NotReplyableDueToThread;
            items.push((
                "Reply to original thread".into(),
                Item::Reply(root),
                enabled,
            ));
        }
        if let Some(root_id) = msg.reply.as_ref().and_then(|r| r.thread.clone())
            && root.is_some()
        {
            items.push((
                "View thread".into(),
                Item::ViewThread(root_id.to_string()),
                true,
            ));
        }
        items
    }

    pub(super) fn chat_action(
        &mut self,
        split: SplitId,
        action: ChatAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The click that ends a drag selects and does nothing else.
        if self.has_selection() && !matches!(action, ChatAction::Menu { .. }) {
            return;
        }
        if let ChatAction::GoToMessage { message_id } = &action {
            self.go_to_message(split, message_id, None, true, cx);
            return;
        }
        self.run_chat_action(split, action, window, cx);
    }

    /// What a click does, with no regard for the chat's selection (a
    /// dialog has its own).
    pub(super) fn run_chat_action(
        &mut self,
        split: SplitId,
        action: ChatAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            // The unshortened address, when that is on and known, in a
            // private window with `openLinksIncognito`.
            ChatAction::OpenLink(url) => {
                chatterino_session::incognito::open_link(&link_info::open_url(&url));
            }
            ChatAction::CopyText(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            ChatAction::AutoMod { allow, id } => {
                let Some(channel) = self.message_channel(split, &id) else {
                    return;
                };
                let Some(user_id) = self.session.account.as_ref().map(|a| a.user_id.clone()) else {
                    return;
                };
                let helix = self.session.helix.clone();
                self.session.services.spawn_command(channel, async move {
                    let action = if allow { "ALLOW" } else { "DENY" };
                    let error = helix
                        .manage_automod_messages(&user_id, &id, action)
                        .await
                        .err()?;
                    Some(chatterino_session::automod_error_message(allow, &error))
                });
            }
            // `ChannelView::handleLinkClick`, `Link::UserAction`: fill in
            // the message's variables, then run it like typed text.
            ChatAction::Moderate {
                mut channel,
                action,
                sender,
                message_id,
                text,
            } => {
                use chatterino_core::commands::{Command, MessageVars, exec_custom_command};
                // A line of the app's own.
                if channel.is_empty() {
                    let Some(inferred) = self.message_channel(split, &message_id) else {
                        return;
                    };
                    channel = inferred;
                }
                let mut env = commands::command_env(&self.session, &channel);
                env.message = Some(MessageVars {
                    login_name: sender.variable(&action, self.commands.custom_commands()),
                    id: message_id,
                    text,
                });
                let command = Command::new("(modaction)", &action);
                let value = exec_custom_command(&[], &command, &env, &HashMap::new());
                self.run_input(&channel, split, &value, None, cx);
            }
            ChatAction::JumpToChannel(name) => self.jump_to_channel(&name, cx),
            ChatAction::GoToMessage { message_id } => {
                self.go_to_message(split, &message_id, None, false, cx);
            }
            ChatAction::Mention(user) => {
                // From a dialog, its tab may not have been shown yet.
                self.show_split(split, cx);
                if let Some(entry) = self.inputs.get(&split) {
                    entry.input.update(cx, |input, cx| {
                        let text = add_mention(input.text(), &user);
                        input.set_text_and_cursor(&text, usize::MAX, cx);
                    });
                    // The keys stay in a reply that is being written.
                    if !self.writing_reply_in(window, cx) {
                        self.focus_split_input(split, window, cx);
                    }
                    self.update_popup(split, cx);
                }
            }
            ChatAction::Whisper(user) => {
                self.show_split(split, cx);
                if let Some(entry) = self.inputs.get(&split) {
                    entry.input.update(cx, |input, cx| {
                        let text = format!("{}/w {user} ", input.text());
                        input.set_text_and_cursor(&text, usize::MAX, cx);
                    });
                    self.focus_split_input(split, window, cx);
                    self.update_popup(split, cx);
                }
            }
            ChatAction::Reply { message_id } => {
                self.set_input_reply(split, &message_id, window, cx);
            }
            ChatAction::UserCard { login, mut channel } => {
                // A whisper, or a line of the app's own.
                if channel.is_empty() || channel.starts_with('/') {
                    let split = self.split_by_id(split);
                    channel = split.and_then(merged::chat_of_names).unwrap_or_default();
                }
                self.open_user_card(split, &login, &channel, cx);
            }
            ChatAction::ViewThread { root_id } => self.open_reply_thread(split, &root_id, cx),
            ChatAction::Expand(seq) => self.expand_message(split, seq, cx),
            ChatAction::Menu { seq, link, images } => {
                let shift = window.modifiers().shift;
                let mut items = image_items(&images);
                items.extend(self.message_menu_items(split, seq, link, shift, cx));
                if !items.is_empty() {
                    self.menu = Some(Menu {
                        split,
                        dialog: None,
                        at: window.mouse_position(),
                        items,
                    });
                    cx.notify();
                }
            }
        }
    }

    /// `ChannelView::addContextMenuItems` for the message `seq` of
    /// `split`, right-clicked on `link` (if any); `shift` adds the hidden
    /// entries.
    fn message_menu_items(
        &mut self,
        split: SplitId,
        seq: u64,
        link: Option<String>,
        shift: bool,
        cx: &mut Context<Self>,
    ) -> Vec<(SharedString, Item, bool)> {
        let selection = self.selected_text(cx);
        let msg = self.split_message(split, seq);
        self.message_items(split, seq, link, shift, msg, selection, None)
    }

    /// Opens the right-click menu of message `seq` of dialog `id`, in
    /// the dialog's own window.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_dialog_menu(
        &mut self,
        id: u64,
        split: SplitId,
        seq: u64,
        link: Option<String>,
        images: &[ImageMenu],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let msg = self
            .dialogs
            .open
            .get(&id)
            .and_then(|o| o.dialog.messages())
            .and_then(|m| m.shown.iter().find(|m| m.seq == seq).cloned());
        let selection = self.dialog_selected_text(id, cx);
        let shift = window.modifiers().shift;
        let mut items = image_items(images);
        items.extend(self.message_items(split, seq, link, shift, msg, selection, Some(id)));
        if !items.is_empty() {
            self.menu = Some(Menu {
                split,
                dialog: Some(id),
                at: window.mouse_position(),
                items,
            });
            cx.notify();
        }
    }

    /// The entries for `msg` (message `seq`), with the text selected
    /// around it, in `split`'s feed or in the messages of `dialog`.
    #[allow(clippy::too_many_arguments)]
    fn message_items(
        &mut self,
        split: SplitId,
        seq: u64,
        link: Option<String>,
        shift: bool,
        msg: Option<std::sync::Arc<Message>>,
        selection: Option<String>,
        dialog: Option<u64>,
    ) -> Vec<(SharedString, Item, bool)> {
        let mut items = Vec::new();
        // addLinkContextMenuItems
        if let Some(link) = &link {
            items.push(("Open link".into(), Item::OpenLink(link.clone()), true));
            if chatterino_session::incognito::supported() {
                items.push((
                    "Open link incognito".into(),
                    Item::OpenIncognito(link.clone()),
                    true,
                ));
            }
            items.push(("Copy link".into(), Item::Copy(link.clone()), true));
        }
        // addMessageContextMenuItems: "Copy selection", shown only with
        // a selection.
        if let Some(text) = &selection {
            items.push(("Copy selection".into(), Item::Copy(text.clone()), true));
        }
        let channel_name = self.split_channel_name(split).unwrap_or_default();
        if let Some(msg) = &msg {
            let time = self
                .style
                .for_channel(self.channel_live(&channel_name))
                .timestamps
                .then(|| self.style.timestamp_format.to_string());
            items.push((
                "Copy message".into(),
                Item::Copy(copy_text(msg, None, None)),
                true,
            ));
            let full = copy_text(msg, Some(&self.style.names), time.as_deref());
            items.push(("Copy full message".into(), Item::Copy(full), true));
            let can_reply = dialog.is_none_or(|id| {
                let open = self.dialogs.open.get(&id);
                open.is_some_and(|open| open.dialog.can_reply())
            });
            if can_reply {
                items.extend(self.reply_items(split, msg));
            }
        }
        // "Search with …" for selected text.
        if let Some(text) = &selection
            && let Some((url, label)) = message_menu::search(&self.session.settings, text)
        {
            items.push((label.into(), Item::Search(url), true));
        }
        if let Some(msg) = &msg {
            // ChannelView::inferChannel: the message's own channel in
            // mentions, AutoMod and multi splits, where "Go to message"
            // is offered.
            let source = Some(msg.channel.trim_start_matches('#'))
                .filter(|c| !c.is_empty())
                .unwrap_or(&channel_name);
            // "Moderate": the message has an id and we have mod rights.
            let has_id = msg.id.as_ref().is_some_and(|id| !id.text().is_empty());
            if has_id && self.has_mod_rights_in(source) {
                let run = |command: &str| run_item(source, command, msg);
                let mut moderate: Vec<(SharedString, Item, bool)> = message_menu::MODERATE_ITEMS
                    .iter()
                    .map(|(label, command)| ((*label).into(), run(command), true))
                    .collect();
                if message_menu::has_pins(source) {
                    let pin = message_menu::PIN_ITEMS
                        .iter()
                        .map(|(label, command)| ((*label).into(), run(command), true))
                        .collect();
                    moderate.push(("Pin ›".into(), Item::Submenu(pin), true));
                    let (label, command) = message_menu::UNPIN_ITEM;
                    moderate.push((label.into(), run(command), true));
                }
                items.push(("Moderate ›".into(), Item::Submenu(moderate), true));
            }
            let go_to = dialog.is_some()
                || channel_name == chatterino_core::MENTIONS_CHANNEL
                || channel_name == chatterino_core::AUTOMOD_CHANNEL
                || channel_name == chatterino_core::ACTIVITY_CHANNEL;
            if go_to && let Some(id) = msg.id.as_ref().map(ToString::to_string) {
                // Greyed out where no split shows the message any more.
                let to = self.split_with_message(split, &id, Some(msg.seq), false);
                let item = Item::GoToMessage(id, msg.seq);
                items.push(("Go to message".into(), item, to.is_some()));
            }
            if let Some(channel) = self.shown_channel(split).filter(|_| dialog.is_none()) {
                for (label, hide) in chatterino_session::activity::menu_entries(channel, seq, msg) {
                    items.push((label.into(), Item::HideActivity(hide), true));
                }
            }
        }
        // addTwitchLinkContextMenuItems
        if let Some(name) = link
            .as_deref()
            .and_then(message_menu::twitch_channel_from_url)
        {
            let open = |new_tab| Item::OpenChannel {
                name: name.clone(),
                new_tab,
            };
            items.push(("Open in new split".into(), open(false), true));
            items.push(("Open in new tab".into(), open(true), true));
            let player = format!("https://player.twitch.tv/?channel={name}&parent=twitch.tv");
            items.push((
                "Open player in browser".into(),
                Item::OpenStream(player),
                true,
            ));
            items.push((
                "Open in streamlink".into(),
                Item::Streamlink(name.clone()),
                true,
            ));
        }
        // addHiddenContextMenuItems
        if shift && let Some(msg) = &msg {
            if let Some(id) = msg
                .id
                .as_ref()
                .map(|id| id.text())
                .filter(|id| !id.is_empty())
            {
                items.push(("Copy message ID".into(), Item::Copy(id.to_string()), true));
            }
            items.push((
                "Copy message JSON".into(),
                Item::Copy(msg.to_json_string()),
                true,
            ));
        }
        // addCommandExecutionContextMenuItems: the custom commands with
        // "Show in message menu", run with the selection or the message.
        if let Some(msg) = &msg {
            let source = Some(msg.channel.trim_start_matches('#'))
                .filter(|c| !c.is_empty())
                .unwrap_or(&channel_name)
                .to_owned();
            let input = selection.clone().unwrap_or_else(|| msg.text.to_string());
            let commands: Vec<(SharedString, Item, bool)> = self
                .commands
                .custom_commands()
                .iter()
                .filter(|c| c.show_in_msg_context_menu)
                .map(|c| {
                    let words = format!("{} {input}", c.name)
                        .split(' ')
                        .map(str::to_owned)
                        .collect();
                    let mut item = RunCommand::new(&source, c.clone(), msg, words);
                    item.element_text = selection.clone().unwrap_or_default();
                    (c.name.clone().into(), Item::Run(Box::new(item)), true)
                })
                .collect();
            if !commands.is_empty() {
                items.push(("Execute command ›".into(), Item::Submenu(commands), true));
            }
        }
        items
    }

    /// Whether we have mod rights in `channel`: not in a special one.
    fn has_mod_rights_in(&self, channel: &str) -> bool {
        self.session
            .state
            .channel(channel)
            .is_some_and(|c| !c.is_special() && self.session.has_mod_rights(c))
    }

    /// Runs a menu's command like typed text in `split`.
    fn run_menu_command(&mut self, split: SplitId, run: &RunCommand, cx: &mut Context<Self>) {
        use chatterino_core::commands::{MessageVars, exec_custom_command};
        let mut env = commands::command_env(&self.session, &run.channel);
        env.message = Some(MessageVars {
            login_name: (run.sender.clone())
                .variable(&run.command.func, self.commands.custom_commands()),
            id: run.id.clone(),
            text: run.text.clone(),
        });
        let input = self
            .inputs
            .get(&split)
            .map(|entry| entry.input.read(cx).text().to_owned())
            .unwrap_or_default();
        let context = HashMap::from([
            ("input.text".to_owned(), input),
            ("element.copytext".to_owned(), run.element_text.clone()),
        ]);
        let value = exec_custom_command(&run.words, &run.command, &env, &context);
        self.run_input(&run.channel, split, &value, None, cx);
    }

    /// The emote picker's right-click menu (`EmotePopup`'s "Favourite").
    pub(super) fn open_favourite_menu(
        &mut self,
        split: SplitId,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = if self.is_favourite_emote(name) {
            "Remove from favourites"
        } else {
            "Add to favourites"
        };
        self.menu = Some(Menu {
            split,
            dialog: None,
            at: window.mouse_position(),
            items: vec![(label.into(), Item::Favourite(name.to_owned()), true)],
        });
        cx.notify();
    }

    /// The open menu over everything else; a click anywhere closes it.
    pub(super) fn menu_overlay(
        &self,
        dialog: Option<u64>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let menu = self.menu.as_ref().filter(|m| m.dialog == dialog)?;
        let split = Some(menu.split);
        let splits = &self.theme.splits;
        let hover = theme_color(splits.input.background);
        let size = window.viewport_size();
        let height = px(menu.items.len() as f32 * 24.0 + 10.0);
        let width = px(170.0);
        // Kept inside the window.
        let x = menu.at.x.min(size.width - width).max(px(0.0));
        let y = menu.at.y.min(size.height - height).max(px(0.0));
        let mut panel = div()
            .absolute()
            .left(x)
            .top(y)
            .w(width)
            .py(px(4.0))
            .rounded(px(3.0))
            .border_1()
            .border_color(theme_color(splits.header.border))
            .bg(theme_color(splits.header.background))
            .text_size(px(12.0))
            .text_color(theme_color(splits.header.text));
        for (i, (label, item, enabled)) in menu.items.iter().enumerate() {
            let item = item.clone();
            let enabled = *enabled;
            panel = panel.child(
                div()
                    .id(("menu-item", i))
                    .h(px(24.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .when(enabled, |item| {
                        item.cursor_pointer().hover(move |style| style.bg(hover))
                    })
                    .when(!enabled, |item| item.opacity(0.5))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            // A greyed out entry keeps the menu open.
                            if !enabled {
                                cx.stop_propagation();
                                return;
                            }
                            match &item {
                                Item::OpenLink(url) => open_url(&link_info::open_url(url)),
                                Item::Copy(text) => {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                }
                                Item::Favourite(name) => {
                                    if let Some(split) = split {
                                        this.toggle_favourite_emote(split, name, cx);
                                    }
                                }
                                Item::Reply(id) => {
                                    if let Some(split) = split {
                                        this.set_input_reply(split, id, window, cx);
                                    }
                                }
                                Item::OpenIncognito(url) => {
                                    chatterino_session::incognito::open_private(url);
                                }
                                Item::Search(url) => {
                                    chatterino_session::incognito::open_search(url);
                                }
                                Item::OpenStream(url) => {
                                    chatterino_session::incognito::open_stream(url);
                                }
                                Item::OpenChannel { name, new_tab } => {
                                    let kind = if *new_tab {
                                        PromptKind::NewTab
                                    } else {
                                        PromptKind::AddSplit(split)
                                    };
                                    this.apply_channel(
                                        kind,
                                        &chatterino_core::Channel::normalize_name(name),
                                    );
                                    this.layout_changed(cx);
                                }
                                Item::Streamlink(name) => {
                                    chatterino_session::streamlink::request(name);
                                }
                                Item::GoToMessage(id, seq) => {
                                    if let Some(split) = split {
                                        this.go_to_message(split, id, Some(*seq), false, cx);
                                    }
                                }
                                Item::ViewThread(root) => {
                                    if let Some(split) = split {
                                        this.open_reply_thread(split, root, cx);
                                    }
                                }
                                Item::Run(run) => {
                                    if let Some(split) = split {
                                        this.run_menu_command(split, run, cx);
                                    }
                                }
                                Item::HideActivity(hide) => {
                                    hide.apply(&mut this.session.settings);
                                }
                                Item::Submenu(entries) => {
                                    // The menu shows the submenu in its place.
                                    if let Some(menu) = &mut this.menu {
                                        menu.items = entries.clone();
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                    return;
                                }
                            }
                            this.menu = None;
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child(label.clone()),
            );
        }
        let close = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.menu = None;
            cx.notify();
        });
        let backdrop = div()
            .id("menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(close)
            .child(panel);
        // Over the title bar too, as the tabs' menu.
        Some(deferred(backdrop).with_priority(1))
    }
}

impl RunCommand {
    fn new(channel: &str, command: Command, msg: &Message, words: Vec<String>) -> Self {
        Self {
            channel: channel.to_owned(),
            sender: Sender::of(msg),
            command,
            words,
            id: msg.id.as_ref().map(ToString::to_string).unwrap_or_default(),
            text: msg.text.to_string(),
            element_text: String::new(),
        }
    }
}

/// A moderation action on `msg` in `channel`.
fn run_item(channel: &str, command: &str, msg: &Message) -> Item {
    let command = Command::new("(modaction)", command);
    Item::Run(Box::new(RunCommand::new(channel, command, msg, Vec::new())))
}

/// `addImageContextMenuItems`: "Open" and "Copy" with each image size's
/// link and the emote's page; a layered emote gets a submenu per emote.
fn image_items(images: &[ImageMenu]) -> Vec<(SharedString, Item, bool)> {
    let entries = |image: &ImageMenu| -> Vec<(SharedString, Item, bool)> {
        let mut out = Vec::new();
        for (title, open) in [("Open", true), ("Copy", false)] {
            let item = |url: &String| {
                if open {
                    Item::OpenLink(url.clone())
                } else {
                    Item::Copy(url.clone())
                }
            };
            let mut sub: Vec<(SharedString, Item, bool)> = image
                .urls
                .iter()
                .enumerate()
                .map(|(i, url)| (format!("{}x link", 1 << i).into(), item(url), true))
                .collect();
            if let Some(page) = &image.home_page {
                sub.push((
                    format!("{title} {} link", image.kind).into(),
                    item(page),
                    true,
                ));
            }
            if !sub.is_empty() {
                out.push((format!("{title} ›").into(), Item::Submenu(sub), true));
            }
        }
        out
    };
    match images {
        [single] => entries(single),
        many => many
            .iter()
            .map(|image| {
                let name = image.name.clone().unwrap_or_default();
                (
                    format!("{name} ›").into(),
                    Item::Submenu(entries(image)),
                    true,
                )
            })
            .collect(),
    }
}

fn open_url(url: &str) {
    if let Err(err) = webbrowser::open(url) {
        tracing::warn!("could not open {url}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mention_joins_the_end_of_the_input() {
        assert_eq!(add_mention("", "forsen"), "@forsen, ");
        assert_eq!(add_mention("hi", "forsen"), "hi @forsen ");
        assert_eq!(add_mention("hi ", "forsen"), "hi @forsen ");
        assert_eq!(add_mention("hi", "@forsen"), "hi @forsen ");
    }

    #[test]
    fn full_copy_has_time_and_name() {
        let mut msg = Message::system("hello there");
        let names = Names::default();
        let copy_text = |msg: &Message, full: bool, time: Option<&str>| {
            copy_text(msg, full.then_some(&names), time)
        };
        assert_eq!(copy_text(&msg, false, None), "hello there");
        let full = copy_text(&msg, true, Some("h:mm"));
        assert!(full.ends_with(" hello there"), "{full}");
        msg.set_display_name("Forsen");
        assert!(copy_text(&msg, true, Some("h:mm")).ends_with(" Forsen: hello there"));
        assert_eq!(copy_text(&msg, true, None), "Forsen: hello there");
    }
}
