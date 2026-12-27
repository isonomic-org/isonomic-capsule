// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Sealing a secret to several readers, each by an X25519 public key: the
//! form of the pointer (the finder, for the opening key and this computer)
//! and of a Capsule's label. Vault keeps these bytes and never opens them,
//! so the form is the engine's own.
//!
//! One part per reader: a new X25519 key, and the secret under
//! ChaCha20-Poly1305 with a key from HKDF-SHA-256 over the shared secret,
//! the new key and the reader's.

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::codec::{In, Out};
use crate::keys::{derive, random};

const VERSION: u8 = 1;
const INFO: &[u8] = b"isonomic-capsule/cloud-vault/sealed/v1";
/// The most readers a list holds, and the longest secret in it.
const READERS: usize = 64;
const SECRET: usize = 4096;

/// An X25519 private key that secrets are sealed to.
#[derive(Clone)]
pub struct OpenKey(StaticSecret);

impl OpenKey {
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self(StaticSecret::from(*seed))
    }

    pub fn public(&self) -> [u8; 32] {
        PublicKey::from(&self.0).to_bytes()
    }
}

fn cipher(shared: &[u8; 32], sender: &[u8; 32], reader: &[u8; 32]) -> LessSafeKey {
    let salt = [&sender[..], &reader[..]].concat();
    let key = derive(shared, &salt, INFO);
    // ChaCha20-Poly1305 takes any 32 bytes.
    LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &key[..]).expect("a 32-byte key"))
}

/// `secret` sealed to each of `readers`.
pub fn seal_list(secret: &[u8], readers: &[[u8; 32]]) -> Result<Vec<u8>, String> {
    let mut out = Out::new();
    out.u8(VERSION).len(readers.len());
    for reader in readers {
        let sender = StaticSecret::from(*random()?);
        let from = PublicKey::from(&sender).to_bytes();
        let shared = Zeroizing::new(sender.diffie_hellman(&PublicKey::from(*reader)).to_bytes());
        let mut sealed = secret.to_vec();
        cipher(&shared, &from, reader)
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key([0; 12]),
                Aad::empty(),
                &mut sealed,
            )
            .map_err(|_| "a secret could not be sealed".to_owned())?;
        out.raw(reader).raw(&from).bytes(&sealed);
    }
    Ok(out.done())
}

/// The part of `list` sealed to `key`, opened. None when there is none, or
/// it doesn't open.
pub fn open_list(list: &[u8], key: &OpenKey) -> Option<Zeroizing<Vec<u8>>> {
    let me = key.public();
    let mut from = In::new(list);
    if from.u8().ok()? != VERSION {
        return None;
    }
    let count = usize::try_from(from.u32().ok()?).ok()?;
    for _ in 0..count.min(READERS) {
        let reader: [u8; 32] = from.array().ok()?;
        let sender: [u8; 32] = from.array().ok()?;
        let sealed = from.bytes(SECRET + 16).ok()?;
        if reader != me {
            continue;
        }
        let shared = Zeroizing::new(key.0.diffie_hellman(&PublicKey::from(sender)).to_bytes());
        let mut opened = Zeroizing::new(sealed);
        let plain = cipher(&shared, &sender, &me)
            .open_in_place(
                Nonce::assume_unique_for_key([0; 12]),
                Aad::empty(),
                &mut opened,
            )
            .ok()?
            .len();
        opened.truncate(plain);
        return Some(opened);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_reader_opens_its_own_part_and_nobody_else_does() {
        let (a, b, c) = (
            OpenKey::from_seed(&[1; 32]),
            OpenKey::from_seed(&[2; 32]),
            OpenKey::from_seed(&[3; 32]),
        );
        let list = seal_list(b"the finder", &[a.public(), b.public()]).unwrap();
        assert_eq!(&open_list(&list, &a).unwrap()[..], b"the finder");
        assert_eq!(&open_list(&list, &b).unwrap()[..], b"the finder");
        assert!(open_list(&list, &c).is_none());
    }

    #[test]
    fn a_changed_byte_does_not_open() {
        let a = OpenKey::from_seed(&[1; 32]);
        let mut list = seal_list(b"the finder", &[a.public()]).unwrap();
        let last = list.len() - 1;
        list[last] ^= 1;
        assert!(open_list(&list, &a).is_none());
    }
}
