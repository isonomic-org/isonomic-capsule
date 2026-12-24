// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The key a backup is sealed with, and what is derived from it.
//!
//! Where the key is kept, and what gives it to a new computer, is decided
//! outside this crate: it is handed in.

use ring::rand::SecureRandom;
use ring::{aead, hkdf, hmac};
use zeroize::Zeroizing;

use crate::Error;

/// Binds every derived key to this draft.
const LABEL: &[u8] = b"isonomic archive draft 0";

/// The key and its number. A new number means a new key; packs name the
/// number in the clear, so a reader knows which key to ask for.
pub struct ArchiveKey {
    epoch: u32,
    secret: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for ArchiveKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ArchiveKey(number {})", self.epoch)
    }
}

impl ArchiveKey {
    pub fn new(epoch: u32, secret: [u8; 32]) -> Self {
        Self {
            epoch,
            secret: Zeroizing::new(secret),
        }
    }

    /// A new random key.
    pub fn generate(epoch: u32) -> Result<Self, Error> {
        let mut secret = Zeroizing::new([0; 32]);
        ring::rand::SystemRandom::new()
            .fill(&mut secret[..])
            .map_err(|_| Error::Random)?;
        Ok(Self { epoch, secret })
    }

    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// The secret itself, for whoever seals it to a computer or a wallet.
    pub fn expose(&self) -> &[u8; 32] {
        &self.secret
    }

    /// Names pieces, so that a name says nothing about what is in one to
    /// anyone without the key.
    pub(crate) fn names(&self) -> hmac::Key {
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, LABEL).extract(&self.secret[..]);
        let info: &[&[u8]] = &[b"names"];
        let okm = prk.expand(info, hmac::HMAC_SHA256);
        okm.expect("32 bytes can be derived").into()
    }

    /// Seals one pack: a key of its own from the pack's salt.
    pub(crate) fn pack(&self, salt: &[u8; 32]) -> aead::LessSafeKey {
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, LABEL).extract(&self.secret[..]);
        let info: &[&[u8]] = &[b"pack", salt];
        let okm = prk.expand(info, &aead::CHACHA20_POLY1305);
        aead::LessSafeKey::new(okm.expect("32 bytes can be derived").into())
    }
}
