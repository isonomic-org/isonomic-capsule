// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the engine's store does beyond the harness's contract: it lasts
//! across a restart, a delete leaves nothing of the text in the files,
//! old revisions go with their salts, and a change is published only once
//! it is committed.

use memory::{MemoryOp, MemoryRecords, Place, Resolved, Write, REVISIONS_KEPT};
use test_support::bound;

/// Run `f` to its end on this thread. Outside a runtime the registry
/// answers before the first poll returns.
fn wait<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

fn write(place: Place, text: &str, at: u64) -> Write {
    Write {
        place,
        text: text.to_owned(),
        replaces: None,
        at,
    }
}

/// Whether any of the registry's files holds `needle`.
fn on_disk(dir: &std::path::Path, needle: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|entry| {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap_or_default();
        bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
    })
}

fn rows(db: &registry::Store, sql: &'static str) -> i64 {
    db.read_blocking(move |c| c.query_row(sql, [], |r| r.get(0)))
        .unwrap()
}

#[test]
fn memories_are_there_after_the_registry_is_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let saved = {
        let store = MemoryRecords::open(&path).unwrap();
        wait(store.save(write(Place::user(), "Is vegetarian.", 1))).unwrap()
    };
    let store = MemoryRecords::open(&path).unwrap();
    let listed = wait(store.list(&Place::user()));
    assert_eq!(listed, vec![saved.memory.clone()]);
    let text = wait(store.resolve(&saved.memory.reference)).unwrap();
    assert_eq!(text, Resolved::Text("Is vegetarian.".into()));
}

#[test]
fn a_delete_leaves_no_text_and_no_salt_in_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let db = registry::Store::open(&dir.path().join("registry.db")).unwrap();
    let store = MemoryRecords::new(db.clone());
    let first = wait(store.save(write(Place::user(), "Owns a boat named Quillfeather.", 1)));
    let id = first.unwrap().memory.reference.id;
    let mut again = write(Place::user(), "Owns a boat named Quillfeather II.", 2);
    again.replaces = Some(id.clone());
    wait(store.save(again)).unwrap();
    wait(store.save(write(Place::user(), "Lives by the sea.", 3))).unwrap();
    assert!(on_disk(dir.path(), "Quillfeather"), "the text was written");

    wait(store.delete(&id)).unwrap();
    assert!(
        !on_disk(dir.path(), "Quillfeather"),
        "a deleted memory's text is still in the registry's files"
    );
    let salts = rows(&db, "SELECT count(*) FROM memory_revisions");
    assert_eq!(salts, 1, "only the other memory's revision is left");
    // The registry's one writer is shared: the setting is as it was.
    let secure = db
        .write_blocking(|c| c.query_row("PRAGMA secure_delete", [], |r| r.get::<_, i64>(0)))
        .unwrap();
    assert_eq!(secure, 0);
}

#[test]
fn only_the_kept_revisions_and_their_salts_stay() {
    let db = registry::Store::in_memory().unwrap();
    let store = MemoryRecords::new(db.clone());
    let first = wait(store.save(write(Place::user(), "Note 0.", 0))).unwrap();
    let id = first.memory.reference.id;
    for n in 1..15u64 {
        let mut w = write(Place::user(), &format!("Note {n}."), n);
        w.replaces = Some(id.clone());
        wait(store.save(w)).unwrap();
    }
    let kept = rows(&db, "SELECT count(*) FROM memory_revisions");
    assert_eq!(kept, REVISIONS_KEPT as i64);
    let salts: Vec<Vec<u8>> = db
        .read_blocking(|c| {
            let mut s = c.prepare("SELECT salt FROM memory_revisions")?;
            let all = s.query_map([], |r| r.get(0))?.collect();
            all
        })
        .unwrap();
    assert!(
        salts.iter().all(|s| s.len() == 16),
        "every salt is 16 bytes"
    );
    let mut distinct = salts.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(
        distinct.len(),
        salts.len(),
        "every revision has its own salt"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_is_published_once_it_is_committed() {
    let store = MemoryRecords::new(registry::Store::in_memory().unwrap());
    let mut changes = store.subscribe();
    let saved = store
        .save(write(
            Place::app("com.isonomic.chat", None),
            "Likes jazz.",
            5,
        ))
        .await
        .unwrap();
    let change = bound::within("the change", changes.recv()).await.unwrap();
    assert_eq!(change.op, MemoryOp::Created);
    assert_eq!(change.reference, saved.memory.reference);
    // What a subscriber reads on hearing of the change is there.
    assert!(store.get(&change.reference).await.is_some());

    store.delete(&saved.memory.reference.id).await.unwrap();
    let change = bound::within("the delete", changes.recv()).await.unwrap();
    assert_eq!(change.op, MemoryOp::Deleted);
    assert_eq!(change.place, Place::app("com.isonomic.chat", None));
    assert!(store.get(&change.reference).await.is_none());
}

#[test]
fn a_refused_write_publishes_nothing() {
    let store = MemoryRecords::new(registry::Store::in_memory().unwrap());
    let mut changes = store.subscribe();
    let refused = wait(store.save(write(Place::user(), "  ", 1)));
    assert!(refused.is_err());
    let other = wait(store.delete(&memory::MemoryId::new("mem_none")));
    assert!(other.is_err());
    assert!(changes.try_recv().is_err(), "a refusal was published");
}

#[test]
fn ids_are_random_and_not_counted() {
    let store = MemoryRecords::new(registry::Store::in_memory().unwrap());
    let a = wait(store.save(write(Place::user(), "One.", 1))).unwrap();
    let b = wait(store.save(write(Place::user(), "Two.", 2))).unwrap();
    let (a, b) = (a.memory.reference.id, b.memory.reference.id);
    assert_ne!(a, b);
    for id in [a, b] {
        let hex = id.as_str().strip_prefix("mem_").expect("a memory id");
        assert_eq!(hex.len(), 32);
        assert!(hex.bytes().all(|c| c.is_ascii_hexdigit()));
    }
}
