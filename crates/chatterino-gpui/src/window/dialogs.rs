//! Dialogs in windows of their own, as the egui renderer's
//! `popup_viewport` windows (`UserInfoPopup` and the others are
//! top-level windows in C++): user cards, search popups and chatter
//! lists so far.
//!
//! The [`ChatWindow`] keeps every dialog's state. A dialog's window only
//! has a thin root view that draws through it, so a dialog reads the
//! session (and the images) the way the main window does, and its
//! buttons act on the `ChatWindow` directly.

use std::collections::HashMap;

use gpui::{
    AnyElement, AnyView, AnyWindowHandle, App, Bounds, Context, Entity, FocusHandle, KeyDownEvent,
    SharedString, Subscription, WeakEntity, Window, WindowBounds, WindowOptions, div, point,
    prelude::*, px, size,
};

use chatterino_core::layout::SplitId;

use chatterino_session::hotkeys::{PopupHotkey, PressedInPopup, Sequence};
use chatterino_session::user_card::CardAction;
use chatterino_settings::hotkeys::Hotkey;

use super::ChatWindow;
use super::chatter_list::ChatterListDialog;
use super::followed::FollowedDialog;
use super::reply_thread::ThreadDialog;
use super::search::SearchDialog;
use super::user_card::CardDialog;
use crate::input::ChatInput;
use crate::message::theme_color;
use crate::pressed_key::PressedKey;

/// What a dialog window shows.
pub(super) enum Dialog {
    UserCard(Box<CardDialog>),
    Search(Box<SearchDialog>),
    ChatterList(Box<ChatterListDialog>),
    Followed(Box<FollowedDialog>),
    Thread(Box<ThreadDialog>),
}

impl Dialog {
    fn title(&self) -> String {
        match self {
            Self::UserCard(card) => card.title(),
            Self::Search(search) => search.title(),
            Self::ChatterList(list) => list.title(),
            Self::Followed(followed) => followed.title(),
            Self::Thread(thread) => thread.title(),
        }
    }
}

/// An open dialog: its window once it is open, and its state.
pub(super) struct OpenDialog {
    pub(super) window: Option<AnyWindowHandle>,
    /// The title its window was last given.
    title: String,
    /// Opened as a borderless rounded window (`ROUNDED_POPUPS`).
    rounded: bool,
    /// A text field in it was hidden: its window takes the keys.
    pub(super) refocus: bool,
    pub(super) dialog: Dialog,
}

/// A dialog a command asked for. Commands run without a GPUI context, so
/// it opens once the command returns.
pub(super) enum Request {
    /// `/usercard`: the split, the user and the channel.
    UserCard(SplitId, String, String),
}

#[derive(Default)]
pub(super) struct Dialogs {
    pub(super) open: HashMap<u64, OpenDialog>,
    pub(super) requested: Vec<Request>,
    /// The quick switcher, when open (drawn over a chat window).
    pub(super) switcher: Option<super::quick_switcher::QuickSwitcher>,
    /// The channel picker, when open (drawn over a chat window).
    pub(super) picker: Option<super::channel_picker::ChannelPicker>,
    next_id: u64,
    /// `UserCards.size`: the size of the user card last drawn, which new
    /// cards open at (as egui does, for this run only).
    pub(super) card_size: Option<(f32, f32)>,
}

impl Dialogs {
    /// A chat window closed: what was drawn over it goes too.
    pub(super) fn forget_window(&mut self, uid: u64) {
        self.switcher.take_if(|switcher| switcher.window == uid);
        self.picker.take_if(|picker| picker.window == uid);
    }

    pub(super) fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// The message boxes of the open reply threads.
    pub(super) fn thread_inputs(&self) -> impl Iterator<Item = Entity<ChatInput>> {
        self.open.values().filter_map(|open| match &open.dialog {
            Dialog::Thread(thread) => Some(thread.input()),
            _ => None,
        })
    }

    pub(super) fn get_mut(&mut self, id: u64) -> Option<&mut Dialog> {
        self.open.get_mut(&id).map(|open| &mut open.dialog)
    }
}

/// A dialog window's root: draws the dialog `id` through the
/// [`ChatWindow`], and closes with Escape.
pub(super) struct DialogRoot {
    main: WeakEntity<ChatWindow>,
    id: u64,
    focus: FocusHandle,
    /// The popup window hotkeys' keys pressed so far.
    sequence: Sequence,
    _subscriptions: Vec<Subscription>,
}

impl DialogRoot {
    fn new(
        main: WeakEntity<ChatWindow>,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        // The dialog draws what the main window knows: draw again when it
        // changes.
        if let Some(entity) = main.upgrade() {
            subscriptions.push(cx.observe(&entity, |_, _, cx| cx.notify()));
        }
        // `autoCloseUserPopup` and the like.
        subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                return;
            }
            let id = this.id;
            let close = this
                .main
                .update(cx, |main, _| main.dialog_closes_on_focus_loss(id))
                .unwrap_or(false);
            if close {
                window.remove_window();
            }
        }));
        // The window closed: forget the dialog.
        let weak = main.clone();
        cx.on_release(move |_, cx| {
            let _ = weak.update(cx, |main, cx| {
                main.dialogs.open.remove(&id);
                cx.notify();
            });
        })
        .detach();
        Self {
            main,
            id,
            focus: cx.focus_handle(),
            sequence: Sequence::default(),
            _subscriptions: subscriptions,
        }
    }

    /// The next key of a hotkey that was begun, before a text box types
    /// it.
    fn capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sequence.has_begun() {
            let pressed = self.popup_hotkey(event, window, cx);
            self.run(pressed, window, cx);
        }
    }

    /// A key that nothing in the window took.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.id;
        // Escape closes what is open in the window first.
        let escape = event.keystroke.key == "escape";
        let closed = escape
            && (self.main)
                .update(cx, |main, cx| main.dialog_escape(id, cx))
                .unwrap_or_default();
        if closed {
            self.sequence.reset();
            return;
        }
        let pressed = self.popup_hotkey(event, window, cx);
        // Other windows have Escape for this only.
        if escape && pressed.is_none() {
            window.remove_window();
            cx.stop_propagation();
        }
        let modifiers = event.keystroke.modifiers;
        let copies = event.keystroke.key == "c"
            && (modifiers.control || modifiers.platform)
            && !modifiers.alt
            && !modifiers.shift;
        // Ctrl+C with no box focused: the selected messages.
        if !self.run(pressed, window, cx) && copies {
            let _ = (self.main).update(cx, |main, cx| main.copy_dialog_selection(id, cx));
        }
    }

    /// Does what the hotkey asks for. `false`: the key was none.
    fn run(
        &mut self,
        pressed: Option<PressedInPopup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = self.id;
        match pressed {
            None | Some(PressedInPopup::Nothing) => return false,
            Some(PressedInPopup::Run(PopupHotkey::Close)) => window.remove_window(),
            Some(PressedInPopup::Run(hotkey)) => {
                let _ = (self.main).update(cx, |main, cx| main.dialog_hotkey(id, hotkey, cx));
            }
            Some(PressedInPopup::Taken) => {}
        }
        cx.stop_propagation();
        true
    }

    /// The popup window hotkeys (`UserInfoPopup`'s and
    /// `ReplyThreadPopup`'s `addShortcuts`). `None`: this window has none.
    fn popup_hotkey(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<PressedInPopup> {
        let main = self.main.upgrade()?;
        let main = main.read(cx);
        let hotkeys = main.dialog_hotkeys(self.id)?;
        let typing = !self.focus.is_focused(window);
        let key = PressedKey::in_window(event, window, typing);
        // While it asks something, keys are the answer.
        let Some(key) = key.filter(|_| !main.dialog_asks(self.id)) else {
            self.sequence.reset();
            return Some(PressedInPopup::Nothing);
        };
        let pressed = (self.sequence).press_in_popup(hotkeys, key.press(), event.is_held, typing);
        Some(pressed)
    }
}

impl Render for DialogRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // At first, and when the text field that had the keys is gone.
        let refocus = self
            .main
            .update(cx, |main, _| main.dialog_refocuses(self.id));
        if refocus.unwrap_or_default() || window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        if !window.is_window_active() {
            self.sequence.reset();
        }
        let id = self.id;
        let content = self
            .main
            .update(cx, |main, cx| {
                let content = main.render_dialog(id, window, cx)?;
                let open = main.dialogs.open.get(&id)?;
                Some(if open.rounded {
                    let title = open.dialog.title();
                    main.rounded_frame(id, title, content, cx)
                } else {
                    content
                })
            })
            .ok()
            .flatten()
            .unwrap_or_else(|| div().into_any_element());
        let id = self.id;
        let menu = self
            .main
            .update(cx, |main, cx| main.menu_overlay(Some(id), window, cx))
            .ok()
            .flatten();
        let zoom = (self.main)
            .update(cx, |_, cx| ChatWindow::zoom_wheel(None, cx))
            .ok();
        div()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::capture_key_down))
            .on_key_down(cx.listener(Self::key_down))
            .children(zoom)
            .child(content)
            .children(menu)
    }
}

impl ChatWindow {
    /// Opens the dialogs commands asked for.
    pub(super) fn open_requested_dialogs(&mut self, cx: &mut Context<Self>) {
        for request in std::mem::take(&mut self.dialogs.requested) {
            match request {
                Request::UserCard(split, user, channel) => {
                    self.open_user_card(split, &user, &channel, cx);
                }
            }
        }
    }

    /// Opens `dialog` in a window of its own, `size` big, near the middle
    /// of the screen.
    pub(super) fn open_dialog(
        &mut self,
        id: u64,
        dialog: Dialog,
        (width, height): (f32, f32),
        cx: &mut Context<Self>,
    ) {
        let title = dialog.title();
        let rounded = self.rounded_popups();
        self.dialogs.open.insert(
            id,
            OpenDialog {
                window: None,
                title: title.clone(),
                rounded,
                refocus: false,
                dialog,
            },
        );
        self.report_shown_channels();
        // A rounded window has a transparent margin around its panel.
        let pad = if rounded {
            2.0 * super::rounded_popup::MARGIN
        } else {
            0.0
        };
        let (width, height) = (width + pad, height + pad);
        let mut bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        // Each one a little further, so they don't hide each other.
        let offset = px(24.0 * (self.dialogs.open.len() % 8) as f32);
        bounds.origin += point(offset, offset);
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(250.0 + pad), px(200.0 + pad))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            app_id: Some("chatterino".to_owned()),
            ..Default::default()
        };
        if rounded {
            Self::make_rounded(&mut options);
        }
        let main = cx.weak_entity();
        let opened = cx.open_window(options, move |window, cx| {
            let handle = window.window_handle();
            let _ = main.update(cx, |main, _| {
                if let Some(open) = main.dialogs.open.get_mut(&id) {
                    open.window = Some(handle);
                }
            });
            cx.new(|cx| DialogRoot::new(main, id, window, cx))
        });
        cx.spawn(async move |this, cx| {
            if let Err(err) = opened.await {
                tracing::error!("could not open a dialog window: {err:#}");
                let _ = this.update(cx, |this, _| this.dialogs.open.remove(&id));
            }
        })
        .detach();
    }

    /// Closes the dialog `id`'s window.
    pub(super) fn close_dialog(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(handle) = self.dialogs.open.get(&id).and_then(|open| open.window) else {
            return;
        };
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
    }

    /// Brings a dialog's window to the front.
    pub(super) fn raise_dialog(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(handle) = self.dialogs.open.get(&id).and_then(|open| open.window) else {
            return;
        };
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
    }

    /// Closes every dialog: the main window is closing.
    pub(super) fn close_dialogs(&mut self, cx: &mut App) {
        for open in std::mem::take(&mut self.dialogs.open).into_values() {
            if let Some(handle) = open.window {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }
    }

    /// Applies what finished loading for the dialogs. Called every tick.
    pub(super) fn tick_dialogs(&mut self, cx: &mut Context<Self>) {
        self.poll_user_cards(cx);
        self.poll_chatter_lists();
        self.poll_followed(cx);
        // Each window's title follows its dialog's.
        for open in self.dialogs.open.values_mut() {
            let title = open.dialog.title();
            let Some(handle) = open.window.filter(|_| open.title != title) else {
                continue;
            };
            open.title.clone_from(&title);
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.set_window_title(&title));
            });
        }
    }

    fn render_dialog(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let kind = match self.dialogs.open.get(&id).map(|open| &open.dialog) {
            Some(Dialog::UserCard(_)) => DialogKind::UserCard,
            Some(Dialog::Search(_)) => DialogKind::Search,
            Some(Dialog::ChatterList(_)) => DialogKind::ChatterList,
            Some(Dialog::Followed(_)) => DialogKind::Followed,
            Some(Dialog::Thread(_)) => DialogKind::Thread,
            None => return None,
        };
        Some(match kind {
            DialogKind::UserCard => {
                let size = window.window_bounds().get_bounds().size;
                let pad = if self.dialogs.open.get(&id).is_some_and(|o| o.rounded) {
                    2.0 * super::rounded_popup::MARGIN
                } else {
                    0.0
                };
                self.dialogs.card_size =
                    Some((f32::from(size.width) - pad, f32::from(size.height) - pad));
                self.render_user_card(id, window, cx)
            }
            DialogKind::Search => self.render_search(id, window, cx),
            DialogKind::ChatterList => self.render_chatter_list(id, window, cx),
            DialogKind::Followed => self.render_followed(id, window, cx),
            DialogKind::Thread => self.render_reply_thread(id, window, cx),
        })
    }

    /// Whether the dialog's window takes the keys back from a text field
    /// in it that is hidden now.
    fn dialog_refocuses(&mut self, id: u64) -> bool {
        let open = self.dialogs.open.get_mut(&id);
        open.is_some_and(|open| std::mem::take(&mut open.refocus))
    }

    /// The popup window hotkeys the dialog has.
    fn dialog_hotkeys(&self, id: u64) -> Option<&[Hotkey]> {
        match &self.dialogs.open.get(&id)?.dialog {
            Dialog::UserCard(_) => Some(&self.hotkeys.popup.user_card),
            Dialog::Thread(_) => Some(&self.hotkeys.popup.reply_window),
            Dialog::Search(_) | Dialog::ChatterList(_) | Dialog::Followed(_) => None,
        }
    }

    /// Whether a menu or a question in the dialog waits for an answer.
    fn dialog_asks(&self, id: u64) -> bool {
        self.menu.as_ref().is_some_and(|m| m.dialog == Some(id))
            || matches!(
                self.dialogs.open.get(&id).map(|open| &open.dialog),
                Some(Dialog::UserCard(card)) if card.asking() || card.menu_open()
            )
    }

    fn dialog_hotkey(&mut self, id: u64, hotkey: PopupHotkey, cx: &mut Context<Self>) {
        match (hotkey, self.dialogs.get_mut(id)) {
            (PopupHotkey::Pin, Some(Dialog::UserCard(card))) => card.toggle_pinned(),
            (PopupHotkey::Pin, Some(Dialog::Thread(thread))) => thread.toggle_pinned(),
            (PopupHotkey::ScrollPage { up }, Some(dialog)) => {
                let Some(messages) = dialog.messages() else {
                    return;
                };
                super::wheel::scroll_page(messages.list, up);
            }
            (PopupHotkey::Moderate(arguments), Some(Dialog::UserCard(card))) => {
                match self.session.card_hotkey(card.info(), &arguments) {
                    Ok(CardAction::ConfirmBan) => card.ask_ban(),
                    Ok(action) => self.card_action(action, cx),
                    Err(err) => tracing::warn!("{err}"),
                }
            }
            _ => return,
        }
        cx.notify();
    }

    /// Escape closes what is open in the dialog. `false`: nothing was.
    fn dialog_escape(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        // A message's menu closes first.
        let menu = self.menu.take_if(|menu| menu.dialog == Some(id));
        let closed = menu.is_some()
            || match self.dialogs.get_mut(id) {
                Some(Dialog::UserCard(card)) => !card.escape(),
                Some(Dialog::Followed(followed)) => !followed.escape(),
                Some(Dialog::Search(_) | Dialog::ChatterList(_) | Dialog::Thread(_)) | None => {
                    false
                }
            };
        if closed {
            cx.notify();
        }
        closed
    }

    fn dialog_closes_on_focus_loss(&mut self, id: u64) -> bool {
        let auto_close = self
            .session
            .settings
            .get(&chatterino_settings::keys::AUTO_CLOSE_USER_POPUP);
        let thread_auto_close = self
            .session
            .settings
            .get(&chatterino_settings::keys::AUTO_CLOSE_THREAD_POPUP);
        match self.dialogs.get_mut(id) {
            Some(Dialog::UserCard(card)) => auto_close && card.closes_on_focus_loss(),
            Some(Dialog::Thread(thread)) => thread_auto_close && thread.closes_on_focus_loss(),
            Some(Dialog::Search(_) | Dialog::ChatterList(_) | Dialog::Followed(_)) | None => false,
        }
    }
}

#[derive(Clone, Copy)]
enum DialogKind {
    UserCard,
    Search,
    ChatterList,
    Followed,
    Thread,
}

/// A tooltip with one line of text.
pub(super) struct Tip {
    text: SharedString,
    background: gpui::Rgba,
    color: gpui::Rgba,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(6.0))
            .py(px(3.0))
            .rounded(px(3.0))
            .text_size(px(12.0))
            .bg(self.background)
            .text_color(self.color)
            .child(self.text.clone())
    }
}

impl ChatWindow {
    /// A tooltip builder showing `text` in the theme's colors.
    pub(super) fn tip(
        &self,
        text: impl Into<SharedString>,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        let text = text.into();
        let background = theme_color(self.theme.window.background);
        let color = theme_color(self.theme.window.text);
        move |_, cx| {
            cx.new(|_| Tip {
                text: text.clone(),
                background,
                color,
            })
            .into()
        }
    }
}
