// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Starts that stop on the same failure, counted in a small file in the
//! run folder. After the first few, each such start waits longer before it
//! exits, so the login item, which starts the engine again whenever it
//! exits with an error, does not retry every few seconds for ever.

use std::path::Path;
use std::time::Duration;

use capsule_core::Clock;

/// A failure this long after the last identical one starts a new count.
pub const RUN_SECS: i64 = 60 * 60;
/// Starts that exit at once before the waits begin.
pub const FREE: u32 = 3;
/// The first wait, doubled for each identical failure after it.
pub const FIRST_WAIT: Duration = Duration::from_secs(30);
/// The longest wait.
pub const MOST_WAIT: Duration = Duration::from_secs(10 * 60);

/// Most problem reports written for one failure, however long it lasts
/// and however many runs it spans, until a start gets past it.
pub const MOST_REPORTS: u32 = 10;

/// What [`record`] counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counted {
    /// How many identical failures in a row this one makes, the first
    /// being 1.
    pub count: u32,
    /// Whether this one gets a problem report: the first of a run, then
    /// ever more rarely, and no more than [`MOST_REPORTS`] in all.
    pub report: bool,
}

/// Count the failure `key` names as happening now. `key` must stay the
/// same each time the same failure happens again: no stamp, no time.
///
/// When `path` cannot be written the count would stay at 1 and no start
/// would ever wait, so the stop is counted in `fallback` too, by its time
/// alone: there every stop counts as the same failure, whatever its key.
pub fn record(path: &Path, fallback: &Path, key: &str, clock: &dyn Clock) -> Counted {
    let now = clock.now_unix();
    match count_in(path, key, now) {
        Ok(counted) => counted,
        Err((_, e)) => {
            crate::log(format!(
                "could not count this failure in {}: {e}",
                path.display()
            ));
            count_in(fallback, "", now).unwrap_or_else(|(counted, e)| {
                crate::log(format!(
                    "could not count this failure in {} either: {e}",
                    fallback.display()
                ));
                counted
            })
        }
    }
}

/// Count `key` as failing at `now` in the file at `path`: what it counted,
/// and whether the file was written.
fn count_in(path: &Path, key: &str, now: i64) -> Result<Counted, (Counted, std::io::Error)> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines = text.splitn(4, '\n');
    let mut number = || lines.next().and_then(|n| n.parse::<i64>().ok());
    let (count, last, reports) = (number(), number(), number());
    let (count, last, reports) = match (count, last, reports, lines.next()) {
        (Some(count), Some(last), Some(reports), Some(was)) if was == key => (
            u32::try_from(count).unwrap_or(0),
            last,
            // A damaged file's negative total is none yet; one too large
            // to read is the most.
            u32::try_from(reports.max(0)).unwrap_or(MOST_REPORTS),
        ),
        _ => (0, i64::MIN, 0),
    };
    let count = if now.saturating_sub(last) < RUN_SECS {
        count.saturating_add(1)
    } else {
        1
    };
    let report = reported(count) && reports < MOST_REPORTS;
    let reports = reports.saturating_add(u32::from(report));
    let counted = Counted { count, report };
    match std::fs::write(path, format!("{count}\n{now}\n{reports}\n{key}")) {
        Ok(()) => Ok(counted),
        Err(e) => Err((counted, e)),
    }
}

/// A start got past what failed: the count begins again, in both files.
pub fn clear(path: &Path, fallback: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(fallback);
}

/// How long a start that failed `count` times in a row waits before it
/// exits.
pub fn backoff(count: u32) -> Duration {
    let Some(doublings) = count.checked_sub(FREE + 1) else {
        return Duration::ZERO;
    };
    FIRST_WAIT
        .checked_mul(1u32.checked_shl(doublings).unwrap_or(u32::MAX))
        .map_or(MOST_WAIT, |wait| wait.min(MOST_WAIT))
}

/// Whether the failure numbered `count` in a run is one to report: the
/// first, then ever more rarely, so a run of them is not a pile.
fn reported(count: u32) -> bool {
    count.is_power_of_two()
}

#[cfg(test)]
mod tests {
    use super::*;
    use capsule_core::ManualClock;

    #[test]
    fn identical_failures_in_a_row_are_counted_and_a_different_or_late_one_starts_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("failures");
        let back = dir.path().join("last-stop");
        let clock = ManualClock::at(1_000_000);
        let count = |key| record(&path, &back, key, &clock).count;
        assert_eq!(count("blocked"), 1);
        clock.advance(10);
        assert_eq!(count("blocked"), 2);
        clock.advance(10);
        assert_eq!(count("blocked"), 3);
        assert_eq!(count("something else"), 1);
        assert_eq!(count("something else"), 2);
        clock.advance(RUN_SECS);
        assert_eq!(count("something else"), 1, "a new run");
        clear(&path, &back);
        assert_eq!(count("something else"), 1);
        // A count written by an earlier build starts again.
        std::fs::write(&path, "5\n1000000\nsomething else").unwrap();
        assert_eq!(count("something else"), 1);
    }

    #[test]
    fn the_first_starts_exit_at_once_and_later_ones_wait_longer_up_to_a_limit() {
        assert_eq!(backoff(1), Duration::ZERO);
        assert_eq!(backoff(FREE), Duration::ZERO);
        assert_eq!(backoff(FREE + 1), FIRST_WAIT);
        assert_eq!(backoff(FREE + 2), FIRST_WAIT * 2);
        assert_eq!(backoff(FREE + 3), FIRST_WAIT * 4);
        assert_eq!(backoff(FREE + 10), MOST_WAIT);
        assert_eq!(backoff(u32::MAX), MOST_WAIT);
        let reports: Vec<u32> = (1..=20).filter(|&n| reported(n)).collect();
        assert_eq!(reports, [1, 2, 4, 8, 16]);
    }

    #[test]
    fn one_failure_gets_at_most_a_few_reports_across_runs_until_a_start_gets_past_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("failures");
        let back = dir.path().join("last-stop");
        let clock = ManualClock::at(1_000_000);
        let mut reported = Vec::new();
        for _ in 0..3_000 {
            let counted = record(&path, &back, "blocked", &clock);
            if counted.report {
                reported.push(counted.count);
            }
            clock.advance(MOST_WAIT.as_secs() as i64);
        }
        assert_eq!(reported, [1, 2, 4, 8, 16, 32, 64, 128, 256, 512]);
        // Weeks of it, each start a new run: still no more.
        for _ in 0..100 {
            clock.advance(RUN_SECS);
            let counted = record(&path, &back, "blocked", &clock);
            assert_eq!(
                counted,
                Counted {
                    count: 1,
                    report: false
                }
            );
        }
        // Another failure is reported again, and so is this one once a
        // start has got past it.
        assert!(record(&path, &back, "something else", &clock).report);
        let again: Vec<bool> = (0..3)
            .map(|_| record(&path, &back, "blocked", &clock).report)
            .collect();
        assert_eq!(again, [true, true, false]);
        clear(&path, &back);
        assert!(record(&path, &back, "blocked", &clock).report);
    }

    #[test]
    fn a_count_that_cannot_be_written_falls_back_on_the_time_of_the_last_stop() {
        let dir = tempfile::tempdir().unwrap();
        // A folder where the count should be: it can never be written.
        let path = dir.path().join("failures");
        std::fs::create_dir(&path).unwrap();
        let back = dir.path().join("last-stop");
        let clock = ManualClock::at(1_000_000);
        let counts: Vec<u32> = ["blocked", "other", "blocked", "blocked", "other"]
            .iter()
            .map(|key| {
                clock.advance(10);
                record(&path, &back, key, &clock).count
            })
            .collect();
        assert_eq!(
            counts,
            [1, 2, 3, 4, 5],
            "every stop counts, whatever its key"
        );
        assert!(backoff(counts[4]) > Duration::ZERO, "the starts wait");
        clock.advance(RUN_SECS);
        assert_eq!(
            record(&path, &back, "blocked", &clock).count,
            1,
            "a new run"
        );
        clear(&path, &back);
        assert!(!back.exists());
    }

    #[test]
    fn a_damaged_counts_negative_report_total_is_none_yet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("failures");
        let back = dir.path().join("last-stop");
        let clock = ManualClock::at(1_000_000);
        std::fs::write(&path, "1\n999990\n-5\nblocked").unwrap();
        let counted = record(&path, &back, "blocked", &clock);
        assert_eq!(
            counted,
            Counted {
                count: 2,
                report: true
            },
            "reported, as the second of a run is"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "2\n1000000\n1\nblocked");
    }
}
