// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The first steps of a start, before any service: the engine's lock, the
//! Capsule's format, the engine's own log, and the check of `registry.db`.

use capsule_core::{CapsulePaths, Marker};
use registry::check::{CheckError, SetAside};

use crate::{log, AnyError};

/// What the first steps give the rest of the start.
pub(crate) struct Opened {
    pub listener: broker::EngineSocket,
    pub marker: Marker,
}

/// Take the lock, accept the Capsule, install the log and check the
/// registry. `None` when another engine serves this Capsule.
pub(crate) fn open(paths: &CapsulePaths) -> Result<Option<Opened>, AnyError> {
    // The socket and the lock that make this engine the only one on its
    // Capsule, taken before anything reads or moves its files: a second
    // engine leaves them to the first.
    let listener = match broker::bind(&paths.engine_socket()) {
        Ok(listener) => listener,
        // Not a failure: the engine the user wanted is up. Exiting cleanly
        // keeps the login agent from restarting a duplicate in a loop.
        Err(error @ broker::BindError::AlreadyRunning(_)) => {
            log(format!("{error}; exiting"));
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    // Before anything opens the data: a Capsule from a newer build, or on
    // another database major version, is refused and its data left as it
    // is (only the engine's lock and socket files are made).
    let marker = capsule_core::format::open(paths, env!("CARGO_PKG_VERSION"))?;
    log(format!(
        "capsule format {} (made by {}, opened by {})",
        marker.format, marker.created_by, marker.last_opened_by
    ));

    // The engine's own log, rotated, now that the Capsule is accepted.
    if let Err(e) = capsule_core::log::install(&paths.logs_dir()) {
        log(format!(
            "the engine log could not be opened: {e}; logging to standard error"
        ));
    }
    // A damaged registry is set aside, never deleted, before anything opens
    // it, so the engine still starts.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let checked = registry::check::check_or_set_aside(
        &paths.registry_db(),
        &paths.root().join("unreadable"),
        &registry::check::stamp(now),
    );
    if let Some(line) = after_check(checked)? {
        log(line);
    }
    Ok(Some(Opened { listener, marker }))
}

/// What the registry check means for the start: a line to log, or an
/// error that stops it. A set-aside that did not finish stops the engine
/// before the store opens a registry the next start would replace.
fn after_check(checked: Result<Option<SetAside>, CheckError>) -> Result<Option<String>, AnyError> {
    match checked {
        Ok(None) => Ok(None),
        Ok(Some(set)) => Ok(Some(set.message())),
        Err(e @ CheckError::NotChecked(_)) => Ok(Some(e.to_string())),
        Err(e @ CheckError::Unfinished(_)) => Err(format!(
            "{e}. The engine stops so that its next start can finish it; \
             nothing in the list of apps and chats is lost."
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registry_not_checked_is_logged_and_one_not_set_aside_whole_stops_the_start() {
        let fault = || std::io::Error::other("the disk said no");
        let logged = after_check(Err(CheckError::NotChecked(fault()))).unwrap();
        assert!(logged.unwrap().contains("could not be checked"));
        let stop = after_check(Err(CheckError::Unfinished(fault()))).unwrap_err();
        assert!(
            stop.to_string().contains("next start can finish it"),
            "{stop}"
        );
        assert_eq!(after_check(Ok(None)).unwrap(), None);
    }
}
