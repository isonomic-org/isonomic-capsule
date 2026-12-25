// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where this computer holds the ID's keys is written when the key store
//! is first opened, per key generation, and read without opening the
//! store again. Hermetic: in-memory key stores that say where they are.

use std::path::Path;
use std::sync::Arc;

use broker::Identity;
use capsule_core::ManualClock;
use id_keys::MemoryKeyStore;
use identity::{Backend, IdentityService, KeyPlace, Person, Protection};
use vault::MemoryVault;

const CAPSULE: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn backend(p256: Protection) -> Backend {
    Backend {
        keys: Arc::new(MemoryKeyStore::new()),
        secrets: Arc::new(MemoryVault::default()),
        p256,
    }
}

/// An engine whose key store opens as `backend`, counting each open.
fn engine(
    root: &Path,
    backend: &Backend,
    opened: &Arc<std::sync::atomic::AtomicUsize>,
) -> IdentityService {
    let (backend, opened) = (backend.clone(), Arc::clone(opened));
    let open = Box::new(move || {
        opened.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(backend.clone())
    });
    let clock = Arc::new(ManualClock::at(1_800_000_000));
    IdentityService::new(Person::new(root, CAPSULE, open, clock))
}

fn places(root: &Path) -> String {
    std::fs::read_to_string(root.join("key-places")).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_place_is_written_once_per_generation_and_read_without_the_store() {
    let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (dir, chip) = (tempfile::tempdir().unwrap(), backend(Protection::Hardware));
    let mac = engine(dir.path(), &chip, &opened);
    assert_eq!(mac.key_place(), None, "no ID, nothing said");
    mac.get().await.unwrap();
    assert_eq!(mac.key_place(), Some(KeyPlace::SecureEnclave));
    assert_eq!(places(dir.path()), "1 secure_enclave\n");
    let kit = mac.kit_export(true).unwrap();

    // The engine starts again: the place is read, the store not opened.
    let opens = opened.load(std::sync::atomic::Ordering::SeqCst);
    let again = engine(dir.path(), &chip, &opened);
    assert_eq!(again.key_place(), Some(KeyPlace::SecureEnclave));
    assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), opens);

    // The kit restored on a computer without a chip: generation 2 there.
    let (new_dir, keychain) = (
        tempfile::tempdir().unwrap(),
        backend(Protection::OsKeychain),
    );
    let intel = engine(new_dir.path(), &keychain, &opened);
    intel.kit_restore(&kit.document, &kit.words, false).unwrap();
    assert_eq!(intel.key_place(), Some(KeyPlace::Keychain));
    assert!(places(new_dir.path()).contains("2 keychain\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_id_made_before_the_record_has_its_place_once_the_store_opens() {
    let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (dir, keychain) = (
        tempfile::tempdir().unwrap(),
        backend(Protection::OsKeychain),
    );
    engine(dir.path(), &keychain, &opened).get().await.unwrap();
    std::fs::remove_file(dir.path().join("key-places")).unwrap();

    let older = engine(dir.path(), &keychain, &opened);
    older.get().await.unwrap();
    assert_eq!(older.key_place(), None, "reading the ID opens nothing");
    older.kit_export(true).unwrap();
    assert_eq!(older.key_place(), Some(KeyPlace::Keychain));
}
