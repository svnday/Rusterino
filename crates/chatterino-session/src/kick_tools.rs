//! What the signed-in user can do in Kick chats: send messages and
//! moderate, as whoever is signed in in the settings
//! ([`crate::kick_account`]). The requests are in [`crate::kick_actions`].

use chatterino_core::platform::{Platform, split_key};
use chatterino_core::{Channel, emoji};
use chatterino_kick_api::{KickApi, MessageId, TimeoutLength, check_message};
use chatterino_settings::{TimeoutButton, keys};

use crate::Session;
use crate::card_tools::CardTools;
use crate::commands::check_no_command;
use crate::kick_actions::{Ask, Outcome, Place};
use crate::session::Placeholder;
use crate::settings_pages::tabs::Preference;
use crate::user_card::{CardInfo, timeout_seconds};

/// As [`KickAccount::read_only_hint`] names it.
///
/// [`KickAccount::read_only_hint`]: crate::kick_account::KickAccount::read_only_hint
const SETTINGS_PAGE: &str = "Settings > Kick";

/// Whether Kick has a timeout as long as `button`'s.
fn is_possible(button: &TimeoutButton) -> bool {
    let secs = u64::try_from(timeout_seconds(button)).unwrap_or(0);
    TimeoutLength::from_secs(secs).is_ok()
}

impl Session {
    /// The API as the signed-in user and where the chat `key` is on Kick,
    /// or what is missing for that.
    fn kick_place(&self, key: &str) -> Result<(KickApi, Place), String> {
        let account = &self.kick_account;
        let (Some(api), Some(me)) = (account.api(), account.me()) else {
            let hint = account.read_only_hint().unwrap_or("Read-only");
            return Err(format!("{hint}."));
        };
        let channel = self
            .kick
            .channel(key)
            .ok_or("Not connected to this chat yet, so nothing was done. Try again in a moment.")?;
        let place = Place {
            key: key.to_owned(),
            owner: channel.user_id,
            me: me.user_id,
        };
        Ok((api.clone(), place))
    }

    /// Sends what was typed in the chat `key` (`KickChannel::sendReply`).
    pub(crate) fn send_to_kick(&mut self, key: &str, text: &str, reply_to: Option<&str>) {
        if text.trim().is_empty() {
            return;
        }
        if let Err(why) = self.try_send_to_kick(key, text, reply_to) {
            self.say(key, &why);
        }
    }

    fn try_send_to_kick(
        &mut self,
        key: &str,
        text: &str,
        reply_to: Option<&str>,
    ) -> Result<(), String> {
        check_no_command(Platform::Kick, text)?;
        let (api, place) = self.kick_place(key)?;
        let reply_to = reply_to.map(MessageId::new).transpose();
        let reply_to = reply_to.map_err(|err| format!("Failed to send message: {err}."))?;
        let typed = emoji::replace_short_codes(text);
        let text = self.kick.with_emotes(&typed);
        if check_message(&text).is_err() && check_message(&typed).is_ok() {
            return Err(
                "Failed to send message: Each of Kick's emotes counts as about 20 \
                 characters, which makes it longer than the 500 that Kick allows."
                    .to_owned(),
            );
        }
        (self.kick_actions).send(&api, &place, &text, reply_to.as_ref());
        Ok(())
    }

    /// [`Session::input_placeholder`] of the Kick chat `key`. `site` is
    /// what to add after its name.
    pub(crate) fn kick_placeholder(&self, key: &str, merged: bool, site: &str) -> Placeholder {
        if let Some(hint) = self.kick_account.read_only_hint() {
            return Placeholder {
                text: hint.to_owned(),
                link: Some((SETTINGS_PAGE, Preference::Kick)),
            };
        }
        let name = (self.kick.channel(key)).map_or(split_key(key).1, |channel| &channel.name);
        let text = match self.kick_account.me() {
            Some(me) if !merged => format!("Send message as {} in {name}...", me.name),
            _ => format!("Send message in {name}{site}..."),
        };
        Placeholder { text, link: None }
    }

    /// Does what `ask` says in the chat `key`, or says why not. When it
    /// works, the chat shows it as it does for everyone.
    pub(crate) fn moderate_kick(&mut self, key: &str, ask: Ask) -> Result<(), String> {
        let (api, place) = self.kick_place(key)?;
        match &ask {
            Ask::TimeOut(whom, ..) | Ask::Ban(whom, _) => {
                if let Some(why) = whom.id.and_then(|id| place.refusal(id)) {
                    return Err(why.to_owned());
                }
            }
            Ask::Delete(id) => {
                let message = self.state.channel(key).map(|c| c.find_message(id.as_str()));
                if message.flatten().is_some_and(|m| m.deleted) {
                    return Err("That message is gone already, so nothing was done.".to_owned());
                }
            }
            Ask::Unban(_) => {}
        }
        (self.kick_actions).moderate(&api, self.kick.site(), &place, ask);
        Ok(())
    }

    /// The buttons of the card of someone in the Kick chat `channel`; `None`
    /// for those who can't be moderated by the user.
    pub(crate) fn kick_card_tools(&self, card: &CardInfo, channel: &Channel) -> Option<CardTools> {
        if !self.kick.can_moderate(channel) {
            return None;
        }
        // By name they are only known once Kick has said who it is.
        let id = card.kick_id()?;
        let (_, place) = self.kick_place(&channel.name).ok()?;
        if place.refusal(id).is_some() {
            return None;
        }
        let mut timeouts = self.settings.get(&keys::TIMEOUT_BUTTONS);
        timeouts.retain(is_possible);
        Some(CardTools {
            unban: Some(true),
            timeouts,
            ban: true,
            ..CardTools::default()
        })
    }

    /// Whom Kick's chats know the user as, for [`Session::pump`].
    pub(crate) fn sync_kick_login(&mut self) {
        let me = self.kick_account.me();
        self.kick.set_me(me, &mut self.state);
    }

    /// Shows what didn't work of what the user did, and what did if the
    /// chat can't show it.
    pub(crate) fn apply_kick_outcomes(&mut self) -> usize {
        let outcomes = self.kick_actions.poll();
        let count = outcomes.len();
        for outcome in outcomes {
            let Outcome {
                key,
                api,
                text,
                worked,
                error,
            } = outcome;
            if !worked {
                self.say(&key, &text);
            } else if !self.kick.is_joined(&key) {
                let why = "The chat isn't connected right now, so it doesn't show here.";
                self.say(&key, &format!("{text} {why}"));
            }
            if let Some(error) = error {
                self.kick_account.on_error(&api, &error);
            }
        }
        count
    }
}
