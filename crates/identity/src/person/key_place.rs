// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where this computer holds the ID's P-256 keys: in the secure chip (a
//! Mac's Secure Enclave), in the system's keychain, or in memory. The key
//! store says so when it is opened (`id_keys::MacKeyStore::p256_protection`
//! on a Mac; the secret service's store on Linux is a keychain); the
//! engine writes it down then, so a window asking later does not make the
//! engine open the key store just to answer.
//!
//! `key-places` in the Capsule's root, one line per key generation
//! (`<generation> <place>`), each written once, when that generation's
//! keys are first made or, for an ID made before this record, the first
//! time the key store is opened. It is outside `identity/` on purpose: the
//! records there move whole when an ID is set aside, and generations are
//! never reused, so a line stays true of its labels.

use std::path::{Path, PathBuf};

use id_keys::Protection;

use super::Person;

/// Where the keys are, as the engine passes it on (the account crate
/// gives it as a device's `key_store`). [`KeyPlace::as_str`] is its name
/// in `key-places`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPlace {
    /// Made in the secure chip; they can sign, and never leave it.
    SecureEnclave,
    /// Held by the system's keychain: software keys, not in a chip.
    Keychain,
    /// In the engine's memory for one run (tests, scratch Capsules).
    Memory,
}

impl KeyPlace {
    pub fn from_protection(protection: Protection) -> Self {
        match protection {
            Protection::Hardware => Self::SecureEnclave,
            Protection::OsKeychain => Self::Keychain,
            Protection::Memory => Self::Memory,
        }
    }

    /// `secure_enclave`, `keychain` or `memory`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SecureEnclave => "secure_enclave",
            Self::Keychain => "keychain",
            Self::Memory => "memory",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "secure_enclave" => Some(Self::SecureEnclave),
            "keychain" => Some(Self::Keychain),
            "memory" => Some(Self::Memory),
            _ => None,
        }
    }

    /// Whether the keys are in a chip. Anything else is said plainly.
    pub fn in_chip(self) -> bool {
        self == Self::SecureEnclave
    }
}

fn places_file(root: &Path) -> PathBuf {
    root.join("key-places")
}

/// Every generation's place written in the Capsule at `root`.
fn places(root: &Path) -> Vec<(u32, KeyPlace)> {
    let text = std::fs::read_to_string(places_file(root)).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let (generation, place) = line.trim().split_once(' ')?;
            Some((generation.parse().ok()?, KeyPlace::parse(place)?))
        })
        .collect()
}

impl Person {
    /// Where the keys of the person's current generation are, if written.
    pub fn key_place(&self) -> Option<KeyPlace> {
        let generation = self.generation();
        places(&self.root)
            .into_iter()
            .find_map(|(g, place)| (g == generation).then_some(place))
    }

    /// Write `protection` down for `generation`, unless a place is written
    /// for it already. A failure is logged only: nothing depends on it but
    /// what the window shows.
    pub(super) fn note_key_place(&self, generation: u32, protection: Protection) {
        let mut kept = places(&self.root);
        if kept.iter().any(|(g, _)| *g == generation) {
            return;
        }
        kept.push((generation, KeyPlace::from_protection(protection)));
        let text: String = kept
            .iter()
            .map(|(g, place)| format!("{g} {}\n", place.as_str()))
            .collect();
        if let Err(e) = crate::files::write_whole(&places_file(&self.root), text.as_bytes()) {
            capsule_core::log::line(&format!(
                "identity: where the keys are kept was not written ({e})"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_protection_has_its_name() {
        let named = [
            (Protection::Hardware, "secure_enclave", true),
            (Protection::OsKeychain, "keychain", false),
            (Protection::Memory, "memory", false),
        ];
        for (protection, name, chip) in named {
            let place = KeyPlace::from_protection(protection);
            assert_eq!((place.as_str(), place.in_chip()), (name, chip));
            assert_eq!(KeyPlace::parse(name), Some(place));
        }
        assert_eq!(KeyPlace::parse("floppy"), None);
    }
}
