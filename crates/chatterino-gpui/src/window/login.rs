//! Logging in and switching accounts from the GPUI window: the
//! "Add new account" dialog (`LoginDialog.cpp`) and the account button
//! with its `AccountSwitchPopup`. The logic is shared with egui in
//! [`chatterino_session::accounts`].

use chatterino_session::accounts;
use std::time::{Duration, Instant};

use gpui::{
    ClipboardItem, Context, Div, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, Pixels,
    SharedString, Subscription, Window, div, prelude::*, px, rgb, rgba,
};

use super::ChatWindow;
use crate::input::{ChatInput, InputEvent, Submit};
use crate::message::theme_color;

/// Which tab of the login dialog is shown.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum LoginTab {
    #[default]
    Basic,
    Advanced,
}

/// The Advanced tab's fields, in their order on screen.
const FIELDS: [&str; 4] = ["Username", "User ID", "Client ID", "OAuth token"];
const USERNAME: usize = 0;
const OAUTH_TOKEN: usize = 3;

/// The open "Add new account" dialog.
pub(super) struct Login {
    tab: LoginTab,
    error: Option<String>,
    fields: [Entity<ChatInput>; 4],
    /// A field should take the keys at the next draw.
    focus: Option<usize>,
    /// The dialog itself takes the keys (Escape) when no field does.
    panel_focus: FocusHandle,
    /// Give the keys to the dialog at the next draw.
    focus_panel: bool,
    _events: Vec<Subscription>,
}

impl ChatWindow {
    /// Opens the login dialog, with `error` shown (an expired login).
    pub(super) fn open_login(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.account_popup = false;
        if let Some(login) = &mut self.login {
            if error.is_some() {
                login.error = error;
            }
            cx.notify();
            return;
        }
        let colors = self.input_colors();
        let fields = std::array::from_fn(|i| {
            cx.new(|cx| {
                let mut input = ChatInput::new(colors, cx);
                input.masked = i == OAUTH_TOKEN;
                input
            })
        });
        // Enter clears an input; a field keeps its text. Escape closes,
        // Tab and Shift+Tab move between the fields.
        let events = fields
            .iter()
            .enumerate()
            .flat_map(|(i, field): (usize, &Entity<ChatInput>)| {
                [
                    cx.subscribe(field, |_, field, Submit(text), cx| {
                        field.update(cx, |field, cx| {
                            field.set_text_and_cursor(text, usize::MAX, cx)
                        });
                    }),
                    cx.subscribe(field, |this, _, _: &crate::input::Cancelled, cx| {
                        this.close_login(cx);
                    }),
                    cx.subscribe(field, move |this, _, event: &InputEvent, cx| match event {
                        InputEvent::Complete(forward) => {
                            if let Some(login) = &mut this.login {
                                let n = FIELDS.len();
                                login.focus = Some(if *forward { i + 1 } else { i + n - 1 } % n);
                                cx.notify();
                            }
                        }
                        // "Add user" is enabled once every field is filled.
                        InputEvent::Edited => cx.notify(),
                        _ => {}
                    }),
                ]
            })
            .collect();
        self.login = Some(Login {
            tab: LoginTab::default(),
            error,
            fields,
            focus: None,
            panel_focus: cx.focus_handle(),
            focus_panel: true,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn close_login(&mut self, cx: &mut Context<Self>) {
        if self.login.take().is_some() {
            self.focus_input = true;
            self.focus_prompt = self.prompt.is_some();
            cx.notify();
        }
    }

    /// Hands the keys to the field that asked for them.
    pub(super) fn focus_login(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(login) = &mut self.login else {
            return false;
        };
        if std::mem::take(&mut login.focus_panel) {
            window.focus(&login.panel_focus, cx);
        }
        if let Some(i) = login.focus.take() {
            window.focus(&login.fields[i].focus_handle(cx), cx);
        }
        true
    }

    /// Follows `/accounts/current`: picking an account in the popup,
    /// logging in or removing the current account changes it.
    pub(super) fn follow_current_account(&mut self) {
        self.follow_account(false);
    }

    /// `force`: switch even when the name is the same, as after logging
    /// in again as the current account with a new token.
    fn follow_account(&mut self, force: bool) {
        let current = accounts::current_username(&self.session.settings);
        if current == self.current_username && !force {
            return;
        }
        self.current_username = current;
        self.session
            .switch_account(accounts::load_current(&self.session.settings));
        self.login_warned = false;
    }

    /// The saved token stopped working: ask to log in again, once.
    pub(super) fn login_failed(&mut self, expired: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.login_warned, true) {
            return;
        }
        let text = if expired {
            "Your saved login has expired or was revoked. Please log in again."
        } else {
            "Your saved login no longer works. Please log in again."
        };
        self.open_login(Some(text.to_owned()), cx);
    }

    /// "Paste login info": logs in with the text the login page copied,
    /// then clears the clipboard so the token isn't pasted by accident.
    fn paste_login_info(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.set_login_error("Could not read the clipboard.".to_owned(), cx);
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        match accounts::log_in_with_pasted(&mut self.session.settings, &text) {
            Ok(()) => self.logged_in(cx),
            Err(err) => self.set_login_error(err, cx),
        }
    }

    /// "Add user" on the Advanced tab.
    fn add_user(&mut self, cx: &mut Context<Self>) {
        let Some(login) = &self.login else { return };
        let [username, user_id, client_id, token] = login
            .fields
            .each_ref()
            .map(|field| field.read(cx).text().to_owned());
        match accounts::log_in_with_credentials(
            &mut self.session.settings,
            &user_id,
            &username,
            &client_id,
            &token,
        ) {
            Ok(()) => self.logged_in(cx),
            Err(err) => self.set_login_error(err, cx),
        }
    }

    fn logged_in(&mut self, cx: &mut Context<Self>) {
        self.close_login(cx);
        self.follow_account(true);
    }

    fn set_login_error(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(login) = &mut self.login {
            login.error = Some(error);
            cx.notify();
        }
    }

    /// The account button in the tab bar: the account's name, or
    /// "Log in" when reading anonymously.
    pub(super) fn account_button(
        &self,
        padding: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tabs = &self.theme.tabs;
        let label = self
            .session
            .account
            .as_ref()
            .map_or("Log in".to_owned(), |a| a.login.clone());
        let hover = theme_color(tabs.regular.backgrounds.hover);
        div()
            .id("account-button")
            .flex_none()
            .h_full()
            .flex()
            .items_center()
            .px(padding)
            .text_color(theme_color(tabs.regular.text))
            .hover(move |style| style.bg(hover))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                if accounts::list(&this.session.settings).is_empty()
                    && this.session.account.is_none()
                {
                    this.open_login(None, cx);
                } else if this
                    .account_popup_closed
                    .is_some_and(|at| at.elapsed() < Duration::from_millis(500))
                {
                    // This click already closed the popup (`FocusOutAction`).
                    this.account_popup_closed = None;
                } else {
                    this.account_popup = !this.account_popup;
                    cx.notify();
                }
            }))
            .child(SharedString::from(label))
    }

    /// The `AccountSwitchPopup` under the account button: anonymous and
    /// every account; picking one makes it current.
    pub(super) fn account_popup_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.account_popup {
            return None;
        }
        let splits = &self.theme.splits;
        let current = self.session.account.as_ref().map(|a| a.login.clone());
        let selected_bg = theme_color(self.theme.tabs.selected.backgrounds.regular);
        let hover = theme_color(self.theme.tabs.regular.backgrounds.hover);
        let row = |id: SharedString, label: String, selected: bool| {
            div()
                .id(id)
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(2.0))
                .when(selected, |row| row.bg(selected_bg))
                .hover(move |style| style.bg(hover))
                .cursor_pointer()
                .child(SharedString::from(label))
        };
        let mut list = div()
            .id("account-list")
            .max_h(px(160.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(
                row(
                    "account-anon".into(),
                    accounts::ANONYMOUS_USERNAME_LABEL.to_owned(),
                    current.is_none(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.choose_account(String::new(), cx))),
            );
        for account in accounts::list(&self.session.settings) {
            let selected = current
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(&account.username));
            let name = account.username.clone();
            list = list.child(
                row(
                    format!("account-{}", account.key).into(),
                    account.username,
                    selected,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.choose_account(name.clone(), cx))),
            );
        }
        // Under the account button.
        let origin = self.account_popup_origin(200.0);
        let panel = div()
            .absolute()
            .left(origin.x)
            .top(origin.y)
            .w(px(200.0))
            .p(px(4.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .rounded(px(3.0))
            .border_1()
            .border_color(theme_color(splits.header.border))
            .bg(theme_color(splits.header.background))
            .text_size(px(12.0))
            .text_color(theme_color(splits.header.text))
            // Clicks on the popup don't close it, or reach the split below.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(list)
            .child(div().h(px(1.0)).bg(theme_color(splits.header.border)))
            .child(
                row("account-manage".into(), "Manage Accounts".to_owned(), false).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.open_settings(
                            chatterino_session::settings_pages::tabs::Preference::Accounts,
                            cx,
                        );
                    }),
                ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                // `FocusOutAction::Hide`: a click anywhere else closes it.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.account_popup = false;
                        this.account_popup_closed = Some(Instant::now());
                        cx.notify();
                    }),
                )
                .child(panel),
        )
    }

    fn choose_account(&mut self, username: String, cx: &mut Context<Self>) {
        accounts::set_current(&mut self.session.settings, &username);
        self.session.settings.save();
        self.account_popup = false;
        self.follow_current_account();
        cx.notify();
    }

    /// The login dialog, over everything else.
    pub(super) fn login_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let login = self.login.as_ref()?;
        let splits = &self.theme.splits;
        let border = theme_color(splits.header.border);
        let button = |id: &'static str, label: &'static str, enabled: bool| {
            div()
                .id(id)
                .px(px(10.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(border)
                .when(enabled, |b| b.cursor_pointer())
                .when(!enabled, |b| b.opacity(0.5))
                .child(label)
        };
        let tab = |id: &'static str, label: &'static str, which: LoginTab| {
            let selected = login.tab == which;
            div()
                .id(id)
                .px(px(10.0))
                .py(px(3.0))
                .border_b_2()
                .border_color(if selected {
                    theme_color(self.theme.tabs.selected.line.regular)
                } else {
                    rgba(0)
                })
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(login) = &mut this.login {
                        login.tab = which;
                        if which == LoginTab::Advanced {
                            login.focus = Some(USERNAME);
                        } else {
                            login.focus_panel = true;
                        }
                        cx.notify();
                    }
                }))
        };
        let body = match login.tab {
            LoginTab::Basic => div()
                .flex()
                .gap(px(6.0))
                .child(
                    button("login-browser", "Log in (Opens in browser)", true)
                        .on_click(cx.listener(|_, _, _, cx| cx.open_url(accounts::LOGIN_PAGE))),
                )
                .child(
                    button("login-paste", "Paste login info", true)
                        .on_click(cx.listener(|this, _, _, cx| this.paste_login_info(cx))),
                ),
            LoginTab::Advanced => {
                let complete = login
                    .fields
                    .iter()
                    .all(|field| !field.read(cx).text().trim().is_empty());
                let mut grid = div().flex().flex_col().gap(px(4.0));
                for (i, (name, field)) in FIELDS.iter().zip(&login.fields).enumerate() {
                    grid = grid.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().w(px(80.0)).flex_none().child(*name))
                            .child(
                                div()
                                    .id(("login-field", i))
                                    .flex_1()
                                    .px(px(6.0))
                                    .py(px(4.0))
                                    .rounded(px(3.0))
                                    .bg(theme_color(splits.input.background))
                                    .font_family(self.style.font.clone())
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .child(field.clone()),
                            ),
                    );
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        "1. Fill in your username\n2. Fill in your user ID\n3. Fill in your client ID\n4. Fill in your OAuth token\n5. Press Add user",
                    )
                    .child(grid)
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(button("login-add", "Add user", complete).when(
                                complete,
                                |b| b.on_click(cx.listener(|this, _, _, cx| this.add_user(cx))),
                            ))
                            .child(button("login-clear", "Clear fields", true).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Some(login) = &this.login {
                                        for field in &login.fields {
                                            field.update(cx, |field, cx| {
                                                field.set_text_and_cursor("", 0, cx);
                                            });
                                        }
                                    }
                                    cx.notify();
                                }),
                            )),
                    )
            }
        };
        let panel = div()
            .track_focus(&login.panel_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_login(cx);
                }
            }))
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
            .child(div().text_size(px(14.0)).child("Add new account"))
            .child(
                div()
                    .flex()
                    .child(tab("login-tab-basic", "Basic", LoginTab::Basic))
                    .child(tab("login-tab-advanced", "Advanced", LoginTab::Advanced)),
            )
            .child(body)
            .children(
                login
                    .error
                    .clone()
                    .map(|error| div().text_color(rgb(0xff6b6b)).child(error)),
            )
            .child(
                div().flex().justify_end().child(
                    button("login-close", "Close", true)
                        .on_click(cx.listener(|this, _, _, cx| this.close_login(cx))),
                ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0000_0080))
                .occlude()
                .child(panel),
        )
    }
}
