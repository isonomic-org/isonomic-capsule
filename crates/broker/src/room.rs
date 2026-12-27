// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A bundled service whose breaker tripped while the Capsule's disk was
//! full is started again once there is room, as `system.retry` would
//! start it. A full disk is a cause that goes away on its own when the
//! person frees space, so nobody should have to press Retry after it.
//! Any other failure still waits for `system.retry`.

use std::path::PathBuf;
use std::sync::Arc;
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

/// The volume the Capsule keeps its data on, and how it is read.
#[derive(Clone)]
pub struct Room {
    dir: PathBuf,
    disk: Arc<dyn DiskSpace>,
    every: Duration,
}

impl Room {
    /// The volume holding `dir`, read every [`EVERY`].
    pub fn new(dir: impl Into<PathBuf>, disk: Arc<dyn DiskSpace>) -> Self {
        Self {
            dir: dir.into(),
            disk,
            every: EVERY,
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

    /// What is free now, if that is too little: the service waits for
    /// room. A disk that cannot be read is not too full, so the failure is
    /// left for `system.retry`, as any other.
    pub(crate) fn full(&self) -> Option<u64> {
        self.disk.available(&self.dir).filter(|&n| n < ROOM_AT)
    }

    /// Whether there is room again, for a service that stopped when
    /// `then` was free: at least [`ROOM_AT`], and [`FREED`] more than then.
    pub(crate) fn has_room(&self, then: u64) -> bool {
        let needed = ROOM_AT.max(then.saturating_add(FREED));
        self.disk.available(&self.dir).is_some_and(|n| n >= needed)
    }
}
