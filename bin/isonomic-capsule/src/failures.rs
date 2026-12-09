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

/// Count `message` as a failure now: how many identical failures in a row
/// this one makes, the first being 1.
pub fn record(path: &Path, message: &str, clock: &dyn Clock) -> u32 {
    let now = clock.now_unix();
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines = text.splitn(3, '\n');
    let count: u32 = lines.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    let last: i64 = lines
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(i64::MIN);
    let same = lines.next() == Some(message) && now.saturating_sub(last) < RUN_SECS;
    let count = if same { count.saturating_add(1) } else { 1 };
    if let Err(e) = std::fs::write(path, format!("{count}\n{now}\n{message}")) {
        crate::log(format!(
            "could not count this failure in {}: {e}",
            path.display()
        ));
    }
    count
}

/// A start got past what failed: the count begins again.
pub fn clear(path: &Path) {
    let _ = std::fs::remove_file(path);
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

/// Whether the failure numbered `count` gets a problem report: the first
/// of a run, then ever more rarely, so a run of them is not a pile.
pub fn reported(count: u32) -> bool {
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
        let clock = ManualClock::at(1_000_000);
        assert_eq!(record(&path, "blocked", &clock), 1);
        clock.advance(10);
        assert_eq!(record(&path, "blocked", &clock), 2);
        clock.advance(10);
        assert_eq!(record(&path, "blocked", &clock), 3);
        assert_eq!(record(&path, "something else", &clock), 1);
        assert_eq!(record(&path, "something else", &clock), 2);
        clock.advance(RUN_SECS);
        assert_eq!(record(&path, "something else", &clock), 1, "a new run");
        clear(&path);
        assert_eq!(record(&path, "something else", &clock), 1);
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
}
