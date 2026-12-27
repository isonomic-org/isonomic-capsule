// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A bundled service whose breaker tripped while the Capsule's disk was
//! full is started again once there is room, as `system.retry` would
//! start it. A full disk is a cause that goes away on its own when the
//! person frees space, so nobody should have to press Retry after it.
//! Any other failure still waits for `system.retry`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capsule_core::DiskSpace;

/// Below this much free space, a service whose breaker tripped counts as
/// stopped for lack of room: 512 MiB.
pub const ROOM_AT: u64 = 512 << 20;
/// How much more must be free than when the breaker tripped before the
/// service is started again: 64 MiB. A service that frees its own files as
/// it dies is then not started again on that space alone, and filled again,
/// in a loop.
pub const FREED: u64 = 64 << 20;
/// How often the disk is read while a service waits for room.
pub const EVERY: Duration = Duration::from_secs(5);
/// Most times one service is started again for room in an engine's run,
/// until a `system.retry`: one whose own start fills the disk again is not
/// started again for ever.
pub const MOST_TRIES: u32 = 3;

/// The volume the Capsule keeps its data on, and how it is read.
#[derive(Clone)]
pub struct Room {
    dir: PathBuf,
    disk: Arc<dyn DiskSpace>,
    every: Duration,
    waits: Arc<Mutex<Waits>>,
}

/// The services waiting for room, and how often each was started again.
#[derive(Default)]
struct Waits {
    waiting: HashSet<String>,
    tries: HashMap<String, u32>,
}

impl Room {
    /// The volume holding `dir`, read every [`EVERY`].
    pub fn new(dir: impl Into<PathBuf>, disk: Arc<dyn DiskSpace>) -> Self {
        Self {
            dir: dir.into(),
            disk,
            every: EVERY,
            waits: Arc::default(),
        }
    }

    /// Read the disk this often instead, for tests.
    pub fn every(mut self, every: Duration) -> Self {
        self.every = every;
        self
    }

    pub(crate) fn interval(&self) -> Duration {
        self.every
    }

    /// Begin a wait for `name`, which just went degraded: what is free
    /// now, if that is too little, no wait for it is under way and it has
    /// tries left. A disk that cannot be read is not too full, so the
    /// failure is left for `system.retry`, as any other.
    pub(crate) fn begin(&self, name: &str) -> Option<u64> {
        let free = self.disk.available(&self.dir).filter(|&n| n < ROOM_AT)?;
        let mut waits = self.waits();
        let tries = waits.tries.get(name).copied().unwrap_or(0);
        (tries < MOST_TRIES && waits.waiting.insert(name.to_string())).then_some(free)
    }

    /// The wait for `name` is over; `tried` when it was started again.
    pub(crate) fn end(&self, name: &str, tried: bool) {
        let mut waits = self.waits();
        waits.waiting.remove(name);
        if tried {
            *waits.tries.entry(name.to_string()).or_default() += 1;
        }
    }

    /// The person asked for `name` to be started again: its tries begin
    /// anew.
    pub(crate) fn reset(&self, name: &str) {
        self.waits().tries.remove(name);
    }

    /// Whether `name` is waiting for room now.
    pub fn is_waiting(&self, name: &str) -> bool {
        self.waits().waiting.contains(name)
    }

    fn waits(&self) -> std::sync::MutexGuard<'_, Waits> {
        self.waits.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether there is room again, for a service that stopped when
    /// `then` was free: at least [`ROOM_AT`], and [`FREED`] more than then.
    pub(crate) fn has_room(&self, then: u64) -> bool {
        let needed = ROOM_AT.max(then.saturating_add(FREED));
        self.disk.available(&self.dir).is_some_and(|n| n >= needed)
    }
}

#[cfg(test)]
mod tests {
    use capsule_core::FixedDisk;

    use super::*;

    fn room(free: u64) -> Room {
        Room::new("/", Arc::new(FixedDisk(free)))
    }

    #[test]
    fn a_wait_begins_only_on_a_full_disk_and_once_at_a_time() {
        assert_eq!(room(ROOM_AT).begin("cache"), None, "room enough");
        let full = room(10);
        assert_eq!(full.begin("cache"), Some(10));
        assert_eq!(full.begin("cache"), None, "one is under way");
        assert_eq!(full.begin("vector"), Some(10), "each service waits apart");
        full.end("cache", false);
        assert_eq!(full.begin("cache"), Some(10));
    }

    #[test]
    fn a_service_is_started_again_for_room_a_few_times_until_a_retry() {
        let full = room(10);
        for _ in 0..MOST_TRIES {
            assert!(full.begin("cache").is_some());
            full.end("cache", true);
        }
        assert_eq!(full.begin("cache"), None, "no tries left");
        full.reset("cache");
        assert!(full.begin("cache").is_some(), "a retry gives them back");
    }

    #[test]
    fn room_is_more_than_was_free_at_the_trip() {
        assert!(!room(ROOM_AT - 1).has_room(0));
        assert!(room(ROOM_AT).has_room(0));
        assert!(!room(ROOM_AT).has_room(ROOM_AT - 1));
        assert!(room(ROOM_AT - 1 + FREED).has_room(ROOM_AT - 1));
    }
}
