// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The person says the recovery kit is saved: from then on this Mac no
//! longer keeps the kit's seed, the key that outranks every other key of
//! the ID. The words exist only where the person wrote them.
//!
//! **Crash-safe.** The status (`identity/kit`) is written first, with the
//! kit's public recovery key; then the backup seal of that kit is kept
//! (so backups sealed for it still open here); then the seed is deleted.
//! A stop anywhere leaves either a seed not yet confirmed, or a status
//! naming the seed to delete: every reader of the seed (showing the kit,
//! the backup seal, confirming again) deletes such a seed first, and
//! deleting twice is no error. A seed is deleted only when its own public
//! key is the one written, never on an older status's word.
//!
//! **After.** The kit can't be shown again. Restoring from it works as
//! before: a restore takes the seed from the typed words, and makes a new
//! seed for the new kit, which the person confirms in turn.

use id_core::log::{Commitment, Log};
use id_core::{KeyAlg, PublicKey};

use crate::kit::{commits, set_status, status, KitError, KitStatus, KitStep, RecoveryError};
use crate::recovery::recovery_public_key;
use crate::secret::Seed;
use crate::IdentityService;

/// The public recovery key of `seed`, as the status keeps it.
fn public(seed: &Seed) -> [u8; 32] {
    let key = recovery_public_key(seed);
    let mut out = [0u8; 32];
    out.copy_from_slice(&key.bytes);
    out
}

/// The recovery key whose bytes the status keeps.
pub(crate) fn recovery_key(bytes: &[u8; 32]) -> Option<PublicKey> {
    PublicKey::new(KeyAlg::Ed25519, bytes.to_vec()).ok()
}

/// Whether `log`'s next entry may be signed by the recovery key `key`.
fn commits_key(log: &Log, key: &[u8; 32]) -> bool {
    recovery_key(key).is_some_and(|key| log.state().next.contains(&Commitment::recovery(&key)))
}

/// The recovery key of a saved kit `status` names, if the person said it
/// was saved and `log` still commits to it.
pub(crate) fn saved_key(status: &KitStatus, log: &Log) -> Option<[u8; 32]> {
    let key = status.recovery.filter(|_| status.saved_at.is_some())?;
    commits_key(log, &key).then_some(key)
}

impl IdentityService {
    /// The person said they saved the kit last exported: the status says
    /// so, then the kit's seed is deleted from the key store. Saying it
    /// again is no error.
    pub fn kit_saved(&self) -> Result<(), RecoveryError> {
        let person = &self.0.person;
        let _kit = person.kit_lock();
        let mut kept = status(person.root());
        if kept.exported_at.is_none() {
            return Err(RecoveryError::NotExported);
        }
        let Some(log) = person.read()? else {
            return Err(RecoveryError::NoId);
        };
        let generation = person.generation();
        let Some(seed) = person.seed_at(generation)? else {
            if saved_key(&kept, &log).is_some() {
                return Ok(());
            }
            return Err(crate::IdentityError::KeyStore(crate::person::NO_SEED.into()).into());
        };
        if !commits(&log, &seed) {
            return Err(KitError::Elsewhere.into());
        }
        let key = public(&seed);
        if kept.recovery != Some(key) || kept.saved_at.is_none() {
            kept.saved_at = Some(person.now());
            kept.recovery = Some(key);
            set_status(person.root(), kept).map_err(|e| RecoveryError::Save(e.to_string()))?;
        }
        person.at(KitStep::SavedNoted);
        self.forget_saved_seed(generation, &seed)
    }

    /// When the kit was last exported and saved.
    pub fn kit_status(&self) -> KitStatus {
        status(self.0.person.root())
    }

    /// Whether the person confirmed saving the kit (`kit_saved`) and the
    /// ID's key log still commits to it, so the kit brings the ID back.
    /// Reads the log, never the key store.
    pub fn kit_confirmed(&self) -> Result<bool, crate::IdentityError> {
        let person = &self.0.person;
        let Some(log) = person.read()? else {
            return Ok(false);
        };
        Ok(saved_key(&status(person.root()), &log).is_some())
    }

    /// Whether `log`'s kit was confirmed saved, so it is not shown again.
    /// A seed a stop left behind is deleted first; one that is not the
    /// saved kit's is left alone.
    pub(crate) fn kit_was_saved(&self, log: &Log) -> Result<bool, RecoveryError> {
        let person = &self.0.person;
        let Some(key) = saved_key(&status(person.root()), log) else {
            return Ok(false);
        };
        let generation = person.generation();
        if let Some(seed) = person.seed_at(generation)? {
            if public(&seed) != key {
                return Ok(false);
            }
            self.forget_saved_seed(generation, &seed)?;
        }
        Ok(true)
    }

    /// Keep the backup seal of `seed`'s kit, then delete the seed kept
    /// under `generation`. A seal that can't be kept keeps the seed too.
    fn forget_saved_seed(&self, generation: u32, seed: &Seed) -> Result<(), RecoveryError> {
        self.store_backup_seal(seed).map_err(RecoveryError::Save)?;
        self.0.person.forget_seed_at(generation)?;
        capsule_core::log::line(
            "identity: the recovery kit is saved; its seed is deleted from this computer's key store",
        );
        Ok(())
    }
}
