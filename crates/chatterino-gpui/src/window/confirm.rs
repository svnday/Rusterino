//! Yes/no questions over the window (`QMessageBox`): "Remove this
//! tab", "Close Group", the hidden-tabs note. The first button is the
//! default (Enter); Escape or a click outside closes it without an
//! answer.

use std::rc::Rc;

use gpui::{Context, Div, SharedString, Subscription, div, prelude::*, px, rgba};

use super::ChatWindow;
use crate::message::theme_color;

/// What a button does.
type Action = Rc<dyn Fn(&mut ChatWindow, &mut Context<ChatWindow>)>;

pub(super) struct Confirm {
    /// The window (uid) it shows in.
    window: u64,
    title: SharedString,
    text: SharedString,
    buttons: Vec<(SharedString, Option<Action>)>,
    _keys: Subscription,
}

/// A button for [`ChatWindow::confirm`]: its label and what it does.
pub(super) fn button(
    label: impl Into<SharedString>,
    action: impl Fn(&mut ChatWindow, &mut Context<ChatWindow>) + 'static,
) -> (SharedString, Option<Action>) {
    (label.into(), Some(Rc::new(action)))
}

/// A button that only closes the question.
pub(super) fn cancel(label: impl Into<SharedString>) -> (SharedString, Option<Action>) {
    (label.into(), None)
}

impl ChatWindow {
    /// Asks in the current window.
    pub(super) fn confirm(
        &mut self,
        title: impl Into<SharedString>,
        text: impl Into<SharedString>,
        buttons: Vec<(SharedString, Option<Action>)>,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        // Ahead of the key bindings, like the menu's Escape.
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let key = &event.keystroke;
            if key.modifiers.modified() {
                return;
            }
            let answer = match key.key.as_str() {
                "escape" => None,
                "enter" => Some(0),
                _ => return,
            };
            // Only keys typed in the question's window, and not those a
            // dragged split takes.
            let mine = this
                .update(cx, |this, _| {
                    let here = this.window().uid.0;
                    this.dragged_split().is_none()
                        && this.confirm.as_ref().is_some_and(|c| c.window == here)
                })
                .unwrap_or(false);
            if !mine {
                return;
            }
            cx.stop_propagation();
            this.update(cx, |this, cx| this.answer(answer, cx)).ok();
        });
        self.close_menu(cx);
        self.confirm = Some(Confirm {
            window: self.window().uid.0,
            title: title.into(),
            text: text.into(),
            buttons,
            _keys: keys,
        });
        cx.notify();
    }

    /// Closes the question, running the button's action.
    fn answer(&mut self, button: Option<usize>, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm.take() else {
            return;
        };
        if let Some(i) = button
            && let Some((_, Some(action))) = confirm.buttons.get(i)
        {
            // On the window it was asked in.
            self.with_window(confirm.window, |this| action(this, cx));
        }
        cx.notify();
    }

    /// Whether a question or the filter picker is open in the current
    /// window: Enter is its OK button.
    pub(super) fn asking_here(&self) -> bool {
        let here = self.window().uid.0;
        self.confirm.as_ref().is_some_and(|c| c.window == here)
            || self.split_filters.picking_in(here)
    }

    /// A window closed: its menu, question and boxes go too.
    pub(super) fn forget_window_overlays(&mut self, uid: u64) {
        if self.confirm.as_ref().is_some_and(|c| c.window == uid) {
            self.confirm = None;
        }
        if self.context_menu_window() == Some(uid) {
            self.context_menu = None;
        }
        self.split_filters.forget_window(uid);
        self.dialogs.forget_window(uid);
    }

    /// The open question, if it is in the window being drawn.
    pub(super) fn confirm_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let confirm = self.confirm.as_ref()?;
        if confirm.window != self.window().uid.0 {
            return None;
        }
        let splits = &self.theme.splits;
        let border = theme_color(splits.header.border);
        let hover = theme_color(splits.input.background);
        let mut buttons = div().flex().justify_end().gap(px(6.0));
        for (i, (label, _)) in confirm.buttons.iter().enumerate() {
            buttons = buttons.child(
                div()
                    .id(("confirm-button", i))
                    .px(px(10.0))
                    .py(px(3.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(border)
                    .when(i == 0, |b| b.bg(hover))
                    .hover(move |s| s.bg(hover))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.answer(Some(i), cx)))
                    .child(label.clone()),
            );
        }
        let panel = div()
            .w(px(360.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(border)
            .bg(theme_color(splits.header.background))
            .text_size(px(12.0))
            .text_color(theme_color(splits.header.text))
            // Clicks in the box don't close it.
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(confirm.title.clone()),
            )
            .child(confirm.text.clone())
            .child(buttons);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0000_0080))
                .occlude()
                .on_any_mouse_down(cx.listener(|this, _, _, cx| this.answer(None, cx)))
                .child(self.floating(panel, "confirm-panel")),
        )
    }
}
