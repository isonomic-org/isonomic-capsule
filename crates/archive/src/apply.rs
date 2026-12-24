// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Putting a fetched snapshot in place.

use std::path::{Path, PathBuf};

use capsule_core::{durable, private};

use crate::error::At;
use crate::fetch::{remove, Staging};
use crate::{contents, registry_file, Error, Quiet};

/// A restore that is in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    /// Where what was there before is now.
    pub set_aside: PathBuf,
}

/// Puts what [`crate::fetch`] brought in place, or returns `None` when
/// there is nothing whole to put. `stamp` names the folder for what was
/// there: `replaced/<stamp>`.
///
/// Each part moves whole. A crash between two moves leaves a Capsule that
/// must not be opened yet: run this again, before anything opens the
/// Capsule's data, and it goes on where it stopped.
pub fn apply(quiet: &Quiet, stamp: &str) -> Result<Option<Applied>, Error> {
    let root = quiet.root();
    let staging = Staging::of(root);
    if !staging.ready().exists() {
        return Ok(None);
    }
    let files = staging.files();
    let stamp = match std::fs::read_to_string(staging.adapted()) {
        Ok(stamp) => stamp,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let current = root.join(contents::REGISTRY);
            // Again: the engine may have run since the fetch.
            if registry_file::used(&current)? {
                return Err(Error::NotFresh);
            }
            registry_file::adapt(&files.join(contents::REGISTRY), &current)?;
            let stamp = unused(root, stamp);
            durable::write(&staging.adapted(), stamp.as_bytes()).at(&staging.0)?;
            stamp
        }
        Err(e) => return Err(e).at(&staging.0),
    };
    let aside = root.join("replaced").join(stamp);
    for part in contents::PARTS {
        place(root, &files, &aside, part)?;
    }
    // In this order, so that a crash here is never taken for a fetch that
    // can go on.
    for file in [staging.from(), staging.ready()] {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).at(&file),
            _ => durable::sync_folder(&staging.0).at(&staging.0)?,
        }
    }
    remove(&staging.0)?;
    Ok(Some(Applied { set_aside: aside }))
}

/// `stamp`, or it with a number after it if that folder is taken.
fn unused(root: &Path, stamp: &str) -> String {
    let taken = |name: &str| root.join("replaced").join(name).exists();
    let mut name = stamp.to_string();
    let mut n = 1;
    while taken(&name) {
        n += 1;
        name = format!("{stamp}-{n}");
    }
    name
}

fn place(root: &Path, files: &Path, aside: &Path, part: &str) -> Result<(), Error> {
    let staged = files.join(part);
    if std::fs::symlink_metadata(&staged).is_err() {
        // Not in the snapshot, or already in place.
        return Ok(());
    }
    // The registry's log files belong to the registry that is there: they
    // go before a new one takes its name.
    let with = match part {
        contents::REGISTRY => &["", "-wal", "-shm", "-journal"][..],
        _ => &[""],
    };
    for end in with {
        let name = format!("{part}{end}");
        let there = root.join(&name);
        if std::fs::symlink_metadata(&there).is_ok() {
            rename(&there, &aside.join(&name))?;
        }
    }
    rename(&staged, &root.join(part))
}

/// Moves `from` to `to`, on disk in both folders before this returns.
fn rename(from: &Path, to: &Path) -> Result<(), Error> {
    let (Some(old), Some(new)) = (from.parent(), to.parent()) else {
        return Ok(());
    };
    private::create_dir_all(new).at(new)?;
    #[cfg(test)]
    tests::cut_short().at(to)?;
    std::fs::rename(from, to).at(to)?;
    durable::sync_folder(new).at(new)?;
    durable::sync_folder(old).at(old)
}

#[cfg(test)]
#[path = "apply_tests.rs"]
mod tests;
