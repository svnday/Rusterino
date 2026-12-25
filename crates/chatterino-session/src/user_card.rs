//! What a user card shows, without a UI (`UserInfoPopup`): the user
//! from Helix, their followers, follow and sub age, pronouns, 7TV
//! avatar and roles, loaded in the background, and their messages in
//! the channel. Each renderer draws [`CardInfo`] its own way and hands
//! what its buttons ask for to [`Session::card_action`].

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use chatterino_core::format_time::long_friendly_duration;
use chatterino_core::highlights::BlacklistUser;
use chatterino_core::layout::SplitId;
use chatterino_core::platform::{self, Platform, is_twitch_name};
use chatterino_core::words::Word;
use chatterino_core::{Channel, ChatState, Message, MessageKind};
use chatterino_helix::{Helix, User};
use chatterino_kick::UserId;
use chatterino_providers::ivr::{self, Subage};
use chatterino_providers::pronouns::Pronouns;
use chatterino_providers::seventv;
use chatterino_settings::TimeoutButton;
use chrono::{DateTime, Local, Utc};
use tokio::runtime::Handle;

use crate::card_extras::{
    Load, LogSearch, NameHistory, NameHistoryCache, UserLogs, logs_error, name_history_entries,
};
use crate::kick::KickChats;
use crate::{Repaint, Session, people};
use chatterino_providers::zonian::{self, LogPage, Period};

pub const TEXT_UNAVAILABLE: &str = "(not available)";
pub const TEXT_UNSPECIFIED: &str = "(unspecified)";
pub const TEXT_LOADING: &str = "(loading...)";

/// What a card asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardAction {
    /// Run a command in the card's channel as if typed there, e.g.
    /// `/timeout name 600`.
    Command { channel: String, text: String },
    /// `SplitInput::setWhisperTarget`.
    Whisper { split: SplitId, user: String },
    /// "Open channel in a new popup window" in the avatar's menu.
    OpenChannelInPopup(String),
    /// "Open channel in a new tab" in the avatar's menu.
    OpenChannelInTab(String),
    /// "Ignore highlights" toggled.
    IgnoreHighlights { user: String, ignore: bool },
    /// A block or unblock went through.
    Blocked {
        id: String,
        login: String,
        blocked: bool,
    },
    /// A line for the channel the card was opened from.
    SystemMessage { channel: String, text: String },
    /// OK in the notes editor (`UserDataController::setUserNotes`).
    SetNotes { user_id: String, notes: String },
    /// Ask whether to ban the user, and then [`CardInfo::command`] "/ban".
    ConfirmBan,
}

/// A finished request, for the card it was made for.
pub enum Loaded {
    User(Option<User>),
    /// Someone on Kick, from the page of their channel.
    Kick(Box<chatterino_kick::Channel>),
    Followers(u64),
    Live(Option<u64>),
    Followage(String),
    Subage(Subage),
    /// For how many months they are subscribed on Kick.
    KickSub(u64),
    Block {
        blocked: bool,
        ok: bool,
    },
    /// `None`: unspecified, or the lookup failed.
    Pronouns(Option<String>),
    /// `loadSevenTVAvatar`.
    SeventvAvatar(String),
    /// The user's 7TV ID, from the same request (Technorino).
    SeventvId(String),
    /// Technorino's roles line (IVR), e.g. `"Partner "`.
    Roles(String),
    /// The profile banner's URL (IVR, Moltorino).
    Banner(String),
    /// The "aka" popup's rows; `None` when the request failed.
    NameHistory(Option<Vec<crate::card_extras::NameHistoryEntry>>),
    /// The logs view's periods.
    LogPeriods(Result<Vec<Period>, String>),
    /// A period's messages.
    LogPage(Period, Result<LogPage, String>),
    /// A search's results.
    LogSearch {
        query: String,
        offset: usize,
        page: Result<LogPage, String>,
    },
}

/// One card's labels, as `UserInfoPopup` fills them in.
pub struct CardInfo {
    pub id: u64,
    /// The split it was opened from.
    pub split: SplitId,
    /// `userName_`: the login (or display name) it was opened for.
    pub user_name: String,
    pub user_id: String,
    /// `underlyingChannel_`: where its messages come from.
    pub channel: String,
    pub title: String,
    pub name: String,
    pub localized_name: Option<String>,
    /// The ID label and what its copy button copies.
    pub id_label: (String, String),
    pub avatar: Option<String>,
    /// The user's 7TV avatar, when it differs from the Twitch one. It is
    /// shown first and `show_twitch_avatar` switches back.
    pub seventv_avatar: Option<String>,
    pub show_twitch_avatar: bool,
    /// `seventvUserID_`: shows the "7TV User" button.
    pub seventv_user_id: Option<String>,
    /// Technorino's roles line (`rolesLabel`).
    pub roles: Option<String>,
    pub followers: String,
    pub created: String,
    pub created_tooltip: Option<String>,
    /// "❤ Following since ..." and how long ago.
    pub followage: Option<(String, String)>,
    pub subage: Option<String>,
    pub live_viewers: Option<u64>,
    /// The name in the link of their channel on Kick, once it is known.
    kick_slug: Option<String>,
    /// The "Pronouns: ..." line, when `/misc/showPronouns` is on.
    pub pronouns: Option<String>,
    /// The user's login, once loaded.
    pub login: String,
    /// The profile banner's URL, if they have one (Moltorino).
    pub banner: Option<String>,
    /// The "aka" button's past logins (Moltorino).
    pub name_history: NameHistory,
    /// The "aka" popup is open.
    pub name_history_open: bool,
    /// The "Logs view" (Moltorino).
    pub logs: UserLogs,
    /// The user loaded, so Block and Ignore highlights can be used.
    pub loaded: bool,
    pub blocked: bool,
    pub block_busy: bool,
    /// The user's older messages, found in the channel's scrollback on
    /// disk.
    cold: ColdMatches,
}

impl CardInfo {
    /// Whether the card is for a Twitch channel's chat: not a special
    /// channel, and not another site's. What links to the channel on
    /// Twitch or the log sites is only offered there.
    pub fn on_twitch(&self) -> bool {
        is_twitch_name(&self.channel)
    }

    /// Whether the user is on Twitch. Those in special channels such as
    /// `/mentions` are.
    pub fn is_twitch_user(&self) -> bool {
        Platform::of(&self.channel) == Platform::Twitch
    }

    /// `UserInfoPopup::setData`: `name` may be `id:<user id>`.
    pub fn new(id: u64, name: &str, channel: &str, split: SplitId, show_pronouns: bool) -> Self {
        let (user_name, user_id) = match name.strip_prefix("id:") {
            Some(user_id) => (String::new(), user_id.to_owned()),
            None => (name.to_owned(), String::new()),
        };
        Self {
            id,
            split,
            user_name,
            user_id,
            channel: channel.to_owned(),
            title: title(name, channel),
            name: name.to_owned(),
            localized_name: None,
            id_label: (String::new(), String::new()),
            avatar: None,
            seventv_avatar: None,
            show_twitch_avatar: false,
            seventv_user_id: None,
            roles: None,
            followers: "Followers: ".to_owned(),
            created: "Created: ".to_owned(),
            created_tooltip: None,
            followage: None,
            subage: None,
            live_viewers: None,
            kick_slug: None,
            pronouns: show_pronouns.then(|| format!("Pronouns: {TEXT_LOADING}")),
            login: String::new(),
            banner: None,
            name_history: NameHistory::Idle,
            name_history_open: false,
            logs: UserLogs::default(),
            loaded: false,
            blocked: false,
            block_busy: false,
            cold: ColdMatches::default(),
        }
    }

    /// For someone on another site than Twitch, whom only the chat knows:
    /// who that is, as a name alone doesn't say it for sure. The ID stays
    /// empty when more than one person in `chat` has the name, or nobody.
    /// The split may still show, in `shown`, what the chat no longer has,
    /// or a chat that is closed by now.
    pub fn identify(&mut self, chat: Option<&Channel>, shown: Option<&Channel>) {
        if self.is_twitch_user() {
            return;
        }
        let shown = shown.filter(|_| !self.user_id.is_empty());
        let Some(chat) = chat.or(shown) else {
            return;
        };
        if self.user_id.is_empty() {
            // The whole name, which can have spaces.
            let words = [self.user_name.clone()];
            match people::find(chat, &words, &[]) {
                Ok((person, _)) => self.user_id = person.id,
                Err(_) => return,
            }
        }
        let id = &self.user_id;
        let theirs = |m: &&Arc<Message>| m.user_id() == Some(id);
        if let Some(message) = chat.messages.iter().rev().find(theirs) {
            self.name = message.display_name().to_owned();
            self.user_name = message.sender_login().unwrap_or(&self.name).to_owned();
        } else if self.user_name.is_empty() {
            let shown = shown.filter(|shown| !std::ptr::eq(*shown, chat));
            match name_in_chat(chat, id).or_else(|| name_in_chat(shown?, id)) {
                Some((login, name)) => (self.user_name, self.name) = (login, name),
                None => self.name.clone_from(id),
            }
        }
        self.title = title(&self.name, &self.channel);
        // Kick's are `kick:<number>` in the app.
        let shown = id.split_once(':').map_or(&**id, |(_, id)| id).to_owned();
        self.id_label = (format!("ID: {shown}"), shown);
    }

    /// The avatar shown: the 7TV one unless switched back.
    pub fn shown_avatar(&self) -> Option<&str> {
        match &self.seventv_avatar {
            Some(url) if !self.show_twitch_avatar => Some(url),
            _ => self.avatar.as_deref(),
        }
    }

    /// The page of the card's user.
    pub fn profile_url(&self) -> Option<String> {
        if self.is_twitch_user() {
            let login = self.user_name.to_lowercase();
            return Some(format!("https://www.twitch.tv/{login}"));
        }
        let slug = self.kick_slug.as_ref()?;
        Some(format!("https://kick.com/{slug}"))
    }

    /// The chat of the card's user, as the app names it.
    pub fn own_chat(&self) -> Option<String> {
        if self.is_twitch_user() {
            return Some(self.user_name.to_lowercase());
        }
        self.kick_slug.as_ref().map(|slug| Platform::Kick.key(slug))
    }

    /// What the button that switches between the avatars says.
    pub fn avatar_switch(&self) -> String {
        let site = if self.show_twitch_avatar {
            "7TV"
        } else {
            Platform::of(&self.channel).name()
        };
        format!("Show {site}")
    }

    /// Whether "Block" can be used, which blocks on Twitch.
    pub fn can_block(&self) -> bool {
        self.loaded && self.is_twitch_user() && !self.block_busy
    }

    /// Whether this is the user's own card, given their login on Twitch.
    pub fn is_myself(&self, my_login: Option<&str>) -> bool {
        self.is_twitch_user() && my_login.is_some_and(|l| l.eq_ignore_ascii_case(&self.user_name))
    }

    /// The card's channel is the logged in user's.
    pub fn is_broadcaster(&self, my_login: Option<&str>) -> bool {
        my_login.is_some_and(|l| l.eq_ignore_ascii_case(&self.channel))
    }

    /// The name the notes editor is titled with.
    pub fn notes_name(&self) -> &str {
        if self.user_name.is_empty() {
            &self.name
        } else {
            &self.user_name
        }
    }

    /// "Ignore highlights": whether it is ticked (an exact entry), and
    /// whether a regex matches the name instead, so it can't be changed.
    pub fn ignore_highlights(&self, blacklist: &[BlacklistUser]) -> (bool, bool) {
        let exact = blacklist
            .iter()
            .any(|b| !b.regex && b.pattern == self.user_name);
        let by_regex = !exact && blacklist.iter().any(|b| b.is_match(&self.user_name));
        (exact, by_regex)
    }

    /// What to say about "Ignore highlights" on other sites than Twitch.
    pub fn ignore_highlights_hint(&self) -> Option<&'static str> {
        (!self.is_twitch_user()).then_some("Ignores everyone with this name, on every site")
    }

    /// The user as the card's commands name them. On other sites than
    /// Twitch that has to be the ID: someone else can have the same name.
    /// On Twitch it is the ID until the name of a card opened by ID is known.
    fn target(&self) -> String {
        if self.is_twitch_user() && !self.user_name.is_empty() {
            self.user_name.clone()
        } else {
            format!("id:{}", self.user_id)
        }
    }

    /// The card's command for a moderation button, e.g. `/ban name`.
    pub fn command(&self, command: &str) -> CardAction {
        CardAction::Command {
            channel: self.channel.clone(),
            text: format!("{command} {}", self.target()),
        }
    }

    /// The `execModeratorAction` popup hotkey (`UserInfoPopup`'s
    /// hotkeys): `ban`, `unban`, or the number of a timeout button from 1.
    /// `Err` says why the argument is no good.
    pub fn moderator_action(
        &self,
        arguments: &[String],
        buttons: &[TimeoutButton],
    ) -> Result<CardAction, String> {
        let Some(target) = arguments.first() else {
            return Err(
                "execModeratorAction action needs an argument, which moderation \
                action to execute, see description in the editor"
                    .to_owned(),
            );
        };
        // These can't have timeout buttons because they are not timeouts.
        match target.as_str() {
            "ban" => return Ok(self.command("/ban")),
            "unban" => return Ok(self.command("/unban")),
            _ => {}
        }
        let Ok(number) = target.parse::<i64>() else {
            return Err(format!(
                "Invalid argument for execModeratorAction: {target}. Use \"ban\", \"unban\" \
                 or the number of the timeout button to execute"
            ));
        };
        match usize::try_from(number)
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| buttons.get(i))
        {
            Some(button) => Ok(self.timeout_command(button)),
            None => Err(format!(
                "Invalid argument for execModeratorAction: {number}. Integer out of usable \
                 range: [1, {}]",
                buttons.len()
            )),
        }
    }

    /// The command a timeout button runs.
    pub fn timeout_command(&self, button: &TimeoutButton) -> CardAction {
        CardAction::Command {
            channel: self.channel.clone(),
            text: format!("/timeout {} {}", self.target(), timeout_seconds(button)),
        }
    }

    /// The user's messages in `source`, oldest first: those kept on disk,
    /// then those in memory.
    pub fn messages(&mut self, source: Option<&Channel>, hide_similar: bool) -> Vec<Arc<Message>> {
        let Some(source) = source else {
            return Vec::new();
        };
        let user = Whose {
            name: &self.user_name,
            id: Some(&*self.user_id)
                .filter(|id| !id.is_empty() && source.platform() != Platform::Twitch),
        };
        self.cold.update(source, user);
        self.cold
            .found
            .iter()
            .map(|(_, m)| m)
            .chain(source.messages.iter().filter(|m| user.is_about(m)))
            .filter(|m| !(hide_similar && m.similar))
            .cloned()
            .collect()
    }

    /// The ID on Kick of the card's user, once it is known.
    pub(crate) fn kick_id(&self) -> Option<UserId> {
        let number = self.user_id.strip_prefix("kick:")?;
        number.parse().ok().map(UserId)
    }

    /// `onChannelFetched`: a user on Kick is their channel.
    fn apply_kick_user(&mut self, user: &chatterino_kick::Channel) {
        // They may have been looked for by another name.
        self.cold = ColdMatches::default();
        self.user_id = Platform::Kick.key(&user.user_id.to_string());
        self.user_name = user.name.to_lowercase();
        self.name.clone_from(&user.name);
        // The name in the link, when it is another one.
        self.localized_name = Some(user.slug.clone()).filter(|slug| *slug != self.user_name);
        self.avatar.clone_from(&user.avatar_url);
        self.title = title(&self.name, &self.channel);
        self.id_label = (format!("ID: {}", user.user_id), user.user_id.to_string());
        let followers = (user.followers).map_or(TEXT_UNAVAILABLE.to_owned(), localize_number);
        self.followers = format!("Followers: {followers}");
        let created = user.created_at_ms.and_then(DateTime::from_timestamp_millis);
        match created.map(date_and_age_at) {
            Some((date, ago)) => {
                self.created = format!("Created: {date}");
                self.created_tooltip = Some(ago);
            }
            None => self.created = format!("Created: {TEXT_UNAVAILABLE}"),
        }
        self.live_viewers = user.livestream.as_ref().map(|stream| stream.viewers);
        self.kick_slug = Some(user.slug.clone());
        self.loaded = true;
    }

    /// `onUserFetched`.
    fn apply_user(&mut self, user: &User, blocked_user_ids: &HashSet<String>) {
        if self.user_name.is_empty() {
            self.user_name = user.login.clone();
            self.name = user.login.clone();
        }
        self.user_id = user.id.clone();
        self.login = user.login.clone();
        self.avatar = Some(user.profile_image_url.clone()).filter(|u| !u.is_empty());
        // A localized display name gets its own copyable label.
        if user.display_name.to_lowercase() != user.login {
            self.localized_name = Some(user.display_name.clone());
        } else {
            self.name = user.display_name.clone();
        }
        self.title = format!("{}'s Usercard - #{}", user.display_name, self.channel);
        match date_and_age(&user.created_at) {
            Some((date, ago)) => {
                self.created = format!("Created: {date}");
                self.created_tooltip = Some(ago);
            }
            None => self.created = "Created: ".to_owned(),
        }
        self.id_label = (format!("ID: {}", user.id), user.id.clone());
        self.blocked = blocked_user_ids.contains(&user.id);
        self.loaded = true;
    }

    /// Applies a finished request; a block that went through or failed
    /// reports back.
    pub fn apply(
        &mut self,
        loaded: Loaded,
        blocked_user_ids: &HashSet<String>,
        actions: &mut Vec<CardAction>,
    ) {
        match loaded {
            // The chat said all there is.
            Loaded::User(None) if !self.is_twitch_user() && !self.user_id.is_empty() => {
                self.followers = format!("Followers: {TEXT_UNAVAILABLE}");
                self.created = format!("Created: {TEXT_UNAVAILABLE}");
            }
            Loaded::User(None) => {
                // onUserFetchFailed: this can occur when the account
                // doesn't exist.
                self.followers = format!("Followers: {TEXT_UNAVAILABLE}");
                self.created = format!("Created: {TEXT_UNAVAILABLE}");
                self.name = self.user_name.clone();
                self.id_label = (
                    format!("ID {TEXT_UNAVAILABLE}"),
                    TEXT_UNAVAILABLE.to_owned(),
                );
            }
            Loaded::User(Some(user)) => self.apply_user(&user, blocked_user_ids),
            Loaded::Kick(user) => self.apply_kick_user(&user),
            Loaded::Followers(total) => {
                self.followers = format!("Followers: {}", localize_number(total));
            }
            Loaded::Live(viewers) => self.live_viewers = viewers,
            Loaded::Followage(at) => {
                if let Some((date, ago)) = date_and_age(&at) {
                    self.followage = Some((format!("❤ Following since {date}"), ago));
                }
            }
            Loaded::Subage(subage) => self.subage = subage.label(),
            Loaded::KickSub(months) => {
                let s = if months == 1 { "" } else { "s" };
                self.subage = Some(format!("★ Subscribed for {months} month{s}"));
            }
            Loaded::Pronouns(pronouns) => {
                if self.pronouns.is_some() {
                    let text = pronouns.as_deref().unwrap_or(TEXT_UNSPECIFIED);
                    self.pronouns = Some(format!("Pronouns: {text}"));
                }
            }
            Loaded::SeventvAvatar(url) => {
                self.seventv_avatar = Some(url);
                self.show_twitch_avatar = false;
            }
            Loaded::SeventvId(id) => self.seventv_user_id = Some(id),
            Loaded::Roles(roles) => {
                self.roles = (!roles.trim().is_empty()).then(|| roles.trim_end().to_owned());
            }
            Loaded::Banner(url) => self.banner = Some(url),
            Loaded::NameHistory(entries) => {
                self.name_history = entries.map_or(NameHistory::Failed, NameHistory::Loaded);
            }
            Loaded::LogPeriods(periods) => {
                self.logs.periods = match periods {
                    Ok(periods) => Load::Ready(periods),
                    Err(err) => Load::Failed(err),
                };
                self.logs.selected = 0;
                self.logs.page = Load::Idle;
            }
            Loaded::LogPage(period, page) => {
                if self.logs.selected_period() == Some(period) {
                    self.logs.generation += 1;
                    self.logs.page = match page {
                        Ok(page) => Load::Ready(page),
                        Err(err) => Load::Failed(err),
                    };
                }
            }
            Loaded::LogSearch {
                query,
                offset,
                page,
            } => {
                if let Some(search) = &mut self.logs.search
                    && search.query == query
                    && search.offset == offset
                {
                    self.logs.generation += 1;
                    search.page = match page {
                        Ok(page) => Load::Ready(page),
                        Err(err) => Load::Failed(err),
                    };
                }
            }
            Loaded::Block { blocked, ok } => {
                self.block_busy = false;
                let user = &self.user_name;
                let text = match (blocked, ok) {
                    (true, true) => format!("You successfully blocked user {user}"),
                    (false, true) => format!("You successfully unblocked user {user}"),
                    (true, false) => {
                        format!("User {user} couldn't be blocked, an unknown error occurred!")
                    }
                    (false, false) => {
                        format!("User {user} couldn't be unblocked, an unknown error occurred!")
                    }
                };
                if ok {
                    self.blocked = blocked;
                    actions.push(CardAction::Blocked {
                        id: self.user_id.clone(),
                        login: self.user_name.clone(),
                        blocked,
                    });
                } else {
                    self.blocked = !blocked;
                }
                actions.push(CardAction::SystemMessage {
                    channel: self.channel.clone(),
                    text,
                });
            }
        }
    }
}

/// A user's messages among those a channel keeps on disk. They are
/// looked for once, when the card opens; after that only the messages
/// that go to disk since are checked.
#[derive(Default)]
struct ColdMatches {
    /// What was searched: the channel's list, and how many changes to
    /// its messages on disk (timeouts grey them out) `found` has.
    searched: Option<(u64, u64)>,
    /// Messages on disk numbered below this were looked at.
    end: u64,
    /// Each with its number on disk.
    found: Vec<(u64, Arc<Message>)>,
}

impl ColdMatches {
    fn update(&mut self, source: &Channel, user: Whose<'_>) {
        let log = source.message_log();
        let key = (log.channel, source.cold().changes());
        match self.searched {
            Some((channel, _)) if channel == log.channel => {
                if self.searched != Some(key) {
                    for (n, m) in &mut self.found {
                        source.cold().apply_changes(*n, m);
                    }
                }
            }
            _ => {
                self.end = log.cold_first;
                self.found.clear();
            }
        }
        self.searched = Some(key);
        if self.found.first().is_some_and(|(n, _)| *n < log.cold_first) {
            self.found.retain(|(n, _)| *n >= log.cold_first);
        }
        if self.end < log.cold_end {
            let found = &mut self.found;
            source
                .cold()
                .for_each(self.end.max(log.cold_first)..log.cold_end, &mut |n, m| {
                    if user.is_about(m) {
                        found.push((n, m.clone()));
                    }
                });
            self.end = log.cold_end;
        }
    }
}

/// Runs the cards' requests on the Tokio runtime and hands back what
/// they found.
pub struct CardLoader {
    runtime: Handle,
    http: reqwest::Client,
    helix: Helix,
    repaint: Repaint,
    tx: Sender<(u64, Loaded)>,
    rx: Receiver<(u64, Loaded)>,
    pronouns: Pronouns,
    names: NameHistoryCache,
}

/// What [`CardLoader::fetch`] needs to know besides the card.
pub struct FetchOptions<'a> {
    pub state: &'a ChatState,
    pub my_login: Option<&'a str>,
    /// `/misc/showPronouns`
    pub show_pronouns: bool,
    /// `/misc/displaySevenTVAnimatedProfile`
    pub show_seventv_avatar: bool,
    pub kick: &'a KickChats,
}

impl FetchOptions<'_> {
    pub fn from_session(session: &Session) -> FetchOptions<'_> {
        use chatterino_settings::keys;
        FetchOptions {
            state: &session.state,
            my_login: session.account.as_ref().map(|a| a.login.as_str()),
            show_pronouns: session.settings.get(&keys::SHOW_PRONOUNS),
            show_seventv_avatar: session
                .settings
                .get(&keys::DISPLAY_SEVEN_TV_ANIMATED_PROFILE),
            kick: &session.kick,
        }
    }
}

impl CardLoader {
    pub fn new(runtime: Handle, http: reqwest::Client, helix: Helix, repaint: Repaint) -> Self {
        let (tx, rx) = channel();
        Self {
            runtime,
            http,
            helix,
            repaint,
            tx,
            rx,
            pronouns: Pronouns::default(),
            names: NameHistoryCache::default(),
        }
    }

    /// The requests that finished since the last call, by card.
    pub fn poll(&self) -> Vec<(u64, Loaded)> {
        self.rx.try_iter().collect()
    }

    /// `updateUserData`: the user, then everything that needs their ID.
    pub fn fetch(&self, card: &CardInfo, options: &FetchOptions<'_>) {
        let id = card.id;
        if Platform::of(&card.channel) == Platform::Kick {
            self.fetch_kick(card, options);
            return;
        }
        // Twitch would answer with whoever has that name there.
        if !card.is_twitch_user() {
            let _ = self.tx.send((id, Loaded::User(None)));
            let _ = self.tx.send((id, Loaded::Pronouns(None)));
            self.repaint.request_repaint();
            return;
        }
        let (user_name, user_id, channel) = (
            card.user_name.clone(),
            card.user_id.clone(),
            card.channel.clone(),
        );
        let room = options.state.channel(&channel);
        let room_id = room.and_then(|c| c.room_state.room_id.clone());
        let is_twitch_channel = room.is_some_and(chatterino_core::Channel::is_twitch);
        // Followage needs the broadcaster's or a moderator's token.
        let can_see_followage = room.is_some_and(|c| {
            c.is_mod
                || options
                    .my_login
                    .is_some_and(|l| l.eq_ignore_ascii_case(&c.name))
        });
        let (helix, http, tx, repaint) = (
            self.helix.clone(),
            self.http.clone(),
            self.tx.clone(),
            self.repaint.clone(),
        );
        let pronouns = options.show_pronouns.then(|| self.pronouns.clone());
        let seventv_avatar = options.show_seventv_avatar;
        self.runtime.spawn(async move {
            let send = |loaded| {
                let _ = tx.send((id, loaded));
                repaint.request_repaint();
            };
            let user = if user_id.is_empty() {
                helix.get_user_by_name(&user_name).await
            } else {
                helix.get_user_by_id(&user_id).await
            };
            let user = match user {
                Ok(user) => user,
                Err(err) => {
                    tracing::warn!("user card: could not load {user_name}{user_id}: {err:?}");
                    send(Loaded::User(None));
                    return;
                }
            };
            send(Loaded::User(Some(user.clone())));

            if seventv_avatar {
                match seventv::fetch_profile(&http, &user.id).await {
                    Ok(profile) => {
                        if !profile.id.is_empty() {
                            send(Loaded::SeventvId(profile.id));
                        }
                        if let Some(url) = profile.avatar_url
                            && url != user.profile_image_url
                        {
                            send(Loaded::SeventvAvatar(url));
                        }
                    }
                    Err(err) => tracing::warn!("Error fetching 7TV profile picture: {err:?}"),
                }
            }

            // Technorino: the roles line, from IVR. In parallel, so a slow IVR
            // doesn't hold up the rest of the card.
            {
                let (http, tx, repaint, login) = (
                    http.clone(),
                    tx.clone(),
                    repaint.clone(),
                    user.login.clone(),
                );
                tokio::spawn(async move {
                    match ivr::get_user_roles(&http, &login).await {
                        Ok(roles) => {
                            let _ = tx.send((id, Loaded::Roles(roles.label())));
                            if let Some(banner) = roles.banner {
                                let _ = tx.send((id, Loaded::Banner(banner)));
                            }
                            repaint.request_repaint();
                        }
                        Err(err) => tracing::warn!("Error getting roles: {err:?}"),
                    }
                });
            }

            if let Some(pronouns) = pronouns {
                let result = pronouns.get_user_pronouns(&http, &user.login).await;
                if result.is_err() {
                    tracing::warn!("Error getting pronouns");
                }
                send(Loaded::Pronouns(result.ok().flatten()));
            }

            match helix.get_channel_followers(&user.id, None).await {
                Ok(f) => send(Loaded::Followers(f.total)),
                Err(err) => tracing::warn!("Error getting followers: {err:?}"),
            }
            match helix.get_stream_by_id(&user.id).await {
                Ok(stream) => send(Loaded::Live(stream.map(|s| s.viewer_count))),
                Err(_) => tracing::warn!("Failed to get stream for user ID {}", user.id),
            }
            if is_twitch_channel {
                let name = if user_name.is_empty() {
                    &user.login
                } else {
                    &user_name
                };
                if let Ok(subage) = ivr::get_subage(&http, name, &channel).await {
                    send(Loaded::Subage(subage));
                }
                if can_see_followage && let Some(room_id) = room_id {
                    match helix.get_channel_followers(&room_id, Some(&user.id)).await {
                        Ok(f) => {
                            if let Some(follower) = f.specified_follower {
                                send(Loaded::Followage(follower.followed_at));
                            }
                        }
                        Err(err) => tracing::warn!("Error getting follow age: {err:?}"),
                    }
                }
            }
        });
    }

    /// `updateKickUserData`.
    fn fetch_kick(&self, card: &CardInfo, options: &FetchOptions<'_>) {
        let (id, known, name) = (card.id, card.kick_id(), card.user_name.clone());
        let (tx, repaint, http) = (self.tx.clone(), self.repaint.clone(), self.http.clone());
        let site = options.kick.site().clone();
        let chat = options.kick.channel(&card.channel).map(|c| c.slug.clone());
        let seventv_avatar = options.show_seventv_avatar;
        let send = move |loaded| {
            let _ = tx.send((id, loaded));
            repaint.request_repaint();
        };
        send(Loaded::Pronouns(None));
        let member = {
            let (site, name, send) = (site.clone(), name.clone(), send.clone());
            async move {
                let Some(chat) = chat else { return };
                match site.member(&chat, &name).await {
                    // Someone else has the name by now.
                    Ok(member) if known.is_some_and(|known| known != member.user_id) => {}
                    Ok(member) => {
                        let since = member.following_since_ms;
                        if let Some(at) = since.and_then(DateTime::from_timestamp_millis) {
                            send(Loaded::Followage(at.to_rfc3339()));
                        }
                        if member.subscribed_months > 0 {
                            send(Loaded::KickSub(member.subscribed_months));
                        }
                    }
                    Err(err) => tracing::warn!(%err, "user card: {name} in the Kick chat"),
                }
            }
        };
        let user = async move {
            let user = match site.channel(&name).await {
                Ok(user) if known.is_none_or(|known| known == user.user_id) => user,
                result => {
                    let err = result.err();
                    tracing::warn!(?err, "user card: {name} isn't who is meant on Kick");
                    send(Loaded::User(None));
                    return;
                }
            };
            let (user_id, avatar) = (user.user_id, user.avatar_url.clone());
            send(Loaded::Kick(Box::new(user)));
            if !seventv_avatar {
                return;
            }
            match seventv::fetch_kick_profile(&http, &user_id.to_string()).await {
                Ok(profile) => {
                    if !profile.id.is_empty() {
                        send(Loaded::SeventvId(profile.id));
                    }
                    if profile.avatar_url.is_some()
                        && profile.avatar_url != avatar
                        && let Some(url) = profile.avatar_url
                    {
                        send(Loaded::SeventvAvatar(url));
                    }
                }
                Err(err) => tracing::warn!("Error fetching 7TV profile picture: {err:?}"),
            }
        };
        self.runtime
            .spawn(async move { tokio::join!(user, member) });
    }

    fn spawn_send(&self, id: u64, work: impl Future<Output = Loaded> + Send + 'static) {
        let (tx, repaint) = (self.tx.clone(), self.repaint.clone());
        self.runtime.spawn(async move {
            let loaded = work.await;
            let _ = tx.send((id, loaded));
            repaint.request_repaint();
        });
    }

    /// `showNameHistoryMenu`: opens the "aka" popup, from the cache or
    /// logs.zonian.dev. Clicking it again closes it.
    pub fn toggle_name_history(&self, card: &mut CardInfo) {
        if !card.is_twitch_user() {
            return;
        }
        card.name_history_open = !card.name_history_open;
        if !card.name_history_open || card.user_id.is_empty() {
            return;
        }
        if matches!(
            card.name_history,
            NameHistory::Loading | NameHistory::Loaded(_)
        ) {
            return;
        }
        let login = if card.login.is_empty() {
            card.user_name.to_lowercase()
        } else {
            card.login.clone()
        };
        if let Some(entries) = self.names.get(&card.user_id, &login) {
            card.name_history = NameHistory::Loaded(entries);
            return;
        }
        card.name_history = NameHistory::Loading;
        let (http, names, user_id) = (self.http.clone(), self.names.clone(), card.user_id.clone());
        self.spawn_send(card.id, async move {
            match zonian::get_name_history(&http, &user_id).await {
                Ok(records) => {
                    let entries = name_history_entries(&records, &login);
                    let names2 = names.clone();
                    let (uid, l, e) = (user_id.clone(), login.clone(), entries.clone());
                    // The file write stays off the async threads.
                    let _ = tokio::task::spawn_blocking(move || names2.insert(&uid, &l, &e)).await;
                    Loaded::NameHistory(Some(entries))
                }
                Err(err) => {
                    tracing::warn!("Failed to fetch name history: {err}");
                    Loaded::NameHistory(None)
                }
            }
        });
    }

    fn logs_user(card: &CardInfo) -> String {
        if card.login.is_empty() {
            card.user_name.to_lowercase()
        } else {
            card.login.clone()
        }
    }

    /// The "Logs view" / "Messages" button: shows the logs, loading the
    /// periods the first time.
    pub fn toggle_logs(&self, card: &mut CardInfo) {
        card.logs.shown = !card.logs.shown;
        if card.logs.shown && matches!(card.logs.periods, Load::Idle | Load::Failed(_)) {
            self.load_log_periods(card);
        }
    }

    /// `loadPeriods`.
    pub fn load_log_periods(&self, card: &mut CardInfo) {
        card.logs.periods = Load::Loading;
        card.logs.page = Load::Idle;
        let (http, channel, user) = (
            self.http.clone(),
            card.channel.clone(),
            Self::logs_user(card),
        );
        self.spawn_send(card.id, async move {
            Loaded::LogPeriods(
                zonian::get_periods(&http, &channel, &user)
                    .await
                    .map_err(|e| logs_error(&e)),
            )
        });
    }

    /// `selectPeriod`: loads the period at `index` (0 is the newest).
    pub fn select_log_period(&self, card: &mut CardInfo, index: usize) {
        card.logs.search = None;
        card.logs.selected = index;
        let Some(period) = card.logs.selected_period() else {
            return;
        };
        card.logs.page = Load::Loading;
        let (http, channel, user) = (
            self.http.clone(),
            card.channel.clone(),
            Self::logs_user(card),
        );
        self.spawn_send(card.id, async move {
            Loaded::LogPage(
                period,
                zonian::get_period(&http, &channel, &user, period)
                    .await
                    .map_err(|e| logs_error(&e)),
            )
        });
    }

    /// Call each frame the logs view shows: loads the selected period
    /// once the periods are in.
    pub fn update_logs(&self, card: &mut CardInfo) {
        if card.logs.shown
            && card.logs.search.is_none()
            && matches!(card.logs.page, Load::Idle)
            && card.logs.selected_period().is_some()
        {
            self.select_log_period(card, card.logs.selected);
        }
    }

    /// `searchAllHistory`: the filter box's text over every period.
    pub fn search_logs(&self, card: &mut CardInfo, offset: usize) {
        let query = card.logs.filter.trim().to_owned();
        if query.is_empty() {
            card.logs.search = None;
            return;
        }
        card.logs.search = Some(LogSearch {
            query: query.clone(),
            offset,
            page: Load::Loading,
        });
        let (http, channel, user) = (
            self.http.clone(),
            card.channel.clone(),
            Self::logs_user(card),
        );
        self.spawn_send(card.id, async move {
            let page = zonian::search(&http, &channel, &user, &query, offset)
                .await
                .map_err(|e| logs_error(&e));
            Loaded::LogSearch {
                query,
                offset,
                page,
            }
        });
    }

    /// `returnToPeriod`: leaves the search.
    pub fn end_log_search(card: &mut CardInfo) {
        card.logs.search = None;
    }

    /// `retry`: repeats what failed.
    pub fn retry_logs(&self, card: &mut CardInfo) {
        if let Some(search) = &card.logs.search {
            let offset = search.offset;
            self.search_logs(card, offset);
        } else if matches!(card.logs.periods, Load::Failed(_)) {
            self.load_log_periods(card);
        } else {
            self.select_log_period(card, card.logs.selected);
        }
    }

    /// Blocks or unblocks the card's user; the result comes back as
    /// [`Loaded::Block`].
    pub fn set_blocked(&self, card: &mut CardInfo, block: bool) {
        card.block_busy = true;
        card.blocked = block;
        let (helix, tx, repaint, id) = (
            self.helix.clone(),
            self.tx.clone(),
            self.repaint.clone(),
            card.id,
        );
        let user_id = card.user_id.clone();
        self.runtime.spawn(async move {
            let result = if block {
                helix.block_user(&user_id).await
            } else {
                helix.unblock_user(&user_id).await
            };
            let _ = tx.send((
                id,
                Loaded::Block {
                    blocked: block,
                    ok: result.is_ok(),
                },
            ));
            repaint.request_repaint();
        });
    }
}

impl Session {
    /// A card for `user`, a name or `id:<user id>`, as seen in `channel`.
    /// `shown` is what `split` shows ([`crate::merged::MergedChats::shown`]).
    pub fn new_card(
        &self,
        id: u64,
        user: &str,
        channel: &str,
        split: SplitId,
        shown: Option<&Channel>,
    ) -> CardInfo {
        let show_pronouns = self.settings.get(&chatterino_settings::keys::SHOW_PRONOUNS);
        let mut card = CardInfo::new(id, user, channel, split, show_pronouns);
        card.identify(self.state.channel(channel), shown);
        if Platform::of(channel) == Platform::YouTube {
            self.youtube_actions.refresh_bans();
        }
        card
    }

    /// Does what a card asked for that needs no UI; hands back the rest
    /// (commands, whispers, opening channels) for the renderer.
    pub fn card_action(&mut self, action: CardAction) -> Option<CardAction> {
        match action {
            CardAction::IgnoreHighlights { user, ignore } => {
                let mut settings = self.state.highlight_settings().clone();
                if ignore {
                    settings.blacklist.push(BlacklistUser {
                        pattern: user,
                        regex: false,
                    });
                } else {
                    settings.blacklist.retain(|b| b.pattern != user);
                }
                self.state.set_highlight_settings(settings);
            }
            CardAction::Blocked { id, login, blocked } => {
                let mut ignores = self.state.ignores().clone();
                if blocked {
                    ignores.blocked_user_ids.insert(id);
                    ignores.blocked_user_logins.insert(login);
                } else {
                    ignores.blocked_user_ids.remove(&id);
                    ignores.blocked_user_logins.remove(&login);
                }
                self.state.set_ignores(ignores);
            }
            CardAction::SystemMessage { channel, text } => {
                if let Some(channel) = self.state.channel_mut(&channel) {
                    channel.push(Message::system(&text));
                }
            }
            CardAction::SetNotes { user_id, notes } => self.user_data.set_notes(&user_id, &notes),
            other => return Some(other),
        }
        None
    }
}

/// A Helix timestamp as a local ISO date, and how long ago it was.
fn date_and_age(timestamp: &str) -> Option<(String, String)> {
    let at = DateTime::parse_from_rfc3339(timestamp)
        .ok()?
        .with_timezone(&Utc);
    Some(date_and_age_at(at))
}

fn date_and_age_at(at: DateTime<Utc>) -> (String, String) {
    let date = at.with_timezone(&Local).format("%Y-%m-%d").to_string();
    let ago = format!("{} ago", long_friendly_duration(at, Utc::now()));
    (date, ago)
}

/// `localizeNumbers` with an English locale: `12,345`.
pub fn localize_number(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `calculateTimeoutDuration`: the button's amount in seconds.
pub fn timeout_seconds(button: &TimeoutButton) -> i64 {
    let unit = match button.unit.as_str() {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        "w" => 604_800,
        _ => 0,
    };
    i64::from(button.amount) * unit
}

fn title(name: &str, channel: &str) -> String {
    format!("{name}'s Usercard - {}", platform::tag(channel))
}

/// The login and name of the user `id` who hasn't written lately in `chat`,
/// by the latest line that names them or message of theirs on disk.
fn name_in_chat(chat: &Channel, id: &str) -> Option<(String, String)> {
    let link = format!("id:{id}");
    let in_message = |m: &Arc<Message>| {
        if m.user_id() == Some(id) {
            let login = m.sender_login()?.to_owned();
            return Some((login, m.display_name().to_owned()));
        }
        m.words.iter().find_map(|word| match word {
            Word::Mention(user) if user.card_user() == link => {
                let name = user.text.trim_start_matches('@').to_owned();
                Some((user.login.clone(), name))
            }
            _ => None,
        })
    };
    let hot = chat.messages.iter().rev().find_map(in_message);
    hot.or_else(|| {
        let (cold, mut found) = (chat.cold(), None);
        cold.for_each(cold.range(), &mut |_, m| {
            if let Some(name) = in_message(m) {
                found = Some(name);
            }
        });
        found
    })
}

/// Whose messages a card shows.
#[derive(Clone, Copy)]
struct Whose<'a> {
    name: &'a str,
    /// What to go by instead of the name, where it's known.
    id: Option<&'a str>,
}

impl Whose<'_> {
    fn is_about(self, msg: &Message) -> bool {
        match self.id {
            Some(_) => msg.user_id() == self.id || msg.rare.timeout_user.as_deref() == self.id,
            None => is_users_message(self.name, msg),
        }
    }
}

/// `checkMessageUserName`: the user's own messages, and system lines that
/// start with their name (subscriptions, timeouts).
pub fn is_users_message(user: &str, msg: &Message) -> bool {
    if msg.rare.whisper_to.is_some() || user.is_empty() {
        return false;
    }
    match msg.kind {
        MessageKind::Chat => msg
            .sender
            .login
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case(user)),
        MessageKind::System => msg
            .text
            .split(' ')
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case(user)),
    }
}

/// `SplitInput::setWhisperTarget`: replaces a leading `/w name ` (or
/// `.w name `) with one for `user`, or puts one in front.
pub fn set_whisper_target(input: &str, user: &str) -> String {
    let first = input.split(' ').next().unwrap_or_default();
    let rest = if first == "/w" || first == ".w" {
        let after_cmd = input[first.len()..].trim_start_matches(' ');
        match after_cmd.find(' ') {
            Some(i) => &after_cmd[i + 1..],
            None => "",
        }
    } else {
        input
    };
    format!("/w {user} {rest}")
}

/// The URL "Usercard" opens: Twitch's own viewer card.
pub fn viewercard_url(channel: &str, user: &str) -> String {
    format!("https://www.twitch.tv/popout/{channel}/viewercard/{user}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localizes_numbers() {
        assert_eq!(localize_number(0), "0");
        assert_eq!(localize_number(999), "999");
        assert_eq!(localize_number(1000), "1,000");
        assert_eq!(localize_number(1_234_567), "1,234,567");
    }

    #[test]
    fn converts_timeout_buttons() {
        let b = |unit: &str, amount| TimeoutButton {
            unit: unit.into(),
            amount,
        };
        assert_eq!(timeout_seconds(&b("s", 1)), 1);
        assert_eq!(timeout_seconds(&b("m", 10)), 600);
        assert_eq!(timeout_seconds(&b("h", 1)), 3600);
        assert_eq!(timeout_seconds(&b("d", 1)), 86400);
        assert_eq!(timeout_seconds(&b("w", 2)), 1_209_600);
    }

    #[test]
    fn moderator_action_hotkey_runs_ban_unban_or_a_timeout_button() {
        let card = CardInfo::new(1, "bob", "forsen", 4, false);
        let buttons = [
            TimeoutButton {
                unit: "s".into(),
                amount: 1,
            },
            TimeoutButton {
                unit: "m".into(),
                amount: 10,
            },
        ];
        let run = |arg: &str| {
            card.moderator_action(&[arg.to_owned()], &buttons)
                .map(|a| match a {
                    CardAction::Command { channel, text } => format!("{channel}: {text}"),
                    other => format!("{other:?}"),
                })
        };
        assert_eq!(run("ban").unwrap(), "forsen: /ban bob");
        assert_eq!(run("unban").unwrap(), "forsen: /unban bob");
        assert_eq!(run("2").unwrap(), "forsen: /timeout bob 600");
        assert!(run("0").is_err());
        assert!(run("3").is_err());
        assert!(run("x").is_err());
        assert!(card.moderator_action(&[], &buttons).is_err());

        // Opened by ID, and the name isn't loaded yet: a "/timeout  600"
        // would be about someone called 600.
        let unnamed = CardInfo::new(1, "id:123", "forsen", 4, false);
        let CardAction::Command { text, .. } = unnamed
            .moderator_action(&["2".to_owned()], &buttons)
            .unwrap()
        else {
            panic!("not a command");
        };
        assert_eq!(text, "/timeout id:123 600");
    }

    #[test]
    fn a_kick_card_is_about_the_channel_that_was_found() {
        let mut card = CardInfo::new(1, "some_one", "kick:xqc", 4, false);
        assert_eq!((card.kick_id(), card.own_chat()), (None, None));
        assert!(!card.can_block() && card.profile_url().is_none());
        let user = chatterino_kick::Channel {
            user_id: UserId(42),
            slug: "some-one".to_owned(),
            name: "Some_One".to_owned(),
            followers: Some(1234),
            ..Default::default()
        };
        card.apply_kick_user(&user);
        assert_eq!(card.kick_id(), Some(UserId(42)));
        assert_eq!(card.own_chat().unwrap(), "kick:some-one");
        let url = card.profile_url().unwrap();
        assert_eq!(url, "https://kick.com/some-one");
        assert_eq!(card.localized_name.as_deref(), Some("some-one"));
        assert_eq!(card.created, "Created: (not available)");
        // Blocking is for Twitch, and so is the user's login.
        assert!(!card.can_block() && !card.is_myself(Some("some_one")));
        let action = card.moderator_action(&["ban".to_owned()], &[]).unwrap();
        let CardAction::Command { channel, text } = action else {
            panic!("{action:?}");
        };
        assert_eq!(format!("{channel}: {text}"), "kick:xqc: /ban id:kick:42");
    }

    /// A Kick chat where Modly banned Bob, who wrote something long ago.
    fn kick_chat() -> ChatState {
        use chatterino_core::site_chat::{SiteMessage, SiteUser};

        let key = "kick:xqc";
        let mut state = ChatState::default();
        state.open(key);
        let chat = state.channel_mut(key).unwrap();
        chat.set_limit(100);
        chat.use_cold_storage(None, 2);
        let message = |id: &str, user_id: &str, name: &str| SiteMessage {
            id: id.to_owned(),
            user_id: user_id.to_owned(),
            login: name.to_lowercase(),
            name: name.to_owned(),
            text: "hi".to_owned(),
            ..SiteMessage::default()
        };
        // Someone else had Bob's name first.
        state.add_site_message(key, &message("1", "6", "Bob"));
        state.add_site_message(key, &message("2", "7", "Bob"));
        state.add_site_message(key, &message("3", "8", "Al"));
        let user = |id, login, name| SiteUser { id, login, name };
        let (by, who) = (user("9", "modly", "Modly"), user("7", "bob", "Bob"));
        state.add_site_timeout(key, by, who, None);
        state
    }

    #[test]
    fn a_line_says_who_a_kick_user_is() {
        let state = kick_chat();
        let chat = state.channel("kick:xqc").unwrap();
        for (id, login, name) in [
            ("9", "modly", "Modly"),
            ("7", "bob", "Bob"),
            // By a message on disk.
            ("6", "bob", "Bob"),
            ("5", "", "kick:5"),
        ] {
            let mut card = CardInfo::new(1, &format!("id:kick:{id}"), "kick:xqc", 4, false);
            card.identify(Some(chat), None);
            assert_eq!((&*card.user_name, &*card.name), (login, name));
            assert_eq!(card.kick_id().unwrap().to_string(), id);
        }
    }

    #[test]
    fn a_message_only_a_filtered_split_has_says_who_wrote_it() {
        let mut state = kick_chat();
        let mut kept = Channel::new("kick:xqc");
        kept.share_messages_of(state.channel("kick:xqc").unwrap());
        state.channel_mut("kick:xqc").unwrap().messages.clear();
        let chat = state.channel("kick:xqc").unwrap();
        // The chat can be closed by now, too.
        for chat in [Some(chat), None] {
            let mut card = CardInfo::new(1, "id:kick:8", "kick:xqc", 4, false);
            card.identify(chat, Some(&kept));
            assert_eq!((&*card.user_name, &*card.name), ("al", "Al"));
            assert_eq!(card.title, title("Al", "kick:xqc"));
        }
        // A name alone could be someone else's in another chat.
        let mut card = CardInfo::new(1, "al", "kick:xqc", 4, false);
        card.identify(None, Some(&kept));
        assert_eq!(card.user_id, "");
    }

    #[test]
    fn a_kick_card_shows_what_the_one_who_was_found_wrote() {
        let state = kick_chat();
        let chat = state.channel("kick:xqc").unwrap();
        let mut card = CardInfo::new(1, "bob", "kick:xqc", 4, false);
        let ids = |card: &mut CardInfo| -> Vec<String> {
            let messages = card.messages(Some(chat), false);
            let ids = messages.iter().filter_map(|m| m.id.as_ref());
            ids.map(ToString::to_string).collect()
        };
        assert_eq!(ids(&mut card), ["1", "2"]);
        card.apply_kick_user(&chatterino_kick::Channel {
            user_id: UserId(7),
            slug: "bob".to_owned(),
            name: "Bob".to_owned(),
            ..Default::default()
        });
        assert_eq!(ids(&mut card), ["2"]);
    }

    #[test]
    fn sets_whisper_targets() {
        assert_eq!(set_whisper_target("", "forsen"), "/w forsen ");
        assert_eq!(
            set_whisper_target("hi there", "forsen"),
            "/w forsen hi there"
        );
        assert_eq!(
            set_whisper_target("/w pajlada hi", "forsen"),
            "/w forsen hi"
        );
        assert_eq!(set_whisper_target(".w  pajlada", "forsen"), "/w forsen ");
    }

    #[test]
    fn finds_a_users_messages() {
        let mut chat = Message::system("");
        chat.kind = MessageKind::Chat;
        chat.set_sender_login(Some("forsen"));
        assert!(is_users_message("Forsen", &chat));
        assert!(!is_users_message("pajlada", &chat));
        let timeout = Message::system("forsen has been timed out for 10m.");
        assert!(is_users_message("forsen", &timeout));
        let mut whisper = chat.clone();
        whisper.set_whisper_to(Some("me"));
        assert!(!is_users_message("forsen", &whisper));
    }

    #[test]
    fn opens_by_name_or_id() {
        let card = CardInfo::new(1, "id:123", "forsen", 4, true);
        assert_eq!(card.user_id, "123");
        assert!(card.user_name.is_empty());
        assert_eq!(card.pronouns.as_deref(), Some("Pronouns: (loading...)"));
        let card = CardInfo::new(2, "pajlada", "forsen", 4, false);
        assert_eq!(card.user_name, "pajlada");
        assert_eq!(card.title, "pajlada's Usercard - #forsen");
        assert_eq!(card.pronouns, None);
    }

    #[test]
    fn ignore_highlights_tells_exact_from_regex() {
        let card = CardInfo::new(1, "forsen", "c", 1, false);
        let exact = [BlacklistUser {
            pattern: "forsen".into(),
            regex: false,
        }];
        assert_eq!(card.ignore_highlights(&exact), (true, false));
        let regex = [BlacklistUser {
            pattern: "^for".into(),
            regex: true,
        }];
        assert_eq!(card.ignore_highlights(&regex), (false, true));
        assert_eq!(card.ignore_highlights(&[]), (false, false));
    }
}
