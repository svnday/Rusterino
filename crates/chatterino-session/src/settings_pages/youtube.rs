//! The YouTube page: connecting the user's own Google project, signing in,
//! and what is left of the day's quota.
//!
//! The page is a list of [`Part`]s that each renderer draws, and
//! [`PageState`] does what its buttons say. Changes here take effect at
//! once, like on the Accounts page; the dialog's Cancel doesn't take them
//! back.

use std::path::Path;

use chatterino_settings::{Settings, TimeoutButton, keys};
use chatterino_youtube_api::{Channel, OAuthClient};
use chrono::{DateTime, Local, Utc};

use super::view::{Item, Layout, Selected, Widget};
use crate::user_card::timeout_seconds;
use crate::youtube_account::{State, YouTubeAccount};

/// The most that is read of a file: Google's are under 1 KB.
const MAX_FILE_SIZE: u64 = 64 * 1024;

const INTRO: &str = "Reading YouTube chat needs no setup. To send messages, time out, ban and \
    delete, connect a Google project of your own. It's free and takes about five minutes. The \
    project is yours alone: Rusterino has none, and nothing you do goes through anyone else's.";

const TIMEOUTS_AND_BANS: &str = "Timeouts on YouTube can't be undone: they only run out. \
    Permanent bans can be lifted, but Rusterino can lift only the ones you made in Rusterino. Lift \
    any other ban on YouTube.";

/// The setup guide. Texts can have `<a href="…">links</a>`.
const STEPS: [&str; 6] = [
    "Open <a href=\"https://console.cloud.google.com/auth/overview/personal\">Google's page for \
     personal apps</a>. Check at the top right that it shows the Google account you use on \
     YouTube. If your account doesn't have 2-Step Verification, Google has you turn it on first.",
    "Let Google create a new project, or pick one you have. As the application type, choose \
     \"Desktop app\". Leave the box about AI agents empty, accept the terms and click \
     \"Continue\".",
    "Google now shows a client ID and a client secret, and shows the secret only this once. \
     Click \"Download JSON\", then load that file below. Or copy both into the fields.",
    "Open the <a href=\"https://console.cloud.google.com/apis/library/youtube.googleapis.com\">\
     YouTube Data API v3</a>, check that the same project is picked at the top, and click \
     \"Enable\".",
    "If you filled in the fields, click \"Save client\" below. Then click \"Sign in with Google\".",
    "Delete the file you downloaded. Rusterino keeps the secret in Windows Credential Manager \
     and doesn't need the file again.",
];

const TROUBLE: &str = "If Google says \"This client is restricted to personal use only\", you \
    picked another Google account than the one that made the project, or a channel that is a \
    Brand Account. Brand Accounts need a different kind of project: on the \
    <a href=\"https://console.cloud.google.com/auth/overview\">Google Auth Platform</a> of a new \
    project, choose \"External\", add your own address under Audience > Test users, and create a \
    \"Desktop app\" client under Clients. Enable the YouTube Data API v3 for that project too (step \
    4). When you sign in, Google warns that it hasn't verified the app. That's your own project, so \
    you can go on. You'll have to sign in again every 7 days.";

const DELETE_FILE: &str = "You can delete the file from Google now. It has your client secret in \
    it, and Rusterino doesn't need it again.";

/// One thing on the page, from top to bottom.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// Starts a group.
    Title(&'static str),
    /// Plain text; can have links, like [`Item::Description`].
    Text(String),
    /// Something to know beforehand, drawn to stand out: a heading and a
    /// text.
    Note(&'static str, String),
    /// A step of the setup guide, with its number.
    Step(usize, &'static str),
    /// A name and its value on one line.
    Value(&'static str, String),
    /// The fields for the client ID and the secret (hidden as it's typed).
    /// Enter in either does [`Action::Save`].
    ClientFields,
    /// The signed-in channel.
    Channel {
        title: String,
        /// `@name`
        handle: Option<String>,
        /// An `https:` address.
        picture: Option<String>,
    },
    /// What went wrong or worked; can have links.
    Notice {
        text: String,
        is_error: bool,
    },
    /// How much of the day's quota is used, from 0 to 1.
    Meter(f32),
    Buttons(Vec<Button>),
}

impl From<&Channel> for Part {
    fn from(channel: &Channel) -> Self {
        Part::Channel {
            title: channel.title.clone(),
            handle: channel.handle.clone(),
            picture: channel.picture.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Button {
    pub label: &'static str,
    pub action: Action,
    /// The next thing to do, drawn to stand out.
    pub primary: bool,
    pub tooltip: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ToggleGuide,
    LoadFile,
    Save,
    ChangeClient,
    KeepClient,
    RemoveClient,
    SignIn,
    CopySignInLink,
    CancelSignIn,
    CheckAgain,
    SignOut,
}

/// What [`PageState::run`] leaves to the renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Ask for a `.json` file, then call [`PageState::load_file`].
    ChooseFile,
    /// Call [`PageState::save`] with what the fields hold.
    ReadFields,
    Copy(String),
}

/// What the page remembers while it's open.
#[derive(Debug, Clone, Default)]
pub struct PageState {
    /// Entering another client while one is saved.
    editing: bool,
    /// The guide was opened or closed by hand.
    guide: Option<bool>,
    /// What is wrong with the fields or the file.
    error: Option<String>,
    /// The link of the sign-in that is going on was copied.
    copied: bool,
    /// The saved client is from a file, which isn't needed any more.
    loaded: bool,
}

impl PageState {
    /// Does what a button says, up to what only the renderer can do.
    pub fn run(&mut self, account: &mut YouTubeAccount, action: Action) -> Option<Effect> {
        match action {
            Action::ToggleGuide => {
                self.guide = Some(!self.shows_guide(account));
            }
            Action::LoadFile => return Some(Effect::ChooseFile),
            Action::Save => return Some(Effect::ReadFields),
            Action::ChangeClient => {
                self.editing = true;
                self.error = None;
            }
            Action::KeepClient => {
                self.editing = false;
                self.error = None;
            }
            Action::RemoveClient => {
                self.editing = false;
                self.loaded = false;
                account.remove_client();
            }
            Action::SignIn => {
                self.copied = false;
                account.sign_in();
            }
            Action::CopySignInLink => {
                self.copied = true;
                return account
                    .sign_in_url()
                    .map(|url| Effect::Copy(url.to_owned()));
            }
            Action::CancelSignIn => account.cancel(),
            Action::CheckAgain => account.check_again(),
            Action::SignOut => account.sign_out(),
        }
        None
    }

    /// Saves what the fields hold. When it returns `true`, empty them.
    pub fn save(&mut self, account: &mut YouTubeAccount, id: &str, secret: &str) -> bool {
        let client = OAuthClient::new(id, secret).map_err(|err| err.to_string());
        self.finish(account, client)
    }

    /// For the dialog's own Save button: saves what is still in the fields,
    /// as Google shows the secret only once. `false` when it can't be saved:
    /// keep the dialog open and show this page, which says why.
    pub fn save_typed(&mut self, account: &mut YouTubeAccount, id: &str, secret: &str) -> bool {
        (id.trim().is_empty() && secret.trim().is_empty()) || self.save(account, id, secret)
    }

    /// Saves the client from the file Google gave the user. When it returns
    /// `true`, empty the fields.
    pub fn load_file(&mut self, account: &mut YouTubeAccount, path: &Path) -> bool {
        let client = read_client_file(path);
        self.finish(account, client) && {
            self.loaded = true;
            true
        }
    }

    fn finish(
        &mut self,
        account: &mut YouTubeAccount,
        client: Result<OAuthClient, String>,
    ) -> bool {
        self.error = client.and_then(|client| account.set_client(client)).err();
        if self.error.is_none() {
            self.editing = false;
            self.loaded = false;
        }
        self.error.is_none()
    }

    /// Open until the user has been through all of it.
    fn shows_guide(&self, account: &YouTubeAccount) -> bool {
        self.guide.unwrap_or(!account.works())
    }
}

fn read_client_file(path: &Path) -> Result<OAuthClient, String> {
    let size = std::fs::metadata(path).map_err(|err| format!("Could not read the file: {err}"))?;
    if size.len() > MAX_FILE_SIZE {
        return Err(chatterino_youtube_api::ClientError::NotAClientFile.to_string());
    }
    let bytes = std::fs::read(path).map_err(|err| format!("Could not read the file: {err}"))?;
    OAuthClient::from_json(&String::from_utf8_lossy(&bytes)).map_err(|err| err.to_string())
}

/// What the page shows now.
pub fn parts(
    account: &YouTubeAccount,
    settings: &Settings,
    page: &PageState,
    now: DateTime<Utc>,
) -> Vec<Part> {
    let (experimental, why) = super::experimental("YouTube");
    let mut parts = vec![
        Part::Title("YouTube"),
        Part::Note(experimental, why),
        Part::Note("Timeouts and bans", TIMEOUTS_AND_BANS.to_owned()),
        Part::Text(INTRO.to_owned()),
    ];
    project(account, page, &mut parts);
    if account.state() == State::NotSetUp {
        notice(account, &mut parts);
    } else {
        sign_in(account, page, &mut parts);
        quota(account, settings, now, &mut parts);
    }
    parts
}

fn notice(account: &YouTubeAccount, parts: &mut Vec<Part>) {
    if let Some(notice) = account.notice() {
        parts.push(Part::Notice {
            text: notice.text.clone(),
            is_error: notice.is_error,
        });
    }
}

fn button(label: &'static str, action: Action) -> Button {
    Button {
        label,
        action,
        primary: false,
        tooltip: None,
    }
}

fn primary(label: &'static str, action: Action) -> Button {
    Button {
        primary: true,
        ..button(label, action)
    }
}

fn project(account: &YouTubeAccount, page: &PageState, parts: &mut Vec<Part>) {
    parts.push(Part::Title("Your Google project"));
    let guide = page.shows_guide(account);
    parts.push(Part::Buttons(vec![button(
        if guide {
            "Hide the setup guide"
        } else {
            "Show the setup guide"
        },
        Action::ToggleGuide,
    )]));
    if guide {
        parts.extend(
            STEPS
                .iter()
                .enumerate()
                .map(|(n, text)| Part::Step(n + 1, text)),
        );
        parts.push(Part::Text(TROUBLE.to_owned()));
    }
    let saved = account.client_id();
    if let Some(id) = saved {
        let name = if page.editing {
            "Saved client ID"
        } else {
            "Client ID"
        };
        parts.push(Part::Value(name, id.to_owned()));
        if page.loaded {
            parts.push(Part::Text(DELETE_FILE.to_owned()));
        }
    }
    if saved.is_none() || page.editing {
        parts.push(Part::ClientFields);
        if let Some(error) = &page.error {
            parts.push(Part::Notice {
                text: error.clone(),
                is_error: true,
            });
        }
        let mut buttons = vec![
            primary("Save client", Action::Save),
            button("Load the file from Google...", Action::LoadFile),
        ];
        if saved.is_some() {
            buttons.push(button("Keep the saved one", Action::KeepClient));
        }
        parts.push(Part::Buttons(buttons));
    } else {
        parts.push(Part::Buttons(vec![
            Button {
                tooltip: Some(
                    "Enter another client ID and secret. Another client ID signs you out, also \
                     on other computers that use the same Google project.",
                ),
                ..button("Change", Action::ChangeClient)
            },
            Button {
                tooltip: Some(
                    "Deletes the client secret from this computer and signs you out, also on \
                     other computers that use the same Google project.",
                ),
                ..button("Remove", Action::RemoveClient)
            },
        ]));
    }
}

fn sign_in(account: &YouTubeAccount, page: &PageState, parts: &mut Vec<Part>) {
    parts.push(Part::Title("Account"));
    let buttons = match account.state() {
        State::NotSetUp => return,
        State::SignedOut => {
            parts.push(Part::Text(
                "You're not signed in, so YouTube chats are read-only.".to_owned(),
            ));
            vec![primary("Sign in with Google", Action::SignIn)]
        }
        State::SigningIn if account.is_finishing() => {
            parts.push(Part::Text(
                "Google let you in. Asking YouTube which channel you are.".to_owned(),
            ));
            vec![button("Cancel", Action::CancelSignIn)]
        }
        State::SigningIn => {
            parts.push(Part::Text(
                "Waiting for your browser. Pick the channel you want to chat and moderate with, \
                 and allow access. If the browser didn't open, or you use another one for \
                 YouTube, copy the link and open it there."
                    .to_owned(),
            ));
            if !page.shows_guide(account) {
                parts.push(Part::Text(TROUBLE.to_owned()));
            }
            if let Some(channel) = account.channel() {
                parts.push(Part::Text(
                    "Until then you're still signed in as:".to_owned(),
                ));
                parts.push(channel.into());
            }
            let mut buttons = Vec::new();
            if account.sign_in_url().is_some() {
                let label = if page.copied {
                    "Link copied"
                } else {
                    "Copy the link"
                };
                buttons.push(button(label, Action::CopySignInLink));
            }
            buttons.push(button("Cancel", Action::CancelSignIn));
            buttons
        }
        State::Unconfirmed => {
            parts.push(Part::Text(
                "Google let you in, but YouTube didn't say which channel you are, so you can't \
                 chat or moderate yet."
                    .to_owned(),
            ));
            vec![
                primary("Try again", Action::CheckAgain),
                button("Sign out", Action::SignOut),
            ]
        }
        State::Ready => {
            parts.extend(account.channel().map(Part::from));
            vec![
                Button {
                    tooltip: Some("Sign in again and pick another channel."),
                    ..button("Switch channel", Action::SignIn)
                },
                Button {
                    tooltip: Some(
                        "Also ends the sign-in on other computers that use the same Google \
                         project.",
                    ),
                    ..button("Sign out", Action::SignOut)
                },
            ]
        }
    };
    notice(account, parts);
    parts.push(Part::Buttons(buttons));
}

fn quota(account: &YouTubeAccount, settings: &Settings, now: DateTime<Utc>, parts: &mut Vec<Part>) {
    let limit = daily_limit(settings);
    let left = account.quota(now, limit);
    parts.push(Part::Title("Quota today"));
    parts.push(Part::Text(
        "Google gives your project a number of units a day. A message or a delete costs 20, a \
         timeout, ban or unban 200. Reading chat costs nothing. Rusterino counts what it uses \
         itself."
            .to_owned(),
    ));
    #[allow(clippy::cast_precision_loss)] // A bar's width.
    parts.push(Part::Meter((left.used as f32 / limit as f32).min(1.0)));
    let units = format!("{} of {} units", thousands(left.used), thousands(limit));
    parts.push(Part::Value(
        "Used",
        if left.refused {
            format!("at least {units}, says Google")
        } else {
            units
        },
    ));
    parts.push(Part::Value("Timeouts or bans left", left.bans.to_string()));
    parts.push(Part::Value(
        "Starts over",
        left.resets
            .with_timezone(&Local)
            .format("%H:%M")
            .to_string(),
    ));
}

/// The units a day of the user's project.
pub fn daily_limit(settings: &Settings) -> u32 {
    u32::try_from(settings.get(&keys::YOUTUBE_DAILY_QUOTA))
        .unwrap_or_default()
        .max(1)
}

fn thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Lengths to pick for a [`timeout_button`]; others can be typed.
const TIMEOUTS: [&str; 10] = [
    "10s", "30s", "1m", "5m", "10m", "30m", "1h", "6h", "12h", "24h",
];

/// The length of the user card's timeout button `n`.
fn timeout_button(n: usize) -> Widget {
    Widget::dropdown(
        format!("Timeout button {}", n + 1),
        &TIMEOUTS,
        true,
        move |s| {
            let buttons = s.get(&keys::YOUTUBE_TIMEOUT_BUTTONS);
            Selected::Text(buttons.get(n).map(button_text).unwrap_or_default())
        },
        move |s, args| {
            let mut buttons = s.get(&keys::YOUTUBE_TIMEOUT_BUTTONS);
            if let (Some(old), Some(new)) = (buttons.get_mut(n), parse_button(args.value)) {
                *old = new;
                s.set(&keys::YOUTUBE_TIMEOUT_BUTTONS, buttons);
            }
        },
    )
    .tooltip(
        "A number with s, m, h or d for seconds, minutes, hours or days. YouTube's longest timeout \
         is 24 hours.",
    )
}

/// What the button says.
pub fn button_text(button: &TimeoutButton) -> String {
    format!("{}{}", button.amount, button.unit)
}

fn parse_button(text: &str) -> Option<TimeoutButton> {
    let text = text.trim().to_lowercase();
    let (amount, unit) = text.split_at(text.find(|c: char| !c.is_ascii_digit())?);
    let button = TimeoutButton {
        amount: amount.parse().ok()?,
        unit: unit.trim().to_owned(),
    };
    let is_unit = matches!(&*button.unit, "s" | "m" | "h" | "d");
    (is_unit && crate::youtube_actions::timeout_length(timeout_seconds(&button)).is_ok())
        .then_some(button)
}

/// The page's plain settings, below the parts. The ones about the user's
/// project come last, so the others keep their places without it.
pub fn items(has_project: bool) -> Vec<Item> {
    let mut layout = Layout::default();
    layout.title("Chat");
    layout.add(Widget::checkbox(
        "Show Super Chats",
        &keys::YOUTUBE_SHOW_SUPER_CHATS,
    ));
    layout.add(Widget::checkbox(
        "Show Super Stickers and gifts",
        &keys::YOUTUBE_SHOW_STICKERS,
    ));
    layout.add(Widget::checkbox(
        "Show memberships",
        &keys::YOUTUBE_SHOW_MEMBERSHIPS,
    ));
    layout.add(Widget::checkbox(
        "Highlight Super Chats and Super Stickers",
        &keys::YOUTUBE_HIGHLIGHT_SUPER_CHATS,
    ));
    if has_project {
        layout.title("Moderation");
        layout.add(
            Widget::checkbox(
                "Ask before banning from a user card",
                &keys::YOUTUBE_CONFIRM_BAN,
            )
            .tooltip("Bans on YouTube have no end."),
        );
        for n in 0..keys::YOUTUBE_TIMEOUT_BUTTONS.default().len() {
            layout.add(timeout_button(n));
        }
        layout.title("Quota limit");
        layout.add(
            Widget::int_input(
                "Units a day",
                &keys::YOUTUBE_DAILY_QUOTA,
                1,
                100_000_000,
                1_000,
                "",
            )
            .tooltip(
                "10,000 unless Google raised it for your project. This only changes what \
                 Rusterino counts down from.",
            ),
        );
    }
    layout.items
}

/// Whether the page has something for a search in the dialog. It is shown
/// whole or not at all.
pub fn matches(query: &str) -> bool {
    const WORDS: &str = "youtube experimental google project client id secret sign in account channel setup \
        guide quota units timeouts bans left today read-only show super chats stickers gifts \
        memberships highlight moderation ask before banning user card timeout button";
    let query = query.trim().to_lowercase();
    WORDS.contains(&query)
        || INTRO.to_lowercase().contains(&query)
        || super::view::filter(&items(true), &query).any
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_get_commas() {
        for (n, text) in [
            (0, "0"),
            (999, "999"),
            (1000, "1,000"),
            (12_345_678, "12,345,678"),
        ] {
            assert_eq!(thousands(n), text);
        }
    }

    #[test]
    fn timeout_buttons_can_be_typed() {
        for (typed, text) in [
            ("10s", "10s"),
            (" 90 M ", "90m"),
            ("24h", "24h"),
            ("1d", "1d"),
        ] {
            assert_eq!(parse_button(typed).map(|b| button_text(&b)).unwrap(), text);
        }
        for typed in [
            "",
            "10",
            "s",
            "0s",
            "25h",
            "2d",
            "1w",
            "5 minutes",
            "99999999999s",
        ] {
            assert!(parse_button(typed).is_none(), "{typed}");
        }
        let mut settings = Settings::default();
        let Item::Widget(widget) = &items(true)[7] else {
            panic!("not a widget");
        };
        let super::super::view::Kind::Dropdown { get, set, .. } = &widget.kind else {
            panic!("not a dropdown");
        };
        for (value, shown) in [("45m", "45m"), ("soon", "45m")] {
            let args = super::super::view::DropdownArgs { value, index: None };
            set(&mut settings, args);
            assert!(matches!(get(&settings), Selected::Text(text) if text == shown));
        }
        let buttons = settings.get(&keys::YOUTUBE_TIMEOUT_BUTTONS);
        assert_eq!(button_text(&buttons[0]), "45m");
        assert_eq!(buttons.len(), 6);
    }

    #[test]
    fn links_are_https() {
        for text in STEPS.iter().chain([&TROUBLE]) {
            for (_, link) in super::super::view::rich_segments(text) {
                assert!(link.is_none_or(|l| l.starts_with("https://")), "{text}");
            }
            assert!(!super::super::view::plain_text(text).contains("href"));
        }
    }
}
