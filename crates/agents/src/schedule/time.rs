// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Calendar arithmetic for schedules: local dates and times at an offset
//! from UTC, with no time zone database. The engine knows the person's
//! zone and its offset as it was read at start (`EngineLocale`).

use harness_core::Millis;

use crate::deps::EngineLocale;

pub const MINUTE_MS: i64 = 60_000;

/// The person's offset from UTC at a moment, in minutes.
pub trait Offset: Send + Sync {
    fn offset_minutes(&self, at: Millis) -> i32;
    /// The zone's name, for describing a time.
    fn zone_name(&self) -> String;
}

impl Offset for EngineLocale {
    fn offset_minutes(&self, _at: Millis) -> i32 {
        self.offset_minutes
    }

    fn zone_name(&self) -> String {
        self.zone.clone()
    }
}

/// A fixed offset (tests, and UTC).
#[derive(Clone, Debug)]
pub struct FixedOffset {
    pub zone: String,
    pub minutes: i32,
}

impl Offset for FixedOffset {
    fn offset_minutes(&self, _at: Millis) -> i32 {
        self.minutes
    }

    fn zone_name(&self) -> String {
        self.zone.clone()
    }
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// (year, month, day) to days since 1970-01-01.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn number(text: &str, what: &str) -> Result<u32, String> {
    text.parse()
        .map_err(|_| format!("\"{text}\" is not a valid {what}"))
}

/// A date and time: `YYYY-MM-DD HH:MM` or `YYYY-MM-DDTHH:MM[:SS]`, in the
/// person's local time at `offset_minutes`, or with its own `Z` or
/// `±HH:MM`.
pub fn parse_local(text: &str, offset_minutes: i32) -> Result<Millis, String> {
    let bad = || {
        format!("\"{text}\" is not a date and time; write it as YYYY-MM-DD HH:MM, in local time")
    };
    let text = text.trim();
    let (date, rest) = text.split_once(['T', ' ']).ok_or_else(bad)?;
    let (clock, offset) = if let Some(clock) = rest.strip_suffix('Z') {
        (clock, 0)
    } else if let Some(i) = rest.rfind(['+', '-']) {
        let (clock, zone) = rest.split_at(i);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let (h, m) = zone[1..].split_once(':').ok_or_else(bad)?;
        let minutes = number(h, "offset")? * 60 + number(m, "offset")?;
        (clock, sign * minutes as i32)
    } else {
        (rest, offset_minutes)
    };
    let date: Vec<&str> = date.split('-').collect();
    let clock: Vec<&str> = clock.split(':').collect();
    if date.len() != 3 || !(2..=3).contains(&clock.len()) {
        return Err(bad());
    }
    let (y, mo, d) = (
        i64::from(number(date[0], "year")?),
        number(date[1], "month")?,
        number(date[2], "day")?,
    );
    let (h, mi) = (number(clock[0], "hour")?, number(clock[1], "minute")?);
    let s = clock.get(2).map_or(Ok(0), |s| number(s, "second"))?;
    let days_in = civil(days_from_civil(y, mo, d));
    if !(1..=12).contains(&mo) || days_in != (y, mo, d) || h > 23 || mi > 59 || s > 59 {
        return Err(format!("{text} is not a real date and time"));
    }
    let local = days_from_civil(y, mo, d) * 86_400 + i64::from(h * 3600 + mi * 60 + s);
    let utc = (local - i64::from(offset) * 60) * 1000;
    u64::try_from(utc).map_err(|_| format!("{text} is too long ago"))
}

/// A time as the person reads it, in their zone.
pub fn describe(at: Millis, zone: &dyn Offset) -> String {
    harness_toolkit::Now::format(at, &zone.zone_name(), zone.offset_minutes(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        for days in [-800_000, -1, 0, 1, 365, 11_016, 20_407, 2_932_896] {
            let (y, m, d) = civil(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
        assert_eq!(civil(0), (1970, 1, 1));
    }

    #[test]
    fn local_times_read_at_the_persons_offset_or_their_own() {
        // 2026-12-04 09:30 in New York is 14:30 UTC.
        let utc = parse_local("2026-12-04T14:30:00Z", 0).unwrap();
        assert_eq!(parse_local("2026-12-04 09:30", -300).unwrap(), utc);
        assert_eq!(parse_local("2026-12-04T09:30-05:00", 120).unwrap(), utc);
        assert_eq!(parse_local("2026-12-04T15:30+01:00", 0).unwrap(), utc);
        assert_eq!(utc, 1_796_394_600_000);
    }

    #[test]
    fn a_time_that_is_not_one_is_refused_in_words() {
        for text in [
            "tomorrow",
            "2026-02-30 10:00",
            "2026-12-04 24:00",
            "2026-13-01 10:00",
        ] {
            let error = parse_local(text, 0).unwrap_err();
            assert!(error.contains(text), "{error}");
        }
    }
}
