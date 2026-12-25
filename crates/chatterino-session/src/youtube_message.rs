//! Turns YouTube's messages into ours.

use std::sync::Arc;

use chatterino_core::site_chat::{SiteEmote, SiteMessage, SiteNotice};
use chatterino_core::{ChatState, ExternalBadge, Rgb};
use chatterino_providers::badges::{BadgeSource, SiteBadge};
use chatterino_providers::{ImageSet, site_badges};
use chatterino_settings::{Settings, keys};
use chatterino_youtube::{Action, Author, Kind, Message, Run};
use chatterino_youtube_api::Channel;

/// The colors YouTube gives the names of those with a role; everyone else
/// gets one of ours.
const OWNER: Rgb = [0xff, 0xd6, 0x00];
const MODERATOR: Rgb = [0x5e, 0x84, 0xf1];
const MEMBER: Rgb = [0x2b, 0xa6, 0x40];

/// Behind Super Chats and Super Stickers.
const PAID: Rgb = [0xb3, 0x7d, 0x00];
/// Behind memberships.
const MEMBERSHIP: Rgb = [0x0c, 0x7e, 0x46];

/// What the "YouTube" settings page says to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Show {
    pub super_chats: bool,
    pub stickers: bool,
    pub memberships: bool,
    pub highlight_super_chats: bool,
}

impl Show {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            super_chats: settings.get(&keys::YOUTUBE_SHOW_SUPER_CHATS),
            stickers: settings.get(&keys::YOUTUBE_SHOW_STICKERS),
            memberships: settings.get(&keys::YOUTUBE_SHOW_MEMBERSHIPS),
            highlight_super_chats: settings.get(&keys::YOUTUBE_HIGHLIGHT_SUPER_CHATS),
        }
    }

    fn allows(self, kind: &Kind) -> bool {
        match kind {
            Kind::Chat => true,
            Kind::SuperChat { .. } => self.super_chats,
            Kind::SuperSticker { .. } | Kind::Gift => self.stickers,
            Kind::Membership { .. } | Kind::GiftPurchase { .. } | Kind::GiftReceived => {
                self.memberships
            }
        }
    }
}

/// Who the user is on YouTube.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    pub id: String,
    pub name: String,
    /// The [`SiteMessage::login`] of the user's own messages, and of nobody
    /// else's: names on YouTube aren't unique.
    pub login: String,
}

impl From<&Channel> for Me {
    fn from(channel: &Channel) -> Self {
        let handle = channel.handle.as_deref().filter(|h| !h.is_empty());
        // As chats show it: without the "@".
        let name = handle.map_or(&*channel.title, |h| h.trim_start_matches('@'));
        Self {
            id: channel.id.clone(),
            login: name.to_lowercase(),
            name: name.to_owned(),
        }
    }
}

impl Me {
    /// The login of `name`, whose ID is `id`.
    pub fn login_of(me: Option<&Self>, id: &str, name: &str) -> String {
        let login = name.to_lowercase();
        match me {
            Some(me) if me.id == id => me.login.clone(),
            Some(me) if me.login == login => id.to_owned(),
            _ => login,
        }
    }
}

/// What to show, and who the user is.
type View<'a> = (Show, Option<&'a Me>);

/// Puts what happened into the chat `key`. `history`: it is what was
/// already there on joining.
pub fn apply(
    state: &mut ChatState,
    key: &str,
    actions: Vec<Action>,
    history: bool,
    show: View<'_>,
) {
    if history {
        let (old, rest) = split_history(actions, show);
        // First what happened to the messages shown before a reconnect.
        apply(state, key, rest, false, show);
        state.add_site_history(key, &old);
        return;
    }
    for action in actions {
        match action {
            Action::Add(message) => {
                if let Some(message) = convert(&message, show) {
                    state.add_site_message(key, &message);
                }
            }
            Action::Replace { id, message } => {
                if let Some(message) = convert(&message, show) {
                    state.replace_site_message(key, &id, &message);
                } else {
                    state.delete_site_message(key, &id);
                }
            }
            // Joining again brings the last deletions once more.
            Action::Delete { id } if is_gone(state, key, &id) => {}
            Action::Delete { id } => {
                state.delete_site_message(key, &id);
            }
            Action::DeleteAuthor { channel_id } => {
                state.delete_site_author(key, &channel_id);
            }
        }
    }
}

/// Whether a message was deleted before.
pub(crate) fn is_gone(state: &ChatState, key: &str, id: &str) -> bool {
    state.channel(key).is_some_and(|c| c.is_gone(id))
}

/// The messages to show, without those removed again further on (a chat
/// doesn't open with a list of what was deleted before), and what else
/// happened, which can be about messages that were there already.
fn split_history(actions: Vec<Action>, show: View<'_>) -> (Vec<SiteMessage>, Vec<Action>) {
    let mut old: Vec<SiteMessage> = Vec::new();
    let mut rest = Vec::new();
    for action in actions {
        match &action {
            Action::Add(message) => {
                old.extend(convert(message, show));
                continue;
            }
            Action::Replace { id, message } => {
                if let Some(at) = old.iter().position(|m| m.id == *id) {
                    old.splice(at..=at, convert(message, show));
                    continue;
                }
            }
            Action::Delete { id } => old.retain(|m| m.id != *id),
            Action::DeleteAuthor { channel_id } => old.retain(|m| m.user_id != *channel_id),
        }
        rest.push(action);
    }
    (old, rest)
}

/// `None` for what isn't to be shown.
fn convert(message: &Message, (show, me): View<'_>) -> Option<SiteMessage> {
    if !show.allows(&message.kind) {
        return None;
    }
    let author = &message.author;
    let (mut text, mut emotes) = (String::new(), Vec::new());
    for run in &message.body {
        let start = text.len();
        text.push_str(run.text());
        // Unicode emojis are drawn from the set picked in the settings.
        if let Run::Emoji(emoji) = run
            && emoji.custom
            && let Some(url) = &emoji.image
        {
            emotes.push(SiteEmote {
                range: start..text.len(),
                url: url.clone(),
            });
        }
    }
    let notice = notice(message, &text, show);
    if matches!(message.kind, Kind::GiftReceived | Kind::Gift) {
        // Their text is about the author, not by them.
        text.clear();
        emotes.clear();
    }
    if text.trim().is_empty() && notice.is_none() {
        return None;
    }
    Some(SiteMessage {
        id: message.id.clone(),
        user_id: author.channel_id.clone(),
        login: Me::login_of(me, &author.channel_id, &author.name),
        name: author.name.clone(),
        color: name_color(author),
        roles: roles(author),
        badges: badges(author),
        text,
        emotes,
        sent_at_ms: message.timestamp_usec.map(|usec| usec / 1000),
        reply: None,
        notice,
    })
}

/// The line above a message that is more than chat.
fn notice(message: &Message, body: &str, show: Show) -> Option<SiteNotice> {
    let name = &message.author.name;
    let line = |text: String, accent: Option<Rgb>, highlight: bool| {
        let quiet = !highlight;
        Some(SiteNotice {
            text,
            accent,
            quiet,
            ..SiteNotice::default()
        })
    };
    match &message.kind {
        Kind::Chat => None,
        Kind::SuperChat { amount } => line(
            format!("{name} sent a {} Super Chat.", amount).replace("  ", " "),
            Some(PAID),
            show.highlight_super_chats,
        ),
        Kind::SuperSticker { amount, label } => {
            let what = format!("{name} sent a {amount} Super Sticker").replace("  ", " ");
            let text = match label.as_str() {
                "" => format!("{what}."),
                label => format!("{what}: {label}"),
            };
            line(text, Some(PAID), show.highlight_super_chats)
        }
        Kind::Membership { text } => line(membership_line(name, text), Some(MEMBERSHIP), true),
        Kind::GiftPurchase { text } => {
            let text = match text.split_once(' ') {
                Some((verb @ ("Sent" | "Gifted"), rest)) => {
                    format!("{name} {} {rest}.", verb.to_lowercase())
                }
                _ if text.is_empty() => format!("{name} gifted memberships."),
                _ => format!("{name}: {text}"),
            };
            line(text, Some(MEMBERSHIP), true)
        }
        // Dozens at a time, so these stay plain.
        Kind::GiftReceived if body.trim().is_empty() => {
            line(format!("{name} was gifted a membership."), None, false)
        }
        Kind::Gift if body.trim().is_empty() => line(format!("{name} sent a gift."), None, false),
        Kind::GiftReceived | Kind::Gift => line(format!("{name} {}", body.trim()), None, false),
    }
}

/// YouTube's "Member for 6 months", "New member" or "Welcome to …!" as a
/// sentence with the name.
fn membership_line(name: &str, text: &str) -> String {
    if let Some(time) = text.strip_prefix("Member for ") {
        format!("{name} has been a member for {time}.")
    } else if text.is_empty() || text == "New member" {
        format!("{name} became a member.")
    } else if text.starts_with("Welcome") {
        format!("{name} became a member. {text}")
    } else {
        format!("{name}: {text}")
    }
}

fn name_color(author: &Author) -> Option<Rgb> {
    if author.owner {
        Some(OWNER)
    } else if author.moderator {
        Some(MODERATOR)
    } else {
        author.member.as_ref().map(|_| MEMBER)
    }
}

fn roles(author: &Author) -> Vec<String> {
    [
        ("broadcaster", author.owner),
        ("moderator", author.moderator),
        ("subscriber", author.member.is_some()),
        ("partner", author.verified),
    ]
    .into_iter()
    .filter(|(_, has)| *has)
    .map(|(name, _)| name.to_owned())
    .collect()
}

fn badges(author: &Author) -> Vec<Arc<ExternalBadge>> {
    use SiteBadge::{ChannelAuthority, Subscription, Vanity};
    let badge = |kind, name: &str, url: &str, tooltip: &str| {
        Arc::new(ExternalBadge {
            source: BadgeSource::Site(kind),
            name: format!("youtube:{name}"),
            id: name.to_owned(),
            images: ImageSet::fitted(url.to_owned(), 18.0),
            static_images: None,
            tooltip: tooltip.to_owned(),
            background: None,
        })
    };
    let mut out = Vec::new();
    if author.owner {
        out.push(badge(
            ChannelAuthority,
            "owner",
            site_badges::BROADCASTER,
            "Channel owner",
        ));
    }
    if author.moderator {
        out.push(badge(
            ChannelAuthority,
            "moderator",
            site_badges::MODERATOR,
            "Moderator",
        ));
    }
    if let Some(member) = &author.member {
        out.push(badge(
            Subscription,
            "member",
            &member.image,
            &member.tooltip,
        ));
    }
    if author.verified {
        out.push(badge(Vanity, "verified", site_badges::VERIFIED, "Verified"));
    }
    out
}

#[cfg(test)]
mod tests {
    use chatterino_youtube::{Emoji, MemberBadge};

    use super::*;

    const ALL: View<'_> = (
        Show {
            super_chats: true,
            stickers: true,
            memberships: true,
            highlight_super_chats: true,
        },
        None,
    );

    fn message(id: &str, body: Vec<Run>, kind: Kind) -> Message {
        Message {
            id: id.to_owned(),
            timestamp_usec: Some(1_700_000_000_123_456),
            author: Author {
                channel_id: "UCbob".to_owned(),
                name: "Bob Smith".to_owned(),
                ..Author::default()
            },
            body,
            kind,
        }
    }

    fn text(text: &str) -> Vec<Run> {
        vec![Run::Text(text.to_owned())]
    }

    fn header(body: Vec<Run>, kind: Kind) -> String {
        convert(&message("1", body, kind), ALL)
            .and_then(|m| m.notice)
            .map(|n| n.text)
            .unwrap_or_default()
    }

    #[test]
    fn custom_emojis_become_emotes_and_the_rest_stays_text() {
        let emoji = |text: &str, custom| {
            Run::Emoji(Emoji {
                text: text.to_owned(),
                custom,
                image: Some("https://yt3.ggpht.com/x".to_owned()),
            })
        };
        let body = vec![
            Run::Text("hé ".to_owned()),
            emoji(":wave:", true),
            emoji("😀", false),
        ];
        let m = convert(&message("1", body, Kind::Chat), ALL).unwrap();
        assert_eq!(m.text, "hé :wave:😀");
        assert_eq!(m.emotes.len(), 1);
        assert_eq!(&m.text[m.emotes[0].range.clone()], ":wave:");
        assert_eq!(m.sent_at_ms, Some(1_700_000_000_123));
        assert_eq!(
            (m.login.as_str(), m.user_id.as_str()),
            ("bob smith", "UCbob")
        );
        assert_eq!(m.notice, None);
    }

    #[test]
    fn roles_give_color_and_badges() {
        let mut m = message("1", text("hi"), Kind::Chat);
        m.author.moderator = true;
        m.author.member = Some(MemberBadge {
            tooltip: "Member (6 months)".to_owned(),
            image: "https://yt3.ggpht.com/badge".to_owned(),
        });
        let m = convert(&m, ALL).unwrap();
        assert_eq!(m.color, Some(MODERATOR));
        assert_eq!(m.roles, ["moderator", "subscriber"]);
        let tooltips: Vec<_> = m.badges.iter().map(|b| b.tooltip.as_str()).collect();
        assert_eq!(tooltips, ["Moderator", "Member (6 months)"]);
    }

    #[test]
    fn events_read_as_sentences() {
        let member = |text: &str| {
            let text = text.to_owned();
            header(Vec::new(), Kind::Membership { text })
        };
        assert_eq!(
            member("Member for 6 months · Fans"),
            "Bob Smith has been a member for 6 months · Fans."
        );
        assert_eq!(member("New member"), "Bob Smith became a member.");
        assert_eq!(
            member("Welcome to Fans!"),
            "Bob Smith became a member. Welcome to Fans!"
        );
        let amount = "$5.00".to_owned();
        assert_eq!(
            header(
                text("gg"),
                Kind::SuperChat {
                    amount: amount.clone()
                }
            ),
            "Bob Smith sent a $5.00 Super Chat."
        );
        let label = "A cat waving".to_owned();
        assert_eq!(
            header(Vec::new(), Kind::SuperSticker { amount, label }),
            "Bob Smith sent a $5.00 Super Sticker: A cat waving"
        );
        let bought = "Sent 5 Fans gift memberships".to_owned();
        assert_eq!(
            header(Vec::new(), Kind::GiftPurchase { text: bought }),
            "Bob Smith sent 5 Fans gift memberships."
        );
        assert_eq!(
            header(text("was gifted a membership by Al"), Kind::GiftReceived),
            "Bob Smith was gifted a membership by Al"
        );
    }

    #[test]
    fn settings_hide_events_but_never_chat() {
        let none = Show {
            super_chats: false,
            stickers: false,
            memberships: false,
            highlight_super_chats: false,
        };
        let none = (none, None);
        let amount = "$5.00".to_owned();
        assert!(convert(&message("1", text("gg"), Kind::SuperChat { amount }), none).is_none());
        assert!(convert(&message("1", text("sent a rose"), Kind::Gift), none).is_none());
        assert!(convert(&message("1", Vec::new(), Kind::GiftReceived), none).is_none());
        assert!(convert(&message("1", text("hi"), Kind::Chat), none).is_some());
    }

    #[test]
    fn nobody_passes_for_the_user() {
        let me = Me {
            id: "UCme".to_owned(),
            name: "@Bob Smith".to_owned(),
            login: "bob smith".to_owned(),
        };
        let login = |id: &str| {
            let mut message = message("1", text("hi"), Kind::Chat);
            message.author.channel_id = id.to_owned();
            convert(&message, (ALL.0, Some(&me))).unwrap().login
        };
        assert_eq!(login("UCme"), "bob smith");
        assert_eq!(login("UCbob"), "UCbob");
    }

    #[test]
    fn a_chat_fills_and_empties() {
        let key = "youtube:@bob";
        let mut state = ChatState::default();
        state.open(key);
        let add = |id: &str, kind| Action::Add(Box::new(message(id, text("hi"), kind)));
        let shown = |state: &ChatState| -> Vec<(bool, bool)> {
            let messages = &state.channel(key).unwrap().messages;
            messages
                .iter()
                .map(|m| (m.history, m.disabled || m.deleted))
                .collect()
        };
        let history = vec![
            add("a", Kind::Chat),
            add("b", Kind::Chat),
            Action::Delete { id: "b".to_owned() },
        ];
        apply(&mut state, key, history, true, ALL);
        assert_eq!(shown(&state), [(true, false)]);
        apply(
            &mut state,
            key,
            vec![add("a", Kind::Chat), add("c", Kind::Chat)],
            false,
            ALL,
        );
        assert_eq!(shown(&state).last(), Some(&(false, false)));
        assert_eq!(shown(&state).len(), 2);
        // After a reconnect: one that was there is gone, another is new.
        let gap = vec![
            add("c", Kind::Chat),
            Action::Delete { id: "a".to_owned() },
            add("d", Kind::Chat),
        ];
        apply(&mut state, key, gap, true, ALL);
        let gone = |state: &ChatState| shown(state).iter().filter(|(_, gone)| *gone).count();
        assert_eq!(gone(&state), 1);
        let channel_id = "UCbob".to_owned();
        apply(
            &mut state,
            key,
            vec![Action::DeleteAuthor { channel_id }],
            false,
            ALL,
        );
        assert_eq!(gone(&state), 3);
    }

    #[test]
    fn a_message_greyed_out_as_similar_can_be_deleted() {
        let key = "youtube:@bob";
        let mut state = ChatState::default();
        state.similarity.enabled = true;
        state.open(key);
        let add = |id: &str| Action::Add(Box::new(message(id, text("buy this now"), Kind::Chat)));
        apply(&mut state, key, vec![add("a"), add("b")], false, ALL);
        let spam = state.channel(key).unwrap().messages[1].clone();
        assert!(spam.similar && spam.disabled && !spam.deleted);
        let delete = || vec![Action::Delete { id: "b".to_owned() }];
        apply(&mut state, key, delete(), false, ALL);
        let messages = &state.channel(key).unwrap().messages;
        assert!(messages[1].deleted);
        assert_eq!(messages.len(), 3, "with a line about it");
        // Joining again brings the last deletions once more.
        apply(&mut state, key, delete(), false, ALL);
        assert_eq!(state.channel(key).unwrap().messages.len(), 3);
    }
}
