// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The key stores an ID is made with: the computer's, or memory for tests.

use std::sync::Arc;

use crate::{Backend, OpenBackend};

/// What a person reads when this computer cannot make an ID.
pub const NO_KEY_STORE: &str =
    "Isonomic IDs are made with your computer's key store, and this computer has none Isonomic can use.";

/// The backend the engine uses: the computer's key store, or none.
///
/// On Linux, the desktop's secret service on the engine's session bus
/// ([`crate::secret_service_backend`]), opened when the ID is first needed.
pub fn system_backend() -> OpenBackend {
    #[cfg(target_os = "macos")]
    {
        Box::new(|| {
            let keys = id_keys::MacKeyStore::new();
            let p256 = keys.p256_protection();
            Ok(Backend {
                keys: Arc::new(keys),
                secrets: Arc::new(vault::Keychain::IDENTITY),
                p256,
            })
        })
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(|| {
            let address = std::env::var(vault::BUS_ADDRESS_ENV).unwrap_or_default();
            crate::vault_keys::secret_service_backend(&address)
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Box::new(|| Err(NO_KEY_STORE.to_string()))
    }
}

/// The identity library's in-memory stores, for tests: an ID made with it
/// lasts only while the process does, though its log stays in the Capsule.
pub fn memory_backend() -> OpenBackend {
    let keys: Arc<dyn id_keys::KeyStore> = Arc::new(id_keys::MemoryKeyStore::new());
    let secrets: Arc<dyn vault::Vault> = Arc::new(vault::MemoryVault::default());
    Box::new(move || {
        Ok(Backend {
            keys: Arc::clone(&keys),
            secrets: Arc::clone(&secrets),
            p256: id_keys::Protection::Memory,
        })
    })
}
