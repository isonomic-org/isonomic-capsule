// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Providers' keys by handle. The providers file keeps a [`KeyHandle`]
//! for each provider, never the key; the key is in the engine's vault
//! under that name, and is read from it for every request.
//!
//! - **The handle** of the provider `<id>` is `provider:<id>`, the name
//!   its key has always been kept under, so a key kept before is found
//!   unchanged. A handle of any other shape is refused: an edited file
//!   cannot point a provider at another secret.
//! - **A key that could not be deleted** (the key store refused) leaves
//!   its handle orphaned. Orphaned handles are kept in the providers file
//!   and deleted again later; no new provider is given one until then.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use vault::Vault;

use crate::provider_rules::slug;

/// Where a provider's key is in the vault. It names the key, and is not
/// the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KeyHandle(String);

impl KeyHandle {
    /// The handle of the provider `id`'s key.
    pub fn of(id: &str) -> Self {
        Self(vault::names::provider_key(id))
    }

    /// The name it is kept under in the vault.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether it is the handle of a provider whose id is a valid one.
    pub(crate) fn is_valid(&self) -> bool {
        let prefix = vault::names::provider_key("");
        self.0
            .strip_prefix(&prefix)
            .is_some_and(|id| !id.is_empty() && slug(id) == id)
    }
}

/// The vault, read and written by handle, and the handles whose key could
/// not be deleted yet.
pub(crate) struct Keys {
    vault: Arc<dyn Vault>,
    orphaned: Mutex<Vec<KeyHandle>>,
}

impl Keys {
    /// Keys in `vault`, with the handles `orphaned` still to delete. An
    /// orphaned handle of the wrong shape is dropped, never deleted.
    pub(crate) fn new(vault: Arc<dyn Vault>, orphaned: Vec<KeyHandle>) -> Self {
        let orphaned = orphaned.into_iter().filter(KeyHandle::is_valid).collect();
        Self {
            vault,
            orphaned: Mutex::new(orphaned),
        }
    }

    fn orphans(&self) -> std::sync::MutexGuard<'_, Vec<KeyHandle>> {
        self.orphaned.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The key `handle` names, read now; `None` when it is gone.
    pub(crate) fn resolve(&self, handle: &KeyHandle) -> Option<String> {
        let key = self.vault.get(handle.as_str()).ok().flatten()?;
        String::from_utf8(key).ok()
    }

    /// Keep `key` under `handle`.
    pub(crate) fn keep(&self, handle: &KeyHandle, key: &str) -> Result<(), ()> {
        self.vault
            .set(handle.as_str(), key.as_bytes())
            .map_err(|_| ())
    }

    /// Delete the key `handle` names. When the vault refuses, the handle
    /// is orphaned, to be deleted again by [`Keys::retry`]; `false` then.
    pub(crate) fn forget(&self, handle: &KeyHandle) -> bool {
        if self.vault.delete(handle.as_str()).is_ok() {
            return true;
        }
        capsule_core::log::line(&format!(
            "providers: {} could not be deleted; it is tried again later",
            handle.as_str()
        ));
        let mut orphans = self.orphans();
        if !orphans.contains(handle) {
            orphans.push(handle.clone());
        }
        false
    }

    /// Try to delete every orphaned handle's key again. `true` when the
    /// list changed (and the providers file should be saved).
    pub(crate) fn retry(&self) -> bool {
        let mut orphans = self.orphans();
        let before = orphans.len();
        orphans.retain(|handle| self.vault.delete(handle.as_str()).is_err());
        let deleted = before - orphans.len();
        if deleted > 0 {
            capsule_core::log::line(&format!("providers: {deleted} orphaned key(s) deleted"));
        }
        deleted > 0
    }

    /// The handles still to delete.
    pub(crate) fn orphaned(&self) -> Vec<KeyHandle> {
        self.orphans().clone()
    }

    /// Whether `handle` is still to delete: no new provider may take it.
    pub(crate) fn is_orphaned(&self, handle: &KeyHandle) -> bool {
        self.orphans().contains(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_is_the_name_the_key_was_always_kept_under() {
        assert_eq!(KeyHandle::of("example").as_str(), "provider:example");
        assert!(KeyHandle::of("example-2").is_valid());
        for bad in ["provider:", "provider:Not/An-Id", "c1:token", "example"] {
            assert!(!KeyHandle(bad.into()).is_valid(), "{bad}");
        }
    }

    #[test]
    fn an_orphaned_handle_of_another_shape_is_never_deleted() {
        let vault = Arc::new(vault::MemoryVault::default());
        vault.set("c1:token", b"token").unwrap();
        let keys = Keys::new(vault.clone(), vec![KeyHandle("c1:token".into())]);
        assert!(keys.orphaned().is_empty());
        assert!(!keys.retry());
        assert!(vault.get("c1:token").unwrap().is_some());
    }
}
