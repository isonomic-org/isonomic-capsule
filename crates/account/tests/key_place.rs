// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `account.devices` says where this computer holds its keys, as the key
//! store said when it was opened: in the secure chip, in the system's
//! keychain, or (keys in memory) neither. Other computers' keys are not
//! known here. Hermetic: in-memory key stores that say where they are.

use std::sync::Arc;

use account::{Accounts, Wire};
use broker::Account as _;
use capsule_core::ManualClock;
use id_keys::MemoryKeyStore;
use identity::{Backend, IdentityService, KeyPlace, Person, Protection};
use isonomic_proto::account::{Device, KeyStore, ListDevices};
use isonomic_proto::{Call, Reply};
use vault::MemoryVault;

const CAPSULE: &str = "0123456789abcdef0123456789abcdef";

async fn this_computer(p256: Protection) -> (Device, Option<KeyPlace>) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend {
        keys: Arc::new(MemoryKeyStore::new()),
        secrets: Arc::new(MemoryVault::default()),
        p256,
    };
    let clock = Arc::new(ManualClock::at(1_800_000_000));
    let open = Box::new(move || Ok(backend.clone()));
    let identity = IdentityService::new(Person::new(dir.path(), CAPSULE, open, clock.clone()));
    let accounts = Accounts::open(dir.path(), None, identity.clone(), clock);
    let wire = Wire::new(accounts, None, || true);
    let Ok(Reply::Devices(devices)) = wire.call(Call::AccountDevices(ListDevices {})).await else {
        panic!("no devices");
    };
    let this = devices.into_iter().find(|d| d.this).expect("this computer");
    (this, identity.key_place())
}

#[tokio::test]
async fn this_computer_says_where_its_keys_are() {
    let (chip, place) = this_computer(Protection::Hardware).await;
    assert_eq!(chip.key_store, Some(KeyStore::SecureChip));
    assert_eq!(place.map(KeyPlace::as_str), Some("secure_enclave"));

    let (keychain, place) = this_computer(Protection::OsKeychain).await;
    assert_eq!(keychain.key_store, Some(KeyStore::System));
    assert_eq!(place.map(KeyPlace::as_str), Some("keychain"));
    assert!(!place.unwrap().in_chip(), "not in a chip, and said so");

    let (memory, place) = this_computer(Protection::Memory).await;
    assert_eq!(memory.key_store, None);
    assert_eq!(place, Some(KeyPlace::Memory));
}
