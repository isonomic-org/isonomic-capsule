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
    _lock: std::fs::File,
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
        // The database removes this on a clean stop.
        let database = paths.root().join(contents::DATABASE);
        if database.join("postmaster.pid").exists() {
            return Err(Error::DatabaseNotStopped);
        }
        Ok(Self {
            paths: paths.clone(),
            _lock: lock,
        })
    }

    pub fn root(&self) -> &Path {
        self.paths.root()
    }

    pub(crate) fn paths(&self) -> &CapsulePaths {
        &self.paths
    }
}
