//! Which messages a split shows (`ChannelView::shouldIncludeMessage`):
//! its filters (`FilterSet`) and the "hide similar messages" setting.
//! UI-free, so both renderers filter the same way.

use chatterino_core::Message;
use chatterino_core::connection_messages::ConnectionHiding;
use chatterino_core::filters::{FilterRecord, MessageContext, filter_set_passes};

/// Whether `m` passes a split's filters `filters` (filter record ids).
/// With `exclude_self` ("Exclude my own messages"), our own messages always
/// pass.
pub fn passes(
    records: &[FilterRecord],
    filters: &[String],
    exclude_self: bool,
    me: Option<&str>,
    live: bool,
    m: &Message,
) -> bool {
    if exclude_self
        && me.is_some_and(|me| {
            m.sender
                .login
                .as_deref()
                .is_some_and(|l| l.eq_ignore_ascii_case(me))
        })
    {
        return true;
    }
    filter_set_passes(
        records,
        filters,
        &MessageContext {
            message: m,
            channel_live: live,
            watching: None,
        },
    )
}

/// What one split filters with, borrowed for one sync.
pub struct SplitFilter<'a> {
    pub records: &'a [FilterRecord],
    pub filters: &'a [String],
    pub exclude_self: bool,
    pub me: Option<&'a str>,
    /// The channel is live (the `live` filter variable).
    pub live: bool,
    /// `hideSimilar`: skip messages marked similar.
    pub hide_similar: bool,
    /// Changes whenever the answers may: the settings generation.
    pub settings_generation: u64,
    /// "Hide connection messages".
    pub connection: ConnectionHiding,
}

impl SplitFilter<'_> {
    /// Whether anything is filtered at all.
    pub fn active(&self) -> bool {
        self.hide_similar || self.connection.active() || !self.filters.is_empty()
    }

    pub fn includes(&self, m: &Message) -> bool {
        !(self.hide_similar && m.similar)
            && !self.connection.hides(m)
            && passes(
                self.records,
                self.filters,
                self.exclude_self,
                self.me,
                self.live,
                m,
            )
    }

    /// A number that changes whenever [`Self::includes`] may answer
    /// differently, for `MessageIndex::sync`.
    pub fn generation(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.filters.hash(&mut h);
        self.settings_generation.hash(&mut h);
        self.me.hash(&mut h);
        self.hide_similar.hash(&mut h);
        self.connection.generation_key().hash(&mut h);
        h.finish()
    }
}
