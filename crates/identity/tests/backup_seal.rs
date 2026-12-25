// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The seal for backups follows the recovery kit: the computer that made
//! the kit and the one it is restored on derive the same key for it, and
//! the restored computer keeps that key though the restore spends the kit.

use std::sync::Arc;

use broker::{Apps, Identity, TokenKey};
use capsule_core::ManualClock;
use identity::kit::Kit;
use identity::{memory_backend, IdentityService, Person};
use registry::GrantStore;

fn mac(capsule: &str) -> (tempfile::TempDir, IdentityService) {
    let dir = tempfile::tempdir().unwrap();
    let apps = Arc::new(Apps::new(
        GrantStore::open(&dir.path().join("registry.db")).unwrap(),
        TokenKey::fixed([5; 32]),
    ));
    let person = Person::new(
        dir.path(),
        capsule,
        memory_backend(),
        Arc::new(ManualClock::at(1_800_000_000)),
    );
    (dir, IdentityService::new(person).with_apps(apps))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_kit_restored_on_a_new_computer_opens_what_the_old_one_sealed() {
    let (_old_dir, old) = mac("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert!(old.backup_seal().is_none(), "no ID, no kit");
    old.get().await.unwrap();
    let seal = old.backup_seal().expect("the ID's kit");
    let kit = old.kit_export(true).unwrap();
    assert_eq!(
        Kit::from_document(&kit.document).unwrap().recovery,
        seal.recovery
    );
    assert_eq!(old.backup_seal_of(&seal.recovery).unwrap(), seal.key);

    let (_new_dir, new) = mac("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    assert!(new.backup_seal_of(&seal.recovery).is_none());
    new.kit_restore(&kit.document, &kit.words, false).unwrap();
    assert_eq!(new.backup_seal_of(&seal.recovery).unwrap(), seal.key);
    // The kit was spent: the new computer's own seal is for its new kit.
    let own = new.backup_seal().expect("the new kit");
    assert_ne!(own.recovery, seal.recovery);
    assert_ne!(own.key, seal.key);
    assert!(new.backup_seal_of("0000000000000000").is_none());
}
