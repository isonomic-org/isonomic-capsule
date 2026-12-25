// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The keys and the sealed envelopes of WalletConnect version 2.
//!
//! - A **symmetric key** is 32 bytes. Its **topic**, where its messages go on
//!   the relay, is the SHA-256 of the key, in lower-case hex.
//! - Two peers agree on a key with **X25519**; the key is HKDF-SHA256 of the
//!   shared secret, with no salt and no info.
//! - An **envelope** is a type byte, for type 1 the sender's X25519 public
//!   key, a 12-byte IV, and the ChaCha20-Poly1305 sealbox, all in standard
//!   base64. Type 0 is for peers that both hold the key; type 1 for a peer
//!   that has to derive it from the sender's public key first.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::rand::{SecureRandom, SystemRandom};

use crate::Error;

/// A 32-byte symmetric key.
pub type SymKey = [u8; 32];

/// An X25519 public key.
pub type PublicKey = [u8; 32];

const IV: usize = 12;

/// `n` random bytes from the system.
pub fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0u8; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Protocol("the system gave no random bytes".into()))?;
    Ok(bytes)
}

/// The topic of `key`: SHA-256 of its bytes, in lower-case hex.
pub fn topic(key: &SymKey) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, key).as_ref())
}

/// Lower-case hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes of hex text, with or without `0x`.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let text = text.strip_prefix("0x").unwrap_or(text);
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

/// 32 bytes from hex text.
pub fn unhex32(text: &str) -> Option<[u8; 32]> {
    unhex(text)?.try_into().ok()
}

/// An X25519 key pair for agreeing on a session's key.
pub struct KeyPair(x25519_dalek::StaticSecret);

impl KeyPair {
    /// A new random key pair.
    pub fn generate() -> Result<Self, Error> {
        Ok(Self::from_private(random::<32>()?))
    }

    /// The key pair of a private key, as the test vectors give it.
    pub fn from_private(private: [u8; 32]) -> Self {
        Self(x25519_dalek::StaticSecret::from(private))
    }

    pub fn public(&self) -> PublicKey {
        x25519_dalek::PublicKey::from(&self.0).to_bytes()
    }

    /// The symmetric key this pair shares with `peer`.
    pub fn derive(&self, peer: &PublicKey) -> Result<SymKey, Error> {
        let shared = self.0.diffie_hellman(&x25519_dalek::PublicKey::from(*peer));
        if !shared.was_contributory() {
            return Err(Error::Protocol("the wallet's key can't be used".into()));
        }
        Ok(hkdf(shared.as_bytes()))
    }
}

/// HKDF-SHA256 of `secret`, 32 bytes, with no salt and no info.
pub fn hkdf(secret: &[u8]) -> SymKey {
    struct Len;
    impl ring::hkdf::KeyType for Len {
        fn len(&self) -> usize {
            32
        }
    }
    let prk = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, &[]).extract(secret);
    let mut key = [0u8; 32];
    prk.expand(&[], Len)
        .and_then(|okm| okm.fill(&mut key))
        .expect("32 bytes is a length HKDF-SHA256 gives");
    key
}

fn cipher(key: &SymKey) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).expect("a 32-byte key"))
}

/// Seal `message` under `key` as a type 0 envelope, or as type 1 with
/// `sender`. A random IV unless `iv` is given (the test vectors).
pub fn seal(
    key: &SymKey,
    message: &[u8],
    sender: Option<&PublicKey>,
    iv: Option<[u8; IV]>,
) -> Result<String, Error> {
    let iv = match iv {
        Some(iv) => iv,
        None => random::<IV>()?,
    };
    let mut sealed = message.to_vec();
    cipher(key)
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(iv), Aad::empty(), &mut sealed)
        .map_err(|_| Error::Protocol("a message could not be sealed".into()))?;
    let mut out = Vec::with_capacity(1 + 32 + IV + sealed.len());
    match sender {
        None => out.push(0),
        Some(sender) => {
            out.push(1);
            out.extend_from_slice(sender);
        }
    }
    out.extend_from_slice(&iv);
    out.extend_from_slice(&sealed);
    Ok(STANDARD.encode(out))
}

/// An envelope as it arrived, not yet opened.
#[derive(Debug, PartialEq, Eq)]
pub struct Envelope {
    /// The sender's public key, for type 1.
    pub sender: Option<PublicKey>,
    iv: [u8; IV],
    sealed: Vec<u8>,
}

impl Envelope {
    /// Reads `text`; type 0 and type 1 only.
    pub fn read(text: &str) -> Result<Self, Error> {
        let bad = || Error::Protocol("a message from the relay is not an envelope".into());
        let bytes = STANDARD.decode(text.trim()).map_err(|_| bad())?;
        let (sender, rest) = match bytes.split_first().ok_or_else(bad)? {
            (0, rest) => (None, rest),
            (1, rest) if rest.len() >= 32 => {
                let (key, rest) = rest.split_at(32);
                (Some(key.try_into().expect("32 bytes")), rest)
            }
            _ => return Err(bad()),
        };
        if rest.len() < IV + 16 {
            return Err(bad());
        }
        let (iv, sealed) = rest.split_at(IV);
        Ok(Self {
            sender,
            iv: iv.try_into().expect("12 bytes"),
            sealed: sealed.to_vec(),
        })
    }

    /// The message, opened with `key`.
    pub fn open(&self, key: &SymKey) -> Result<Vec<u8>, Error> {
        let mut sealed = self.sealed.clone();
        let nonce = Nonce::assume_unique_for_key(self.iv);
        let opened = cipher(key)
            .open_in_place(nonce, Aad::empty(), &mut sealed)
            .map_err(|_| Error::Protocol("a message did not open with its key".into()))?;
        Ok(opened.to_vec())
    }
}

/// Open `text` with `key`.
pub fn open(key: &SymKey, text: &str) -> Result<Vec<u8>, Error> {
    Envelope::read(text)?.open(key)
}

#[cfg(test)]
mod tests {
    use super::unhex;

    #[test]
    fn hex_takes_hex_digits_only() {
        assert_eq!(unhex("0x0aFf"), Some(vec![0x0a, 0xff]));
        assert_eq!(unhex(""), Some(vec![]));
        for wrong in ["+f", "0x+f0a", "0g", "abc", "é0"] {
            assert_eq!(unhex(wrong), None, "{wrong}");
        }
    }
}
