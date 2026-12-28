// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The identity library's values in Vault's encoding: keys, IDs, signed
//! envelopes, and the account's key log as Vault holds it.
//!
//! An envelope travels as the library's own bytes, and only in its own
//! spelling, so that one envelope has one encoding. Vault keeps the key
//! log it was given, and this client trusts none of it: every signature in
//! a held log is checked again as it is read ([`KeyLog`]).

use id_core::log::{BindingCheck, HeldLog, State};
use id_core::{KeyAlg, PrincipalId, PublicKey, Signed, MAX_ENCODED_BYTES};

use crate::codec::{In, Malformed, Out, Put, Take};
use crate::keys::Digest;

/// The longest public key: P-256, uncompressed.
const MAX_KEY: usize = 65;

/// The outside accounts a key log may bind: the owner wallet.
pub const CHECKS: &[&dyn BindingCheck] = &[&id_eth::EthBinding];

/// Entries an envelope list may hold, as the library caps a log.
pub const MAX_ENTRIES: usize = id_core::log::MAX_ENTRIES;

impl Put for PublicKey {
    fn write(&self, out: &mut Out) {
        let alg = match self.alg {
            KeyAlg::Ed25519 => 1,
            KeyAlg::P256 => 2,
        };
        out.u8(alg).bytes(&self.bytes);
    }
}

impl Take for PublicKey {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let alg = match from.u8()? {
            1 => KeyAlg::Ed25519,
            2 => KeyAlg::P256,
            _ => return Err(Malformed::BadValue),
        };
        PublicKey::new(alg, from.bytes(MAX_KEY)?).map_err(|_| Malformed::BadValue)
    }
}

impl Put for PrincipalId {
    fn write(&self, out: &mut Out) {
        out.bytes(self.as_str().as_bytes());
    }
}

impl Take for PrincipalId {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let text = String::from_utf8(from.bytes(PrincipalId::MAX_LEN)?);
        PrincipalId::new(text.map_err(|_| Malformed::BadValue)?).map_err(|_| Malformed::BadValue)
    }
}

impl Put for Signed {
    fn write(&self, out: &mut Out) {
        // An envelope that was sealed or read always encodes.
        out.bytes(&self.to_bytes().unwrap_or_default());
    }
}

impl Take for Signed {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let bytes = from.bytes(MAX_ENCODED_BYTES)?;
        canonical(&bytes).ok_or(Malformed::BadValue)
    }
}

/// The envelope `bytes` hold, in the library's own spelling only.
pub fn canonical(bytes: &[u8]) -> Option<Signed> {
    let signed = Signed::from_bytes(bytes).ok()?;
    (signed.to_bytes().ok().as_deref() == Some(bytes)).then_some(signed)
}

/// The newest entry of a key log: its position and its ID.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tip {
    pub seq: u64,
    pub digest: Digest,
}

impl Tip {
    pub fn of(state: &State) -> Self {
        Self {
            seq: state.seq,
            digest: state.head.into(),
        }
    }
}

impl Put for Tip {
    fn write(&self, out: &mut Out) {
        out.u64(self.seq).put(&self.digest);
    }
}

impl Take for Tip {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            seq: from.u64()?,
            digest: from.get()?,
        })
    }
}

/// The key log Vault holds for the account, verified as it was read.
#[derive(Clone, Debug)]
pub struct KeyLog(HeldLog);

impl KeyLog {
    /// The log as applied.
    pub fn state(&self) -> &State {
        self.0.state()
    }

    pub fn tip(&self) -> Tip {
        Tip::of(self.state())
    }

    /// Whether `key` may sign for the account now.
    pub fn has(&self, key: &PublicKey) -> bool {
        self.state().keys.contains_key(key)
    }
}

impl Take for KeyLog {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let bytes = from.bytes(MAX_ENCODED_BYTES)?;
        HeldLog::from_bytes(&bytes, CHECKS)
            .map(Self)
            .map_err(|_| Malformed::BadValue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_ids_read_back_and_other_schemes_do_not() {
        let key = PublicKey::new(KeyAlg::Ed25519, vec![9; 32]).unwrap();
        assert_eq!(PublicKey::from_bytes(&key.to_bytes()).unwrap(), key);
        let mut bytes = key.to_bytes();
        bytes[0] = 3;
        assert!(PublicKey::from_bytes(&bytes).is_err());
        let tip = Tip {
            seq: 4,
            digest: Digest([5; 32]),
        };
        assert_eq!(Tip::from_bytes(&tip.to_bytes()).unwrap(), tip);
    }
}
