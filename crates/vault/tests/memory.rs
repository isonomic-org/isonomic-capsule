// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The in-memory store, and the host keys kept in it.

use std::sync::Arc;

use vault::{HostKeyError, HostKeys, MemoryVault, Vault};

#[test]
fn set_replaces_and_delete_forgets() {
    let vault = MemoryVault::default();
    assert_eq!(vault.get("a").unwrap(), None);
    vault.set("a", b"one").unwrap();
    vault.set("a", b"two").unwrap();
    assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"two"[..]));
    vault.delete("a").unwrap();
    vault.delete("a").unwrap();
    assert_eq!(vault.get("a").unwrap(), None);
}

#[test]
fn a_second_put_once_is_refused_and_keeps_the_first() {
    let vault = MemoryVault::default();
    vault.put_once("seed", b"first").unwrap();
    let refused = vault.put_once("seed", b"second").unwrap_err();
    assert_eq!(refused, "seed is already kept");
    assert_eq!(vault.get("seed").unwrap().as_deref(), Some(&b"first"[..]));
}

/// A store with only get and set, so `put_once` is the shared one.
struct Plain(MemoryVault);

impl Vault for Plain {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.0.get(name)
    }
    fn set(&self, name: &str, value: &[u8]) -> Result<(), String> {
        self.0.set(name, value)
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        self.0.delete(name)
    }
}

#[test]
fn the_shared_put_once_refuses_a_taken_name_too() {
    let vault = Plain(MemoryVault::default());
    vault.put_once("seed", b"first").unwrap();
    assert!(vault.put_once("seed", b"second").is_err());
    assert_eq!(vault.get("seed").unwrap().as_deref(), Some(&b"first"[..]));
}

#[test]
fn a_missing_host_key_is_refused_in_plain_words() {
    let keys = HostKeys::new(Arc::new(MemoryVault::default()), "abc");
    let refused = keys.get("h1").unwrap_err();
    assert_eq!(refused, HostKeyError::Missing { host: "h1".into() });
    assert_eq!(refused.to_string(), "no key is kept for the host h1");
}

#[test]
fn host_keys_are_kept_per_capsule() {
    let vault: Arc<dyn Vault> = Arc::new(MemoryVault::default());
    let ours = HostKeys::new(Arc::clone(&vault), "abc");
    let theirs = HostKeys::new(Arc::clone(&vault), "def");
    ours.set("h1", b"key").unwrap();
    assert_eq!(ours.get("h1").unwrap().as_slice(), b"key");
    assert_eq!(
        vault.get("capsule/abc/host:h1").unwrap().as_deref(),
        Some(&b"key"[..])
    );
    assert!(matches!(
        theirs.get("h1"),
        Err(HostKeyError::Missing { .. })
    ));
    ours.delete("h1").unwrap();
    assert!(matches!(ours.get("h1"), Err(HostKeyError::Missing { .. })));
}

#[test]
fn a_host_id_that_could_reach_another_name_is_refused() {
    let keys = HostKeys::new(Arc::new(MemoryVault::default()), "abc");
    assert_eq!(keys.get("").unwrap_err(), HostKeyError::BadHost);
    assert_eq!(keys.set("a/b", b"k").unwrap_err(), HostKeyError::BadHost);
}

#[test]
fn a_refusing_store_is_passed_on() {
    struct Locked;
    impl Vault for Locked {
        fn get(&self, _: &str) -> Result<Option<Vec<u8>>, String> {
            Err("locked".into())
        }
        fn set(&self, _: &str, _: &[u8]) -> Result<(), String> {
            Err("locked".into())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Err("locked".into())
        }
    }
    let keys = HostKeys::new(Arc::new(Locked), "abc");
    assert_eq!(
        keys.get("h1").unwrap_err(),
        HostKeyError::Store("locked".into())
    );
}
