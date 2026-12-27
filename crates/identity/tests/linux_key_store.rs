// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The ID made with the desktop's own secret service on Linux. Ignored by
//! default: it needs a session bus with an unlocked secret service (GNOME
//! Keyring, KWallet), and it writes to it. Run it on such a desktop with
//! `cargo test -p identity --test linux_key_store -- --ignored`.

#![cfg(target_os = "linux")]

use std::sync::Arc;

use capsule_core::ManualClock;
use identity::{system_backend, Person};

#[test]
#[ignore = "needs the desktop's secret service, and writes to it"]
fn an_id_is_made_with_the_desktops_secret_service_and_its_keys_stay() {
    let dir = tempfile::tempdir().unwrap();
    // A Capsule id of its own, so nothing a real Capsule keeps is touched.
    let capsule = format!("{:032x}", std::process::id() as u128 * 7_919 + 1);
    let person = || {
        Person::new(
            dir.path(),
            &capsule,
            system_backend(),
            Arc::new(ManualClock::at(1_800_000_000)),
        )
    };
    let (id, created) = person().get().expect("an ID is made on this desktop");
    assert!(created);
    assert!(id.as_str().starts_with("did:iso:"));
    // A later engine reads the same one back.
    assert_eq!(person().get().unwrap(), (id, false));
    // The keys are in the secret service, found by a new connection.
    let backend = (system_backend())().unwrap();
    assert!(!backend.keys.handles().is_empty());
    for key in backend.keys.handles() {
        backend.keys.public_key(&key).unwrap();
    }
}
