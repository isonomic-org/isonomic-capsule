// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The archive's errors as the backup interface's codes.

use archive::{Error, Refused};
use isonomic_proto::backup::Snapshot;
use isonomic_proto::{ErrorCode, WireError};

pub(crate) fn code(code: ErrorCode, message: impl Into<String>) -> WireError {
    WireError::new(code, message)
}

pub(crate) fn running() -> WireError {
    code(
        ErrorCode::BackupRunning,
        "A backup or a restore is already running.",
    )
}

pub(crate) fn no_destination() -> WireError {
    code(
        ErrorCode::BackupNoDestination,
        "Choose where backups go first.",
    )
}

pub(crate) fn unreachable(path: &str) -> WireError {
    code(
        ErrorCode::BackupUnreachable,
        format!("The folder {path} is not there. Plug in the disk it is on, or choose another."),
    )
}

/// What stopped a save. `snapshot` turns another computer's head into the
/// error's snapshot.
pub(crate) fn of_save(
    error: Error,
    snapshot: impl FnOnce(&archive::Head) -> Snapshot,
) -> WireError {
    let words = error.to_string();
    match error {
        Error::Conflict(head) => {
            let mut wire = code(ErrorCode::BackupConflict, words);
            wire.snapshot = Some(Box::new(snapshot(&head)));
            wire
        }
        // Another save won the race for the head in between.
        Error::Destination(Refused::Conflict) => code(
            ErrorCode::BackupConflict,
            "Another snapshot was saved there at the same moment. Look again and choose.",
        ),
        Error::WentBack => code(ErrorCode::BackupWentBack, words),
        _ => code(ErrorCode::BackupFailed, words),
    }
}

/// What stopped a fetch.
pub(crate) fn of_fetch(error: Error) -> WireError {
    let words = error.to_string();
    match error {
        Error::Stopped => code(ErrorCode::BackupCancelled, words),
        Error::NotFresh => code(ErrorCode::BackupNotFresh, words),
        Error::WrongKey | Error::Newer | Error::BadBackup(_) | Error::Format(_) => {
            code(ErrorCode::BackupRefused, words)
        }
        Error::Destination(Refused::Missing) => code(
            ErrorCode::BackupRefused,
            "The backup is damaged: part of it is missing from the folder.",
        ),
        _ => code(ErrorCode::BackupFailed, words),
    }
}
