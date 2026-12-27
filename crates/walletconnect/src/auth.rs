// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The relay's client authentication: a JWT signed with an Ed25519 client
//! key, whose issuer is the key as a `did:key`.
//!
//! Header `{"alg":"EdDSA","typ":"JWT"}`; claims `iss` (the `did:key`),
//! `sub` (a random nonce), `aud` (the relay's address), `iat` and `exp`, in
//! Unix seconds. Each part is base64url without padding, and the signature
//! is over `header.claims`. A new key is made for each pairing, so nothing
//! links two sign-ins on the relay.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::signature::{Ed25519KeyPair, KeyPair as _, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};

use crate::crypto::{hex, random};
use crate::Error;

/// How long a token counts, in seconds: a day, as WalletConnect's own
/// clients make it.
pub const TTL: u64 = 86_400;

/// The multicodec prefix of an Ed25519 public key.
const ED25519_PREFIX: [u8; 2] = [0xed, 0x01];

/// The claims of a relay token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    pub iss: String,
    pub sub: String,
    pub aud: String,
    pub iat: u64,
    pub exp: u64,
}

/// A client key for the relay.
pub struct ClientKey(Ed25519KeyPair);

impl ClientKey {
    pub fn generate() -> Result<Self, Error> {
        Ok(Self::from_seed(&random::<32>()?))
    }

    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self(Ed25519KeyPair::from_seed_unchecked(seed).expect("any 32 bytes are a seed"))
    }

    /// The client's ID: its public key as a `did:key`.
    pub fn did(&self) -> String {
        did_key(self.0.public_key().as_ref().try_into().expect("32 bytes"))
    }

    /// A token for the relay at `aud`, issued at `iat`.
    pub fn token(&self, aud: &str, iat: u64) -> Result<String, Error> {
        let claims = Claims {
            iss: self.did(),
            sub: hex(&random::<32>()?),
            aud: aud.to_string(),
            iat,
            exp: iat + TTL,
        };
        let header = part(br#"{"alg":"EdDSA","typ":"JWT"}"#);
        let body = part(&serde_json::to_vec(&claims).expect("plain fields serialize"));
        let signed = format!("{header}.{body}");
        let signature = part(self.0.sign(signed.as_bytes()).as_ref());
        Ok(format!("{signed}.{signature}"))
    }
}

fn part(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `key` as a `did:key`: `z` and the base58btc of the multicodec prefix and
/// the key.
pub fn did_key(key: &[u8; 32]) -> String {
    let mut bytes = ED25519_PREFIX.to_vec();
    bytes.extend_from_slice(key);
    format!("did:key:z{}", base58(&bytes))
}

/// The Ed25519 key a `did:key` names.
pub fn did_key_public(did: &str) -> Option<[u8; 32]> {
    let bytes = unbase58(did.strip_prefix("did:key:z")?)?;
    let key = bytes.strip_prefix(&ED25519_PREFIX)?;
    key.try_into().ok()
}

/// The claims of `token` if its signature is its issuer's. Used by the
/// stand-in relay; the dates are left to the caller.
pub fn verify(token: &str) -> Option<Claims> {
    let mut parts = token.split('.');
    let (header, body, signature) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let read: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).ok()?).ok()?;
    if read["alg"] != "EdDSA" || read["typ"] != "JWT" {
        return None;
    }
    let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body).ok()?).ok()?;
    let key = did_key_public(&claims.iss)?;
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    let signed = format!("{header}.{body}");
    UnparsedPublicKey::new(&ED25519, key)
        .verify(signed.as_bytes(), &signature)
        .ok()?;
    Some(claims)
}

const ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// Bitcoin's base58 of `bytes`.
fn base58(bytes: &[u8]) -> String {
    let zeros = bytes.iter().take_while(|b| **b == 0).count();
    // Digits in base 58, least significant first.
    let mut digits: Vec<u8> = Vec::new();
    for byte in &bytes[zeros..] {
        let mut carry = u32::from(*byte);
        for digit in &mut digits {
            carry += u32::from(*digit) << 8;
            *digit = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let ones = std::iter::repeat_n('1', zeros);
    ones.chain(
        digits
            .iter()
            .rev()
            .map(|d| char::from(ALPHABET[usize::from(*d)])),
    )
    .collect()
}

fn unbase58(text: &str) -> Option<Vec<u8>> {
    let ones = text.bytes().take_while(|b| *b == b'1').count();
    // Bytes, least significant first.
    let mut bytes: Vec<u8> = Vec::new();
    for c in text.bytes().skip(ones) {
        let mut carry = ALPHABET.iter().position(|a| *a == c)? as u32;
        for byte in &mut bytes {
            carry += u32::from(*byte) * 58;
            *byte = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            bytes.push((carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    let mut out = vec![0u8; ones];
    out.extend(bytes.iter().rev());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base58_goes_both_ways() {
        for bytes in [&b""[..], b"\0\0abc", b"hello world", &[0xff; 34]] {
            assert_eq!(unbase58(&base58(bytes)).unwrap(), bytes);
        }
        // Bitcoin's own example.
        assert_eq!(base58(b"hello world"), "StV1DL6CwTryKyV");
        assert!(unbase58("0OIl").is_none());
    }

    #[test]
    fn a_token_verifies_and_a_changed_one_does_not() {
        let key = ClientKey::from_seed(&[3; 32]);
        let token = key.token("wss://relay.example", 1_800_000_000).unwrap();
        let claims = verify(&token).unwrap();
        assert_eq!(claims.iss, key.did());
        assert_eq!(
            (claims.aud.as_str(), claims.exp),
            ("wss://relay.example", 1_800_086_400)
        );
        assert_eq!(claims.sub.len(), 64);
        let other = ClientKey::from_seed(&[4; 32]).token("wss://relay.example", 1);
        let (mine, theirs) = (token.rsplit_once('.').unwrap(), other.unwrap());
        let forged = format!("{}.{}", mine.0, theirs.rsplit_once('.').unwrap().1);
        assert!(verify(&forged).is_none());
        assert!(verify("a.b").is_none());
    }
}
