// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A restore is all or nothing: one that fails while writing the restored
//! ID, after this Mac's unused ID was set aside, puts that ID back and says
//! so. And words that are wrong are refused as before, now that what they
//! derive is compared in constant time. Hermetic: the identity library's
//! in-memory key stores and temporary folders; the fault is a folder put
//! where the restored ID's record is written.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use broker::{Apps, Identity, TokenKey};
use capsule_core::ManualClock;
use identity::kit::{KitError, KitStep, RecoveryError};
use identity::{memory_backend, IdentityService, Person};
use registry::GrantStore;

const CAPSULE: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn mac_with(
    hook: impl Fn(&Path, KitStep) + Send + Sync + 'static,
) -> (tempfile::TempDir, IdentityService) {
    let dir = tempfile::tempdir().unwrap();
    let apps = Arc::new(Apps::new(
        GrantStore::open(&dir.path().join("registry.db")).unwrap(),
        TokenKey::fixed([5; 32]),
    ));
    let root = dir.path().to_path_buf();
    let person = Person::new(
        dir.path(),
        CAPSULE,
        memory_backend(),
        Arc::new(ManualClock::at(1_800_000_000)),
    )
    .at_each_kit_step(move |step| hook(&root, step));
    (dir, IdentityService::new(person).with_apps(apps))
}

/// Every file under `identity/`, with its bytes.
fn identity_files(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut todo = vec![root.join("identity")];
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                todo.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                out.push((path.strip_prefix(root).unwrap().to_path_buf(), bytes));
            }
        }
    }
    out.sort();
    out
}

#[tokio::test]
async fn a_restore_that_fails_writing_puts_the_unused_id_back_and_says_so() {
    let (_old_dir, old) = mac_with(|_, _| {});
    old.get().await.unwrap();
    let kit = old.kit_export(true).unwrap();

    // Once this Mac's ID is set aside, the restored ID's record can't be
    // written: a folder stands where it goes. Once only.
    let faulted = AtomicBool::new(false);
    let (dir, fresh) = mac_with(move |root, step| {
        let record = root.join("identity").join("person.log");
        if step == KitStep::SetAside && !faulted.swap(true, Ordering::SeqCst) {
            std::fs::create_dir_all(record.join("in the way")).unwrap();
        }
    });
    let own = fresh.get().await.unwrap().id;
    let before = identity_files(dir.path());

    let refused = fresh
        .kit_restore(&kit.document, &kit.words, true)
        .unwrap_err();
    assert!(matches!(refused, RecoveryError::PutBack(_)), "{refused:?}");
    assert!(
        refused
            .to_string()
            .ends_with("This Mac's own Isonomic ID is still in place."),
        "{refused}"
    );
    assert_eq!(
        identity_files(dir.path()),
        before,
        "the ID is back as it was, and nothing of the failed restore is left"
    );
    assert_eq!(fresh.get().await.unwrap().id, own);
    assert_eq!(fresh.kit_status().exported_at, None);

    // Without the fault, the same kit restores.
    let restored = fresh.kit_restore(&kit.document, &kit.words, true).unwrap();
    assert_eq!(restored.id, kit.id);
    assert_eq!(fresh.get().await.unwrap().id, kit.id);
}

#[tokio::test]
async fn a_wrong_word_is_refused_as_before() {
    let (_old_dir, old) = mac_with(|_, _| {});
    old.get().await.unwrap();
    let kit = old.kit_export(true).unwrap();
    let (_other_dir, other) = mac_with(|_, _| {});
    other.get().await.unwrap();
    let other_kit = other.kit_export(true).unwrap();
    let (_dir, fresh) = mac_with(|_, _| {});

    // One word that is not on the list: named by its position only.
    let mut typed = kit.words.clone();
    typed[6] = format!("{}x", typed[6]);
    let refused = fresh.kit_restore(&kit.document, &typed, false).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "Word 7 is not one of the recovery kit's words. Check the words against your recovery kit."
    );

    // A word of the list in the wrong place: the checksum, or the key.
    let mut typed = kit.words.clone();
    typed[0] = if typed[0] == "zoo" { "abandon" } else { "zoo" }.into();
    let refused = fresh.kit_restore(&kit.document, &typed, false).unwrap_err();
    assert!(
        matches!(
            refused,
            RecoveryError::Kit(KitError::Words(_) | KitError::NotThisKit)
        ),
        "{refused:?}"
    );

    // Another kit's words, whole and valid: not this kit's.
    let refused = fresh
        .kit_restore(&kit.document, &other_kit.words, false)
        .unwrap_err();
    assert!(
        matches!(refused, RecoveryError::Kit(KitError::NotThisKit)),
        "{refused:?}"
    );

    // The right words still restore, whatever their case.
    let mut typed = kit.words.clone();
    typed[3] = typed[3].to_uppercase();
    assert_eq!(
        fresh.kit_restore(&kit.document, &typed, false).unwrap().id,
        kit.id
    );
}

#[tokio::test]
async fn a_set_aside_that_fails_part_way_moves_back_what_it_moved() {
    let (_old_dir, old) = mac_with(|_, _| {});
    old.get().await.unwrap();
    let kit = old.kit_export(true).unwrap();

    // Once the first record is moved, the second record's place in the
    // set-aside folder is taken, so the second move fails.
    let taken: Arc<std::sync::Mutex<Option<PathBuf>>> = Arc::default();
    let (dir, fresh) = mac_with({
        let taken = taken.clone();
        move |_, step| {
            if step == KitStep::MovedOne {
                if let Some(taken) = taken.lock().unwrap().take() {
                    std::fs::create_dir_all(taken.join("taken")).unwrap();
                }
            }
        }
    });
    let own = fresh.get().await.unwrap().id;
    let identity = dir.path().join("identity");
    let mut names: Vec<_> = std::fs::read_dir(&identity)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert!(names.len() >= 2, "{names:?}");
    let stamp = registry::check::stamp(1_800_000_000);
    *taken.lock().unwrap() = Some(identity.join(format!("replaced-{stamp}")).join(&names[1]));
    let before = identity_files(dir.path());

    let refused = fresh
        .kit_restore(&kit.document, &kit.words, true)
        .unwrap_err();
    assert!(matches!(refused, RecoveryError::Save(_)), "{refused:?}");
    assert_eq!(
        identity_files(dir.path()),
        before,
        "every record moved back"
    );
    for name in &names {
        assert!(identity.join(name).exists(), "{name:?} is back");
    }
    assert_eq!(
        fresh.get().await.unwrap().id,
        own,
        "the same ID, not a new one"
    );
}
