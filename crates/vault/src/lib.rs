// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where the engine keeps small secrets by name: a connection's token or
//! sign-in, a remote model provider's key, the ID's recovery seed, a
//! remote host's key. One [`Vault`] for all of them.
//!
//! - **On a Mac** the secrets are in the login keychain ([`Keychain`]),
//!   under the service and account names each store has always used, so a
//!   secret kept before is read unchanged.
//! - **Elsewhere, and for a scratch Capsule**, they are in memory
//!   ([`MemoryVault`]): they last one run and are gone after a restart.
//!
//! Nothing here encrypts a secret itself: the key store keeps it.

use std::sync::Arc;

mod host;
mod keychain;
mod memory;
pub mod names;

pub use host::{HostKeyError, HostKeys};
pub use keychain::Keychain;
pub use memory::MemoryVault;

/// A small secret store, by name. Values are bytes.
pub trait Vault: Send + Sync {
    /// The secret kept under `name`, if any.
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, String>;
    /// Keep `value` under `name`, replacing what was there.
    fn set(&self, name: &str, value: &[u8]) -> Result<(), String>;
    /// Forget what is kept under `name`; nothing kept is fine.
    fn delete(&self, name: &str) -> Result<(), String>;
    /// Keep `value` under `name` only if nothing is kept there yet: a
    /// second put is refused and leaves the first in place.
    fn put_once(&self, name: &str, value: &[u8]) -> Result<(), String> {
        if self.get(name)?.is_some() {
            return Err(names::already_kept(name));
        }
        self.set(name, value)
    }
}

/// Where the engine keeps its secrets: the login keychain on a Mac (under
/// the connections' service, beside the provider keys); in memory
/// elsewhere and for a scratch Capsule, so they last one run.
pub fn engine(scratch: bool) -> Arc<dyn Vault> {
    #[cfg(target_os = "macos")]
    let vault: Arc<dyn Vault> = match scratch {
        true => Arc::new(MemoryVault::default()),
        false => Arc::new(Keychain::CONNECTIONS),
    };
    #[cfg(not(target_os = "macos"))]
    let vault: Arc<dyn Vault> = {
        let _ = scratch;
        Arc::new(MemoryVault::default())
    };
    vault
}
