// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Digests and names as Vault frames them: the identity library's rule
//! (`SHA-256("isonomic-id/v1/" ‖ domain ‖ 0 ‖ message)`) under its backup
//! domains, and the two names of Vault's own beside them, the finder and
//! the stream of heads ([`domain`]).

use std::fmt;

use id_core::PublicKey;
use ring::digest::SHA256;
use zeroize::Zeroizing;

use crate::codec::{In, Malformed, Out, Put, Take};

/// The names that keep one kind of digest or signature apart from another.
pub mod domain {
    pub use id_core::backup::{LEAF_NAME, OP, OP_BODY, POINTER, WRAPS};
    /// Vault's own, until the library's streams take a Capsule's 32-byte
    /// name: the digest of a head row and the checkpoint over the newest.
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

        impl From<id_core::Digest> for $name {
            fn from(d: id_core::Digest) -> Self {
                Self(*d.as_bytes())
            }
        }

        impl From<$name> for id_core::Digest {
            fn from(d: $name) -> Self {
                id_core::Digest::from_bytes(d.0)
            }
        }
    };
}

bytes32!(
    /// A framed SHA-256.
    Digest
);
bytes32!(
    /// The fingerprint of a public key, as the library takes it.
    Fingerprint
);
bytes32!(
    /// The public name of a person's record, made from the finder.
    LeafName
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
    id_core::Digest::of(domain, message).into()
}

/// The fingerprint of `key`.
pub fn fingerprint(key: &PublicKey) -> Fingerprint {
    key.fingerprint().into()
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

    /// A new one, for a record opened now.
    pub fn random() -> Result<Self, String> {
        random().map(Self)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digests_follow_the_librarys_rule_and_keep_domains_apart() {
        let framed = sha256(&[b"isonomic-id/v1/backup-op\0".as_slice(), b"hello"].concat());
        assert_eq!(digest(domain::OP, b"hello").0, framed);
        assert_ne!(digest(domain::OP, b"hello"), digest(domain::ROW, b"hello"));
    }

    #[test]
    fn a_finder_names_its_leaf_and_is_never_printed() {
        let finder = Finder::new([3; 32]);
        assert_eq!(finder.leaf(), Finder::new([3; 32]).leaf());
        assert_ne!(finder.leaf(), Finder::new([4; 32]).leaf());
        assert_eq!(format!("{finder:?}"), "Finder(..)");
    }
}
