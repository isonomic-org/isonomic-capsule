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

/// Below this much free space, a service that stopped counts as stopped
/// for lack of room: 64 MiB.
pub const FULL_BELOW: u64 = 64 << 20;
/// Free space at which the service is started again: 256 MiB. Above
/// [`FULL_BELOW`], so a disk that fills again at once is not retried in
/// a loop.
pub const ROOM_AT: u64 = 256 << 20;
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

    /// Whether the disk is full now. One that cannot be read is not: the
    /// failure is then left for `system.retry`, as before.
    pub(crate) fn full(&self) -> bool {
        self.disk
            .available(&self.dir)
            .is_some_and(|n| n < FULL_BELOW)
    }

    /// Whether there is room again.
    pub(crate) fn has_room(&self) -> bool {
        self.disk.available(&self.dir).is_some_and(|n| n >= ROOM_AT)
    }
}
