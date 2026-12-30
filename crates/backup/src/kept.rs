// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the backup keeps between runs, in `backup/` in the Capsule. It is
//! this computer's own: `backup/` is never in a snapshot.

use std::path::{Path, PathBuf};

use archive::Head;
use isonomic_proto::backup::{Destination, Every, Problem, RestoreReady};
use serde::{Deserialize, Serialize};

/// `backup/settings.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<Destination>,
    #[serde(default)]
    pub automatic: bool,
    #[serde(default)]
    pub every: Every,
    /// When backups were last turned on to run on their own: the first
    /// one runs then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// The head of the last snapshot saved from here, at `destination`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Head>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    /// The backup this Capsule's saves go on with, once it was restored
    /// from one; none for its own, named by its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
}

pub(crate) fn folder(root: &Path) -> PathBuf {
    root.join("backup")
}

fn settings(root: &Path) -> PathBuf {
    folder(root).join("settings.json")
}

/// What a fetched restore is, beside `restore/ready`.
fn waiting(root: &Path) -> PathBuf {
    folder(root).join("restore.json")
}

/// The settings kept; the defaults when there are none or they cannot be
/// read (that is logged).
pub(crate) fn read(root: &Path) -> Kept {
    match std::fs::read(settings(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            capsule_core::log::line(&format!(
                "backup: the settings could not be read ({e}); starting from none"
            ));
            Kept::default()
        }),
        Err(_) => Kept::default(),
    }
}

pub(crate) fn write(root: &Path, kept: &Kept) -> Result<(), String> {
    let dir = folder(root);
    capsule_core::private::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(kept).map_err(|e| e.to_string())?;
    capsule_core::durable::write(&settings(root), &bytes).map_err(|e| e.to_string())
}

pub(crate) fn read_waiting(root: &Path) -> Option<RestoreReady> {
    let bytes = std::fs::read(waiting(root)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn write_waiting(root: &Path, ready: &RestoreReady) -> Result<(), String> {
    let dir = folder(root);
    capsule_core::private::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(ready).map_err(|e| e.to_string())?;
    capsule_core::durable::write(&waiting(root), &bytes).map_err(|e| e.to_string())
}

/// The restore waiting here is in place: saves go on with its backup.
pub(crate) fn restored(root: &Path) -> Result<(), String> {
    let Some(ready) = read_waiting(root) else {
        return Ok(());
    };
    // The root this computer recorded, the last head and the failure were
    // of this Capsule's own backup; the restored one's list keeps its root.
    let mut openers = crate::openers::kept::read(root);
    if openers.root.is_some() || openers.shown.is_some() {
        (openers.root, openers.shown) = (None, None);
        crate::openers::kept::write(root, &openers)?;
    }
    let mut kept = read(root);
    kept.backup = Some(ready.snapshot.backup);
    kept.last = None;
    kept.problem = None;
    write(root, &kept)?;
    forget_waiting(root);
    Ok(())
}

pub(crate) fn forget_waiting(root: &Path) {
    let _ = std::fs::remove_file(waiting(root));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_read_back_and_damaged_ones_read_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), Kept::default());
        let kept = Kept {
            destination: Some(Destination::Folder {
                path: "/Volumes/Backup".into(),
            }),
            automatic: true,
            every: Every::Weekly,
            since: Some(5),
            ..Kept::default()
        };
        write(dir.path(), &kept).unwrap();
        assert_eq!(read(dir.path()), kept);
        std::fs::write(settings(dir.path()), b"{not json").unwrap();
        assert_eq!(read(dir.path()), Kept::default());
    }
}
