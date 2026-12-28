// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The key a Capsule's backups are sealed with.
//!
//! The key is made at the first save and kept in the computer's key store
//! (`vault::names::backup_key`); it never crosses the wire. Who else can
//! open it is the list of wraps beside the snapshots ([`crate::openers`]).

use std::sync::Arc;

use archive::ArchiveKey;
use vault::Vault;
use zeroize::Zeroizing;

/// The first key's number.
const FIRST: u32 = 1;

/// This Capsule's key, made and kept on first use. `there` is the number
/// of the key the destination's newest snapshot of it is sealed with: a
/// key made anew (the key store lost the last one, or keeps keys in
/// memory) takes the next number, so it is never taken for that one.
pub(crate) fn own(
    vault: &Arc<dyn Vault>,
    capsule_id: &str,
    there: Option<u32>,
) -> Result<ArchiveKey, String> {
    if let Some(kept) = kept(vault, capsule_id)? {
        return Ok(kept);
    }
    let epoch = there.map_or(FIRST, |n| n.saturating_add(1));
    let key = ArchiveKey::generate(epoch).map_err(|e| e.to_string())?;
    keep(vault, capsule_id, &key)?;
    Ok(key)
}

/// The key of `capsule_id`'s backups if it is kept here.
pub(crate) fn kept(vault: &Arc<dyn Vault>, capsule_id: &str) -> Result<Option<ArchiveKey>, String> {
    let Some(kept) = vault.get(&vault::names::backup_key(capsule_id))? else {
        return Ok(None);
    };
    from_bytes(&kept)
        .map(Some)
        .ok_or_else(|| "the backup key kept here is damaged".into())
}

/// Keep `key` as the key of `capsule_id`'s backups, as a restore does with
/// the key it opened, so this computer goes on with the same backup. A key
/// kept already stays.
pub(crate) fn keep(
    vault: &Arc<dyn Vault>,
    capsule_id: &str,
    key: &ArchiveKey,
) -> Result<(), String> {
    if kept(vault, capsule_id)?.is_some() {
        return Ok(());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(36));
    bytes.extend_from_slice(&key.epoch().to_be_bytes());
    bytes.extend_from_slice(key.expose());
    vault.put_once(&vault::names::backup_key(capsule_id), &bytes)
}

fn from_bytes(kept: &[u8]) -> Option<ArchiveKey> {
    let epoch = u32::from_be_bytes(kept.get(..4)?.try_into().ok()?);
    let secret: [u8; 32] = kept.get(4..)?.try_into().ok()?;
    Some(ArchiveKey::new(epoch, secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_made_once_and_a_restored_one_is_kept_only_where_none_is() {
        let vault: Arc<dyn Vault> = Arc::new(vault::MemoryVault::default());
        assert!(kept(&vault, "c1").unwrap().is_none());
        let key = own(&vault, "c1", None).unwrap();
        let again = own(&vault, "c1", Some(7)).unwrap();
        assert_eq!(again.expose(), key.expose());
        assert_eq!(kept(&vault, "c1").unwrap().unwrap().epoch(), FIRST);
        // Made anew beside a snapshot of another key: the next number.
        let lost: Arc<dyn Vault> = Arc::new(vault::MemoryVault::default());
        assert_eq!(own(&lost, "c1", Some(1)).unwrap().epoch(), 2);
        // A restored key does not replace the one kept.
        let other = ArchiveKey::generate(5).unwrap();
        keep(&vault, "c1", &other).unwrap();
        assert_eq!(kept(&vault, "c1").unwrap().unwrap().expose(), key.expose());
        keep(&vault, "c2", &other).unwrap();
        assert_eq!(kept(&vault, "c2").unwrap().unwrap().epoch(), 5);
    }
}
