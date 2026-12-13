// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What one look at the clock decides for one automation: which fire runs
//! now, which are recorded as missed, and how far the schedule has been
//! looked at.
//!
//! Every automation keeps the time it was last looked at up to
//! (`checked_until`). A look takes the fires after it and up to now. The
//! newest of them runs if it is due within [`GRACE_SECS`]; a newer fire
//! always wins over an older one. Fires older than that were missed: the
//! computer was asleep, or the engine was not running. Sleep needs no
//! signal of its own: after a wake the clock has moved on, and the next
//! look finds the fires in between.
//!
//! A clock set back never fires a time again: `checked_until` only moves
//! forward, so the schedule waits until the clock passes it.

use crate::spec::MissedRuns;
use crate::trigger::Schedule;

/// A fire up to this late still counts as on time.
pub const GRACE_SECS: i64 = 120;

/// Fires older than this are not looked at, nor recorded.
pub const LOOKBACK_SECS: i64 = 7 * 24 * 3600;

/// Why a run started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// Its schedule, on time.
    Schedule,
    /// Its schedule, for the newest fire missed while the computer slept
    /// or the engine was not running.
    CatchUp,
    /// The person asked.
    Manual,
}

impl Cause {
    pub fn as_str(self) -> &'static str {
        match self {
            Cause::Schedule => "schedule",
            Cause::CatchUp => "catch_up",
            Cause::Manual => "manual",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "schedule" => Cause::Schedule,
            "catch_up" => Cause::CatchUp,
            "manual" => Cause::Manual,
            _ => return None,
        })
    }
}

/// Missed fires recorded as one skipped row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Missed {
    /// The newest of them.
    pub newest: i64,
    /// How many.
    pub count: u64,
}

/// What a look decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The fire to start now, and why.
    pub run: Option<(i64, Cause)>,
    /// The fires recorded as missed.
    pub missed: Option<Missed>,
    /// How far the schedule has now been looked at.
    pub checked_until: i64,
}

/// Look at `schedule` from `checked_until` to `now`.
pub fn plan(schedule: &Schedule, policy: MissedRuns, checked_until: i64, now: i64) -> Plan {
    let nothing = Plan {
        run: None,
        missed: None,
        checked_until: checked_until.max(now),
    };
    if now <= checked_until {
        return nothing;
    }
    let from = checked_until.max(now.saturating_sub(LOOKBACK_SECS));
    // The two newest are enough: the newest may run, the one before it is
    // the newest of the rest.
    let (fires, dropped) = schedule.fires_between(from, now, 2);
    let Some(&newest) = fires.last() else {
        return nothing;
    };
    let total = fires.len() as u64 + dropped;
    let older = (total > 1).then(|| Missed {
        newest: fires[fires.len() - 2],
        count: total - 1,
    });
    let on_time = now - newest <= GRACE_SECS;
    let (run, missed) = match (on_time, policy) {
        (true, _) => (Some((newest, Cause::Schedule)), older),
        (false, MissedRuns::Latest) => (Some((newest, Cause::CatchUp)), older),
        (false, MissedRuns::None) => (
            None,
            Some(Missed {
                newest,
                count: total,
            }),
        ),
    };
    Plan {
        run,
        missed,
        checked_until: now,
    }
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
