// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The key that seals a backup's key for the person's recovery kit, so a
//! computer the kit is restored on can open the backups the person made
//! before. The seed never leaves this crate: only a key derived from it.
//!
//! A restore spends the kit (a new seed is made), so the key of the kit
//! that was restored is kept in the key store at that moment, under its
//! fingerprint, for the backups sealed for it.

use ring::hkdf;
use zeroize::Zeroizing;

use crate::kit::fingerprint;
use crate::secret::Seed;

/// Binds the derived key to its one use.
const LABEL: &[u8] = b"isonomic backup key seal";

/// A key that seals a backup's key, and the fingerprint of the kit it is
/// for (a kit's `recovery` field).
pub struct BackupSeal {
    pub recovery: String,
    pub key: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for BackupSeal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BackupSeal(kit {})", self.recovery)
    }
}

struct Len32;

impl hkdf::KeyType for Len32 {
    fn len(&self) -> usize {
        32
    }
}

pub(crate) fn seal_for(seed: &Seed) -> BackupSeal {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, LABEL).extract(&seed[..]);
    let mut key = Zeroizing::new([0u8; 32]);
    let info: &[&[u8]] = &[b"seal"];
    prk.expand(info, Len32)
        .and_then(|okm| okm.fill(&mut key[..]))
        .expect("32 bytes can be derived");
    BackupSeal {
        recovery: fingerprint(seed),
        key,
    }
}

impl crate::IdentityService {
    /// The seal for the person's current kit; none while this computer
    /// keeps no kit of its ID (no ID yet, or an account it joined).
    pub fn backup_seal(&self) -> Option<BackupSeal> {
        let person = &self.0.person;
        let log = person.read().ok()??;
        let seed = person.recovery_seed().ok()?;
        crate::kit::commits(&log, &seed).then(|| seal_for(&seed))
    }

    /// The seal for the kit `recovery` names: the current kit's, or that of
    /// a kit restored on this computer.
    pub fn backup_seal_of(&self, recovery: &str) -> Option<Zeroizing<[u8; 32]>> {
        if let Some(current) = self.backup_seal().filter(|s| s.recovery == recovery) {
            return Some(current.key);
        }
        let person = &self.0.person;
        let kept = person
            .backend()
            .ok()?
            .secrets
            .get(&kept_name(person, recovery));
        let kept = kept.ok()??;
        let key: [u8; 32] = kept.as_slice().try_into().ok()?;
        Some(Zeroizing::new(key))
    }

    /// Keeps the seal of a kit being restored, which the restore spends.
    pub(crate) fn keep_backup_seal(&self, seed: &Seed) {
        let person = &self.0.person;
        let seal = seal_for(seed);
        let name = kept_name(person, &seal.recovery);
        let kept = person.backend().map_err(|e| e.to_string());
        if let Err(e) = kept.and_then(|b| b.secrets.set(&name, &seal.key[..])) {
            capsule_core::log::line(&format!(
                "identity: the restored kit's backup seal was not kept ({e}); \
                 backups sealed for it cannot be opened here"
            ));
        }
    }
}

fn kept_name(person: &crate::person::Person, recovery: &str) -> String {
    format!("capsule/{}/backup-seal/{recovery}", person.capsule_id())
}
