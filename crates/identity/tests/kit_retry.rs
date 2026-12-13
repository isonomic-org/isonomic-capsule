// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A restore from a recovery kit next to the calls that read the ID: a
//! grant issued while a restore runs on a Mac with no ID yet does not
//! wait on it forever, and a restore whose set-aside could not all be put
//! back is finished before anything else, then can be tried again.
//! Hermetic: in-memory key stores, temporary folders, fixed points, and
//! folders put where records go.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use capsule_core::ManualClock;
use identity::kit::{KitStep, RecoveryError};
use identity::{memory_backend, IdentityError, IdentityService, Person};
use isonomic_proto::agents::kits::{Effect, Scope, ScopeKind};
use registry::GrantStore;

const CAPSULE: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
/// An upper limit on waits whose end the test itself brings about.
const LIMIT: Duration = Duration::from_secs(60);

fn person(root: &Path) -> Person {
    Person::new(
        root,
        CAPSULE,
        memory_backend(),
        Arc::new(ManualClock::at(1_800_000_000)),
    )
}

/// A kit from another Mac: its document and words.
fn old_kit() -> (String, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let old = person(dir.path());
    old.get().unwrap();
    let kit = IdentityService::new(old).kit_export(true).unwrap();
    (kit.document.clone(), kit.words.to_vec())
}

/// A grant issued from a thread that holds the permissions' lock while it
/// reads the ID, during a restore on a Mac with no ID: the read waits for
/// the restore, and the restore does not wait for the permissions' lock
/// while it still holds the kit's, so both finish.
#[test]
fn a_grant_issued_during_a_restore_and_the_restore_both_finish() {
    let (document, words) = old_kit();
    let dir = tempfile::tempdir().unwrap();
    let service: Arc<OnceLock<Weak<IdentityService>>> = Arc::new(OnceLock::new());
    let armed = Arc::new(AtomicBool::new(false));
    let issued: Arc<Mutex<Option<std::thread::JoinHandle<_>>>> = Arc::default();
    let (waits, waiting) = mpsc::channel::<()>();
    let hooked = {
        let (service, armed, issued) = (service.clone(), armed.clone(), issued.clone());
        let (waits, waiting) = (Mutex::new(waits), Mutex::new(waiting));
        person(dir.path()).at_each_kit_step(move |step| match step {
            KitStep::ReadWaits if armed.load(Ordering::SeqCst) => {
                waits.lock().unwrap().send(()).unwrap();
            }
            KitStep::RestoreLocked => {
                armed.store(true, Ordering::SeqCst);
                let me = service.get().and_then(Weak::upgrade).unwrap();
                let issue = std::thread::spawn(move || {
                    let scope = Scope {
                        kind: ScopeKind::Folder,
                        id: "folder-1".into(),
                        label: "folder-1".into(),
                    };
                    me.permissions()
                        .issue("com.isonomic.chat", &Effect::ModifiesData, &scope, true)
                });
                *issued.lock().unwrap() = Some(issue);
                // The grant holds the permissions' lock and waits for this
                // one before the restore goes on.
                waiting.lock().unwrap().recv_timeout(LIMIT).unwrap();
            }
            _ => {}
        })
    };
    let restoring = Arc::new(IdentityService::new(hooked));
    service.set(Arc::downgrade(&restoring)).unwrap();

    let (done, finished) = mpsc::channel();
    {
        let restoring = Arc::clone(&restoring);
        std::thread::spawn(move || {
            let restored = restoring.kit_restore(&document, &words, false);
            done.send(restored.map(|r| r.id)).unwrap();
        });
    }
    let restored = finished.recv_timeout(LIMIT).expect("the restore finishes");
    let id = restored.expect("the restore is made");
    let issue = issued.lock().unwrap().take().expect("a grant was issued");
    let (sent, joined) = mpsc::channel();
    std::thread::spawn(move || sent.send(issue.join().unwrap()).unwrap());
    joined
        .recv_timeout(LIMIT)
        .expect("the grant finishes")
        .expect("the grant is issued");
    let exported = restoring.kit_export(true).unwrap();
    assert_eq!(exported.id, id, "the restored ID stays");
}

/// Every file under `dir`, with its bytes.
fn files(dir: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(at) = todo.pop() {
        for entry in std::fs::read_dir(&at).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                todo.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_path_buf();
                out.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// A set-aside whose first move can't be undone, because its place was
/// taken, and whose second move fails: refused, its mark left. Until the
/// places are free, an export, a read and a restore refuse, naming where
/// the ID is kept; then the next restore puts the ID back first, and
/// sets it aside whole, once.
#[tokio::test]
async fn a_set_aside_not_all_put_back_is_finished_before_a_restore_is_tried_again() {
    let (document, words) = old_kit();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    GrantStore::open(&root.join("registry.db")).unwrap();
    let identity = root.join("identity");
    let own = person(root).get().unwrap().0.to_string();
    let before = files(&identity);
    let mut names: Vec<_> = std::fs::read_dir(&identity)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert!(names.len() >= 2, "{names:?}");
    let stamp = registry::check::stamp(1_800_000_000);
    let aside = identity.join(format!("replaced-{stamp}"));
    // Once the first record has moved, the second record's place aside is
    // taken, and so is the first's place back.
    let back = identity.join(&names[0]);
    let once = AtomicBool::new(false);
    let fresh = IdentityService::new(person(root).at_each_kit_step({
        let back = back.clone();
        let taken = aside.join(&names[1]);
        move |step| {
            if step == KitStep::MovedOne && !once.swap(true, Ordering::SeqCst) {
                std::fs::create_dir_all(taken.join("taken")).unwrap();
                std::fs::create_dir_all(back.join("taken")).unwrap();
            }
        }
    }));

    let refused = fresh.kit_restore(&document, &words, true).unwrap_err();
    assert!(
        matches!(refused, RecoveryError::NotPutBack { .. }),
        "{refused:?}"
    );
    assert!(identity.join("restoring").exists(), "the mark is left");

    let kept = aside.display().to_string();
    let unfinished = |e: &RecoveryError| matches!(e, RecoveryError::Identity(IdentityError::Unfinished { aside, .. }) if *aside == kept);
    let again = fresh.kit_restore(&document, &words, true).unwrap_err();
    assert!(unfinished(&again), "{again:?}");
    assert!(again.to_string().contains("Restart Isonomic to try again."));
    let export = fresh.kit_export(true).unwrap_err();
    assert!(unfinished(&export), "{export:?}");
    // The ID read before is still the one in place; a next start, which
    // finds the same, refuses to read it until it is finished.
    assert_eq!(broker::Identity::get(&fresh).await.unwrap().id, own);
    let next = IdentityService::new(person(root));
    let read = broker::Identity::get(&next).await.unwrap_err();
    assert!(read.message.contains(&kept), "{}", read.message);
    drop(next);

    // The places are free again: the next restore finishes the first.
    std::fs::remove_dir_all(&back).unwrap();
    std::fs::remove_dir_all(aside.join(&names[1])).unwrap();
    let restored = fresh.kit_restore(&document, &words, true).unwrap();
    assert_ne!(restored.id, own);
    assert!(!identity.join("restoring").exists());
    let set_aside: Vec<_> = std::fs::read_dir(&identity)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("replaced-"))
        .collect();
    assert_eq!(set_aside.len(), 1, "set aside once");
    assert_eq!(files(&aside), before, "the ID set aside whole, as it was");
}
