// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What starts an automation: a cron schedule in a named time zone, a
//! fixed interval, one time, or only the person ("Run now").

use serde::{Deserialize, Serialize};

use crate::cron::Cron;
use crate::zoned;

/// The shortest interval taken, in seconds. Every run costs model tokens.
pub const MIN_INTERVAL_SECS: u64 = 60;

/// The longest interval taken: a year.
pub const MAX_INTERVAL_SECS: u64 = 366 * 24 * 3600;

/// What starts an automation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trigger {
    /// A five-field cron expression ([`crate::cron`]) read in `zone`, a
    /// name from the time zone database such as `Europe/Paris`.
    Cron { expr: String, zone: String },
    /// Every `every_secs`, counted from `from` (Unix seconds), so the
    /// times stay fixed however long each run takes.
    Interval { every_secs: u64, from: i64 },
    /// Once, at `at` (Unix seconds); the automation turns itself off
    /// after it.
    Once { at: i64 },
    /// Only when the person asks.
    Manual,
}

/// A trigger checked and ready to give fire times.
#[derive(Clone, Debug)]
pub enum Schedule {
    Cron(Cron, jiff::tz::TimeZone),
    Interval { every: i64, from: i64 },
    Once(i64),
    Manual,
}

/// Common presets, as the cron they stand for.
pub mod presets {
    /// At minute 0 of every hour.
    pub fn hourly() -> String {
        "0 * * * *".into()
    }

    /// Every day at `hour:minute`.
    pub fn daily(hour: u8, minute: u8) -> String {
        format!("{minute} {hour} * * *")
    }

    /// Monday to Friday at `hour:minute`.
    pub fn weekdays(hour: u8, minute: u8) -> String {
        format!("{minute} {hour} * * 1-5")
    }

    /// Every week on `weekday` (0 is Sunday) at `hour:minute`.
    pub fn weekly(weekday: u8, hour: u8, minute: u8) -> String {
        format!("{minute} {hour} * * {weekday}")
    }
}

impl Trigger {
    /// Check the trigger: the expression parses and fires at all, the
    /// zone is known, the interval is in range.
    pub fn schedule(&self) -> Result<Schedule, String> {
        match self {
            Trigger::Cron { expr, zone } => {
                let cron = Cron::parse(expr).map_err(|e| e.to_string())?;
                let tz = zoned::zone(zone)
                    .ok_or_else(|| format!("\"{zone}\" is not a known time zone"))?;
                Ok(Schedule::Cron(cron, tz))
            }
            Trigger::Interval { every_secs, from } => {
                if *every_secs < MIN_INTERVAL_SECS || *every_secs > MAX_INTERVAL_SECS {
                    return Err(format!(
                        "an interval runs from {MIN_INTERVAL_SECS} seconds to a year; \
                         {every_secs} seconds is outside that"
                    ));
                }
                Ok(Schedule::Interval {
                    every: *every_secs as i64,
                    from: *from,
                })
            }
            Trigger::Once { at } => Ok(Schedule::Once(*at)),
            Trigger::Manual => Ok(Schedule::Manual),
        }
    }
}

impl Schedule {
    /// The first fire strictly after `after` (Unix seconds).
    pub fn next_after(&self, after: i64) -> Option<i64> {
        match self {
            Schedule::Cron(cron, tz) => zoned::next_after(cron, tz, after),
            Schedule::Interval { every, from } => {
                if after < *from {
                    return Some(*from);
                }
                let k = (after - from) / every + 1;
                from.checked_add(k.checked_mul(*every)?)
            }
            Schedule::Once(at) => (*at > after).then_some(*at),
            Schedule::Manual => None,
        }
    }

    /// Up to `cap` fires in `(after, until]`, oldest first, and whether
    /// there were more than `cap` (the oldest are the ones left out).
    pub fn fires_between(&self, after: i64, until: i64, cap: usize) -> (Vec<i64>, u64) {
        let mut fires = std::collections::VecDeque::new();
        let mut dropped = 0u64;
        let mut at = after;
        while let Some(next) = self.next_after(at).filter(|n| *n <= until) {
            if fires.len() == cap {
                fires.pop_front();
                dropped += 1;
            }
            fires.push_back(next);
            at = next;
        }
        (fires.into(), dropped)
    }

    /// `unix` as a local time where the schedule has a zone, otherwise in
    /// UTC.
    pub fn local_text(&self, unix: i64) -> String {
        match self {
            Schedule::Cron(_, tz) => zoned::local_text(tz, unix),
            _ => zoned::local_text(&jiff::tz::TimeZone::UTC, unix),
        }
    }
}
