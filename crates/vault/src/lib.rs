// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where the engine keeps small secrets by name: a connection's token or
//! sign-in, a remote model provider's key, the ID's recovery seed, a
//! remote host's key. One [`Vault`] for all of them.
//!
//! - **On a Mac** the secrets are in the login keychain ([`Keychain`]),
//!   under the service and account names each store has always used, so a
//!   secret kept before is read unchanged.
//! - **On Linux** they are in the desktop's secret service
//!   ([`SecretService`]), reached over the session bus with the small
//!   client in [`dbus`], under the same service and account names. With
//!   no session bus, or no secret service answering on it, they are in
//!   memory and the engine says so in its log.
//! - **For a scratch Capsule, and anywhere else**, they are in memory
//!   ([`MemoryVault`]): they last one run and are gone after a restart.
//!
//! Nothing here encrypts a secret itself: the key store keeps it.

use std::sync::Arc;

#[cfg(unix)]
#[doc(hidden)]
pub mod dbus;
mod host;
mod keychain;
mod memory;
pub mod names;
#[cfg(unix)]
mod secret_service;

pub use host::{HostKeyError, HostKeys};
pub use keychain::Keychain;
pub use memory::MemoryVault;
#[cfg(unix)]
pub use secret_service::{SecretService, Waits, LOCKED, NOT_ANSWERING};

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

/// The variable the session bus address is read from: the desktop's own,
/// in the environment the engine was started with.
pub const BUS_ADDRESS_ENV: &str = "DBUS_SESSION_BUS_ADDRESS";

/// Where the engine keeps its secrets, and a note for its log when they
/// are in memory though the computer's key store was wanted. Reads the
/// session bus address from the engine's own environment; see [`choose`].
pub fn engine(scratch: bool) -> (Arc<dyn Vault>, Option<String>) {
    let address = std::env::var(BUS_ADDRESS_ENV).ok();
    choose(scratch, address.as_deref())
}

/// Where the engine keeps its secrets: in memory for a scratch Capsule;
/// otherwise the login keychain on a Mac (under the connections' service,
/// beside the provider keys) and, on Linux, the desktop's secret service
/// on the session bus at `bus_address`. When there is no address, or no
/// secret service answers there (within [`Waits::open`], so a hung one
/// holds the start up for seconds at most), the secrets are in memory for
/// this run and the note says why.
pub fn choose(scratch: bool, bus_address: Option<&str>) -> (Arc<dyn Vault>, Option<String>) {
    if scratch {
        return (Arc::new(MemoryVault::default()), None);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = bus_address;
        (Arc::new(Keychain::CONNECTIONS), None)
    }
    #[cfg(target_os = "linux")]
    {
        let memory = |why: String| -> (Arc<dyn Vault>, Option<String>) {
            let note = format!("secrets are kept in memory for this run only: {why}");
            (Arc::new(MemoryVault::default()), Some(note))
        };
        match bus_address.filter(|a| !a.trim().is_empty()) {
            None => memory(format!("no session bus ({BUS_ADDRESS_ENV} is not set)")),
            Some(address) => match SecretService::open(address) {
                Ok(service) => (Arc::new(service), None),
                Err(e) => memory(format!("the desktop's secret service did not answer ({e})")),
            },
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = bus_address;
        (Arc::new(MemoryVault::default()), None)
    }
}
