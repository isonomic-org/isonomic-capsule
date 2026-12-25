// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The recovery kit when calls come at once, and when this Capsule's
//! registry cannot be read: two restores on one Mac make one recovery
//! entry between them, the kit's status keeps every change, and a registry
//! that cannot be read never lets a restore set an ID aside. Hermetic: the
//! identity library's in-memory key stores and temporary folders.

use std::sync::{Arc, Barrier, Mutex, OnceLock, Weak};

use broker::{Apps, Identity, TokenKey};
use capsule_core::ManualClock;
use identity::kit::{app_data, in_use, AppData, Kit, KitError, KitStep, RecoveryError};
use identity::{memory_backend, IdentityService, Person};
use registry::GrantStore;

const CAPSULE: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn mac() -> (tempfile::TempDir, Arc<IdentityService>) {
    mac_with(|person| person)
}

fn mac_with(with: impl FnOnce(Person) -> Person) -> (tempfile::TempDir, Arc<IdentityService>) {
    let dir = tempfile::tempdir().unwrap();
    let apps = Arc::new(Apps::new(
        GrantStore::open(&dir.path().join("registry.db")).unwrap(),
        TokenKey::fixed([5; 32]),
    ));
    let person = Person::new(
        dir.path(),
        CAPSULE,
        memory_backend(),
        Arc::new(ManualClock::at(1_800_000_000)),
    );
    let service = IdentityService::new(with(person)).with_apps(apps);
    (dir, Arc::new(service))
}

#[tokio::test(flavor = "multi_thread")]
async fn two_restores_at_once_make_one_recovery_entry_and_the_reply_matches_the_disk() {
    let (_old_dir, old) = mac();
    old.get().await.unwrap();
    let kit = old.kit_export(true).unwrap();
    let kept = Kit::from_document(&kit.document).unwrap().log.len();

    let (dir, new) = mac();
    let at_once = Arc::new(Barrier::new(2));
    let restores: Vec<_> = (0..2)
        .map(|_| {
            let (new, at_once) = (Arc::clone(&new), Arc::clone(&at_once));
            let (document, words) = (kit.document.clone(), kit.words.clone());
            std::thread::spawn(move || {
                at_once.wait();
                new.kit_restore(&document, &words, false)
            })
        })
        .collect();
    let mut answers: Vec<_> = restores
        .into_iter()
        .map(|t| test_support::bound::join_within("a restore to finish", t))
        .collect();
    answers.sort_by_key(|a| a.is_err());
    let restored = answers.remove(0).expect("one restore is made");
    assert!(
        matches!(answers.remove(0), Err(RecoveryError::Kit(KitError::HasId))),
        "the second finds the ID the first restored"
    );

    let on_disk = std::fs::read_to_string(dir.path().join("identity").join("person.log")).unwrap();
    assert_eq!(on_disk.lines().count(), kept + 1, "one recovery entry");
    let given = Kit::from_document(&restored.document).unwrap();
    assert_eq!(given.log.len(), kept + 1);
    let last = given.log.last().unwrap().to_bytes().unwrap();
    let last: String = last.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        on_disk.lines().last(),
        Some(last.as_str()),
        "the kit given is the one kept"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_kits_status_keeps_every_change_when_calls_come_at_once() {
    let (dir, service) = mac();
    service.get().await.unwrap();
    service.kit_export(true).unwrap();
    let at_once = Arc::new(Barrier::new(8));
    let calls: Vec<_> = (0..8)
        .map(|i| {
            let (service, at_once) = (Arc::clone(&service), Arc::clone(&at_once));
            std::thread::spawn(move || {
                at_once.wait();
                for _ in 0..20 {
                    if i % 2 == 0 {
                        // Once saved, the kit is not shown again.
                        match service.kit_export(true) {
                            Ok(_) | Err(RecoveryError::Saved) => {}
                            Err(e) => panic!("{e}"),
                        }
                    } else {
                        service.kit_saved().unwrap();
                    }
                }
            })
        })
        .collect();
    for call in calls {
        test_support::bound::join_within("a kit call to finish", call);
    }
    let status = service.kit_status();
    assert!(status.exported_at.is_some());
    assert!(status.saved_at.is_some(), "no save is written over");
    let left: Vec<_> = std::fs::read_dir(dir.path().join("identity"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".part"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_registry_that_cannot_be_read_counts_as_in_use() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!in_use(dir.path()), "no registry: nothing an app made");

    let db = dir.path().join("registry.db");
    GrantStore::open(&db).unwrap();
    assert!(!in_use(dir.path()), "an empty registry");

    std::fs::write(&db, b"not a database, and long enough to be read as one").unwrap();
    assert!(in_use(dir.path()), "a damaged registry");
    assert_eq!(app_data(dir.path()), AppData::Unknown, "not known");

    std::fs::remove_file(&db).unwrap();
    std::fs::write(&db, b"").unwrap();
    assert!(in_use(dir.path()), "a registry without its tables");

    std::fs::remove_file(&db).unwrap();
    std::fs::create_dir(&db).unwrap();
    assert!(in_use(dir.path()), "a folder where the registry should be");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_never_sets_aside_an_id_whose_registry_cannot_be_read() {
    let (_old_dir, old) = mac();
    old.get().await.unwrap();
    let kit = old.kit_export(true).unwrap();

    let (dir, fresh) = mac();
    fresh.get().await.unwrap();
    let db = dir.path().join("registry.db");
    for name in ["registry.db-wal", "registry.db-shm"] {
        let _ = std::fs::remove_file(dir.path().join(name));
    }
    std::fs::remove_file(&db).unwrap();
    std::fs::create_dir(&db).unwrap();
    let refused = fresh
        .kit_restore(&kit.document, &kit.words, true)
        .unwrap_err();
    assert!(
        matches!(refused, RecoveryError::Kit(KitError::Unchecked)),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "Isonomic couldn't check this Mac's data, so nothing was changed. Try again in a moment."
    );
    let aside = std::fs::read_dir(dir.path().join("identity"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("replaced-"))
        .count();
    assert_eq!(aside, 0, "nothing was set aside");
}

#[test]
fn a_registry_with_app_data_is_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("registry.db");
    GrantStore::open(&db).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "INSERT INTO sessions VALUES ('one', 'com.isonomic.chat', '{}')",
        [],
    )
    .unwrap();
    assert_eq!(app_data(dir.path()), AppData::Some);
    assert!(in_use(dir.path()));
}

/// An export and a restore that sets this Mac's unused ID aside: the
/// export reads the ID inside the kit's lock, so a restore that starts
/// while the export is giving its kit waits for it, and the kit given is
/// never of an ID set aside while it was being made.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_reads_the_id_inside_the_lock_a_restore_waits_for() {
    let (_old_dir, old) = mac();
    old.get().await.unwrap();
    let kit = old.kit_export(true).unwrap();

    let service: Arc<OnceLock<Weak<IdentityService>>> = Arc::new(OnceLock::new());
    let steps: Arc<Mutex<Vec<(KitStep, bool)>>> = Arc::default();
    let restore: Arc<Mutex<Option<std::thread::JoinHandle<_>>>> = Arc::default();
    let (document, words) = (kit.document.clone(), kit.words.clone());
    let (dir, fresh) = mac_with({
        let (service, steps, restore) = (service.clone(), steps.clone(), restore.clone());
        move |person| {
            person.at_each_kit_step(move |step| {
                let me = service.get().and_then(Weak::upgrade).unwrap();
                steps.lock().unwrap().push((step, me.kit_busy()));
                if step == KitStep::ExportRead && restore.lock().unwrap().is_none() {
                    // A restore starts while this export has read its ID.
                    let (document, words) = (document.clone(), words.clone());
                    let started =
                        std::thread::spawn(move || me.kit_restore(&document, &words, true));
                    *restore.lock().unwrap() = Some(started);
                }
            })
        }
    });
    service.set(Arc::downgrade(&fresh)).unwrap();
    let own = fresh.get().await.unwrap().id;

    let exported = fresh.kit_export(true).unwrap();
    let started = restore.lock().unwrap().take().expect("a restore started");
    let restored = test_support::bound::join_within("the restore to finish", started)
        .expect("the restore is made");

    assert_eq!(exported.id, own, "the kit of the ID read");
    assert_eq!(restored.id, kit.id);
    let steps = steps.lock().unwrap().clone();
    assert_eq!(
        steps,
        [
            (KitStep::ReadWaits, false),
            (KitStep::ExportRead, true),
            (KitStep::RestoreLocked, true),
            (KitStep::Marked, true),
            (KitStep::MovedOne, true),
            (KitStep::SetAside, true),
            (KitStep::Labelled, true),
            (KitStep::Written, true),
            (KitStep::Restored, true),
            (KitStep::Unmarked, true),
        ],
        "the export read inside the lock, and the restore came after it"
    );
    let aside = std::fs::read_dir(dir.path().join("identity"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("replaced-"))
        .count();
    assert_eq!(aside, 1, "the unused ID was set aside after the export");
}
