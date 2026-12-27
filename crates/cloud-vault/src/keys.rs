// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Digests, signatures and names as Vault frames them.
//!
//! Every digest and signature is over `SHA-256("isonomic-id/v1/" ‖ domain ‖
//! 0 ‖ message)`, so that one kind can never pass for another. The domains
//! are Vault's draft names until the identity library has them ([`domain`]).

use std::fmt;

use ring::digest::{Context, SHA256};
use ring::signature::{Ed25519KeyPair, UnparsedPublicKey, ED25519};
use zeroize::Zeroizing;

use crate::codec::{In, Malformed, Out, Put, Take};

/// The names that keep one kind of digest or signature apart from another.
pub mod domain {
    pub const OP: &str = "backup-op";
    pub const LEAF_NAME: &str = "backup-leaf-name";
    pub const POINTER: &str = "backup-pointer";
    pub const WRAPS: &str = "backup-wraps";
    /// A request's arguments and payload.
    pub const OP_BODY: &str = "standin-op-body";
    pub const KEY: &str = "standin-key";
    pub const ENTRY: &str = "standin-entry";
    pub const ROW: &str = "standin-row";
    pub const CHECKPOINT: &str = "standin-checkpoint";
}

macro_rules! bytes32 {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
        pub struct $name(pub [u8; 32]);

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), hex(&self.0))
            }
        }

        impl Put for $name {
            fn write(&self, out: &mut Out) {
                out.raw(&self.0);
            }
        }

        impl Take for $name {
            fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
                Ok(Self(from.array()?))
            }
        }
    };
}

bytes32!(
    /// A framed SHA-256.
    Digest
);
bytes32!(
    /// The digest of a public key.
    Fingerprint
);
bytes32!(
    /// A person at Vault: the digest of the first entry of their key log.
    PersonId
);
bytes32!(
    /// The public name of a person's record, made from the finder.
    LeafName
);
bytes32!(
    /// An Ed25519 public key.
    VerifyKey
);

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Plain SHA-256: the name of a pack.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&SHA256, bytes);
    digest.as_ref().try_into().unwrap_or([0; 32])
}

/// The framed digest of `message` under `domain`.
pub fn digest(domain: &str, message: &[u8]) -> Digest {
    let mut h = Context::new(&SHA256);
    h.update(b"isonomic-id/v1/");
    h.update(domain.as_bytes());
    h.update(&[0]);
    h.update(message);
    Digest(h.finish().as_ref().try_into().unwrap_or([0; 32]))
}

/// An Ed25519 signature.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Signature(pub [u8; 64]);

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Signature(..)")
    }
}

impl Put for Signature {
    fn write(&self, out: &mut Out) {
        out.raw(&self.0);
    }
}

impl Take for Signature {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self(from.array()?))
    }
}

impl VerifyKey {
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint(digest(domain::KEY, &self.0).0)
    }

    /// Whether `sig` is this key's over `message` framed under `domain`.
    pub fn verifies(&self, domain: &str, message: &[u8], sig: &Signature) -> bool {
        let framed = digest(domain, message);
        UnparsedPublicKey::new(&ED25519, self.0)
            .verify(&framed.0, &sig.0)
            .is_ok()
    }
}

/// An Ed25519 private key, from a seed that is cleared when it goes.
pub struct SignKey {
    pair: Ed25519KeyPair,
}

impl fmt::Debug for SignKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignKey(..)")
    }
}

impl SignKey {
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        // Every 32 bytes is a valid seed.
        let pair = Ed25519KeyPair::from_seed_unchecked(seed).expect("32 bytes is an Ed25519 seed");
        Self { pair }
    }

    pub fn public(&self) -> VerifyKey {
        use ring::signature::KeyPair as _;
        VerifyKey(
            self.pair
                .public_key()
                .as_ref()
                .try_into()
                .unwrap_or([0; 32]),
        )
    }

    pub fn sign(&self, domain: &str, message: &[u8]) -> Signature {
        let framed = digest(domain, message);
        Signature(
            self.pair
                .sign(&framed.0)
                .as_ref()
                .try_into()
                .unwrap_or([0; 64]),
        )
    }
}

/// The secret that names a person's record and opens it at rest. Sent with
/// each request; never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Finder(Zeroizing<[u8; 32]>);

impl fmt::Debug for Finder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Finder(..)")
    }
}

impl Finder {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    pub fn expose(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn leaf(&self) -> LeafName {
        LeafName(digest(domain::LEAF_NAME, &self.0[..]).0)
    }
}

/// 32 bytes from the system's source of randomness.
pub fn random() -> Result<Zeroizing<[u8; 32]>, String> {
    use ring::rand::SecureRandom as _;
    let mut out = Zeroizing::new([0; 32]);
    ring::rand::SystemRandom::new()
        .fill(&mut out[..])
        .map_err(|_| "the system gave no random bytes".to_owned())?;
    Ok(out)
}

/// HKDF-SHA-256 of `secret`, 32 bytes.
pub fn derive(secret: &[u8], salt: &[u8], info: &[u8]) -> Zeroizing<[u8; 32]> {
    struct Len32;
    impl ring::hkdf::KeyType for Len32 {
        fn len(&self) -> usize {
            32
        }
    }
    let mut out = Zeroizing::new([0; 32]);
    let prk = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, salt).extract(secret);
    let info = [info];
    // 32 bytes is always within HKDF-SHA-256's limit.
    if let Ok(okm) = prk.expand(&info, Len32) {
        let _ = okm.fill(&mut out[..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_holds_under_its_own_domain_only() {
        let key = SignKey::from_seed(&[7; 32]);
        let sig = key.sign(domain::OP, b"hello");
        assert!(key.public().verifies(domain::OP, b"hello", &sig));
        assert!(!key.public().verifies(domain::ROW, b"hello", &sig));
        assert!(!key.public().verifies(domain::OP, b"hellp", &sig));
    }

    #[test]
    fn the_framing_is_the_identity_librarys() {
        // SHA-256 of "isonomic-id/v1/backup-op\0abc".
        let mut plain = b"isonomic-id/v1/backup-op\0".to_vec();
        plain.extend_from_slice(b"abc");
        assert_eq!(digest(domain::OP, b"abc").0, sha256(&plain));
    }
}
