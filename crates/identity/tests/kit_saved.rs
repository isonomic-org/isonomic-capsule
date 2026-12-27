// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Once the person says the recovery kit is saved, this Mac no longer
//! keeps its seed: the kit is not shown again, restoring from it still
//! works, the backup seal of that kit is still there, a stop between the
//! status and the delete is finished by the next reader, and a later
//! restore never makes its keys under the labels of a deleted seed.
//! Hermetic: the identity library's in-memory key stores.

use std::sync::Arc;

use broker::Identity;
use capsule_core::ManualClock;
use id_keys::{KeyStore, MemoryKeyStore};
use identity::kit::{set_status, status, KitStatus, KitStep, RecoveryError};
use identity::{Backend, IdentityService, OpenBackend, Person};
use vault::{MemoryVault, Vault};

const CAPSULE: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

/// One computer's key store, kept across engine restarts.
#[derive(Clone)]
struct Store {
    keys: Arc<dyn KeyStore>,
    secrets: Arc<dyn Vault>,
}

impl Store {
    fn new() -> Self {
        Self {
            keys: Arc::new(MemoryKeyStore::new()),
            secrets: Arc::new(MemoryVault::default()),
        }
    }

    fn open(&self) -> OpenBackend {
        let store = self.clone();
        Box::new(move || {
            Ok(Backend {
                keys: Arc::clone(&store.keys),
                secrets: Arc::clone(&store.secrets),
                p256: identity::Protection::Memory,
            })
        })
    }

    fn seed(&self, generation: u32) -> Option<Vec<u8>> {
        let label = match generation {
            1 => format!("capsule/{CAPSULE}/person/recovery-seed"),
            n => format!("capsule/{CAPSULE}/person/{n}/recovery-seed"),
        };
        self.secrets.get(&label).unwrap()
    }
}

fn person(root: &std::path::Path, store: &Store) -> Person {
    Person::new(
        root,
        CAPSULE,
        store.open(),
        Arc::new(ManualClock::at(1_800_000_000)),
    )
}

fn engine(root: &std::path::Path, store: &Store) -> IdentityService {
    IdentityService::new(person(root, store))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_kit_has_no_seed_here_and_still_restores() {
    let (dir, store) = (tempfile::tempdir().unwrap(), Store::new());
    let old = engine(dir.path(), &store);
    old.get().await.unwrap();
    let seal = old.backup_seal().expect("the kit's seal");
    let kit = old.kit_export(true).unwrap();
    assert!(store.seed(1).is_some(), "kept until the kit is saved");
    assert!(!old.kit_confirmed().unwrap(), "exported, not yet saved");

    old.kit_saved().unwrap();
    assert!(old.kit_confirmed().unwrap());
    assert!(store.seed(1).is_none(), "the seed is deleted");
    let kept = old.kit_status();
    assert!(kept.saved_at.is_some() && kept.recovery.is_some());
    assert!(matches!(old.kit_export(true), Err(RecoveryError::Saved)));
    old.kit_saved().expect("saying it again is no error");
    // Backups sealed for the kit still open here.
    let after = old.backup_seal().expect("the seal kept for the saved kit");
    assert_eq!((&after.recovery, &after.key), (&seal.recovery, &seal.key));

    // On a new computer, the saved kit and its words restore the ID; the
    // new kit is confirmed in turn.
    let (new_dir, new_store) = (tempfile::tempdir().unwrap(), Store::new());
    let new = engine(new_dir.path(), &new_store);
    let restored = new.kit_restore(&kit.document, &kit.words, false).unwrap();
    assert_eq!(restored.id, kit.id);
    assert!(new_store.seed(2).is_some(), "the new kit's seed");
    assert!(
        !new.kit_confirmed().unwrap(),
        "the new kit is not saved yet"
    );
    new.kit_saved().unwrap();
    assert!(new_store.seed(2).is_none());
    assert!(matches!(new.kit_export(true), Err(RecoveryError::Saved)));
    assert_eq!(new.backup_seal_of(&seal.recovery).unwrap(), seal.key);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_after_the_status_is_finished_by_the_next_reader() {
    let (dir, store) = (tempfile::tempdir().unwrap(), Store::new());
    let stopping = IdentityService::new(person(dir.path(), &store).at_each_kit_step(|step| {
        if step == KitStep::SavedNoted {
            panic!("stopped after the status was written");
        }
    }));
    stopping.get().await.unwrap();
    let seal = stopping.backup_seal().unwrap();
    stopping.kit_export(true).unwrap();
    let call = {
        let service = stopping.clone();
        std::thread::spawn(move || service.kit_saved())
    };
    assert!(call.join().is_err(), "the call stopped");
    assert!(store.seed(1).is_some(), "the stop came before the delete");
    assert!(
        status(dir.path()).recovery.is_some(),
        "the status came first"
    );
    drop(stopping);

    // The engine starts again. The backup seal reads the seed first, and
    // deletes it on the way.
    let again = engine(dir.path(), &store);
    let read = again.backup_seal().unwrap();
    assert_eq!((read.recovery, read.key), (seal.recovery, seal.key));
    assert!(store.seed(1).is_none());
    assert!(matches!(again.kit_export(true), Err(RecoveryError::Saved)));

    // Showing the kit after a stop finishes the delete as well.
    let (dir, store) = (tempfile::tempdir().unwrap(), Store::new());
    let stopping = IdentityService::new(person(dir.path(), &store).at_each_kit_step(|step| {
        if step == KitStep::SavedNoted {
            panic!("stopped");
        }
    }));
    stopping.get().await.unwrap();
    stopping.kit_export(true).unwrap();
    let service = stopping.clone();
    assert!(std::thread::spawn(move || service.kit_saved())
        .join()
        .is_err());
    drop(stopping);
    let again = engine(dir.path(), &store);
    assert!(matches!(again.kit_export(true), Err(RecoveryError::Saved)));
    assert!(store.seed(1).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_status_naming_another_kit_deletes_nothing() {
    let (dir, store) = (tempfile::tempdir().unwrap(), Store::new());
    let mac = engine(dir.path(), &store);
    mac.get().await.unwrap();
    let first = mac.kit_export(true).unwrap();
    // A status of an older kit, or of one written before seeds were
    // deleted, which names no kit.
    for recovery in [Some([9u8; 32]), None] {
        let older = KitStatus {
            exported_at: Some(1),
            saved_at: Some(2),
            recovery,
        };
        set_status(dir.path(), older).unwrap();
        assert!(mac.backup_seal().is_some());
        let again = mac.kit_export(true).expect("the kit is shown");
        assert_eq!(again.words.to_vec(), first.words.to_vec());
        assert!(store.seed(1).is_some());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_never_uses_the_labels_of_a_deleted_seed() {
    // A computer restored from one kit (its keys are generation 2), whose
    // new kit is saved and its seed deleted.
    let (one_dir, one_store) = (tempfile::tempdir().unwrap(), Store::new());
    let one = engine(one_dir.path(), &one_store);
    one.get().await.unwrap();
    let first = one.kit_export(true).unwrap();
    let (dir, store) = (tempfile::tempdir().unwrap(), Store::new());
    let mac = engine(dir.path(), &store);
    mac.kit_restore(&first.document, &first.words, false)
        .unwrap();
    mac.kit_saved().unwrap();
    assert!(store.seed(2).is_none());

    // That unused ID is set aside for another kit's: the restore makes its
    // keys under generation 3, not over generation 2's.
    let (two_dir, two_store) = (tempfile::tempdir().unwrap(), Store::new());
    let two = engine(two_dir.path(), &two_store);
    two.get().await.unwrap();
    let second = two.kit_export(true).unwrap();
    let restored = mac
        .kit_restore(&second.document, &second.words, true)
        .unwrap();
    assert_eq!(restored.id, second.id);
    let keys = std::fs::read_to_string(dir.path().join("identity").join("keys")).unwrap();
    assert_eq!(keys.trim(), "generation 3");
    assert!(store.seed(2).is_none() && store.seed(3).is_some());
}
