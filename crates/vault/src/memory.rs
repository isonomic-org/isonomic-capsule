// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Secrets in process memory: for tests, a scratch Capsule and a computer
//! with no key store. A kept value is zeroed when it is replaced, deleted
//! or dropped with the store.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use zeroize::Zeroizing;

use crate::{names, Vault};

/// Secrets in memory, gone when the process ends.
#[derive(Default)]
pub struct MemoryVault(Mutex<HashMap<String, Zeroizing<Vec<u8>>>>);

impl MemoryVault {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Zeroizing<Vec<u8>>>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Vault for MemoryVault {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.all().get(name).map(|v| v.to_vec()))
    }

    fn set(&self, name: &str, value: &[u8]) -> Result<(), String> {
        self.all()
            .insert(name.into(), Zeroizing::new(value.to_vec()));
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        self.all().remove(name);
        Ok(())
    }

    fn put_once(&self, name: &str, value: &[u8]) -> Result<(), String> {
        let mut all = self.all();
        if all.contains_key(name) {
            return Err(names::already_kept(name));
        }
        all.insert(name.into(), Zeroizing::new(value.to_vec()));
        Ok(())
    }
}
