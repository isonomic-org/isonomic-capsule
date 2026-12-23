// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The store sets every connection up the same way, keeps SQLite on its
//! own threads, and adopts a registry from a build before it.

use rusqlite::{params, Connection};

use super::schema::{BUSY_TIMEOUT, SCHEMA_VERSION, STEPS};
use super::*;

const TABLES: [&str; 21] = [
    "automation_runs",
    "automations",
    "blobs",
    "device_access",
    "device_settings",
    "grants",
    "id_approvals_used",
    "id_folders",
    "id_kit_grants",
    "id_kit_switches",
    "id_resources",
    "memories",
    "memory_revisions",
    "services",
    "session_blob_sends",
    "session_blobs",
    "session_events",
    "session_presets",
    "sessions",
    "settings",
    // SQLite's own, for the tables whose row numbers are never used twice.
    "sqlite_sequence",
];

fn pragma(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
}

fn thread_name() -> String {
    std::thread::current().name().unwrap_or("").to_string()
}

fn tables(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut statement = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name != 'tokens' ORDER BY name",
    )?;
    let names = statement.query_map([], |r| r.get(0))?;
    names.collect()
}

#[test]
fn a_new_registry_is_wal_fully_synced_and_at_this_builds_schema() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("registry.db")).unwrap();
    assert_eq!(store.journal_mode(), "wal");
    let (sync, keys, busy, version, names) = store
        .write_blocking(|c| {
            Ok((
                pragma(c, "synchronous")?,
                pragma(c, "foreign_keys")?,
                pragma(c, "busy_timeout")?,
                pragma(c, "user_version")?,
                tables(c)?,
            ))
        })
        .unwrap();
    assert_eq!(sync, 2, "synchronous is FULL");
    assert_eq!(keys, 1, "foreign keys are enforced");
    assert_eq!(busy, BUSY_TIMEOUT.as_millis() as i64);
    assert_eq!(version, i64::from(SCHEMA_VERSION));
    assert_eq!(names, TABLES);
}

/// A new registry and its journal files are the user's only, whatever
/// the process's default mode.
#[cfg(unix)]
#[test]
fn a_new_registry_and_its_journal_are_the_users_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capsule").join("registry.db");
    let store = Store::open(&path).unwrap();
    store
        .write_blocking(|c| c.execute("INSERT INTO services (name) VALUES ('x')", []))
        .unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir.path().join("capsule")), 0o700);
    for name in ["registry.db", "registry.db-wal", "registry.db-shm"] {
        assert_eq!(
            mode(&dir.path().join("capsule").join(name)),
            0o600,
            "{name}"
        );
    }
}

#[test]
fn every_reader_waits_for_locks_and_cannot_write() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("registry.db")).unwrap();
    for _ in 0..8 {
        let (busy, name) = store
            .read_blocking(|c| Ok((pragma(c, "busy_timeout")?, thread_name())))
            .unwrap();
        assert_eq!(busy, BUSY_TIMEOUT.as_millis() as i64);
        assert_eq!(name, "registry-reader");
    }
    let refused =
        store.read_blocking(|c| c.execute("INSERT INTO services (name) VALUES ('x')", []));
    assert!(refused.is_err(), "a reader's connection is read-only");
}

#[test]
fn a_read_sees_the_write_answered_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("registry.db")).unwrap();
    for i in 0..50i64 {
        store
            .write_blocking(move |c| {
                c.execute(
                    "INSERT INTO services (name) VALUES (?1)",
                    params![format!("s{i}")],
                )
            })
            .unwrap();
        let count: i64 = store
            .read_blocking(|c| c.query_row("SELECT count(*) FROM services", [], |r| r.get(0)))
            .unwrap();
        assert_eq!(count, i + 1);
    }
}

#[test]
fn the_same_file_is_the_same_store_and_another_file_is_not() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("a")).unwrap();
    let store = Store::open(&dir.path().join("registry.db")).unwrap();
    let spelled = dir.path().join("a").join("..").join("registry.db");
    assert!(store.same_as(&Store::open(&spelled).unwrap()));
    assert!(!store.same_as(&Store::open(&dir.path().join("other.db")).unwrap()));
    assert!(!Store::in_memory()
        .unwrap()
        .same_as(&Store::in_memory().unwrap()));
}

#[test]
fn the_file_is_closed_with_the_last_handle_and_opens_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let store = Store::open(&path).unwrap();
    let other = store.clone();
    store
        .write_blocking(|c| c.execute("INSERT INTO services (name) VALUES ('cache')", []))
        .unwrap();
    drop(store);
    drop(other);
    // Closed: SQLite folded the write-ahead log away with the last
    // connection.
    assert!(!dir.path().join("registry.db-wal").exists());
    let again = Store::open(&path).unwrap();
    let count: i64 = again
        .read_blocking(|c| c.query_row("SELECT count(*) FROM services", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(count, 1);
}

/// A registry as a build before the store left it: the older journal mode,
/// no schema version, some of the tables, rows in them.
fn older(path: &std::path::Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE grants (app TEXT PRIMARY KEY, manifest TEXT NOT NULL);
         CREATE TABLE tokens (digest TEXT PRIMARY KEY, app TEXT NOT NULL REFERENCES grants(app));
         CREATE TABLE services (
            name TEXT PRIMARY KEY, port INTEGER, socket TEXT,
            state TEXT NOT NULL DEFAULT 'stopped',
            restart_count INTEGER NOT NULL DEFAULT 0, last_healthy_unix INTEGER);
         INSERT INTO grants VALUES ('com.isonomic.chat', '{}');
         INSERT INTO tokens VALUES ('digest', 'com.isonomic.chat');
         INSERT INTO services (name, restart_count) VALUES ('cache', 3);",
    )
    .unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    assert_eq!(pragma(&conn, "user_version").unwrap(), 0);
}

#[test]
fn an_older_registry_is_adopted_with_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    older(&path);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.journal_mode(), "wal");
    let (version, names, restarts, app) = store
        .write_blocking(|c| {
            Ok((
                pragma(c, "user_version")?,
                tables(c)?,
                c.query_row("SELECT restart_count FROM services", [], |r| {
                    r.get::<_, i64>(0)
                })?,
                c.query_row("SELECT app FROM tokens", [], |r| r.get::<_, String>(0))?,
            ))
        })
        .unwrap();
    assert_eq!(version, i64::from(SCHEMA_VERSION));
    assert_eq!(names, TABLES, "the tables it lacked were made");
    assert_eq!(restarts, 3);
    assert_eq!(app, "com.isonomic.chat");
    drop(store);
    // A build before the store still opens it: the mode is in the file, and
    // nothing it reads has changed shape.
    let conn = Connection::open(&path).unwrap();
    let count: i64 = conn
        .query_row("SELECT count(*) FROM grants", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn a_registry_from_a_later_build_is_refused_and_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    older(&path);
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    drop(conn);
    let error = Store::open(&path).err().expect("refused").to_string();
    assert!(error.contains("later build"), "{error}");
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        pragma(&conn, "user_version").unwrap(),
        i64::from(SCHEMA_VERSION + 1)
    );
    let names: Vec<String> = tables(&conn).unwrap();
    assert_eq!(names, ["grants", "services"], "no step ran");
}

#[test]
fn schema_steps_follow_the_capsule_format() {
    assert_eq!(STEPS[0].format, 1, "the first step is format 1");
    assert!(STEPS.windows(2).all(|w| w[0].format <= w[1].format));
    let last = STEPS.last().unwrap().format;
    assert!(last <= capsule_core::format::CAPSULE_FORMAT);
}

#[test]
fn a_token_must_belong_to_a_recorded_approval() {
    let store = Store::in_memory().unwrap();
    let orphan =
        store.write_blocking(|c| c.execute("INSERT INTO tokens VALUES ('digest', 'nobody')", []));
    assert!(orphan.is_err());
}

#[test]
fn a_call_that_panics_is_an_error_and_the_store_carries_on() {
    let store = Store::in_memory().unwrap();
    let lost: rusqlite::Result<()> = store.write_blocking(|c| {
        let tx = c.transaction()?;
        tx.execute("INSERT INTO services (name) VALUES ('half')", [])?;
        panic!("a bug in a caller");
    });
    assert!(lost.is_err());
    let count: i64 = store
        .read_blocking(|c| c.query_row("SELECT count(*) FROM services", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(count, 0, "the unfinished transaction was rolled back");
}

#[test]
fn a_call_from_inside_another_is_refused_not_deadlocked() {
    let store = Store::in_memory().unwrap();
    let inner = store.clone();
    let nested = store
        .write_blocking(move |_| Ok(inner.read_blocking(|_| Ok(())).is_err()))
        .unwrap();
    assert!(nested);
}

#[test]
fn writes_from_many_threads_all_land_one_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("registry.db")).unwrap();
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let store = store.clone();
            std::thread::spawn(move || {
                for i in 0..25 {
                    store
                        .write_blocking(move |c| {
                            c.execute(
                                "INSERT INTO services (name, restart_count) VALUES ('s', 1)
                                 ON CONFLICT(name) DO UPDATE SET restart_count = restart_count + 1",
                                [],
                            )?;
                            c.execute(
                                "INSERT INTO services (name) VALUES (?1)",
                                params![format!("{t}-{i}")],
                            )
                        })
                        .unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        test_support::bound::join_within("a writer thread to finish", thread);
    }
    let (rows, count): (i64, i64) = store
        .read_blocking(|c| {
            c.query_row(
                "SELECT count(*), max(restart_count) FROM services",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .unwrap();
    assert_eq!((rows, count), (201, 200));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_a_runtime_sqlite_runs_on_the_stores_threads_only() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("registry.db")).unwrap();
    let here = std::thread::current().id();
    let (name, id) = store
        .write(|_| Ok((thread_name(), std::thread::current().id())))
        .await
        .unwrap();
    assert_eq!(name, "registry-writer");
    assert_ne!(id, here);
    assert_eq!(
        store.read(|_| Ok(thread_name())).await.unwrap(),
        "registry-reader"
    );
    // A caller that cannot await still keeps SQLite off its thread.
    assert_eq!(
        store.write_blocking(|_| Ok(thread_name())).unwrap(),
        "registry-writer"
    );
    assert_eq!(
        store.read_blocking(|_| Ok(thread_name())).unwrap(),
        "registry-reader"
    );
    // So does one already on a blocking thread, as stored files' calls are.
    let blocking = store.clone();
    let name = tokio::task::spawn_blocking(move || blocking.write_blocking(|_| Ok(thread_name())))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(name, "registry-writer");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_is_done_even_if_its_caller_stops_waiting() {
    let store = Store::in_memory().unwrap();
    // Dropped unpolled past the send: the job is already with the writer.
    let write = store.write(|c| c.execute("INSERT INTO services (name) VALUES ('kept')", []));
    let mut write = std::pin::pin!(write);
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let _ = std::future::Future::poll(write.as_mut(), &mut cx);
    let count: i64 = store
        .read(|c| c.query_row("SELECT count(*) FROM services", [], |r| r.get(0)))
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn on_a_single_thread_runtime_calls_answer_in_place() {
    let store = Store::in_memory().unwrap();
    store
        .write(|c| c.execute("INSERT INTO services (name) VALUES ('cache')", []))
        .await
        .unwrap();
    let name: String = store
        .read(|c| c.query_row("SELECT name FROM services", [], |r| r.get(0)))
        .await
        .unwrap();
    assert_eq!(name, "cache");
    assert!(store.write_blocking(|_| Ok(())).is_ok());
}
