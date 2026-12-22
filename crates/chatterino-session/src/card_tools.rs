//! The moderation buttons of a user card, and what it says about them.
//! What a site can't do, its cards don't offer.

use chatterino_core::platform::Platform;
use chatterino_settings::{TimeoutButton, keys};

use crate::Session;
use crate::user_card::{CardAction, CardInfo};

/// A line under the buttons.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardLine {
    pub text: String,
    /// Drawn to stand out.
    pub warning: bool,
    /// A link after the text: its label and address.
    pub link: Option<(&'static str, String)>,
}

impl CardLine {
    pub(crate) fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

/// The buttons to show, for those with mod rights.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardTools {
    /// The "Unban" button, and whether it does something: greyed out, it
    /// keeps the place where a second click would hit a timeout instead.
    pub unban: Option<bool>,
    pub timeouts: Vec<TimeoutButton>,
    pub ban: bool,
    /// Ask before banning.
    pub confirm_ban: bool,
    pub lines: Vec<CardLine>,
}

impl CardTools {
    /// What the "Ban" button does.
    pub fn ban_action(&self, card: &CardInfo) -> CardAction {
        if self.confirm_ban {
            CardAction::ConfirmBan
        } else {
            card.command("/ban")
        }
    }

    /// The question before a ban.
    pub fn ban_question(card: &CardInfo) -> String {
        let site = Platform::of(&card.channel).name();
        format!(
            "Ban {} from this chat on {site} for good? The ban can be lifted here, in their user \
             card or with /unban.",
            card.name
        )
    }
}

impl Session {
    /// The buttons of a card; `None` for those without mod rights, and in
    /// one's own card.
    pub fn card_tools(&self, card: &CardInfo) -> Option<CardTools> {
        let channel = self.state.channel(&card.channel);
        if Platform::of(&card.channel) == Platform::YouTube {
            return self.youtube_card_tools(card, channel?, chrono::Utc::now());
        }
        if Platform::of(&card.channel) == Platform::Kick {
            return self.kick_card_tools(card, channel?);
        }
        let me = self.account.as_ref().map(|a| a.login.as_str());
        let mod_rights = card.is_broadcaster(me) || channel.is_some_and(|c| c.is_mod);
        (mod_rights && !card.is_myself(me)).then(|| CardTools {
            unban: Some(true),
            timeouts: self.settings.get(&keys::TIMEOUT_BUTTONS),
            ban: true,
            confirm_ban: false,
            lines: Vec::new(),
        })
    }

    /// The `execModeratorAction` hotkey in a card. `Err` says why it does
    /// nothing.
    pub fn card_hotkey(&self, card: &CardInfo, arguments: &[String]) -> Result<CardAction, String> {
        if card.is_twitch_user() {
            let buttons = self.settings.get(&keys::TIMEOUT_BUTTONS);
            return card.moderator_action(arguments, &buttons);
        }
        // Only what there is a button for.
        let tools = self.card_tools(card).unwrap_or_default();
        match arguments.first().map(String::as_str) {
            Some("ban") if tools.ban => Ok(tools.ban_action(card)),
            Some("ban") => Err("This person can't be banned from here.".to_owned()),
            Some("unban") if tools.unban != Some(true) => {
                Err("There is no ban to lift here.".to_owned())
            }
            // The buttons have the same numbers as on Twitch, where Kick
            // may be missing some.
            _ if tools.ban && Platform::of(&card.channel) == Platform::Kick => {
                card.moderator_action(arguments, &self.settings.get(&keys::TIMEOUT_BUTTONS))
            }
            _ => card.moderator_action(arguments, &tools.timeouts),
        }
    }
}
