// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! When a cron expression next fires, read in a named time zone.
//!
//! The expression names local times. Where the clocks go forward, a local
//! time that does not exist fires at the first minute that does (02:30 on
//! the night the clocks skip from 02:00 to 03:00 fires at 03:00). Where
//! they go back, a local time that happens twice fires once, the first
//! time. The time zone database is the one built into the engine.

use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{Timestamp, ToSpan};

use crate::cron::Cron;

/// How far ahead a fire time is looked for. An expression with no fire in
/// this many years (the 30th of February) never fires.
const HORIZON_YEARS: i16 = 5;

/// The zone named `name`, from the built-in database.
pub fn zone(name: &str) -> Option<TimeZone> {
    if name.is_empty() || name.len() > 64 {
        return None;
    }
    TimeZone::get(name).ok()
}

fn timestamp(unix: i64) -> Option<Timestamp> {
    Timestamp::from_second(unix).ok()
}

/// The first instant at or after the local time `at`, which may not exist.
/// `None` past the range of dates handled.
fn resolve(tz: &TimeZone, at: DateTime) -> Option<i64> {
    let mut at = at;
    // A gap is a few hours at most (a whole day where a zone once moved
    // across the date line): walk to the first minute that exists.
    for _ in 0..(2 * 24 * 60) {
        let offset = match tz.to_ambiguous_timestamp(at).offset() {
            AmbiguousOffset::Unambiguous { offset } => offset,
            // The first of the two.
            AmbiguousOffset::Fold { before, .. } => before,
            AmbiguousOffset::Gap { .. } => {
                at = at.checked_add(1.minute()).ok()?;
                continue;
            }
        };
        return offset.to_timestamp(at).ok().map(|t| t.as_second());
    }
    None
}

/// The first day on or after `date` that `cron` takes, and the first
/// month that has one; `None` past `until`.
fn next_day(cron: &Cron, mut date: Date, until: i16) -> Option<Date> {
    while date.year() <= until {
        if !cron.month(date.month() as u32) {
            // The first of the next month.
            date = date.first_of_month().checked_add(1.month()).ok()?;
            continue;
        }
        let weekday = date.weekday().to_sunday_zero_offset() as u32;
        if cron.day(date.day() as u32, weekday) {
            return Some(date);
        }
        date = date.tomorrow().ok()?;
    }
    None
}

/// The first fire of `cron` in `tz` strictly after the instant `after`
/// (Unix seconds); `None` if there is none within the horizon.
pub fn next_after(cron: &Cron, tz: &TimeZone, after: i64) -> Option<i64> {
    // The next whole local minute after `after`.
    let start = tz.to_datetime(timestamp(after)?);
    let start = start
        .with()
        .second(0)
        .subsec_nanosecond(0)
        .build()
        .ok()?
        .checked_add(1.minute())
        .ok()?;
    let until = start.year().saturating_add(HORIZON_YEARS);
    let mut date = start.date();
    let mut from = Some((start.hour(), start.minute()));
    loop {
        date = next_day(cron, date, until)?;
        let (first_hour, first_minute) = match from.take() {
            // A later day than the start begins at midnight.
            Some((h, m)) if date == start.date() => (h, m),
            _ => (0, 0),
        };
        for hour in first_hour..24 {
            if !cron.hour(hour as u32) {
                continue;
            }
            let minute_from = if hour == first_hour { first_minute } else { 0 };
            for minute in minute_from..60 {
                if !cron.minute(minute as u32) {
                    continue;
                }
                let local = date.at(hour, minute, 0, 0);
                // A repeated local time already passed, or a skipped one
                // whose first real minute has passed, gives no fire.
                if let Some(at) = resolve(tz, local).filter(|at| *at > after) {
                    return Some(at);
                }
            }
        }
        date = date.tomorrow().ok()?;
    }
}

/// `unix` as a local date and time with its offset in `tz`, such as
/// `2026-12-14T09:00:00-05:00`.
pub fn local_text(tz: &TimeZone, unix: i64) -> String {
    match timestamp(unix) {
        Some(t) => t
            .to_zoned_datetime(tz.clone())
            .strftime("%Y-%m-%dT%H:%M:%S%:z")
            .to_string(),
        None => unix.to_string(),
    }
}

#[cfg(test)]
#[path = "zoned_tests.rs"]
mod tests;
