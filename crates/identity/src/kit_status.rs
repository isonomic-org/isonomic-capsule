// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The recovery kit's record in the Capsule (`identity/kit`): when it was
//! last exported and saved, and which kit was saved. Read through
//! [`crate::kit`].

use std::path::{Path, PathBuf};

use crate::files::write_whole;

/// When the kit was last exported and when the person said they saved it:
/// `identity/kit`. A restore clears both, since the old kit is spent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KitStatus {
    pub exported_at: Option<u64>,
    pub saved_at: Option<u64>,
    /// The public recovery key of the kit the person said they saved,
    /// written before its seed is deleted from the key store: a seed whose
    /// key this is was confirmed, and is deleted wherever it is still
    /// found. A status written before seeds were deleted has none.
    pub recovery: Option<[u8; 32]>,
}

fn status_file(root: &Path) -> PathBuf {
    root.join("identity").join("kit")
}

pub fn status(root: &Path) -> KitStatus {
    let text = std::fs::read_to_string(status_file(root)).unwrap_or_default();
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.trim().parse().ok())
    };
    let recovery = text.lines().find_map(|l| {
        let bytes = crate::files::unhex(l.strip_prefix("recovery ")?.trim())?;
        <[u8; 32]>::try_from(bytes.as_slice()).ok()
    });
    KitStatus {
        exported_at: field("exported_at "),
        saved_at: field("saved_at "),
        recovery,
    }
}

pub fn set_status(root: &Path, status: KitStatus) -> std::io::Result<()> {
    let mut text = String::new();
    if let Some(at) = status.exported_at {
        text.push_str(&format!("exported_at {at}\n"));
    }
    if let Some(at) = status.saved_at {
        text.push_str(&format!("saved_at {at}\n"));
    }
    if let Some(key) = status.recovery {
        text.push_str(&format!("recovery {}\n", crate::files::hex(&key)));
    }
    write_whole(&status_file(root), text.as_bytes())
}

/// Remove the kit's record, so that no status of an older kit is shown.
pub(crate) fn forget_status(root: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(status_file(root)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_forgotten_status_reads_as_none_and_forgetting_twice_is_fine() {
        let root = tempfile::tempdir().unwrap();
        let kept = KitStatus {
            exported_at: Some(1),
            saved_at: Some(2),
            recovery: Some([7; 32]),
        };
        set_status(root.path(), kept).unwrap();
        assert_eq!(status(root.path()), kept);
        forget_status(root.path()).unwrap();
        assert_eq!(status(root.path()), KitStatus::default());
        forget_status(root.path()).unwrap();
    }
}
