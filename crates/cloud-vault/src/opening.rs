// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What finds and guards a person's record: the public parts of the
//! backup root (`id_backup::Root`) that Vault and this client keep.
//!
//! The root itself comes from the owner wallet's signature and is kept in
//! memory only while it is used. Vault keeps the public half of its
//! backup-auth key, which alone may undo and purge, and its find value as
//! the lookup name. The record's finder is sealed to the root's X25519
//! key as the pointer, so the root finds the record when no computer is
//! left; the Capsules' labels are sealed to it the same way.

use id_backup::hpke::{self, Kem, Sealed};
use id_backup::Root;
use id_core::{PublicKey, Signer as _};
use zeroize::Zeroizing;

use crate::codec::{In, Out};
use crate::keys::digest;

/// What the pointer and a label are sealed under, apart from each other.
const POINTER_INFO: &[u8] = b"isonomic-capsule/cloud-vault/pointer";
const LABEL_INFO: &[u8] = b"isonomic-capsule/cloud-vault/label";
/// HPKE's X25519 key and a sealed secret of a few hundred bytes at most.
const MAX_ENC: usize = 64;
const MAX_SEALED: usize = 1024;

/// The public parts of a root: all a computer needs to open a record and
/// to check what its backup-auth key signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opening {
    /// [`Root::find`].
    pub lookup_name: [u8; 32],
    /// The X25519 public key of [`Root::wrap_key`].
    pub wrap: [u8; 32],
    /// The public half of [`Root::auth`].
    pub auth: PublicKey,
}

/// Which of the two things sealed to a root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sealing {
    /// The record's finder.
    Pointer,
    /// A Capsule's name.
    Label,
}

impl Sealing {
    fn info(self) -> &'static [u8] {
        match self {
            Self::Pointer => POINTER_INFO,
            Self::Label => LABEL_INFO,
        }
    }
}

impl Opening {
    pub fn of(root: &Root) -> Self {
        let wrap = hpke::Agreement::public_key(&root.wrap_key());
        Self {
            lookup_name: root.find(),
            // An X25519 public key is 32 bytes.
            wrap: wrap.try_into().unwrap_or([0; 32]),
            auth: root.auth().public_key(),
        }
    }

    /// `secret` sealed to the root, for `what`.
    pub fn seal(&self, what: Sealing, secret: &[u8]) -> Result<Vec<u8>, String> {
        let sealed = hpke::seal((Kem::X25519, &self.wrap), (what.info(), &[]), secret)
            .ok_or("the backup root's key is no good")?;
        Ok(Out::new()
            .bytes(&sealed.enc)
            .bytes(&sealed.ciphertext)
            .done())
    }
}

/// What `blob` holds for `what`, opened by `root`, or None when it is not
/// sealed to it.
pub fn open(blob: &[u8], what: Sealing, root: &Root) -> Option<Zeroizing<Vec<u8>>> {
    let mut from = In::new(blob);
    let sealed = Sealed {
        enc: from.bytes(MAX_ENC).ok()?,
        ciphertext: from.bytes(MAX_SEALED).ok()?,
    };
    from.end().ok()?;
    hpke::open(&root.wrap_key(), &sealed, (what.info(), &[]))
}

/// The name of a Capsule at Vault: the digest of the engine's name for it.
pub fn capsule_id(name: &str) -> [u8; 32] {
    digest("isonomic-capsule/cloud-vault/capsule", name.as_bytes()).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_sealed_to_a_root_opens_with_it_alone_and_for_its_own_use() {
        let root = Root::of_kit_seed(&[5; 32]);
        let opening = Opening::of(&root);
        assert_eq!(opening.lookup_name, root.find());
        let blob = opening.seal(Sealing::Pointer, b"finder").unwrap();
        assert_eq!(
            open(&blob, Sealing::Pointer, &root).unwrap().as_slice(),
            b"finder"
        );
        assert!(open(&blob, Sealing::Label, &root).is_none());
        assert!(open(&blob, Sealing::Pointer, &Root::of_kit_seed(&[6; 32])).is_none());
        assert!(open(&blob[1..], Sealing::Pointer, &root).is_none());
    }
}
