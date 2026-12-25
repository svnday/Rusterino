//! What the user does in YouTube chats: sending and moderating, and what
//! came of it.
//!
//! All of it goes through the user's own Google project, with whom they
//! are signed in as ([`crate::youtube_account`]).

use std::fmt::Write as _;
use std::time::Duration;

use chatterino_core::platform::{Platform, split_key};
use chatterino_core::site_chat::SiteUser;
use chatterino_core::{Channel, Message};
use chatterino_settings::keys;
use chatterino_youtube_api::{MAX_MESSAGE, YouTube};
use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};

use crate::Session;
use crate::card_tools::{CardLine, CardTools};
use crate::commands::check_no_command;
use crate::people::Person;
use crate::session::Placeholder;
use crate::settings_pages::tabs::Preference;
use crate::settings_pages::youtube::daily_limit;
use crate::user_card::CardInfo;
use crate::youtube_account::QuotaLeft;
use crate::youtube_actions::{Busy, Chat, Done, NoUnban, Outcome, Target};
use crate::youtube_message::{self, Me};

/// As [`YouTubeAccount::read_only_hint`] names it.
///
/// [`YouTubeAccount::read_only_hint`]: crate::youtube_account::YouTubeAccount::read_only_hint
const SETTINGS_PAGE: &str = "Settings > YouTube";
/// Below this many timeouts left today, the user card warns.
const FEW_TIMEOUTS: u32 = 10;

/// Something to do in a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    TimeOut(Person, Duration),
    Ban(Person),
    Unban(Person),
    /// The message with this ID.
    Delete(String),
}

fn time(at: DateTime<Utc>) -> String {
    clock(at.with_timezone(&Local), Local::now().date_naive())
}

/// The time of `at`, and the day if that isn't `today`: a timeout can take
/// 24 hours.
fn clock<Tz: TimeZone>(at: DateTime<Tz>, today: NaiveDate) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let time = at.format("%H:%M");
    match (at.date_naive() - today).num_days() {
        0 => time.to_string(),
        1 => format!("{time} tomorrow"),
        _ => format!("{time} on {}", at.format("%b %-d")),
    }
}

/// `text` as it can be sent, after the `name` of whom it replies to, or why
/// it can't.
fn sendable(name: Option<&str>, text: &str) -> Result<String, String> {
    check_no_command(Platform::YouTube, text)?;
    let mut words: Vec<&str> = text.split_whitespace().collect();
    let name = name.map(|name| format!("@{}", name.trim_start_matches('@')));
    if let Some(name) = &name {
        words.insert(0, name);
    }
    let text = words.join(" ");
    let length = text.chars().count();
    if length > MAX_MESSAGE {
        return Err(format!(
            "Your message wasn't sent: it has {length} characters, and YouTube takes \
             {MAX_MESSAGE}. Press the up arrow to get it back."
        ));
    }
    Ok(text)
}

impl Session {
    /// The API as the signed-in user, or what is missing for that.
    fn youtube_api(&self) -> Result<YouTube, String> {
        let account = &self.youtube_account;
        match (account.youtube(), account.read_only_hint()) {
            (Some(youtube), _) => Ok(youtube.clone()),
            (None, hint) => Err(format!("{}.", hint.unwrap_or("Read-only"))),
        }
    }

    /// The chat that is open in the YouTube channel `key` now.
    fn live_youtube_chat(&self, key: &str) -> Result<Chat, String> {
        let mut chat = self.youtube_chat(key)?;
        let video_id = self.youtube.stream(key).and_then(|s| s.video_id.clone());
        chat.video_id =
            video_id.ok_or("There is no live chat here right now, so nothing was done.")?;
        Ok(chat)
    }

    /// The YouTube channel `key`, live or not: without its video.
    fn youtube_chat(&self, key: &str) -> Result<Chat, String> {
        let by = self.youtube_account.channel();
        let (Some(owner_id), Some(by)) = (self.youtube.owner_id(key), by) else {
            return Err(
                "Not connected to this chat yet, so nothing was done. Try again in a moment."
                    .to_owned(),
            );
        };
        Ok(Chat {
            key: key.to_owned(),
            video_id: String::new(),
            owner_id: owner_id.to_owned(),
            by: by.id.clone(),
        })
    }

    /// Sends what was typed in the chat `key`. YouTube has no replies: one
    /// names the person instead.
    pub(crate) fn send_to_youtube(&mut self, key: &str, text: &str, reply_to: Option<&str>) {
        if text.trim().is_empty() {
            return;
        }
        let to = reply_to.and_then(|id| self.state.channel(key)?.look_up_message(id));
        let name = to.as_ref().map(|to| to.display_name());
        let ready = sendable(name, text).and_then(|text| {
            let youtube = self.youtube_api()?;
            Ok((youtube, self.live_youtube_chat(key)?, text))
        });
        match ready {
            Ok((youtube, chat, text)) => self.youtube_actions.send(&youtube, &chat, &text),
            Err(why) => self.say(key, &why),
        }
    }

    /// [`Session::input_placeholder`] of the YouTube chat `key`. `site` is
    /// what to add after its name.
    pub(crate) fn youtube_placeholder(&self, key: &str, merged: bool, site: &str) -> Placeholder {
        if let Some(hint) = self.youtube_account.read_only_hint() {
            return Placeholder {
                text: hint.to_owned(),
                link: Some((SETTINGS_PAGE, Preference::YouTube)),
            };
        }
        let stream = self.youtube.stream(key).map(|s| &*s.channel_name);
        let name = stream
            .filter(|name| !name.is_empty())
            .unwrap_or(split_key(key).1);
        let text = match &self.youtube.me {
            Some(me) if !merged => format!("Send message as {} in {name}...", me.name),
            _ => format!("Send message in {name}{site}..."),
        };
        Placeholder { text, link: None }
    }

    /// A line in the chat `key` that only the user sees.
    pub(crate) fn say(&mut self, key: &str, text: &str) {
        if let Some(channel) = self.state.channel_mut(key) {
            channel.push(Message::system(text));
        }
    }

    /// Those who were timed out or banned from here in the chat `key`.
    pub(crate) fn banned_on_youtube(&self, key: &str) -> Vec<Person> {
        let Ok(chat) = self.youtube_chat(key) else {
            return Vec::new();
        };
        self.youtube_actions.refresh_bans();
        self.youtube_actions.banned(&chat.by, &chat.owner_id)
    }

    /// Does what `ask` says in the chat `key`, or says why not. What came of
    /// it is shown when YouTube has answered.
    pub(crate) fn moderate_youtube(&mut self, key: &str, ask: Ask) -> Result<(), String> {
        let youtube = self.youtube_api()?;
        if let Ask::Unban(person) = &ask {
            return self.unban_on_youtube(&youtube, key, person);
        }
        let chat = self.live_youtube_chat(key)?;
        if let Ask::TimeOut(person, _) | Ask::Ban(person) = &ask {
            if person.id == chat.owner_id {
                return Err("The streamer can't be timed out or banned.".to_owned());
            }
            if self
                .youtube_account
                .channel()
                .is_some_and(|me| me.id == person.id)
            {
                return Err("That's you, so nothing was done.".to_owned());
            }
        }
        let actions = &mut self.youtube_actions;
        match &ask {
            Ask::TimeOut(person, length) => actions
                .time_out(&youtube, &chat, person, *length)
                .map_err(|Busy| busy(person)),
            Ask::Ban(person) => actions
                .ban(&youtube, &chat, person)
                .map_err(|Busy| busy(person)),
            Ask::Delete(id) => {
                let target = target_in(self.state.channel(key), id)?;
                actions.delete(&youtube, &chat, target);
                Ok(())
            }
            Ask::Unban(_) => Ok(()),
        }
    }

    fn unban_on_youtube(
        &mut self,
        youtube: &YouTube,
        key: &str,
        person: &Person,
    ) -> Result<(), String> {
        let name = &person.name;
        // Unlike the rest, this works while nobody is live.
        let chat = self.youtube_chat(key)?;
        self.youtube_actions.refresh_bans();
        let can = self
            .youtube_actions
            .can_unban(&chat.by, &chat.owner_id, &person.id, Utc::now());
        match can {
            Ok(()) => self
                .youtube_actions
                .unban(youtube, &chat, person)
                .map_err(|Busy| busy(person)),
            Err(NoUnban::TimedOut(until)) => Err(format!(
                "A timeout on YouTube can't be undone. {name} can chat again at {}.",
                time(until)
            )),
            Err(NoUnban::NoId) => Err(format!(
                "YouTube didn't say how to lift the ban of {name}. Lift it on YouTube."
            )),
            Err(NoUnban::NotOurs) => Err(format!(
                "{name} wasn't banned in Rusterino with this account. YouTube lets apps lift only \
                 their own bans, so lift it on YouTube."
            )),
        }
    }

    /// Whether to offer mod tools in a YouTube chat. YouTube doesn't say who
    /// is a moderator, except by the badge on what they write: so they are
    /// there until a message of ours has none.
    pub(crate) fn has_youtube_mod_rights(&self, channel: &Channel) -> bool {
        self.youtube_account.channel().is_some_and(|me| {
            self.youtube.owner_id(&channel.name) == Some(&*me.id)
                || channel.has_mod_rights()
                || !channel.standing_known
        })
    }

    pub(crate) fn youtube_card_tools(
        &self,
        card: &CardInfo,
        channel: &Channel,
        now: DateTime<Utc>,
    ) -> Option<CardTools> {
        if !self.has_youtube_mod_rights(channel) {
            return None;
        }
        let key = &channel.name;
        let owner = self.youtube.owner_id(key);
        let me = self.youtube_account.channel()?;
        if card.user_id == me.id || owner == Some(&*card.user_id) {
            return None;
        }
        if card.user_id.is_empty() {
            let why = "It isn't clear who this is: people on YouTube can have the same name, or \
                       change it. To time out or ban someone, click the name on one of their \
                       messages.";
            return Some(CardTools {
                lines: vec![CardLine::plain(why)],
                ..CardTools::default()
            });
        }
        let video = self.youtube.stream(key).and_then(|s| s.video_id.as_deref());
        let page = match video {
            Some(id) => format!("https://www.youtube.com/live_chat?is_popout=1&v={id}"),
            None => format!("https://www.youtube.com/channel/{}", card.user_id),
        };
        let unban = owner.map_or(Err(NoUnban::NotOurs), |owner| {
            (self.youtube_actions).can_unban(&me.id, owner, &card.user_id, now)
        });
        let quota = self.youtube_account.quota(now, daily_limit(&self.settings));
        let mut tools = tools(video.is_some(), unban, &quota, page);
        if tools.ban {
            tools.timeouts = self.settings.get(&keys::YOUTUBE_TIMEOUT_BUTTONS);
            tools.confirm_ban = self.settings.get(&keys::YOUTUBE_CONFIRM_BAN);
        }
        Some(tools)
    }

    /// Whom YouTube's chats know the user as, for [`Session::pump`].
    pub(crate) fn sync_youtube_login(&mut self) {
        let me = self.youtube_account.channel().map(Me::from);
        if self.youtube.me != me {
            let login = me.as_ref().map(|me| &*me.login);
            self.state.set_site_login(Platform::YouTube, login);
            self.youtube.me = me;
        }
    }

    /// Shows what came of what the user did.
    pub(crate) fn apply_youtube_outcomes(&mut self) -> usize {
        let outcomes = self.youtube_actions.poll();
        let count = outcomes.len();
        for outcome in outcomes {
            self.apply_youtube_outcome(outcome);
        }
        count
    }

    fn apply_youtube_outcome(&mut self, outcome: Outcome) {
        let Outcome { key, youtube, done } = outcome;
        // Someone else may be signed in by now.
        let me = self.youtube.me.clone().filter(|_| {
            let current = self.youtube_account.youtube();
            current.is_some_and(|current| current.is_same(&youtube))
        });
        let by = me.as_ref().map_or_else(SiteUser::default, |me| SiteUser {
            id: &me.id,
            login: &me.login,
            name: &me.name,
        });
        let known = self.youtube.me.as_ref();
        let state = &mut self.state;
        match &done {
            Done::Sent => {}
            Done::Deleted { id } => {
                // The chat may have told first.
                if !youtube_message::is_gone(state, &key, id) {
                    state.delete_site_message(&key, id);
                }
            }
            Done::TimedOut { person, length } => {
                let login = Me::login_of(known, &person.id, &person.name);
                state.add_site_timeout(&key, by, user(person, &login), Some(length.as_secs()));
            }
            Done::Banned { person, liftable } => {
                let login = Me::login_of(known, &person.id, &person.name);
                state.add_site_timeout(&key, by, user(person, &login), None);
                if !liftable {
                    let name = &person.name;
                    let text = format!(
                        "YouTube didn't say how to lift the ban of {name}, so that is only \
                         possible on YouTube."
                    );
                    self.say(&key, &text);
                }
            }
            Done::Unbanned { person } => {
                let login = Me::login_of(known, &person.id, &person.name);
                state.add_site_untimeout(&key, by, user(person, &login), true);
            }
            Done::Failed { what, error } => {
                let mut text = format!("{what}: {error}");
                if error.may_have_worked() {
                    if !text.ends_with(['.', '!', '?', '…']) {
                        text.push('.');
                    }
                    text.push_str(
                        " It may have worked all the same, so check the chat before you try again.",
                    );
                }
                self.say(&key, &text);
                self.youtube_account.on_error(&youtube, error);
            }
        }
    }
}

fn user<'a>(person: &'a Person, login: &'a str) -> SiteUser<'a> {
    SiteUser {
        id: &person.id,
        login,
        name: &person.name,
    }
}

fn busy(person: &Person) -> String {
    format!(
        "YouTube is still busy with the last thing you did to {}, so nothing more was done.",
        person.name
    )
}

/// What deleting the message with the ID `id` in `channel` takes, or why
/// not to. A message that is only on disk is read for it.
fn target_in(channel: Option<&Channel>, id: &str) -> Result<Target, &'static str> {
    let message = channel.and_then(|c| c.look_up_message(id));
    let found = channel.zip(message.as_deref());
    // The same words again would look like it now.
    if found.is_some_and(|(channel, message)| channel.is_taken_away(message)) {
        return Err("That message is gone already, so nothing was done.");
    }
    found
        .and_then(|(channel, message)| target(channel, message, id))
        .ok_or("That message isn't in this chat, so nothing was done.")
}

/// What deleting `message`, which has the ID `id`, in `channel` takes.
fn target(channel: &Channel, message: &Message, id: &str) -> Option<Target> {
    let author_id = message.user_id()?;
    let mut target = Target {
        id: id.to_owned(),
        author_id: author_id.to_owned(),
        text: message.text.to_string(),
        time: message.time.with_timezone(&Utc),
        has_twin: false,
    };
    // YouTube only knows the latest ones, so none on disk.
    target.has_twin = channel.messages.iter().any(|other| {
        other.user_id() == Some(author_id)
            && !other.has_id(id)
            && target.looks_like(&other.text, other.time.with_timezone(&Utc))
    });
    Some(target)
}

/// The tools for someone in a chat that is `live` or not. `page` is where to
/// do on YouTube what can't be done here.
fn tools(live: bool, unban: Result<(), NoUnban>, quota: &QuotaLeft, page: String) -> CardTools {
    let mut lines = Vec::new();
    let mut left = format!("YouTube timeouts left today: {}", quota.bans);
    if quota.bans < FEW_TIMEOUTS {
        let _ = write!(left, ". The quota starts over at {}.", time(quota.resets));
    }
    if quota.bans == 0 {
        left = format!(
            "Not enough of today's YouTube quota is left for a timeout or ban. It starts over at \
             {}.",
            time(quota.resets)
        );
    }
    lines.push(CardLine {
        warning: quota.bans < FEW_TIMEOUTS,
        ..CardLine::plain(left)
    });
    if !live {
        lines.push(CardLine::plain(
            "Timeouts and bans are only possible while a chat is open.",
        ));
    }
    let link = Some(("Open in YouTube", page));
    lines.extend(match unban {
        Ok(()) => None,
        Err(NoUnban::TimedOut(until)) => Some(CardLine::plain(format!(
            "Timed out until {}. YouTube can't undo a timeout.",
            time(until)
        ))),
        Err(NoUnban::NoId) => Some(CardLine {
            link,
            ..CardLine::plain("Banned here, but YouTube didn't say how to lift it.")
        }),
        Err(NoUnban::NotOurs) => Some(CardLine {
            link,
            ..CardLine::plain("Bans made outside Rusterino can only be lifted on YouTube.")
        }),
    });
    CardTools {
        unban: Some(unban.is_ok()),
        ban: live,
        lines,
        ..CardTools::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_only_what_is_meant_for_everyone() {
        assert_eq!(sendable(None, "  hi\n there ").unwrap(), "hi there");
        for text in ["and/or", "... what", ". hi", ".5 of it"] {
            assert_eq!(sendable(None, text).unwrap(), text);
        }
        for text in [
            "/bna bob",
            "/me waves",
            ".timeout bob 10m",
            ".BAN bob",
            ".tiemout bob 10m",
            ".warn bob stop",
        ] {
            for to in [None, Some("@Al")] {
                let why = sendable(to, text).unwrap_err();
                assert!(why.contains("isn't a command"), "{why}");
            }
        }
        assert_eq!(sendable(Some("@Al Smith"), "hi").unwrap(), "@Al Smith hi");
        assert!(sendable(None, &"ü".repeat(MAX_MESSAGE)).is_ok());
        assert!(sendable(None, &"ü".repeat(MAX_MESSAGE + 1)).is_err());
        assert!(sendable(Some("Al"), &"ü".repeat(MAX_MESSAGE)).is_err());
    }

    #[test]
    fn a_message_to_delete_knows_of_others_like_it() {
        let start = Local::now();
        let mut channel = Channel::new("youtube:@early");
        for (id, author, millis, text) in [
            ("1", "UCa", 0, "buy followers"),
            ("2", "UCa", 3_000, "buy  followers "),
            ("3", "UCb", 3_000, "buy followers"),
            ("4", "UCa", 3_500, "hi"),
            ("5", "UCa", 9_000, "buy followers"),
        ] {
            let mut message = Message::system(text);
            message.id = Some(id.into());
            message.set_sender(None, "Someone", Some(author));
            message.time = start + chrono::TimeDelta::milliseconds(millis);
            channel.push(message);
        }
        let target = |id| target(&channel, &*channel.find_message(id)?, id);
        let has_twin = |id| target(id).unwrap().has_twin;
        let twins = ["1", "2", "3", "4", "5"].map(has_twin);
        assert_eq!(twins, [true, true, false, false, false]);
        assert_eq!(target("2").unwrap().author_id, "UCa");
        assert_eq!(target("6"), None);
    }

    #[test]
    fn a_message_on_disk_is_not_deleted_twice() {
        let mut channel = Channel::with_limit("youtube:@early", 1000);
        channel.use_cold_storage(None, 10);
        for i in 0..500 {
            let mut message = Message::system(&format!("{i} {}", "words ".repeat(30)));
            message.id = Some(format!("id{i}").into());
            message.set_sender(None, "Someone", Some(["UCa", "UCb"][i % 2]));
            channel.push(message);
        }
        channel.delete_message("id2", &Default::default());
        for id in ["id2", "id4"] {
            assert!(channel.find_message(id).is_none(), "{id} is on disk only");
        }
        let gone = target_in(Some(&channel), "id2").unwrap_err();
        assert!(gone.contains("gone already"), "{gone}");
        assert_eq!(target_in(Some(&channel), "id4").unwrap().id, "id4");
        let unknown = target_in(Some(&channel), "id500").unwrap_err();
        assert!(unknown.contains("isn't in this chat"), "{unknown}");
    }

    #[test]
    fn times_name_the_day_unless_it_is_today() {
        let at = Utc.with_ymd_and_hms(2026, 12, 23, 14, 5, 0).unwrap();
        let on = |day| clock(at, NaiveDate::from_ymd_opt(2026, 12, day).unwrap());
        assert_eq!(on(23), "14:05");
        assert_eq!(on(22), "14:05 tomorrow");
        assert_eq!(on(20), "14:05 on Dec 23");
    }

    #[test]
    fn cards_offer_what_youtube_can_do() {
        let now = Utc::now();
        let quota = |bans| QuotaLeft {
            used: 0,
            refused: false,
            bans,
            resets: now,
        };
        let tools = |live, unban, bans| tools(live, unban, &quota(bans), "page".to_owned());
        let texts = |tools: &CardTools| -> Vec<String> {
            tools.lines.iter().map(|line| line.text.clone()).collect()
        };

        let banned = tools(true, Ok(()), 42);
        assert!(banned.unban == Some(true) && banned.ban);
        assert_eq!(texts(&banned), ["YouTube timeouts left today: 42"]);
        assert!(!banned.lines[0].warning);

        let few = tools(true, Err(NoUnban::NotOurs), 9);
        assert!(few.unban == Some(false) && few.lines[0].warning);
        assert!(texts(&few)[0].starts_with("YouTube timeouts left today: 9. "));
        let link = few.lines[1].link.as_ref().unwrap();
        assert_eq!(link, &("Open in YouTube", "page".to_owned()));

        // It is only counted here, so trying stays possible.
        let none = tools(true, Err(NoUnban::TimedOut(now)), 0);
        assert!(none.ban && none.unban == Some(false) && none.lines[0].warning);
        assert!(texts(&none)[0].contains("It starts over at"));
        assert!(texts(&none)[1].contains("can't undo a timeout"));

        let offline = tools(false, Ok(()), 42);
        assert!(offline.unban == Some(true) && !offline.ban);
    }
}
