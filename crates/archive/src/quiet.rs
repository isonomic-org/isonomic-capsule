// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A Capsule no engine is running on.

use std::path::Path;

use capsule_core::CapsulePaths;

use crate::error::At;
use crate::{contents, Error};

/// Holds the engine's own lock, so no engine starts on the Capsule until
/// this is dropped. The files are then still, and one copy of them all
/// belongs together.
#[derive(Debug)]
pub struct Quiet {
    paths: CapsulePaths,
    _lock: Option<std::fs::File>,
    /// The engine runs on the Capsule: its registry is open, so a save
    /// copies it whole first instead of reading the file itself.
    live: bool,
}

impl Quiet {
    pub fn hold(paths: &CapsulePaths) -> Result<Self, Error> {
        paths
            .create_dirs()
            .map_err(std::io::Error::other)
            .at(paths.root())?;
        // The lock `broker::bind` takes.
        let file = paths.engine_socket().with_extension("lock");
        let lock = capsule_core::private::file_options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&file)
            .at(&file)?;
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is open and owned by `lock` for this call.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            return Err(match error.kind() {
                std::io::ErrorKind::WouldBlock => Error::Running,
                _ => Err::<(), _>(error).at(&file).unwrap_err(),
            });
        }
        stopped_cleanly(paths)?;
        Ok(Self {
            paths: paths.clone(),
            _lock: Some(lock),
            live: false,
        })
    }

    /// For the engine that runs on the Capsule and holds its lock: it has
    /// stopped the apps' database and the vector store for a save, and
    /// keeps them stopped until this is dropped. Its registry stays open;
    /// a save copies it whole.
    pub fn paused(paths: &CapsulePaths) -> Result<Self, Error> {
        stopped_cleanly(paths)?;
        Ok(Self {
            paths: paths.clone(),
            _lock: None,
            live: true,
        })
    }

    /// For the engine at its start, holding its lock, before anything
    /// opens the Capsule's data: to put a fetched restore in place. What
    /// is there is set aside whole, so a database that was not stopped
    /// cleanly is no obstacle.
    pub fn starting(paths: &CapsulePaths) -> Self {
        Self {
            paths: paths.clone(),
            _lock: None,
            live: false,
        }
    }

    pub(crate) fn live(&self) -> bool {
        self.live
    }

    pub fn root(&self) -> &Path {
        self.paths.root()
    }

    pub(crate) fn paths(&self) -> &CapsulePaths {
        &self.paths
    }
}

/// The database removes its pid file on a clean stop.
fn stopped_cleanly(paths: &CapsulePaths) -> Result<(), Error> {
    let database = paths.root().join(contents::DATABASE);
    if database.join("postmaster.pid").exists() {
        return Err(Error::DatabaseNotStopped);
    }
    Ok(())
}
