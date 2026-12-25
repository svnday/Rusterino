//! The activity feed's settings and its right-click menu entries
//! ("Hide alerts from …", "Hide all …"), shared by both renderers.

use chatterino_core::activity::{self, ActivityKind, ActivityOptions};
use chatterino_core::{Channel, Message};
use chatterino_settings::{Settings, keys};

/// What the feed shows, from the settings (Moltorino's `Feed::restore`).
pub fn options(s: &Settings) -> ActivityOptions {
    let disabled = ActivityKind::ALL
        .into_iter()
        .filter(|kind| !s.get(enabled_key(*kind)))
        .collect();
    ActivityOptions {
        disabled,
        min_bits: i64::from(s.get(&keys::ACTIVITY_FEED_MIN_BITS).max(0)),
        hidden_users: activity::parse_names(&s.get(&keys::ACTIVITY_FEED_HIDDEN_USERS)),
        channels: activity::parse_names(&s.get(&keys::ACTIVITY_FEED_CHANNELS)),
    }
}

fn enabled_key(kind: ActivityKind) -> &'static chatterino_settings::Setting<bool> {
    match kind {
        ActivityKind::Sub => &keys::ACTIVITY_FEED_SUBS,
        ActivityKind::GiftSub => &keys::ACTIVITY_FEED_GIFT_SUBS,
        ActivityKind::Cheer => &keys::ACTIVITY_FEED_BITS,
        ActivityKind::Raid => &keys::ACTIVITY_FEED_RAIDS,
        ActivityKind::Redemption => &keys::ACTIVITY_FEED_REDEMPTIONS,
        ActivityKind::Milestone => &keys::ACTIVITY_FEED_WATCH_STREAKS,
    }
}

/// A "Hide …" entry of an alert's menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hide {
    /// Adds the login to the hidden users.
    User(String),
    /// Turns the kind off.
    Kind(ActivityKind),
}

impl Hide {
    /// Saves the change; the feed's next alerts follow it. Cancel in the
    /// settings doesn't undo it.
    pub fn apply(&self, s: &mut Settings) {
        s.change_for_good(|s| match self {
            Self::User(login) => {
                let text = s.get(&keys::ACTIVITY_FEED_HIDDEN_USERS);
                s.set(
                    &keys::ACTIVITY_FEED_HIDDEN_USERS,
                    activity::add_name(&text, login),
                );
            }
            Self::Kind(kind) => s.set(enabled_key(*kind), false),
        });
    }
}

/// `ChannelView::addMessageContextMenuItems` in a feed: the entries for
/// the line numbered `seq`, with their labels. Empty outside the feed.
pub fn menu_entries(channel: &Channel, seq: u64, msg: &Message) -> Vec<(String, Hide)> {
    let Some(alert) = channel.activity_alert(seq) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if !alert.login.is_empty() {
        // The sender's display name when the line is theirs.
        let name = match msg.sender.login.as_deref() {
            Some(login)
                if login.eq_ignore_ascii_case(&alert.login)
                    && !msg.sender.display_name.is_empty() =>
            {
                &*msg.sender.display_name
            }
            _ => &alert.login,
        };
        out.push((
            format!("Hide alerts from {name}"),
            Hide::User(alert.login.clone()),
        ));
    }
    out.push((
        format!("Hide all {}", alert.kind.plural()),
        Hide::Kind(alert.kind),
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_in_the_settings_leaves_what_was_hidden() {
        let mut settings = Settings::in_memory();
        settings.save_snapshot();
        settings.set(&keys::SHOW_JOINS, true);
        Hide::User("someone".to_owned()).apply(&mut settings);
        Hide::Kind(ActivityKind::Raid).apply(&mut settings);
        settings.restore_snapshot();

        assert!(!settings.get(&keys::SHOW_JOINS));
        let options = options(&settings);
        assert!(options.hidden_users.iter().any(|user| user == "someone"));
        assert!(options.disabled.contains(&ActivityKind::Raid));
    }
}
