// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The key this computer's wraps are sealed to, and its card beside the
//! snapshots.
//!
//! The secret half is a P-256 key kept in the key store
//! (`vault::names::backup_opener`), made at first use; it never leaves the
//! computer. The card (`computers/<fingerprint>` beside the snapshots) is
//! its public half, signed by this computer's key in the account's key log
//! under the domain [`DOMAIN`], so another computer seals to it only after
//! it checks that the signer is in the account. A computer's card is
//! written at each of its saves and when it asks to open a backup there.

use std::sync::Arc;

use id_backup::hpke::{Agreement, Kem, Secret};
use id_backup::wraps::To;
use id_core::{from_cbor, to_cbor, PublicKey, Signed, Signer};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use vault::Vault;
use zeroize::Zeroizing;

/// The shelf the cards are on.
pub(crate) const SHELF: &str = "computers";
/// What a card is signed under.
pub(crate) const DOMAIN: &str = "capsule-backup-opener";
/// The card's own format.
const VERSION: u8 = 1;
/// The scheme byte of a P-256 encryption key, as a key log writes one.
const P256: u8 = 0x02;

#[derive(Serialize, Deserialize)]
struct Card {
    #[serde(rename = "v")]
    version: u8,
    /// [`P256`], then the uncompressed point.
    #[serde(rename = "enc")]
    encryption: ByteBuf,
}

/// This computer's opening key: made once and kept.
pub(crate) fn own(vault: &Arc<dyn Vault>, this: &PublicKey) -> Result<Secret, String> {
    let name = vault::names::backup_opener(&this.fingerprint().to_hex());
    if let Some(kept) = vault.get(&name)? {
        let kept = Zeroizing::new(kept);
        let bytes: [u8; 32] = kept
            .as_slice()
            .try_into()
            .map_err(|_| "the backup opening key kept here is damaged")?;
        return Secret::new(Kem::P256, &bytes)
            .ok_or_else(|| "the backup opening key kept here is damaged".into());
    }
    let (secret, bytes) = fresh()?;
    vault.put_once(&name, bytes.as_slice())?;
    Ok(secret)
}

/// A new P-256 secret and its bytes.
fn fresh() -> Result<(Secret, Zeroizing<[u8; 32]>), String> {
    use ring::rand::{SecureRandom, SystemRandom};
    loop {
        let mut bytes = Zeroizing::new([0u8; 32]);
        SystemRandom::new()
            .fill(bytes.as_mut_slice())
            .map_err(|_| "the system gave no random numbers")?;
        if let Some(secret) = Secret::new(Kem::P256, &bytes) {
            return Ok((secret, bytes));
        }
    }
}

/// The encryption key of `secret`, as a card holds it.
pub(crate) fn encryption(secret: &Secret) -> Vec<u8> {
    [&[P256][..], &secret.public_key()].concat()
}

/// The card of `secret`, signed by `by`.
pub(crate) fn write(secret: &Secret, by: &dyn Signer) -> Result<Vec<u8>, String> {
    let card = Card {
        version: VERSION,
        encryption: ByteBuf::from(encryption(secret)),
    };
    let payload = to_cbor(&card).map_err(|e| e.to_string())?;
    let signed = Signed::seal(DOMAIN, payload, by).map_err(|e| e.to_string())?;
    to_cbor(&signed).map_err(|e| e.to_string())
}

/// The name a computer's card goes under.
pub(crate) fn name(key: &PublicKey) -> String {
    key.fingerprint().to_hex()
}

/// The encryption key a card of `key` holds, if `bytes` is one, signed by
/// `key`.
pub(crate) fn read(bytes: &[u8], key: &PublicKey) -> Option<Vec<u8>> {
    let signed: Signed = from_cbor(bytes).ok()?;
    if signed.signer() != key || signed.verify(DOMAIN).is_err() {
        return None;
    }
    let card: Card = from_cbor(signed.payload()).ok()?;
    (card.version == VERSION && card.encryption.first() == Some(&P256))
        .then(|| card.encryption.into_vec())
}

/// A computer to seal to: its key and the encryption key its card holds.
pub(crate) struct Sealable {
    pub key: PublicKey,
    pub encryption: Vec<u8>,
}

impl Sealable {
    pub(crate) fn to(&self) -> To<'_> {
        To {
            key: &self.key,
            encryption: &self.encryption,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use id_core::KeyAlg;

    struct Key(ring::signature::Ed25519KeyPair);

    impl Signer for Key {
        fn public_key(&self) -> PublicKey {
            use ring::signature::KeyPair;
            PublicKey {
                alg: KeyAlg::Ed25519,
                bytes: self.0.public_key().as_ref().to_vec(),
            }
        }
        fn sign(&self, framed: &[u8]) -> Result<Vec<u8>, id_core::Error> {
            Ok(self.0.sign(framed).as_ref().to_vec())
        }
    }

    fn key(n: u8) -> Key {
        Key(ring::signature::Ed25519KeyPair::from_seed_unchecked(&[n; 32]).unwrap())
    }

    #[test]
    fn a_card_reads_back_only_for_the_key_that_signed_it_and_the_secret_is_kept() {
        let vault: Arc<dyn Vault> = Arc::new(vault::MemoryVault::default());
        let (me, other) = (key(1), key(2));
        let secret = own(&vault, &me.public_key()).unwrap();
        let again = own(&vault, &me.public_key()).unwrap();
        assert_eq!(again.public_key(), secret.public_key());
        let theirs = own(&vault, &other.public_key()).unwrap();
        assert_ne!(theirs.public_key(), secret.public_key());
        let card = write(&secret, &me).unwrap();
        let read_back = read(&card, &me.public_key()).unwrap();
        assert_eq!(read_back[0], P256);
        assert_eq!(&read_back[1..], secret.public_key().as_slice());
        assert_eq!(read(&card, &other.public_key()), None);
        assert_eq!(read(b"not a card", &me.public_key()), None);
    }
}
