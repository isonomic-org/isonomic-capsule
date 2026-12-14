// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Injectable time. Engine code that stamps time takes a `Clock`, so no test
//! depends on the wall clock.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub trait Clock: Send + Sync {
    /// Seconds since the Unix epoch.
    fn now_unix(&self) -> i64;

    /// Milliseconds since the Unix epoch. A clock that only knows whole
    /// seconds gives the start of the current second.
    fn now_unix_millis(&self) -> i64 {
        self.now_unix().saturating_mul(1000)
    }

    /// Time since a fixed point, for measuring how long something has
    /// stood. It never steps back or jumps when the wall clock is set.
    fn monotonic(&self) -> Duration;
}

/// The real clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    fn now_unix_millis(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    fn monotonic(&self) -> Duration {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed()
    }
}

/// A clock that only moves when a test moves it. It keeps milliseconds;
/// `now_unix` gives the whole seconds.
#[derive(Debug, Default)]
pub struct ManualClock(AtomicI64);

impl ManualClock {
    pub fn at(unix: i64) -> Self {
        Self(AtomicI64::new(unix.saturating_mul(1000)))
    }

    pub fn set(&self, unix: i64) {
        self.0.store(unix.saturating_mul(1000), Ordering::SeqCst);
    }

    pub fn advance(&self, secs: i64) {
        self.0
            .fetch_add(secs.saturating_mul(1000), Ordering::SeqCst);
    }

    /// Move on by `millis` milliseconds.
    pub fn advance_millis(&self, millis: i64) {
        self.0.fetch_add(millis, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_unix(&self) -> i64 {
        self.0.load(Ordering::SeqCst).div_euclid(1000)
    }

    fn now_unix_millis(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }

    /// The same seconds the test set.
    fn monotonic(&self) -> Duration {
        Duration::from_secs(u64::try_from(self.now_unix()).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_moves_only_when_told() {
        let clock = ManualClock::at(1_000);
        assert_eq!(clock.now_unix(), 1_000);
        clock.advance(30);
        assert_eq!(clock.now_unix(), 1_030);
        clock.set(5);
        assert_eq!(clock.now_unix(), 5);
        assert_eq!(clock.monotonic(), Duration::from_secs(5));
    }

    #[test]
    fn manual_clock_keeps_milliseconds() {
        let clock = ManualClock::at(7);
        assert_eq!(clock.now_unix_millis(), 7_000);
        clock.advance_millis(1_250);
        assert_eq!(clock.now_unix(), 8);
        assert_eq!(clock.now_unix_millis(), 8_250);
        assert_eq!(clock.monotonic(), Duration::from_secs(8));
        clock.advance(1);
        assert_eq!(clock.now_unix_millis(), 9_250);
    }

    #[test]
    fn the_monotonic_clock_never_goes_back() {
        let first = SystemClock.monotonic();
        assert!(SystemClock.monotonic() >= first);
    }

    #[test]
    fn system_clock_is_after_2020() {
        assert!(SystemClock.now_unix() > 1_577_836_800);
    }
}
