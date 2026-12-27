// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A pairing: a random key, its topic, and the `wc:` address a wallet
//! scans (ERC-1328, WalletConnect's pairing URI):
//!
//! `wc:<topic>@2?relay-protocol=irn&symKey=<hex>&expiryTimestamp=<unix>&methods=[wc_sessionPropose],[wc_sessionRequest]`

use crate::crypto::{hex, random, topic, unhex32, SymKey};
use crate::Error;

/// How long a pairing waits for a wallet, in seconds.
pub const PAIRING_TTL: u64 = 300;

/// The methods a pairing says it is for, grouped as the URI writes them.
pub const METHODS: &str = "[wc_sessionPropose],[wc_sessionRequest]";

/// A pairing made here.
#[derive(Clone)]
pub struct Pairing {
    pub key: SymKey,
    pub topic: String,
    /// The last second it counts, in Unix time.
    pub expires_at: u64,
}

impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The key is the pairing's secret.
        f.debug_struct("Pairing")
            .field("topic", &self.topic)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl Pairing {
    /// A new pairing at Unix time `now`.
    pub fn new(now: u64) -> Result<Self, Error> {
        Ok(Self::with_key(random::<32>()?, now))
    }

    pub fn with_key(key: SymKey, now: u64) -> Self {
        Self {
            topic: topic(&key),
            key,
            expires_at: now + PAIRING_TTL,
        }
    }

    /// The address to draw as a QR code. It holds the pairing's key: show
    /// it, never log it.
    pub fn uri(&self) -> String {
        format!(
            "wc:{}@2?relay-protocol=irn&symKey={}&expiryTimestamp={}&methods={METHODS}",
            self.topic,
            hex(&self.key),
            self.expires_at
        )
    }

    /// Reads a `wc:` address, as a wallet does. The key's topic must be the
    /// topic it names.
    pub fn parse(uri: &str) -> Option<Self> {
        let rest = uri.strip_prefix("wc:")?;
        let (path, query) = rest.split_once('?')?;
        let (topic, version) = path.split_once('@')?;
        if version != "2" {
            return None;
        }
        let mut key = None;
        let mut expires_at = None;
        let mut irn = false;
        for pair in query.split('&') {
            match pair.split_once('=')? {
                ("symKey", value) => key = unhex32(value),
                ("expiryTimestamp", value) => expires_at = value.parse().ok(),
                ("relay-protocol", value) => irn = value == "irn",
                _ => {}
            }
        }
        let key = key?;
        let pairing = Self {
            topic: crate::crypto::topic(&key),
            key,
            expires_at: expires_at?,
        };
        (irn && pairing.topic == topic).then_some(pairing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_uri_names_the_key_its_topic_and_its_end() {
        let pairing = Pairing::with_key([0x11; 32], 1_800_000_000);
        let uri = pairing.uri();
        assert!(uri.starts_with(&format!(
            "wc:{}@2?relay-protocol=irn&symKey=",
            pairing.topic
        )));
        assert!(uri.contains(&format!("symKey={}", "11".repeat(32))));
        assert!(uri.contains("&expiryTimestamp=1800000300&"));
        assert!(uri.ends_with("&methods=[wc_sessionPropose],[wc_sessionRequest]"));
        assert_eq!(pairing.expires_at, 1_800_000_300);

        let read = Pairing::parse(&uri).unwrap();
        assert_eq!(
            (read.key, &read.topic, read.expires_at),
            ([0x11; 32], &pairing.topic, 1_800_000_300)
        );
        assert!(format!("{read:?}").find("11111111").is_none());
    }

    #[test]
    fn a_uri_whose_topic_is_not_its_keys_is_refused() {
        let uri = Pairing::with_key([0x11; 32], 0).uri();
        let other = Pairing::with_key([0x22; 32], 0).topic;
        let topic = Pairing::with_key([0x11; 32], 0).topic;
        assert!(Pairing::parse(&uri.replace(&topic, &other)).is_none());
        assert!(Pairing::parse(&uri.replace("@2", "@1")).is_none());
        assert!(Pairing::parse(&uri.replace("irn", "other")).is_none());
        assert!(Pairing::parse("wc:abc").is_none());
    }
}
