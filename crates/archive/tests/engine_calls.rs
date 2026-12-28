// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the engine's backup calls need of the crate: a folder's Capsules
//! and every snapshot of each, an older snapshot restored, progress, a
//! fetch stopped, and a save while the engine has the registry open.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use archive::{
    apply, fetch, fetch_watched, save, save_watched, ArchiveKey, Destination, Error, Folder, Quiet,
    Watch,
};
use capsule_core::CapsulePaths;
use registry::Store;
use rusqlite::Connection;

fn write(root: &Path, path: &str, bytes: &[u8]) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn sessions(paths: &CapsulePaths) -> i64 {
    let conn = Connection::open(paths.registry_db()).unwrap();
    conn.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
        .unwrap()
}

fn add_session(paths: &CapsulePaths, id: &str) {
    drop(Store::open(&paths.registry_db()).unwrap());
    let conn = Connection::open(paths.registry_db()).unwrap();
    conn.execute(
        "INSERT INTO sessions (id, app, meta) VALUES (?1, 'chat', '{}')",
        [id],
    )
    .unwrap();
}

fn capsule(paths: &CapsulePaths) -> String {
    capsule_core::format::open(paths, "0.9.0")
        .unwrap()
        .capsule_id
}

/// A computer with an engine of its own that nobody has used yet.
fn fresh(root: &Path) -> CapsulePaths {
    let paths = CapsulePaths::new(root);
    drop(Store::open(&paths.registry_db()).unwrap());
    paths
}

#[derive(Default)]
struct Seen {
    moves: Mutex<Vec<(u64, Option<u64>)>>,
    stop: AtomicBool,
}

impl Watch for Seen {
    fn moved(&self, done: u64, total: Option<u64>) {
        self.moves.lock().unwrap().push((done, total));
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

#[test]
fn a_folder_lists_each_capsule_and_every_snapshot_and_an_older_one_restores() {
    let dir = tempfile::tempdir().unwrap();
    let key = ArchiveKey::generate(1).unwrap();
    let to = Folder::new(dir.path().join("backup"));
    assert!(!to.reachable());
    assert_eq!(to.backups().unwrap(), Vec::<String>::new());

    let one = CapsulePaths::new(dir.path().join("one"));
    add_session(&one, "s1");
    write(one.root(), "blobs/first", b"first");
    let first = save(&Quiet::hold(&one).unwrap(), &key, &to, None, "0.9.0", 10).unwrap();
    add_session(&one, "s2");
    std::fs::remove_file(one.root().join("blobs/first")).unwrap();
    let quiet = Quiet::hold(&one).unwrap();
    let second = save(&quiet, &key, &to, Some(&first.head), "0.9.0", 20).unwrap();
    drop(quiet);
    let two = CapsulePaths::new(dir.path().join("two"));
    add_session(&two, "t1");
    save(&Quiet::hold(&two).unwrap(), &key, &to, None, "0.9.0", 30).unwrap();
    assert!(to.reachable());

    let mut names = vec![capsule(&one), capsule(&two)];
    names.sort();
    assert_eq!(to.backups().unwrap(), names);
    let heads = to.snapshots(&capsule(&one)).unwrap();
    assert_eq!(heads, vec![second.head.clone(), first.head.clone()]);
    let older = to.head_numbered(&capsule(&one), 1).unwrap().unwrap();
    assert_eq!(older, first.head);
    assert_eq!(to.head_numbered(&capsule(&one), 3).unwrap(), None);
    assert!(to.snapshots("not/a/name").is_err());

    let new = fresh(&dir.path().join("new"));
    fetch(&new, &key, &to, &older).unwrap();
    apply(&Quiet::hold(&new).unwrap(), "s").unwrap().unwrap();
    assert_eq!(sessions(&new), 1);
    assert_eq!(
        std::fs::read(new.root().join("blobs/first")).unwrap(),
        b"first"
    );

    assert_eq!(to.side("wraps", &names[0]).unwrap(), None);
    to.put_side("wraps", &names[0], b"sealed").unwrap();
    to.put_side("wraps", &names[0], b"sealed again").unwrap();
    assert_eq!(
        to.side("wraps", &names[0]).unwrap().unwrap(),
        b"sealed again"
    );
    assert!(to.side("../x", &names[0]).is_err());
    // A shelf is not a Capsule.
    assert_eq!(to.backups().unwrap(), names);
}

#[test]
fn a_save_while_the_engine_holds_the_registry_open_has_its_latest_rows_and_tells_progress() {
    let dir = tempfile::tempdir().unwrap();
    let key = ArchiveKey::generate(1).unwrap();
    let to = Folder::new(dir.path().join("backup"));
    let old = CapsulePaths::new(dir.path().join("old"));
    write(old.root(), "blobs/big", &vec![7u8; 3 << 20]);
    // The engine's own store, open through the save, with a row it wrote
    // that is still only in the write-ahead log.
    let store = Store::open(&old.registry_db()).unwrap();
    let held = Connection::open(old.registry_db()).unwrap();
    held.execute_batch("PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    held.execute(
        "INSERT INTO sessions (id, app, meta) VALUES ('s1', 'chat', '{}')",
        [],
    )
    .unwrap();
    // A reader in the middle of its read: the registry cannot be settled.
    held.execute_batch("BEGIN; SELECT count(*) FROM sessions;")
        .unwrap();

    let seen = Seen::default();
    let quiet = Quiet::paused(&old).unwrap();
    let backup = capsule_core::format::open(&old, "0.9.0")
        .unwrap()
        .capsule_id;
    let saved = save_watched(&quiet, &key, (&to, &backup), None, "0.9.0", 10, &seen).unwrap();
    let moves = seen.moves.lock().unwrap().clone();
    assert!(moves.windows(2).all(|w| w[0].0 <= w[1].0), "{moves:?}");
    assert_eq!(moves.last(), Some(&(saved.sent, Some(saved.sent))));
    assert!(moves.len() >= 2, "a pack and the list: {moves:?}");
    // Only a copy was made, and it is gone.
    assert!(!old.root().join("backup/registry.db").exists());
    held.execute_batch("COMMIT;").unwrap();
    drop((held, store));

    // While the engine runs the database is its own to stop first.
    write(old.root(), "services/postgres/postmaster.pid", b"1");
    assert!(matches!(
        Quiet::paused(&old),
        Err(Error::DatabaseNotStopped)
    ));

    let new = fresh(&dir.path().join("new"));
    let seen = Seen::default();
    fetch_watched(&new, &key, &to, &saved.head, &seen).unwrap();
    let moves = seen.moves.lock().unwrap().clone();
    let total = moves[0].1.unwrap();
    assert_eq!(moves.first(), Some(&(0, Some(total))));
    assert_eq!(moves.last(), Some(&(total, Some(total))));
    apply(&Quiet::starting(&new), "s").unwrap().unwrap();
    assert_eq!(sessions(&new), 1);
}

#[test]
fn a_fetch_asked_to_stop_ends_before_its_next_pack_and_a_later_one_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let key = ArchiveKey::generate(1).unwrap();
    let to = Folder::new(dir.path().join("backup"));
    let old = CapsulePaths::new(dir.path().join("old"));
    add_session(&old, "s1");
    write(old.root(), "blobs/big", &vec![3u8; 1 << 20]);
    let saved = save(&Quiet::hold(&old).unwrap(), &key, &to, None, "0.9.0", 10).unwrap();

    let new = fresh(&dir.path().join("new"));
    let seen = Seen::default();
    seen.stop.store(true, Ordering::SeqCst);
    let stopped = fetch_watched(&new, &key, &to, &saved.head, &seen);
    assert!(matches!(stopped, Err(Error::Stopped)), "{stopped:?}");
    assert!(!new.root().join("restore/ready").exists());
    // Nothing in use changed: the restore is not there to apply.
    assert_eq!(apply(&Quiet::hold(&new).unwrap(), "s").unwrap(), None);

    fetch(&new, &key, &to, &saved.head).unwrap();
    assert!(new.root().join("restore/ready").exists());
}
