// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;
use crate::trigger::Trigger;

/// 2026-12-14T00:00:00Z, on the hour.
const T: i64 = 1_797_206_400;
const HOUR: i64 = 3600;

fn hourly() -> Schedule {
    Trigger::Cron {
        expr: "0 * * * *".into(),
        zone: "UTC".into(),
    }
    .schedule()
    .unwrap()
}

fn nothing(checked_until: i64) -> Plan {
    Plan {
        run: None,
        missed: None,
        checked_until,
    }
}

#[test]
fn nothing_due_runs_nothing_and_moves_on() {
    let p = plan(&hourly(), MissedRuns::Latest, T + 60, T + 1800);
    assert_eq!(p, nothing(T + 1800));
}

#[test]
fn an_on_time_fire_runs_as_scheduled() {
    let p = plan(&hourly(), MissedRuns::Latest, T - 60, T + 30);
    assert_eq!(
        p,
        Plan {
            run: Some((T, Cause::Schedule)),
            missed: None,
            checked_until: T + 30,
        }
    );
    // Exactly at the fire.
    let p = plan(&hourly(), MissedRuns::Latest, T - 60, T);
    assert_eq!(p.run, Some((T, Cause::Schedule)));
    // The last second of the grace still counts as on time.
    let p = plan(&hourly(), MissedRuns::Latest, T - 60, T + GRACE_SECS);
    assert_eq!(p.run, Some((T, Cause::Schedule)));
}

#[test]
fn an_on_time_fire_runs_whatever_the_missed_policy() {
    let p = plan(&hourly(), MissedRuns::None, T - 60, T + 30);
    assert_eq!(p.run, Some((T, Cause::Schedule)));
    assert_eq!(p.missed, None);
}

#[test]
fn a_fire_past_the_grace_runs_as_a_catch_up() {
    let p = plan(&hourly(), MissedRuns::Latest, T - 60, T + GRACE_SECS + 1);
    assert_eq!(
        p,
        Plan {
            run: Some((T, Cause::CatchUp)),
            missed: None,
            checked_until: T + GRACE_SECS + 1,
        }
    );
}

#[test]
fn the_newest_missed_fire_runs_and_the_older_are_one_missed_row() {
    // Asleep from before T to 03:10: T, 01:00, 02:00 and 03:00 passed.
    let now = T + 3 * HOUR + 600;
    let p = plan(&hourly(), MissedRuns::Latest, T - 60, now);
    assert_eq!(
        p,
        Plan {
            run: Some((T + 3 * HOUR, Cause::CatchUp)),
            missed: Some(Missed {
                newest: T + 2 * HOUR,
                count: 3,
            }),
            checked_until: now,
        }
    );
}

#[test]
fn an_on_time_fire_after_missed_ones_runs_as_scheduled() {
    let now = T + 2 * HOUR + 10;
    let p = plan(&hourly(), MissedRuns::Latest, T - 60, now);
    assert_eq!(p.run, Some((T + 2 * HOUR, Cause::Schedule)));
    assert_eq!(
        p.missed,
        Some(Missed {
            newest: T + HOUR,
            count: 2,
        })
    );
}

#[test]
fn with_no_missed_runs_every_late_fire_is_skipped() {
    let now = T + 3 * HOUR + 600;
    let p = plan(&hourly(), MissedRuns::None, T - 60, now);
    assert_eq!(
        p,
        Plan {
            run: None,
            missed: Some(Missed {
                newest: T + 3 * HOUR,
                count: 4,
            }),
            checked_until: now,
        }
    );
    // One late fire alone is skipped too.
    let p = plan(&hourly(), MissedRuns::None, T - 60, T + 600);
    assert_eq!(p.run, None);
    assert_eq!(
        p.missed,
        Some(Missed {
            newest: T,
            count: 1,
        })
    );
}

#[test]
fn a_clock_set_back_gives_nothing_and_keeps_how_far_it_looked() {
    let checked = T + 5000;
    assert_eq!(
        plan(&hourly(), MissedRuns::Latest, checked, T + 100),
        nothing(checked)
    );
    // Back to the very second it looked up to.
    assert_eq!(
        plan(&hourly(), MissedRuns::Latest, checked, checked),
        nothing(checked)
    );
    // Back past a fire it already looked at (T + 3600) does not fire it.
    assert_eq!(
        plan(&hourly(), MissedRuns::Latest, checked, T + HOUR),
        nothing(checked)
    );
}

#[test]
fn a_fire_already_looked_at_is_not_taken_again() {
    // Looked up to the fire itself: the fire is not after it.
    let p = plan(&hourly(), MissedRuns::Latest, T, T + 30);
    assert_eq!(p, nothing(T + 30));
}

#[test]
fn fires_older_than_the_lookback_are_not_counted() {
    // Looked at last 30 days ago; only the week before now counts. Its
    // hourly fires after now - LOOKBACK_SECS: 168, the newest at T.
    let now = T + 30;
    let p = plan(&hourly(), MissedRuns::Latest, T - 30 * 24 * HOUR, now);
    assert_eq!(p.run, Some((T, Cause::Schedule)));
    assert_eq!(
        p.missed,
        Some(Missed {
            newest: T - HOUR,
            count: (LOOKBACK_SECS / HOUR) as u64 - 1,
        })
    );
    let p = plan(&hourly(), MissedRuns::None, T - 30 * 24 * HOUR, now);
    assert_eq!(p.run, Some((T, Cause::Schedule)));
    assert_eq!(p.missed.map(|m| m.count), Some(167));
}

#[test]
fn a_monthly_fire_older_than_the_lookback_is_not_run() {
    let monthly = Trigger::Cron {
        expr: "0 0 1 * *".into(),
        zone: "UTC".into(),
    }
    .schedule()
    .unwrap();
    // Monthly on the 1st; looked at last on 2026-10-31, now 2026-12-14:
    // 2026-11-01 and 2026-12-01 passed, but only the fire on the 1st of
    // December (13 days ago) is past the lookback of a week, so nothing
    // is in it at all.
    let p = plan(&monthly, MissedRuns::Latest, T - 44 * 24 * HOUR, T);
    assert_eq!(p, nothing(T));
}

fn interval(every: u64, from: i64) -> Schedule {
    Trigger::Interval {
        every_secs: every,
        from,
    }
    .schedule()
    .unwrap()
}

#[test]
fn an_interval_fires_at_fixed_times_from_its_start() {
    let every = interval(600, T);
    // Fires at T, T + 600, T + 1200; the newest is 50 s late.
    let p = plan(&every, MissedRuns::Latest, T - 1, T + 1250);
    assert_eq!(p.run, Some((T + 1200, Cause::Schedule)));
    assert_eq!(
        p.missed,
        Some(Missed {
            newest: T + 600,
            count: 2,
        })
    );
    // Before its start nothing fires.
    assert_eq!(
        plan(&every, MissedRuns::Latest, T - 1000, T - 10),
        nothing(T - 10)
    );
    // Its first fire is its start.
    assert_eq!(
        plan(&every, MissedRuns::Latest, T - 1000, T + 5).run,
        Some((T, Cause::Schedule))
    );
    // A look between two fires gives nothing.
    assert_eq!(
        plan(&every, MissedRuns::Latest, T + 1250, T + 1700),
        nothing(T + 1700)
    );
}

#[test]
fn a_one_time_trigger_fires_once() {
    let once = Trigger::Once { at: T }.schedule().unwrap();
    assert_eq!(
        plan(&once, MissedRuns::Latest, T - 100, T - 1),
        nothing(T - 1)
    );
    let p = plan(&once, MissedRuns::Latest, T - 100, T + 10);
    assert_eq!(
        p,
        Plan {
            run: Some((T, Cause::Schedule)),
            missed: None,
            checked_until: T + 10,
        }
    );
    // Looked at once, it is not taken again.
    assert_eq!(
        plan(&once, MissedRuns::Latest, T + 10, T + 1000),
        nothing(T + 1000)
    );
    // Slept through: a catch-up, or skipped with no missed runs.
    let p = plan(&once, MissedRuns::Latest, T - 100, T + 1000);
    assert_eq!(p.run, Some((T, Cause::CatchUp)));
    assert_eq!(p.missed, None);
    let p = plan(&once, MissedRuns::None, T - 100, T + 1000);
    assert_eq!(p.run, None);
    assert_eq!(
        p.missed,
        Some(Missed {
            newest: T,
            count: 1,
        })
    );
}

#[test]
fn a_manual_trigger_never_fires() {
    let manual = Trigger::Manual.schedule().unwrap();
    for policy in [MissedRuns::Latest, MissedRuns::None] {
        assert_eq!(plan(&manual, policy, T - LOOKBACK_SECS, T), nothing(T));
        assert_eq!(
            plan(&manual, policy, T, T + 365 * 24 * HOUR),
            nothing(T + 365 * 24 * HOUR)
        );
    }
}

#[test]
fn causes_read_back_from_their_text() {
    for cause in [Cause::Schedule, Cause::CatchUp, Cause::Manual] {
        assert_eq!(Cause::parse(cause.as_str()), Some(cause));
    }
    assert_eq!(Cause::CatchUp.as_str(), "catch_up");
    assert_eq!(Cause::parse("later"), None);
}
