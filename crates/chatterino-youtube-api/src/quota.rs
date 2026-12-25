//! What calls cost, and what is left of the day's budget.
//!
//! Google gives a project 10,000 units a day and doesn't tell an app how
//! many are left, so Rusterino counts the calls it makes. The count is off
//! when something else uses the same project; when Google says the quota is
//! gone, that wins ([`Quota::refused`]).
//!
//! Costs: <https://developers.google.com/youtube/data/determine_quota_cost>.

use chrono::{DateTime, Datelike as _, Days, NaiveDate, TimeDelta, TimeZone as _, Utc, Weekday};
use serde::{Deserialize, Serialize};

/// The units a new project gets a day.
pub const DEFAULT_DAILY_LIMIT: u32 = 10_000;

/// A kind of API call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Call {
    /// `channels.list`: who is signed in.
    Channel,
    /// `videos.list`: a stream's live chat ID.
    Video,
    /// `liveChatMessages.list`
    ListMessages,
    /// `liveChatMessages.insert`
    Send,
    /// `liveChatMessages.delete`
    Delete,
    /// `liveChatBans.insert`: a timeout or a ban.
    Ban,
    /// `liveChatBans.delete`
    Unban,
}

impl Call {
    /// The call's price in units.
    pub fn cost(self) -> u32 {
        match self {
            Call::Channel | Call::Video => 1,
            Call::ListMessages => 5,
            Call::Send | Call::Delete => 20,
            Call::Ban | Call::Unban => 200,
        }
    }
}

/// The day's count. Google's day starts at midnight in California.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quota {
    /// The Pacific date `used` is for.
    #[serde(default)]
    day: Option<NaiveDate>,
    #[serde(default)]
    used: u32,
    /// The most that can be left, since Google refused a call that costs
    /// more. It doesn't say how much there is, and a message may still fit
    /// when a ban doesn't.
    #[serde(default)]
    at_most: Option<u32>,
}

/// So long after midnight Google's refusals may still be about the day
/// before: its clock isn't this computer's.
const NEW_DAY: TimeDelta = TimeDelta::minutes(15);

impl Quota {
    /// Counts a call that was made at `now`.
    pub fn spend(&mut self, now: DateTime<Utc>, call: Call) {
        self.roll(now);
        self.used = self.used.saturating_add(call.cost());
        self.at_most = self.at_most.map(|units| units.saturating_sub(call.cost()));
    }

    /// Google refused a call, made at `now`, because the quota is used up.
    pub fn refused(&mut self, now: DateTime<Utc>, call: Call) {
        let today = pacific_date(now);
        if self.day.is_some_and(|day| day > today) || now - midnight_pacific(today) < NEW_DAY {
            return;
        }
        self.roll(now);
        let left = call.cost() - 1;
        self.at_most = Some(self.at_most.map_or(left, |units| units.min(left)));
    }

    /// Google took a call that was made at `now`.
    pub fn took(&mut self, now: DateTime<Utc>, call: Call) {
        // There was more left than it seemed (a raised limit, say).
        self.at_most = self.at_most.filter(|units| *units >= call.cost());
        self.spend(now, call);
    }

    /// Whether Google said that the quota is used up, or nearly so, and it
    /// hasn't started over since.
    pub fn is_refused(&self, now: DateTime<Utc>) -> bool {
        self.at_most.is_some() && self.day == Some(pacific_date(now))
    }

    /// The units used today.
    pub fn used(&self, now: DateTime<Utc>) -> u32 {
        if self.day == Some(pacific_date(now)) {
            self.used
        } else {
            0
        }
    }

    /// The units left today, of `limit`.
    pub fn left(&self, now: DateTime<Utc>, limit: u32) -> u32 {
        let left = limit.saturating_sub(self.used(now));
        match self.at_most {
            Some(units) if self.is_refused(now) => left.min(units),
            _ => left,
        }
    }

    /// How many more times `call` fits in today's quota. That's an estimate:
    /// warn at 0, but let the user try.
    pub fn calls_left(&self, now: DateTime<Utc>, limit: u32, call: Call) -> u32 {
        self.left(now, limit) / call.cost()
    }

    /// Drops the count for a day after the one of `now`: this computer's
    /// clock was ahead when it was made, and nothing of today would count
    /// until that day comes.
    pub fn drop_future(&mut self, now: DateTime<Utc>) {
        if self.day.is_some_and(|day| day > pacific_date(now)) {
            *self = Self::default();
        }
    }

    /// This count and `theirs`, that of another running copy of the app with
    /// the same project. Both went on from `before`.
    pub fn merged(&self, before: &Self, theirs: &Self, now: DateTime<Utc>) -> Self {
        let (mut mine, mut theirs) = (self.clone(), theirs.clone());
        mine.drop_future(now);
        theirs.drop_future(now);
        if mine.day != theirs.day {
            return if mine.day > theirs.day { mine } else { theirs };
        }
        // What was counted before is of another day.
        let start = Self::default();
        let before = if before.day == mine.day {
            before
        } else {
            &start
        };
        let added = mine.used.saturating_sub(before.used);
        Self {
            day: mine.day,
            used: theirs.used.saturating_add(added),
            at_most: if mine.at_most == before.at_most {
                theirs.at_most
            } else if theirs.at_most == before.at_most {
                mine.at_most
            } else {
                // The least that either was told.
                [mine.at_most, theirs.at_most].into_iter().flatten().min()
            },
        }
    }

    /// Starts over when the day has changed.
    fn roll(&mut self, now: DateTime<Utc>) {
        let today = pacific_date(now);
        if self.day != Some(today) {
            *self = Self {
                day: Some(today),
                ..Self::default()
            };
        }
    }
}

/// When the quota resets next: the coming midnight in California.
pub fn resets_at(now: DateTime<Utc>) -> DateTime<Utc> {
    let tomorrow = pacific_date(now) + Days::new(1);
    midnight_pacific(tomorrow)
}

/// The date in California.
fn pacific_date(now: DateTime<Utc>) -> NaiveDate {
    let offset = if is_pacific_dst(now) { 7 } else { 8 };
    (now - TimeDelta::hours(offset)).date_naive()
}

/// Midnight in California at the start of `date`. The clocks change at 2
/// in the morning, so midnight is still on the old time.
fn midnight_pacific(date: NaiveDate) -> DateTime<Utc> {
    let midnight = Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0).unwrap_or_default());
    let summer = midnight + TimeDelta::hours(7);
    if is_pacific_dst(summer) {
        summer
    } else {
        midnight + TimeDelta::hours(8)
    }
}

/// Whether California is on daylight saving time: from the second Sunday
/// in March, 2:00 PST, to the first Sunday in November, 2:00 PDT.
fn is_pacific_dst(now: DateTime<Utc>) -> bool {
    let year = now.year();
    let at = |month, n, utc_hour| {
        NaiveDate::from_weekday_of_month_opt(year, month, Weekday::Sun, n)
            .and_then(|d| d.and_hms_opt(utc_hour, 0, 0))
            .map(|t| Utc.from_utc_datetime(&t))
    };
    match (at(3, 2, 10), at(11, 1, 9)) {
        (Some(start), Some(end)) => start <= now && now < end,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn a_new_project_can_ban_fifty_times_a_day() {
        let now = utc("2026-12-22T03:00:00Z");
        let mut quota = Quota::default();
        assert_eq!(quota.calls_left(now, DEFAULT_DAILY_LIMIT, Call::Ban), 50);
        quota.spend(now, Call::Ban);
        assert_eq!(quota.calls_left(now, DEFAULT_DAILY_LIMIT, Call::Ban), 49);
        quota.spend(now, Call::Video);
        // Not enough for a whole one any more.
        assert_eq!(quota.calls_left(now, DEFAULT_DAILY_LIMIT, Call::Ban), 48);
        assert_eq!(quota.used(now), 201);
    }

    #[test]
    fn resets_at_midnight_in_california() {
        let mut quota = Quota::default();
        let evening = utc("2026-12-22T07:59:59Z");
        quota.spend(evening, Call::Ban);
        quota.refused(evening, Call::Video);
        assert_eq!(quota.left(evening, DEFAULT_DAILY_LIMIT), 0);
        assert_eq!(resets_at(evening), utc("2026-12-22T08:00:00Z"));
        let next = utc("2026-12-22T08:00:00Z");
        assert_eq!(quota.left(next, DEFAULT_DAILY_LIMIT), DEFAULT_DAILY_LIMIT);
        assert!(!quota.is_refused(next));
        quota.spend(next, Call::Send);
        assert_eq!(quota.used(next), 20);
        assert_eq!(resets_at(next), utc("2026-12-23T08:00:00Z"));
    }

    #[test]
    fn a_refused_ban_leaves_room_for_messages() {
        let now = utc("2026-12-22T03:00:00Z");
        let left = |quota: &Quota, call| quota.calls_left(now, DEFAULT_DAILY_LIMIT, call);
        let mut quota = Quota::default();
        quota.refused(now, Call::Ban);
        assert_eq!((left(&quota, Call::Ban), left(&quota, Call::Send)), (0, 9));
        // A message that works says nothing about bans.
        quota.took(now, Call::Send);
        assert_eq!((left(&quota, Call::Ban), left(&quota, Call::Send)), (0, 8));
        quota.refused(now, Call::Send);
        assert_eq!(left(&quota, Call::Send), 0);
        assert!(quota.is_refused(now));
        quota.took(now, Call::Ban);
        assert_eq!(left(&quota, Call::Ban), 48);
        assert!(!quota.is_refused(now));
    }

    #[test]
    fn a_refusal_around_midnight_is_not_about_the_new_day() {
        let midnight = utc("2026-12-22T08:00:00Z");
        let mut quota = Quota::default();
        // Google's day isn't over yet.
        quota.refused(midnight + TimeDelta::minutes(3), Call::Send);
        assert!(!quota.is_refused(midnight + TimeDelta::minutes(3)));
        // An answer to a call from before midnight, after one from today.
        quota.took(midnight, Call::Send);
        quota.refused(midnight - TimeDelta::seconds(1), Call::Send);
        assert_eq!(quota.used(midnight), 20);
        assert!(!quota.is_refused(midnight));
        quota.refused(midnight + TimeDelta::hours(1), Call::Send);
        assert!(quota.is_refused(midnight + TimeDelta::hours(1)));
    }

    #[test]
    fn follows_daylight_saving_time() {
        // Summer: UTC-7.
        assert_eq!(
            resets_at(utc("2026-07-01T06:59:00Z")),
            utc("2026-07-01T07:00:00Z")
        );
        // 2026-03-08 and 2026-11-01 are the change days.
        assert_eq!(
            resets_at(utc("2026-03-08T07:00:00Z")),
            utc("2026-03-08T08:00:00Z")
        );
        assert_eq!(
            resets_at(utc("2026-03-08T09:00:00Z")),
            utc("2026-03-09T07:00:00Z")
        );
        assert_eq!(
            resets_at(utc("2026-10-31T20:00:00Z")),
            utc("2026-11-01T07:00:00Z")
        );
        assert_eq!(
            resets_at(utc("2026-11-01T08:00:00Z")),
            utc("2026-11-02T08:00:00Z")
        );
    }

    #[test]
    fn a_reset_is_always_ahead_and_starts_a_new_day() {
        let mut now = utc("2026-01-01T00:30:00Z");
        while now < utc("2028-01-02T00:00:00Z") {
            let reset = resets_at(now);
            assert!(reset > now && reset - now <= TimeDelta::hours(25), "{now}");
            assert_eq!(
                pacific_date(reset),
                pacific_date(now) + Days::new(1),
                "{now}"
            );
            let before = reset - TimeDelta::seconds(1);
            assert_eq!(pacific_date(before), pacific_date(now), "{now}");
            now += TimeDelta::hours(1);
        }
    }

    #[test]
    fn two_running_copies_add_up() {
        let now = utc("2026-12-22T03:00:00Z");
        let count = |start: &Quota, calls: &[Call]| {
            let mut quota = start.clone();
            calls.iter().for_each(|call| quota.spend(now, *call));
            quota
        };
        let before = count(&Quota::default(), &[Call::Send]);
        let mine = count(&before, &[Call::Ban]);
        let theirs = count(&before, &[Call::Ban, Call::Ban]);
        assert_eq!(mine.merged(&before, &theirs, now).used(now), 620);
        assert_eq!(theirs.merged(&before, &mine, now).used(now), 620);
        assert_eq!(before.merged(&before, &theirs, now), theirs);
        assert_eq!(mine.merged(&before, &before, now), mine);

        // A new day: only what was used on it counts.
        let next = utc("2026-12-22T09:00:00Z");
        let mut mine = before.clone();
        mine.spend(next, Call::Send);
        assert_eq!(mine.merged(&before, &theirs, next), mine);
        assert_eq!(theirs.merged(&before, &mine, next), mine);
        let mut theirs = theirs;
        theirs.spend(next, Call::Ban);
        assert_eq!(mine.merged(&before, &theirs, next).used(next), 220);
    }

    #[test]
    fn a_day_that_has_not_come_counts_for_nothing() {
        let now = utc("2026-12-22T03:00:00Z");
        let mut ahead = Quota::default();
        ahead.spend(now + TimeDelta::days(2), Call::Ban);
        let mut mine = ahead.clone();
        mine.spend(now, Call::Send);
        assert_eq!(mine.merged(&ahead, &ahead, now), mine);
        assert_eq!(ahead.merged(&ahead, &mine, now), mine);
        assert_eq!(ahead.merged(&ahead, &ahead, now), Quota::default());
        // It does once it is that day.
        let then = now + TimeDelta::days(2);
        assert_eq!(mine.merged(&mine, &ahead, then), ahead);
    }

    #[test]
    fn a_refusal_counts_for_both_copies() {
        let now = utc("2026-12-22T03:00:00Z");
        let fresh = Quota::default();
        let refused = |call| {
            let mut quota = Quota::default();
            quota.refused(now, call);
            quota
        };
        let mut spent = Quota::default();
        spent.spend(now, Call::Send);
        let both = spent.merged(&fresh, &refused(Call::Ban), now);
        assert_eq!((both.used(now), both.left(now, 10_000)), (20, 199));
        assert_eq!(refused(Call::Ban).merged(&fresh, &spent, now), both);
        let both = refused(Call::Ban).merged(&fresh, &refused(Call::Send), now);
        assert_eq!(both.left(now, 10_000), 19);

        // One of them got a ban through after all.
        let before = refused(Call::Ban);
        let mut mine = before.clone();
        mine.took(now, Call::Ban);
        assert!(!mine.merged(&before, &before, now).is_refused(now));
    }

    #[test]
    fn survives_a_restart() {
        let now = utc("2026-12-22T03:00:00Z");
        let mut quota = Quota::default();
        quota.spend(now, Call::Ban);
        let json = serde_json::to_string(&quota).unwrap();
        assert_eq!(serde_json::from_str::<Quota>(&json).unwrap(), quota);
        assert_eq!(
            serde_json::from_str::<Quota>("{}").unwrap(),
            Quota::default()
        );
    }
}
