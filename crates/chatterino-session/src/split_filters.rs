//! Which messages a split shows (`ChannelView::shouldIncludeMessage`):
//! its filters (`FilterSet`), and what the settings hide in every split.
//! UI-free, so both renderers filter the same way.

use std::hash::{DefaultHasher, Hash, Hasher};

use chatterino_core::connection_messages::ConnectionHiding;
use chatterino_core::filters::{FilterRecord, MessageContext, filter_set_passes};
use chatterino_core::platform::Platform;
use chatterino_core::{ChatState, Message};
use chatterino_settings::{Settings, keys};

/// What splits' filters go by.
/// [`MergedChats`](crate::merged::MergedChats) keeps the messages that pass.
#[derive(Clone, Copy)]
pub struct FilterRules<'a> {
    /// The saved filters (Settings > Filters).
    pub records: &'a [FilterRecord],
    /// "Exclude my own messages": ours always pass.
    pub exclude_self: bool,
    /// Our login on Twitch.
    pub me: Option<&'a str>,
}

impl<'a> FilterRules<'a> {
    pub fn new(records: &'a [FilterRecord], settings: &Settings, me: Option<&'a str>) -> Self {
        Self {
            records,
            exclude_self: settings.get(&keys::EXCLUDE_USER_MESSAGES_FROM_FILTER),
            me,
        }
    }

    /// Whether `m` passes a split's filters `filters` (filter record ids).
    /// `live`: its channel is live (the `channel.live` filter variable).
    pub fn passes(&self, filters: &[String], live: bool, m: &Message, state: &ChatState) -> bool {
        let own = self
            .me_on(Platform::of(&m.channel), state)
            .is_some_and(|me| {
                let login = m.sender.login.as_deref();
                login.is_some_and(|login| login.eq_ignore_ascii_case(me))
            });
        if self.exclude_self && own {
            return true;
        }
        filter_set_passes(
            self.records,
            filters,
            &MessageContext {
                message: m,
                channel_live: live,
                watching: None,
                own,
            },
        )
    }

    /// Our login on that site.
    fn me_on<'b>(&self, platform: Platform, state: &'b ChatState) -> Option<&'b str>
    where
        'a: 'b,
    {
        match platform {
            Platform::Twitch => self.me,
            site => state.site_login(site),
        }
    }

    /// A number that changes whenever other messages may pass `filters`
    /// than before.
    pub fn generation(&self, filters: &[String], state: &ChatState) -> u64 {
        let mut h = DefaultHasher::new();
        let mut asks_who = self.exclude_self;
        for id in filters {
            let mut records = self.records.iter();
            let record = records.find(|r| r.id.eq_ignore_ascii_case(id));
            asks_who |= record.is_some_and(|r| r.filter_text.contains("author.self"));
            record.map(|r| (&r.id, &r.filter_text)).hash(&mut h);
        }
        if asks_who {
            Platform::ALL.map(|p| self.me_on(p, state)).hash(&mut h);
        }
        h.finish()
    }
}

/// What the settings hide in every split, borrowed for one sync.
#[derive(Clone, Copy)]
pub struct HiddenEverywhere {
    /// `hideSimilar`: skip messages marked similar.
    pub similar: bool,
    /// "Hide connection messages".
    pub connection: ConnectionHiding,
}

impl HiddenEverywhere {
    pub fn new(settings: &Settings, connection: ConnectionHiding) -> Self {
        Self {
            similar: settings.get(&keys::HIDE_SIMILAR),
            connection,
        }
    }

    /// Whether anything is hidden at all.
    pub fn active(&self) -> bool {
        self.similar || self.connection.active()
    }

    pub fn includes(&self, m: &Message) -> bool {
        !(self.similar && m.similar) && !self.connection.hides(m)
    }

    /// A number that changes whenever [`Self::includes`] may answer
    /// differently, for `MessageIndex::sync`.
    pub fn generation(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.similar.hash(&mut h);
        self.connection.generation_key().hash(&mut h);
        h.finish()
    }
}
