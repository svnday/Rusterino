//! Reply threads: the messages that answer one root message, and the
//! "Replying to @user: ..." context shown above a reply.
//!
//! Ported from `messages/MessageThread.cpp`, the thread parts of
//! `providers/twitch/IrcMessageHandler.cpp` (`stripLeadingReplyMention`,
//! `checkThreadSubscription`, the reply context lookup),
//! `TwitchChannel::getOrCreateThread` / `messageRemovedFromStart`,
//! `MessageBuilder::parseThread`, `Message::isReplyable` and
//! `findReplyTargetInDirection` from `widgets/helper/ChannelView.cpp`.

use chatterino_twitch::ChatMessage;
use chrono::Local;
use std::sync::Arc;

use crate::message::{Message, MessageKind, Rgb};
use crate::platform::Platform;

/// `MessageThread::Subscription`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Subscription {
    #[default]
    None,
    Subscribed,
    /// The user unsubscribed by hand; participating doesn't subscribe again.
    Unsubscribed,
}

/// `MessageThread`: a root message. Its replies are the channel's
/// messages whose [`Reply::thread`] is the root's id, which is what the
/// C++ thread's weak references to them amount to.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageThread {
    pub root_id: String,
    /// The root, kept even after it scrolls out of the channel.
    pub root: Arc<Message>,
    pub subscription: Subscription,
}

impl MessageThread {
    pub fn new(root: Arc<Message>) -> Self {
        Self {
            root_id: root
                .id
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            root,
            subscription: Subscription::None,
        }
    }

    pub fn subscribed(&self) -> bool {
        self.subscription == Subscription::Subscribed
    }

    pub fn unsubscribed(&self) -> bool {
        self.subscription == Subscription::Unsubscribed
    }

    pub fn mark_subscribed(&mut self) {
        self.subscription = Subscription::Subscribed;
    }

    pub fn mark_unsubscribed(&mut self) {
        self.subscription = Subscription::Unsubscribed;
    }
}

/// The reply settings that change how messages are built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplyOptions {
    /// `/appearance/stripReplyMention`.
    pub strip_reply_mention: bool,
    /// `/appearance/hideReplyContext`.
    pub hide_reply_context: bool,
    /// `/behaviour/autoSubToParticipatedThreads`.
    pub auto_sub_to_participated_threads: bool,
}

impl Default for ReplyOptions {
    fn default() -> Self {
        Self {
            strip_reply_mention: true,
            hide_reply_context: false,
            auto_sub_to_participated_threads: true,
        }
    }
}

/// The context line above a reply (`MessageBuilder::parseThread`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The thread's root id when the thread is known: "Replying to" and the
    /// text open it (`Link::ViewThread`).
    pub thread: Option<String>,
    /// `reply-parent-msg-id`.
    pub parent_id: String,
    /// The name shown after "Replying to @"; empty for a blocked user.
    pub name: String,
    /// The login the name opens a user card for.
    pub login: String,
    /// The parent's name color; `None` draws it in the text color (a parent
    /// only known from tags).
    pub color: Option<Rgb>,
    /// The parent's text, or `[Blocked user]`.
    pub text: String,
    /// The parent is a `/me` message: no colon, text in the name color.
    pub is_action: bool,
}

impl Reply {
    /// A parent only known from the `reply-parent-*` tags.
    pub fn from_tags(m: &ChatMessage, blocked: bool) -> Option<Self> {
        let p = m.reply_parent.as_ref()?;
        Some(Self {
            thread: None,
            parent_id: p.message_id.clone(),
            name: if blocked {
                String::new()
            } else {
                p.display_name.clone()
            },
            login: p.user_login.clone(),
            color: None,
            text: if blocked {
                "[Blocked user]".to_owned()
            } else {
                p.text.clone()
            },
            is_action: false,
        })
    }

    /// A parent message we have.
    pub fn from_message(thread: &str, parent_id: &str, parent: &Message) -> Self {
        Self {
            thread: Some(thread.to_owned()),
            parent_id: parent_id.to_owned(),
            name: parent.sender.display_name.to_string(),
            login: parent
                .sender
                .login
                .clone()
                .unwrap_or_else(|| parent.sender.display_name.clone())
                .to_string(),
            color: Some(parent.name_color),
            text: parent.text.to_string(),
            is_action: parent.is_action,
        }
    }
}

/// `stripLeadingReplyMention`: removes the `@Parent ` Twitch puts in
/// front of a reply. Returns how many characters were removed.
pub fn strip_leading_reply_mention(options: ReplyOptions, m: &mut ChatMessage) -> usize {
    if !options.strip_reply_mention || options.hide_reply_context {
        return 0;
    }
    let Some(name) = m.reply_parent.as_ref().map(|p| p.display_name.clone()) else {
        return 0;
    };
    let name_len = name.chars().count();
    if m.text.chars().count() <= 1 + name_len {
        // The reply has no content.
        return 0;
    }
    let prefix = format!("@{name} ");
    if !m.text.starts_with(&prefix) {
        return 0;
    }
    let offset = name_len + 2;
    m.text = m.text[prefix.len()..].to_owned();
    // Emote positions count characters of the original text.
    m.emotes.retain_mut(|e| {
        if e.start < offset {
            return false;
        }
        e.start -= offset;
        e.end -= offset;
        true
    });
    offset
}

/// `checkThreadSubscription`: with `autoSubToParticipatedThreads`, a
/// thread is subscribed when we write in it or someone replies to us.
pub fn check_thread_subscription(
    options: ReplyOptions,
    login: Option<&str>,
    m: &ChatMessage,
    thread: &mut MessageThread,
) {
    if thread.subscribed() || thread.unsubscribed() || !options.auto_sub_to_participated_threads {
        return;
    }
    let Some(login) = login else {
        return;
    };
    let to_me = m
        .reply_parent
        .as_ref()
        .is_some_and(|p| p.user_login == login);
    if m.sender_login == login || to_me {
        thread.mark_subscribed();
    }
}

/// `Message::ReplyStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyStatus {
    Replyable,
    NotReplyable,
    ReplyableWithThread,
    NotReplyableWithThread,
    NotReplyableDueToThread,
}

impl ReplyStatus {
    /// "Reply to message" is enabled.
    pub fn can_reply(self) -> bool {
        matches!(self, Self::Replyable | Self::ReplyableWithThread)
    }

    /// "Reply to original thread" is shown.
    pub fn has_thread(self) -> bool {
        matches!(
            self,
            Self::ReplyableWithThread
                | Self::NotReplyableWithThread
                | Self::NotReplyableDueToThread
        )
    }
}

/// Whether the site of `msg` has replies at all: YouTube's live chat
/// doesn't.
pub fn site_has_replies(msg: &Message) -> bool {
    Platform::of(&msg.channel) != Platform::YouTube
}

/// `Message::isReplyable` for the message itself, without its thread.
fn own_replyable(msg: &Message) -> bool {
    const ONE_DAY_SECS: i64 = 24 * 60 * 60;
    let has_login = msg.sender.login.as_deref().is_some_and(|l| !l.is_empty());
    has_login
        && site_has_replies(msg)
        && msg.id.is_some()
        && msg.kind == MessageKind::Chat
        && !msg.traits.subscription
        && !msg.timeout
        && msg.rare.whisper_to.is_none()
        && !msg.moderation_action
        // InvalidReplyTarget: deleted messages.
        && !msg.deleted
        && (Local::now() - msg.time).num_seconds() <= ONE_DAY_SECS
}

/// `Message::isReplyable`. `root` is the message's thread root, if any.
pub fn reply_status(msg: &Message, root: Option<&Message>) -> ReplyStatus {
    if msg.sender.login.as_deref().is_none_or(str::is_empty) {
        return ReplyStatus::NotReplyable;
    }
    let replyable = own_replyable(msg);
    match root {
        Some(root) if !own_replyable(root) => ReplyStatus::NotReplyableDueToThread,
        Some(_) if replyable => ReplyStatus::ReplyableWithThread,
        Some(_) => ReplyStatus::NotReplyableWithThread,
        None if replyable => ReplyStatus::Replyable,
        None => ReplyStatus::NotReplyable,
    }
}

/// `findReplyTargetInDirection`: the replyable message before (`older`) or
/// after the current target, or the newest one when there is none.
/// `root_of` finds a message's thread root.
pub fn find_reply_target<'a, I, R>(
    messages: I,
    current: Option<&str>,
    older: bool,
    root_of: R,
) -> Option<&'a Message>
where
    I: DoubleEndedIterator<Item = &'a Message> + ExactSizeIterator + Clone,
    R: Fn(&Message) -> Option<&'a Message>,
{
    let replyable = |m: &&Message| reply_status(m, root_of(m)).can_reply();
    let Some(current) = current else {
        return if older {
            messages.rev().find(replyable)
        } else {
            None
        };
    };
    let pos = messages.clone().rposition(|m| m.has_id(current));
    if older {
        match pos {
            Some(pos) => messages.take(pos).rev().find(replyable),
            None => messages.rev().find(replyable),
        }
    } else {
        messages.skip(pos? + 1).find(replyable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_twitch::TwitchEvent;
    use chatterino_twitch::irc::IrcMessage;

    fn chat(line: &str) -> ChatMessage {
        match TwitchEvent::from_irc(IrcMessage::parse(line).unwrap()) {
            TwitchEvent::Message(m) => m,
            other => panic!("not a message: {other:?}"),
        }
    }

    fn msg(id: &str, login: &str) -> Message {
        Message::from_chat(
            &chat(&format!(
                "@id={id};display-name={login} :{login}!{login}@{login} PRIVMSG #c :hi"
            )),
            &Default::default(),
            &Default::default(),
        )
    }

    #[test]
    fn strips_the_reply_mention() {
        let opts = ReplyOptions::default();
        let mut m = chat(
            "@reply-parent-msg-id=p;reply-parent-display-name=Bob;emotes=25:5-9 :a!a@a PRIVMSG #c :@Bob Kappa hi",
        );
        assert_eq!(strip_leading_reply_mention(opts, &mut m), 5);
        assert_eq!(m.text, "Kappa hi");
        assert_eq!((m.emotes[0].start, m.emotes[0].end), (0, 4));

        // Not when the setting is off or reply contexts are hidden.
        for opts in [
            ReplyOptions {
                strip_reply_mention: false,
                ..opts
            },
            ReplyOptions {
                hide_reply_context: true,
                ..opts
            },
        ] {
            let mut m = chat(
                "@reply-parent-msg-id=p;reply-parent-display-name=Bob :a!a@a PRIVMSG #c :@Bob hi",
            );
            assert_eq!(strip_leading_reply_mention(opts, &mut m), 0);
        }

        // Only the mention: nothing to strip. Another name: kept.
        for text in ["@Bob", "@Bobby hi", "hi @Bob"] {
            let mut m = chat(&format!(
                "@reply-parent-msg-id=p;reply-parent-display-name=Bob :a!a@a PRIVMSG #c :{text}"
            ));
            assert_eq!(strip_leading_reply_mention(opts, &mut m), 0, "{text}");
        }
    }

    #[test]
    fn subscribes_to_threads_we_take_part_in() {
        let opts = ReplyOptions::default();
        let root = msg("r", "bob");
        let mine =
            chat("@reply-parent-msg-id=r;reply-parent-user-login=bob :me!me@me PRIVMSG #c :hi");
        let to_me =
            chat("@reply-parent-msg-id=r;reply-parent-user-login=me :bob!b@b PRIVMSG #c :hi");
        let other =
            chat("@reply-parent-msg-id=r;reply-parent-user-login=bob :x!x@x PRIVMSG #c :hi");

        for (m, expected) in [(&mine, true), (&to_me, true), (&other, false)] {
            let mut thread = MessageThread::new(root.clone().into());
            check_thread_subscription(opts, Some("me"), m, &mut thread);
            assert_eq!(thread.subscribed(), expected);
        }

        let mut thread = MessageThread::new(root.clone().into());
        thread.mark_unsubscribed();
        check_thread_subscription(opts, Some("me"), &mine, &mut thread);
        assert!(thread.unsubscribed());

        let mut thread = MessageThread::new(root.into());
        let off = ReplyOptions {
            auto_sub_to_participated_threads: false,
            ..opts
        };
        check_thread_subscription(off, Some("me"), &mine, &mut thread);
        assert!(!thread.subscribed());
    }

    #[test]
    fn reply_status_follows_is_replyable() {
        let ok = msg("a", "bob");
        assert_eq!(reply_status(&ok, None), ReplyStatus::Replyable);
        assert_eq!(
            reply_status(&ok, Some(&ok)),
            ReplyStatus::ReplyableWithThread
        );

        let mut deleted = msg("b", "bob");
        deleted.deleted = true;
        assert_eq!(reply_status(&deleted, None), ReplyStatus::NotReplyable);
        assert_eq!(
            reply_status(&deleted, Some(&ok)),
            ReplyStatus::NotReplyableWithThread
        );
        assert_eq!(
            reply_status(&ok, Some(&deleted)),
            ReplyStatus::NotReplyableDueToThread
        );

        let mut old = msg("c", "bob");
        old.time = Local::now() - chrono::Duration::days(2);
        assert_eq!(reply_status(&old, None), ReplyStatus::NotReplyable);

        let mut youtube = msg("d", "bob");
        youtube.channel = "youtube:@early".into();
        assert_eq!(reply_status(&youtube, None), ReplyStatus::NotReplyable);

        assert_eq!(
            reply_status(&Message::system("hi"), None),
            ReplyStatus::NotReplyable
        );
    }

    #[test]
    fn navigates_reply_targets() {
        let a = msg("a", "x");
        let sys = Message::system("timeout");
        let b = msg("b", "y");
        let c = msg("c", "z");
        let all = [a, sys, b, c];
        let id = |m: Option<&Message>| m.and_then(|m| m.id.as_ref().map(ToString::to_string));
        let find = |current, older| id(find_reply_target(all.iter(), current, older, |_| None));

        assert_eq!(find(None, true).as_deref(), Some("c"));
        assert_eq!(find(None, false), None);
        assert_eq!(find(Some("c"), true).as_deref(), Some("b"));
        // The system message is skipped.
        assert_eq!(find(Some("b"), true).as_deref(), Some("a"));
        assert_eq!(find(Some("a"), true), None);
        assert_eq!(find(Some("a"), false).as_deref(), Some("b"));
        assert_eq!(find(Some("c"), false), None);
        // A target that is gone: older starts from the newest.
        assert_eq!(find(Some("gone"), true).as_deref(), Some("c"));
        assert_eq!(find(Some("gone"), false), None);
    }

    fn line(id: &str, login: &str, tags: &str, text: &str) -> TwitchEvent {
        TwitchEvent::from_irc(
            IrcMessage::parse(&format!(
                "@id={id};display-name={login}{tags} :{login}!{login}@{login} PRIVMSG #c :{text}"
            ))
            .unwrap(),
        )
    }

    fn reply_tags(parent: &str, parent_login: &str, thread: &str, body: &str) -> String {
        format!(
            ";reply-parent-msg-id={parent};reply-parent-user-login={parent_login};reply-parent-display-name={parent_login};reply-parent-msg-body={body};reply-thread-parent-msg-id={thread}"
        )
    }

    #[test]
    fn replies_join_threads_in_the_channel() {
        let mut c = crate::Channel::new("c");
        c.apply(&line("r", "bob", "", "root text"));
        c.apply(&line(
            "a",
            "amy",
            &reply_tags("r", "bob", "r", "x"),
            "@bob first",
        ));
        c.apply(&line(
            "b",
            "cat",
            &reply_tags("a", "amy", "r", "x"),
            "@amy second",
        ));

        let a = &c.messages[1];
        // The mention is stripped and the context comes from the root.
        assert_eq!(a.text, "first".into());
        let reply = a.reply.as_ref().unwrap();
        assert_eq!(reply.thread.as_deref(), Some("r"));
        assert_eq!(
            (reply.name.as_str(), reply.text.as_str()),
            ("bob", "root text")
        );
        assert!(reply.color.is_some());

        // A reply to a reply shows its own parent.
        let b = c.messages[2].reply.as_ref().unwrap();
        assert_eq!((b.name.as_str(), b.text.as_str()), ("amy", "first"));

        assert_eq!(c.thread_replies("r").count(), 2);
        assert_eq!(c.thread_of(&c.messages[2]).unwrap().root_id, "r");
    }

    #[test]
    fn replies_to_unknown_messages_use_the_tags() {
        let mut c = crate::Channel::new("c");
        c.apply(&line(
            "a",
            "amy",
            &reply_tags("gone", "bob", "gone", "old\\stext"),
            "@bob hi",
        ));
        let reply = c.messages[0].reply.as_ref().unwrap();
        assert_eq!(reply.thread, None);
        assert_eq!(
            (reply.name.as_str(), reply.text.as_str()),
            ("bob", "old text")
        );
        assert_eq!(reply.color, None);
        assert!(c.threads.is_empty());
    }

    #[test]
    fn threads_go_when_their_last_reply_scrolls_out() {
        let mut c = crate::Channel::with_limit("c", 3);
        c.apply(&line("r", "bob", "", "root"));
        c.apply(&line(
            "a",
            "amy",
            &reply_tags("r", "bob", "r", "root"),
            "@bob hi",
        ));
        c.apply(&line("x", "x", "", "one"));
        c.apply(&line("y", "y", "", "two"));
        // The root scrolled out; the thread keeps it.
        assert_eq!(c.threads["r"].root.text, "root".into());
        c.apply(&line("z", "z", "", "three"));
        assert!(c.threads.is_empty());
    }
}
