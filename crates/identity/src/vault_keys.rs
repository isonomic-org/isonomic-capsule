// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A key store over a secret store ([`vault::Vault`]): the ID's keys on a
//! computer whose key store keeps secrets but makes no keys itself, such
//! as the desktop's secret service on Linux.
//!
//! Each key is made here and kept as one secret, its PKCS #8 bytes, under
//! `key:<label>`; the labels are kept under [`INDEX`]. Signing reads the
//! key, signs and lets the bytes go. As with the Mac's Ed25519 keys (kept
//! as keychain passwords), the private key is in the computer's key store
//! and never written anywhere else; nothing above this store sees it.

use std::sync::{Arc, Mutex};

use id_core::{KeyAlg, PublicKey};
use id_keys::{KeyError, KeyHandle, KeyStore, Protection};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, Ed25519KeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use vault::Vault;
use zeroize::Zeroizing;

/// Where the labels of the keys kept are.
pub const INDEX: &str = "keys";

/// The name a key is kept under.
pub fn key_name(label: &str) -> String {
    format!("key:{label}")
}

/// Keys kept as secrets in a [`Vault`].
pub struct VaultKeyStore {
    vault: Arc<dyn Vault>,
    rng: SystemRandom,
    /// One change to the index at a time.
    index: Mutex<()>,
}

impl VaultKeyStore {
    pub fn new(vault: Arc<dyn Vault>) -> Self {
        Self {
            vault,
            rng: SystemRandom::new(),
            index: Mutex::new(()),
        }
    }

    fn labels(&self) -> Result<Vec<String>, KeyError> {
        match self.vault.get(INDEX).map_err(KeyError::Store)? {
            None => Ok(Vec::new()),
            Some(raw) => serde_json::from_slice(&raw)
                .map_err(|_| KeyError::Store("the list of keys cannot be read".into())),
        }
    }

    fn keep_labels(&self, labels: &[String]) -> Result<(), KeyError> {
        let raw = serde_json::to_vec(labels).map_err(|e| KeyError::Store(e.to_string()))?;
        self.vault.set(INDEX, &raw).map_err(KeyError::Store)
    }

    /// The key's scheme and PKCS #8 bytes.
    fn read(&self, key: &KeyHandle) -> Result<(KeyAlg, Zeroizing<Vec<u8>>), KeyError> {
        let raw = self
            .vault
            .get(&key_name(&key.0))
            .map_err(KeyError::Store)?
            .ok_or(KeyError::NotFound)?;
        let raw = Zeroizing::new(raw);
        let (alg, pkcs8) = match raw.split_first() {
            Some((&ED25519, rest)) => (KeyAlg::Ed25519, rest),
            Some((&P256, rest)) => (KeyAlg::P256, rest),
            _ => return Err(KeyError::Store("a kept key cannot be read".into())),
        };
        Ok((alg, Zeroizing::new(pkcs8.to_vec())))
    }
}

/// The first byte of a kept key: its scheme.
const ED25519: u8 = 1;
const P256: u8 = 2;

fn unreadable<E>(_: E) -> KeyError {
    KeyError::Store("a kept key cannot be read".into())
}

impl KeyStore for VaultKeyStore {
    fn generate(&self, alg: KeyAlg, label: &str) -> Result<KeyHandle, KeyError> {
        let failed = |_| KeyError::Store("key generation failed".into());
        let (tag, pkcs8) = match alg {
            KeyAlg::Ed25519 => (
                ED25519,
                Ed25519KeyPair::generate_pkcs8(&self.rng).map_err(failed)?,
            ),
            KeyAlg::P256 => (
                P256,
                EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &self.rng)
                    .map_err(failed)?,
            ),
        };
        let mut kept = Zeroizing::new(Vec::with_capacity(1 + pkcs8.as_ref().len()));
        kept.push(tag);
        kept.extend_from_slice(pkcs8.as_ref());
        let _turn = self.index.lock().unwrap_or_else(|p| p.into_inner());
        let mut labels = self.labels()?;
        if labels.iter().any(|l| l == label) {
            return Err(KeyError::Exists);
        }
        self.vault
            .put_once(&key_name(label), &kept)
            .map_err(|_| KeyError::Exists)?;
        labels.push(label.to_string());
        if let Err(e) = self.keep_labels(&labels) {
            // Not listed, so not kept: take the key out again.
            let _ = self.vault.delete(&key_name(label));
            return Err(e);
        }
        Ok(KeyHandle(label.to_string()))
    }

    fn public_key(&self, key: &KeyHandle) -> Result<PublicKey, KeyError> {
        let (alg, pkcs8) = self.read(key)?;
        let bytes = match alg {
            KeyAlg::Ed25519 => Ed25519KeyPair::from_pkcs8(&pkcs8)
                .map_err(unreadable)?
                .public_key()
                .as_ref()
                .to_vec(),
            KeyAlg::P256 => {
                EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &self.rng)
                    .map_err(unreadable)?
                    .public_key()
                    .as_ref()
                    .to_vec()
            }
        };
        PublicKey::new(alg, bytes).map_err(|e| KeyError::Store(e.to_string()))
    }

    fn sign(&self, key: &KeyHandle, framed: &[u8]) -> Result<Vec<u8>, KeyError> {
        let (alg, pkcs8) = self.read(key)?;
        match alg {
            KeyAlg::Ed25519 => {
                let pair = Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(unreadable)?;
                Ok(pair.sign(framed).as_ref().to_vec())
            }
            KeyAlg::P256 => {
                let pair =
                    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &self.rng)
                        .map_err(unreadable)?;
                pair.sign(&self.rng, framed)
                    .map(|sig| sig.as_ref().to_vec())
                    .map_err(|_| KeyError::Store("signing failed".into()))
            }
        }
    }

    fn delete(&self, key: &KeyHandle) -> Result<(), KeyError> {
        let _turn = self.index.lock().unwrap_or_else(|p| p.into_inner());
        let mut labels = self.labels()?;
        let listed = labels.contains(&key.0);
        let kept = self
            .vault
            .get(&key_name(&key.0))
            .map_err(KeyError::Store)?
            .is_some();
        if !listed && !kept {
            return Err(KeyError::NotFound);
        }
        self.vault
            .delete(&key_name(&key.0))
            .map_err(KeyError::Store)?;
        labels.retain(|l| *l != key.0);
        self.keep_labels(&labels)
    }

    fn handles(&self) -> Vec<KeyHandle> {
        self.labels()
            .map(|labels| labels.into_iter().map(KeyHandle).collect())
            .unwrap_or_default()
    }

    fn protection(&self) -> Protection {
        Protection::OsKeychain
    }
}

/// The ID's stores in the desktop's secret service at `address`: or, with
/// no session bus or no secret service answering there,
/// [`crate::NO_KEY_STORE`] and why.
#[cfg(target_os = "linux")]
pub fn secret_service_backend(address: &str) -> Result<crate::Backend, String> {
    use crate::NO_KEY_STORE;
    if address.trim().is_empty() {
        let unset = vault::BUS_ADDRESS_ENV;
        return Err(format!(
            "{NO_KEY_STORE} (no session bus: {unset} is not set)"
        ));
    }
    let service = vault::SecretService::open_under(
        address,
        vault::Keychain::IDENTITY,
        vault::Waits::default(),
    )
    .map_err(|e| format!("{NO_KEY_STORE} (the desktop's secret service did not answer: {e})"))?;
    let secrets: Arc<dyn Vault> = Arc::new(service);
    Ok(crate::Backend {
        keys: Arc::new(VaultKeyStore::new(Arc::clone(&secrets))),
        secrets,
        p256: Protection::OsKeychain,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use id_core::Signer;
    use id_keys::StoredKey;
    use vault::MemoryVault;

    fn store() -> (Arc<dyn Vault>, Arc<VaultKeyStore>) {
        let vault: Arc<dyn Vault> = Arc::new(MemoryVault::default());
        (Arc::clone(&vault), Arc::new(VaultKeyStore::new(vault)))
    }

    #[test]
    fn a_key_made_signs_and_is_found_again_by_a_new_store() {
        let (vault, store) = store();
        for (alg, label) in [(KeyAlg::Ed25519, "root"), (KeyAlg::P256, "device")] {
            let key = StoredKey::generate(store.clone(), alg, label).unwrap();
            let signature = key.sign(&id_core::frame("test", b"msg")).unwrap();
            assert!(key.public_key().verify("test", b"msg", &signature).is_ok());
            // The same secret store, opened again after a restart.
            let again = Arc::new(VaultKeyStore::new(Arc::clone(&vault)));
            let reopened = StoredKey::open(again, KeyHandle(label.into())).unwrap();
            assert_eq!(reopened.public_key(), key.public_key());
        }
        let mut labels: Vec<_> = store.handles().into_iter().map(|h| h.0).collect();
        labels.sort();
        assert_eq!(labels, ["device", "root"]);
        assert_eq!(store.protection(), Protection::OsKeychain);
    }

    #[test]
    fn a_label_is_made_once_and_a_deleted_key_is_gone() {
        let (vault, store) = store();
        let handle = store.generate(KeyAlg::Ed25519, "root").unwrap();
        assert_eq!(
            store.generate(KeyAlg::Ed25519, "root"),
            Err(KeyError::Exists)
        );
        store.delete(&handle).unwrap();
        assert_eq!(store.sign(&handle, b"x"), Err(KeyError::NotFound));
        assert_eq!(store.delete(&handle), Err(KeyError::NotFound));
        assert!(store.handles().is_empty());
        assert_eq!(vault.get(&key_name("root")).unwrap(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn with_no_session_bus_the_id_is_refused_in_plain_words() {
        let Err(why) = crate::secret_service_backend("") else {
            panic!("no bus, no key store");
        };
        assert!(why.starts_with(crate::NO_KEY_STORE), "{why}");
        assert!(why.contains("no session bus"), "{why}");
        let Err(why) = crate::secret_service_backend("unix:path=/nonexistent/bus") else {
            panic!("nothing listening, no key store");
        };
        assert!(why.starts_with(crate::NO_KEY_STORE), "{why}");
    }

    #[test]
    fn the_private_key_is_kept_only_in_the_secret_store() {
        let (vault, store) = store();
        let key = StoredKey::generate(store, KeyAlg::Ed25519, "root").unwrap();
        let kept = vault.get(&key_name("root")).unwrap().unwrap();
        assert_eq!(kept[0], ED25519);
        // What is kept is not the public key.
        assert_ne!(&kept[1..], key.public_key().bytes.as_slice());
    }
}
