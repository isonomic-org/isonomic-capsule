// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What this computer keeps of who can open its backups, in
//! `backup/openers.json` (never in a snapshot): the owner wallet's root it
//! recorded (its public key only), the computers it approved, and who could
//! open the backup when the list was last read or written.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use cloud_vault::Opening;
use id_backup::wraps::RootRecord;
use id_core::PublicKey;
use isonomic_proto::backup::Openers;
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Kept {
    /// The root this computer recorded with `backup.wallet_link`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<RootRecord>,
    /// The public parts of the owner wallet's root, from when it last
    /// signed here: what the account's Cloud Vault is opened with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening: Option<KeptOpening>,
    /// The computers this computer approved, by fingerprint.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub approved: BTreeSet<String>,
    /// Who could open the backup, as the list said last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<Openers>,
}

/// [`Opening`] as it is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct KeptOpening {
    find: ByteBuf,
    wrap: ByteBuf,
    auth: PublicKey,
}

impl From<Opening> for KeptOpening {
    fn from(opening: Opening) -> Self {
        Self {
            find: ByteBuf::from(opening.lookup_name.to_vec()),
            wrap: ByteBuf::from(opening.wrap.to_vec()),
            auth: opening.auth,
        }
    }
}

impl KeptOpening {
    /// What it keeps; none if it was damaged.
    pub(crate) fn opening(&self) -> Option<Opening> {
        Some(Opening {
            lookup_name: self.find.as_slice().try_into().ok()?,
            wrap: self.wrap.as_slice().try_into().ok()?,
            auth: self.auth.clone(),
        })
    }
}

fn file(root: &Path) -> PathBuf {
    crate::kept::folder(root).join("openers.json")
}

/// What is kept; none when nothing is, or it cannot be read (logged).
pub(crate) fn read(root: &Path) -> Kept {
    let Ok(bytes) = std::fs::read(file(root)) else {
        return Kept::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        capsule_core::log::line(&format!(
            "backup: who can open the backups could not be read ({e}); starting from none"
        ));
        Kept::default()
    })
}

pub(crate) fn write(root: &Path, kept: &Kept) -> Result<(), String> {
    let dir = crate::kept::folder(root);
    capsule_core::private::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(kept).map_err(|e| e.to_string())?;
    capsule_core::durable::write(&file(root), &bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use isonomic_proto::backup::Opener;

    #[test]
    fn what_is_kept_reads_back_and_damaged_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), Kept::default());
        let kept = Kept {
            approved: BTreeSet::from(["ab".to_string()]),
            shown: Some(Openers {
                computers: vec![Opener {
                    id: "ab".into(),
                    name: "This computer".into(),
                    this: true,
                }],
                wallet: None,
                only_this_computer: true,
            }),
            ..Kept::default()
        };
        write(dir.path(), &kept).unwrap();
        assert_eq!(read(dir.path()), kept);
        let opening = Opening::of(&id_backup::Root::of_kit_seed(&[3; 32]));
        let with = Kept {
            opening: Some(opening.clone().into()),
            ..kept
        };
        write(dir.path(), &with).unwrap();
        let read_back = read(dir.path()).opening.and_then(|o| o.opening());
        assert_eq!(read_back, Some(opening));
        std::fs::write(file(dir.path()), b"{").unwrap();
        assert_eq!(read(dir.path()), Kept::default());
    }
}
