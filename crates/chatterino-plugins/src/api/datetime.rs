//! `c2.DateTime`, ported from `api/DateTime.cpp`: a `QDateTime` with the
//! Qt behavior plugins can see.

use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use mlua::{Lua, Table, UserData, UserDataMethods, UserDataRef, Value};

/// `Qt::TimeSpec`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spec {
    Local,
    Utc,
    /// `Qt::OffsetFromUTC`, in seconds east of UTC.
    Offset(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LuaDateTime {
    /// Milliseconds since the epoch; `None` is an invalid `QDateTime`
    /// (a string that didn't parse).
    ms: Option<i64>,
    spec: Spec,
}

impl LuaDateTime {
    const INVALID: Self = Self {
        ms: None,
        spec: Spec::Local,
    };

    fn now(spec: Spec) -> Self {
        Self {
            ms: Some(Utc::now().timestamp_millis()),
            spec,
        }
    }

    /// The date and time as shown in this value's time zone.
    fn naive(self) -> Option<NaiveDateTime> {
        let utc = DateTime::from_timestamp_millis(self.ms?)?.naive_utc();
        let seconds = match self.spec {
            Spec::Local => Local.offset_from_utc_datetime(&utc).local_minus_utc(),
            Spec::Utc => 0,
            Spec::Offset(seconds) => seconds,
        };
        // `None` at the ends of the years chrono knows.
        utc.checked_add_signed(Duration::seconds(i64::from(seconds)))
    }

    /// `toString(Qt::ISODate)` or `Qt::ISODateWithMs`: local times have no
    /// suffix, UTC has `Z` and other offsets `±hh:mm`.
    fn to_iso(self, with_ms: bool) -> String {
        let Some(naive) = self.naive() else {
            return String::new();
        };
        let mut text = naive
            .format(if with_ms {
                "%Y-%m-%dT%H:%M:%S%.3f"
            } else {
                "%Y-%m-%dT%H:%M:%S"
            })
            .to_string();
        match self.spec {
            Spec::Local => {}
            Spec::Utc => text.push('Z'),
            Spec::Offset(seconds) => {
                let sign = if seconds < 0 { '-' } else { '+' };
                let minutes = seconds.unsigned_abs() / 60;
                text.push_str(&format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60));
            }
        }
        text
    }

    /// `QDateTime::fromString(s, Qt::ISODateWithMs)`:
    /// `yyyy-MM-dd[THH:mm[:ss[.zzz]]][Z|±hh[:mm]]`.
    fn from_iso(text: &str) -> Self {
        Self::parse_iso(text.trim()).unwrap_or(Self::INVALID)
    }

    fn parse_iso(text: &str) -> Option<Self> {
        if !text.is_ascii() || text.len() < 10 {
            return None;
        }
        let (date, rest) = text.split_at(10);
        let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
        if rest.is_empty() {
            return Self::from_naive(date.and_time(NaiveTime::MIN), Spec::Local);
        }
        let rest = rest.strip_prefix(['T', ' '])?;
        // The offset starts at `Z` or a sign.
        let (time, spec) = match rest.find(['Z', 'z', '+', '-']) {
            None => (rest, Spec::Local),
            Some(at) => {
                let (time, zone) = rest.split_at(at);
                let spec = if zone.eq_ignore_ascii_case("z") {
                    Spec::Utc
                } else {
                    let sign = if zone.starts_with('-') { -1 } else { 1 };
                    let digits = &zone[1..];
                    let (hours, minutes) = match digits.len() {
                        2 => (digits, "00"),
                        4 => digits.split_at(2),
                        5 if digits.as_bytes()[2] == b':' => (&digits[..2], &digits[3..]),
                        _ => return None,
                    };
                    if !hours
                        .bytes()
                        .chain(minutes.bytes())
                        .all(|b| b.is_ascii_digit())
                    {
                        return None;
                    }
                    let (hours, minutes): (i32, i32) = (hours.parse().ok()?, minutes.parse().ok()?);
                    if minutes > 59 {
                        return None;
                    }
                    // `setOffsetFromUtc(0)` is UTC.
                    match sign * (hours * 3600 + minutes * 60) {
                        0 => Spec::Utc,
                        seconds => Spec::Offset(seconds),
                    }
                };
                (time, spec)
            }
        };
        let (clock, fraction) = match time.split_once(['.', ',']) {
            Some((clock, fraction)) => (clock, Some(fraction)),
            None => (time, None),
        };
        let clock = match clock.len() {
            5 => NaiveTime::parse_from_str(clock, "%H:%M").ok()?,
            8 => NaiveTime::parse_from_str(clock, "%H:%M:%S").ok()?,
            _ => return None,
        };
        let millis = match fraction {
            None => 0,
            Some(digits) => {
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                // Rounded to milliseconds.
                let value: f64 = format!("0.{digits}").parse().ok()?;
                (value * 1000.0).round() as i64
            }
        };
        let naive = date
            .and_time(clock)
            .checked_add_signed(Duration::milliseconds(millis))?;
        Self::from_naive(naive, spec)
    }

    fn from_naive(naive: NaiveDateTime, spec: Spec) -> Option<Self> {
        let ms = match spec {
            Spec::Local => Local
                .from_local_datetime(&naive)
                .earliest()?
                .timestamp_millis(),
            Spec::Utc => naive.and_utc().timestamp_millis(),
            Spec::Offset(seconds) => naive.and_utc().timestamp_millis() - i64::from(seconds) * 1000,
        };
        Some(Self { ms: Some(ms), spec })
    }

    fn with_spec(self, spec: Spec) -> Self {
        Self { ms: self.ms, spec }
    }
}

impl UserData for LuaDateTime {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // __tostring uses the ISO date.
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| {
            Ok(this.to_iso(true))
        });
        // sol adds these for types with comparison operators.
        methods.add_meta_method(mlua::MetaMethod::Eq, |_, this, other: Value| {
            let other = other.as_userdata();
            Ok(other
                .and_then(|other| other.borrow::<LuaDateTime>().ok())
                .is_some_and(|other| other.ms == this.ms))
        });
        methods.add_meta_method(
            mlua::MetaMethod::Lt,
            |_, this, other: UserDataRef<LuaDateTime>| Ok(this.ms < other.ms),
        );
        methods.add_meta_method(
            mlua::MetaMethod::Le,
            |_, this, other: UserDataRef<LuaDateTime>| Ok(this.ms <= other.ms),
        );

        // ISO 8601 conversion.
        methods.add_function("from_iso_string", |_, text: String| {
            Ok(LuaDateTime::from_iso(&text))
        });
        methods.add_method("to_iso_string", |_, this, ()| Ok(this.to_iso(true)));
        methods.add_method("to_iso_string_without_ms", |_, this, ()| {
            Ok(this.to_iso(false))
        });

        // System time constructors.
        methods.add_function("current_local", |_, ()| Ok(LuaDateTime::now(Spec::Local)));
        methods.add_function("current_utc", |_, ()| Ok(LuaDateTime::now(Spec::Utc)));

        // Unix (milli)seconds conversion.
        methods.add_function("from_unix_milliseconds", |_, ts: i64| {
            Ok(LuaDateTime {
                ms: Some(ts),
                spec: Spec::Local,
            })
        });
        methods.add_function("from_unix_seconds", |_, ts: i64| {
            Ok(LuaDateTime {
                ms: Some(ts.saturating_mul(1000)),
                spec: Spec::Local,
            })
        });
        methods.add_method("to_unix_milliseconds", |_, this, ()| {
            Ok(this.ms.unwrap_or(0))
        });
        methods.add_method("to_unix_seconds", |_, this, ()| {
            Ok(this.ms.unwrap_or(0) / 1000)
        });

        // Timezone info.
        methods.add_method("is_local", |_, this, ()| Ok(this.spec == Spec::Local));
        methods.add_method("is_utc", |_, this, ()| Ok(this.spec == Spec::Utc));

        // Timezone conversion.
        methods.add_method("to_local", |_, this, ()| Ok(this.with_spec(Spec::Local)));
        methods.add_method("to_utc", |_, this, ()| Ok(this.with_spec(Spec::Utc)));
    }
}

pub(super) fn install(lua: &Lua, c2: &Table) -> mlua::Result<()> {
    c2.set("DateTime", lua.create_proxy::<LuaDateTime>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(ms: i64) -> LuaDateTime {
        LuaDateTime {
            ms: Some(ms),
            spec: Spec::Utc,
        }
    }

    #[test]
    fn formats_like_qt() {
        let time = utc(1_700_000_000_123);
        assert_eq!(time.to_iso(true), "2023-11-14T22:13:20.123Z");
        assert_eq!(time.to_iso(false), "2023-11-14T22:13:20Z");
        assert_eq!(
            time.with_spec(Spec::Offset(3600 + 1800)).to_iso(true),
            "2023-11-14T23:43:20.123+01:30"
        );
        assert_eq!(
            time.with_spec(Spec::Offset(-8 * 3600)).to_iso(false),
            "2023-11-14T14:13:20-08:00"
        );
        // Local times have no offset.
        let local = time.with_spec(Spec::Local).to_iso(true);
        assert_eq!(local.len(), "2023-11-14T22:13:20.123".len());
        assert_eq!(LuaDateTime::INVALID.to_iso(true), "");
    }

    #[test]
    fn parses_iso_strings() {
        let parsed = LuaDateTime::from_iso("2023-11-14T22:13:20.123Z");
        assert_eq!(parsed, utc(1_700_000_000_123));
        assert_eq!(
            LuaDateTime::from_iso("2023-11-14T22:13:20Z"),
            utc(1_700_000_000_000)
        );
        let offset = LuaDateTime::from_iso("2023-11-14T23:43:20.5+01:30");
        assert_eq!(offset.ms, Some(1_700_000_000_500));
        assert_eq!(offset.spec, Spec::Offset(5400));
        assert_eq!(offset.to_iso(true), "2023-11-14T23:43:20.500+01:30");
        assert_eq!(
            LuaDateTime::from_iso("2023-11-14 22:13+00:00"),
            utc(1_699_999_980_000)
        );
        assert_eq!(
            LuaDateTime::from_iso("2023-11-14T14:13:20-0800").ms,
            Some(1_700_000_000_000)
        );
        // No offset is local time, and round-trips.
        let local = LuaDateTime::from_iso("2023-11-14T22:13:20.123");
        assert_eq!(local.spec, Spec::Local);
        assert_eq!(local.to_iso(true), "2023-11-14T22:13:20.123");
        assert_eq!(
            LuaDateTime::from_iso("2023-11-14").to_iso(false),
            "2023-11-14T00:00:00"
        );
        for bad in [
            "",
            "yesterday",
            "2023-13-01T00:00:00Z",
            "2023-11-14T25:00:00",
            "2023-11-14X10:00",
        ] {
            assert_eq!(LuaDateTime::from_iso(bad), LuaDateTime::INVALID, "{bad}");
        }
    }
}
