// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The keys of the remote hosts a Capsule runs work on, one per host,
//! named for the Capsule (see [`crate::names::host_key`]). A host with no
//! key kept is refused in plain words, never treated as an empty key.

use std::fmt;
use std::sync::Arc;

use crate::{names, Vault};

/// Why a host's key could not be had.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostKeyError {
    /// No key is kept for the host.
    Missing { host: String },
    /// The host's id is empty or holds a `/`.
    BadHost,
    /// The key store refused.
    Store(String),
}

impl fmt::Display for HostKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostKeyError::Missing { host } => write!(f, "no key is kept for the host {host}"),
            HostKeyError::BadHost => write!(f, "a host id must not be empty or hold a /"),
            HostKeyError::Store(e) => write!(f, "the key store refused: {e}"),
        }
    }
}

impl std::error::Error for HostKeyError {}

/// The remote host keys of one Capsule.
#[derive(Clone)]
pub struct HostKeys {
    vault: Arc<dyn Vault>,
    capsule_id: String,
}

impl HostKeys {
    pub fn new(vault: Arc<dyn Vault>, capsule_id: impl Into<String>) -> Self {
        Self {
            vault,
            capsule_id: capsule_id.into(),
        }
    }

    fn name(&self, host: &str) -> Result<String, HostKeyError> {
        if host.is_empty() || host.contains('/') {
            return Err(HostKeyError::BadHost);
        }
        Ok(names::host_key(&self.capsule_id, host))
    }

    /// The key kept for `host`; none kept is [`HostKeyError::Missing`].
    pub fn get(&self, host: &str) -> Result<zeroize::Zeroizing<Vec<u8>>, HostKeyError> {
        match self.vault.get(&self.name(host)?) {
            Ok(Some(key)) => Ok(zeroize::Zeroizing::new(key)),
            Ok(None) => Err(HostKeyError::Missing { host: host.into() }),
            Err(e) => Err(HostKeyError::Store(e)),
        }
    }

    /// Keep `key` for `host`, replacing the one kept before.
    pub fn set(&self, host: &str, key: &[u8]) -> Result<(), HostKeyError> {
        self.vault
            .set(&self.name(host)?, key)
            .map_err(HostKeyError::Store)
    }

    /// Forget `host`'s key; none kept is fine.
    pub fn delete(&self, host: &str) -> Result<(), HostKeyError> {
        self.vault
            .delete(&self.name(host)?)
            .map_err(HostKeyError::Store)
    }
}
