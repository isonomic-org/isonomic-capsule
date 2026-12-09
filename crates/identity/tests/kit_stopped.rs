// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A restore from a recovery kit that is stopped part-way, read during,
//! or that cannot keep the kit's status: a restore killed at any step
//! leaves exactly one ID at the next start, the right one; a read in the
//! gap after this Mac's ID is set aside waits and finds the restored ID;
//! and a status that cannot be written still gives the new kit, and says
//! so. Hermetic: in-memory key stores, temporary folders, a child process
//! that ends itself at a fixed step, and a folder put where a file goes.

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use broker::Identity;
use capsule_core::ManualClock;
use identity::kit::{status_not_kept, KitStatus, KitStep};
use identity::{memory_backend, IdentityService, Person};
use registry::GrantStore;

const CAPSULE: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const CHILD_ROOT: &str = "ISONOMIC_TEST_KIT_ROOT";
const CHILD_KIT: &str = "ISONOMIC_TEST_KIT_FILES";
const CHILD_STEP: &str = "ISONOMIC_TEST_KIT_STEP";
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

/// A Mac whose own ID is unused: an empty registry, an ID made.
fn fresh_mac(root: &Path) -> String {
    GrantStore::open(&root.join("registry.db")).unwrap();
    person(root).get().unwrap().0.to_string()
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

/// The ID records under `identity/`, set-aside folders included.
fn id_records(root: &Path) -> Vec<PathBuf> {
    identity_files(root)
        .into_iter()
        .map(|(path, _)| path)
        .filter(|p| p.file_name() == Some("person.log".as_ref()))
        .collect()
}

/// Run by [`a_restore_stopped_at_any_step_leaves_one_id_the_right_one`]
/// only: a restore that ends this process at the step it is given.
#[test]
#[ignore = "run as a child process"]
fn restore_child() {
    let root = PathBuf::from(std::env::var_os(CHILD_ROOT).unwrap());
    let kit = PathBuf::from(std::env::var_os(CHILD_KIT).unwrap());
    let step = std::env::var(CHILD_STEP).unwrap();
    let document = std::fs::read_to_string(kit.join("kit.json")).unwrap();
    let words = std::fs::read_to_string(kit.join("words")).unwrap();
    let words: Vec<String> = words.split_whitespace().map(String::from).collect();
    let person = person(&root).at_each_kit_step(move |now| {
        if format!("{now:?}") == step {
            std::process::abort();
        }
    });
    let done = IdentityService::new(person).kit_restore(&document, &words, true);
    panic!("the step was never reached: {done:?}");
}

#[test]
fn a_restore_stopped_at_any_step_leaves_one_id_the_right_one() {
    let (document, words) = old_kit();
    let kit_id = identity::kit::Kit::from_document(&document).unwrap().id;
    let files = tempfile::tempdir().unwrap();
    std::fs::write(files.path().join("kit.json"), &document).unwrap();
    std::fs::write(files.path().join("words"), words.join(" ")).unwrap();
    let steps = [
        (KitStep::Marked, false),
        (KitStep::MovedOne, false),
        (KitStep::SetAside, false),
        (KitStep::Labelled, false),
        (KitStep::Written, true),
        (KitStep::Restored, true),
        (KitStep::Unmarked, true),
    ];
    for (step, kept) in steps {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let own = fresh_mac(root);
        let before = identity_files(root);
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "restore_child", "--ignored", "--nocapture"])
            .env(CHILD_ROOT, root)
            .env(CHILD_KIT, files.path())
            .env(CHILD_STEP, format!("{step:?}"))
            .output()
            .unwrap();
        assert_eq!(
            child.status.signal(),
            Some(libc::SIGABRT),
            "{step:?} was reached: {}",
            String::from_utf8_lossy(&child.stderr)
        );

        // The next start.
        let next = person(root);
        assert!(
            !root.join("identity").join("restoring").exists(),
            "{step:?}: the stopped restore is finished"
        );
        if kept {
            let ids = id_records(root);
            assert_eq!(ids.len(), 2, "{step:?}: the restored ID, and its own aside");
            assert!(ids.contains(&Path::new("identity").join("person.log")));
            // Its log is in the directory from the start, as a restore that
            // ran to the end leaves it, before any read of the ID.
            let restored = next.peek().unwrap().expect("the restored ID");
            assert!(
                next.logs().state(&restored).is_some(),
                "{step:?}: the restored ID's log is accepted"
            );
        } else {
            assert_eq!(identity_files(root), before, "{step:?}: as it was");
        }
        let (id, made) = next.get().unwrap();
        let right = if kept { &kit_id } else { &own };
        assert_eq!(&id.to_string(), right, "{step:?}");
        assert!(!made, "{step:?}: no new ID is made");
    }
}

/// A read of the ID while a restore has set this Mac's ID aside, before it
/// writes the restored one: it waits for the restore and finds its ID.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_in_the_gap_waits_and_finds_the_restored_id() {
    let (document, words) = old_kit();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fresh_mac(root);

    let service: Arc<OnceLock<Weak<IdentityService>>> = Arc::new(OnceLock::new());
    let armed = Arc::new(Mutex::new(false));
    let (waits, waiting) = mpsc::channel::<bool>();
    let reader: Arc<Mutex<Option<std::thread::JoinHandle<_>>>> = Arc::default();
    let busy: Arc<Mutex<Option<bool>>> = Arc::default();
    let hooked = {
        let (service, armed, reader) = (service.clone(), armed.clone(), reader.clone());
        let busy = busy.clone();
        let (waits, waiting) = (Mutex::new(waits), Mutex::new(waiting));
        person(root).at_each_kit_step(move |step| {
            let me = service.get().and_then(Weak::upgrade).unwrap();
            match step {
                KitStep::ReadWaits if *armed.lock().unwrap() => {
                    waits.lock().unwrap().send(me.kit_busy()).unwrap();
                }
                KitStep::SetAside => {
                    *armed.lock().unwrap() = true;
                    let read = std::thread::spawn(move || {
                        let runtime = tokio::runtime::Builder::new_current_thread()
                            .build()
                            .unwrap();
                        runtime.block_on(me.get()).map(|i| (i.id, i.created))
                    });
                    *reader.lock().unwrap() = Some(read);
                    // The restore goes on once the read has missed the ID
                    // and reached the lock, in the gap.
                    let held = waiting.lock().unwrap().recv_timeout(LIMIT).unwrap();
                    *busy.lock().unwrap() = Some(held);
                }
                _ => {}
            }
        })
    };
    let fresh = Arc::new(IdentityService::new(hooked));
    service.set(Arc::downgrade(&fresh)).unwrap();

    let restore = {
        let fresh = Arc::clone(&fresh);
        std::thread::spawn(move || fresh.kit_restore(&document, &words, true))
    };
    let restored = restore.join().unwrap().expect("the restore is made");
    let read = reader.lock().unwrap().take().expect("a read was made");
    assert_eq!(
        *busy.lock().unwrap(),
        Some(true),
        "the read waited in the gap"
    );
    let (id, created) = read.join().unwrap().expect("the read finds an ID");
    assert_eq!(id, restored.id, "the restored ID");
    assert!(!created, "no new ID is made");
    assert_eq!(
        id_records(root).len(),
        2,
        "the restored ID, and its own aside"
    );
}

/// The kit's status can't be written after the restore: the reply gives
/// the new kit all the same, and says the status was not kept.
#[tokio::test]
async fn a_status_not_kept_still_gives_the_new_kit_and_says_so() {
    let (document, words) = old_kit();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let status = root.join("identity").join("kit");
    let fresh = IdentityService::new(person(&root).at_each_kit_step({
        let status = status.clone();
        move |step| {
            if step == KitStep::Unmarked {
                std::fs::create_dir_all(status.join("in the way")).unwrap();
            }
        }
    }));

    let restored = fresh.kit_restore(&document, &words, false).unwrap();
    assert_eq!(restored.words.len(), 24, "the new words are given");
    assert!(
        restored
            .note
            .starts_with("Your Isonomic ID is back on this Mac."),
        "{}",
        restored.note
    );
    let said = status_not_kept("");
    let said = said.split("()").last().unwrap();
    assert!(restored.note.ends_with(said), "{}", restored.note);
    assert_eq!(fresh.kit_status(), KitStatus::default(), "no older status");
    assert_eq!(fresh.get().await.unwrap().id, restored.id);

    // Once the file can be written, showing the kit again gives the same
    // words, and saving it is kept.
    std::fs::remove_dir_all(&status).unwrap();
    let again = fresh.kit_export(true).unwrap();
    assert_eq!(*again.words, *restored.words);
    fresh.kit_saved().unwrap();
    assert!(fresh.kit_status().saved_at.is_some());
}
