// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What can go wrong, in words a person can act on.

use crate::destination::{Head, Refused};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Isonomic is running on this data. Stop it first.")]
    Running,
    #[error(
        "The apps' database was not stopped cleanly. Start Isonomic and stop it again, then retry."
    )]
    DatabaseNotStopped,
    #[error(
        "The list of apps and chats is damaged ({0}), so it was not saved over a good backup."
    )]
    Damaged(String),
    #[error(transparent)]
    Format(#[from] capsule_core::FormatError),
    #[error("The backup was made by a newer version of Isonomic. Update Isonomic to restore it.")]
    Newer,
    #[error("The key does not open this backup.")]
    WrongKey,
    #[error("The backup is damaged: {0}.")]
    BadBackup(&'static str),
    /// Not settled here: the person chooses which one goes on.
    #[error("Another snapshot (number {}) was saved since the last one from here.", .0.number)]
    Conflict(Box<Head>),
    /// The destination has lost, or hides, a snapshot it had accepted.
    #[error("The destination no longer has the last snapshot saved from here.")]
    WentBack,
    #[error(
        "This computer's Isonomic already holds chats, memory, automations or files. \
         A backup is restored only over an unused one."
    )]
    NotFresh,
    #[error("An earlier restore is partly in place. Finish it first.")]
    Unfinished,
    #[error("The Capsule is too large for this draft of the format.")]
    TooLarge,
    #[error("The destination failed: {0}")]
    Destination(#[from] Refused),
    #[error("The registry could not be read or written: {0}")]
    Registry(#[from] rusqlite::Error),
    #[error("{what}: {error}")]
    Io { what: String, error: std::io::Error },
    #[error("The restore was stopped.")]
    Stopped,
    #[error("The system gave no random numbers.")]
    Random,
}

/// Names the file in an I/O error.
pub(crate) trait At<T> {
    fn at(self, path: &std::path::Path) -> Result<T, Error>;
}

impl<T> At<T> for std::io::Result<T> {
    fn at(self, path: &std::path::Path) -> Result<T, Error> {
        self.map_err(|error| Error::Io {
            what: path.display().to_string(),
            error,
        })
    }
}
