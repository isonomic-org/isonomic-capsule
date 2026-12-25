// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The recovery seed in the key store once the person said the kit is
//! saved: read at a fixed generation, deleted there, and the test of
//! whether a generation's labels are taken, which a deleted seed no
//! longer shows on its own.

use id_keys::{KeyError, KeyHandle, StoredKey};

use super::{as_seed, Backend, IdentityError, Person};
use crate::secret::Seed;

impl Person {
    /// The generation the person's keys are kept under now.
    pub(crate) fn key_generation(&self) -> u32 {
        self.generation()
    }

    /// The recovery seed kept under `generation`, if any.
    pub(crate) fn seed_at(&self, generation: u32) -> Result<Option<Seed>, IdentityError> {
        let kept = self
            .backend()?
            .secrets
            .get(&self.label_at(generation, "recovery-seed"))
            .map_err(IdentityError::KeyStore)?;
        kept.map(as_seed).transpose()
    }

    /// Delete the recovery seed kept under `generation`. Deleting one that
    /// is not kept is no error, so a delete stopped part-way is repeated.
    pub(crate) fn forget_seed_at(&self, generation: u32) -> Result<(), IdentityError> {
        self.backend()?
            .secrets
            .delete(&self.label_at(generation, "recovery-seed"))
            .map_err(IdentityError::KeyStore)
    }

    /// Whether `generation`'s labels hold anything: a seed, or, once the
    /// seed of a saved kit is deleted, the signing key made beside it. A
    /// restore never makes its keys under labels taken, so two IDs never
    /// share a key.
    pub(super) fn generation_taken(
        &self,
        backend: &Backend,
        generation: u32,
    ) -> Result<bool, IdentityError> {
        let seed = backend
            .secrets
            .get(&self.label_at(generation, "recovery-seed"))
            .map_err(IdentityError::KeyStore)?
            .map(zeroize::Zeroizing::new);
        if seed.is_some() {
            return Ok(true);
        }
        let handle = KeyHandle(self.label_at(generation, "device-signing"));
        match StoredKey::open(std::sync::Arc::clone(&backend.keys), handle) {
            Ok(_) => Ok(true),
            Err(KeyError::NotFound) => Ok(false),
            Err(e) => Err(IdentityError::KeyStore(e.to_string())),
        }
    }
}
