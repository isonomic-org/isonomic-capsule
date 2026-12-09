// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An engine killed with SIGKILL at each step of setting a damaged
//! registry aside, then started again: the next start finishes the job.
//! Every chat comes back, the set-aside copy and its journal are the
//! damaged files byte for byte, and nothing half-done is left.
//!
//! The engine is this test binary run again as a child, stopped by a
//! signal of its own at a fixed step. `set_aside_child` is not a test of
//! its own.

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use registry::check::{check_or_set_aside, check_or_set_aside_at, damage, Step};
use rusqlite::Connection;

const CHILD_ROOT: &str = "ISONOMIC_TEST_SET_ASIDE_ROOT";
const CHILD_STEP: &str = "ISONOMIC_TEST_SET_ASIDE_STEP";
const CHATS: i64 = 200;
const STAMP: &str = "20261208T120000Z";

fn db(root: &Path) -> PathBuf {
    root.join("registry.db")
}

fn unreadable(root: &Path) -> PathBuf {
    root.join("unreadable")
}

/// A registry whose index root is spoiled, with an unused journal beside
/// it: it fails its check, and every chat can still be read.
fn damaged(root: &Path) -> (Vec<u8>, Vec<u8>) {
    let path = db(root);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA page_size = 4096;
         CREATE TABLE sessions (id TEXT PRIMARY KEY, app TEXT NOT NULL, meta TEXT NOT NULL);",
    )
    .unwrap();
    let meta = "m".repeat(500);
    for i in 0..CHATS {
        conn.execute(
            "INSERT INTO sessions VALUES (?1, 'com.isonomic.chat', ?2)",
            [format!("ses_{i:04}"), meta.clone()],
        )
        .unwrap();
    }
    conn.execute_batch("CREATE INDEX sessions_by_app ON sessions (app, meta);")
        .unwrap();
    let root_page: i64 = conn
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = 'sessions_by_app'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drop(conn);
    let mut bytes = std::fs::read(&path).unwrap();
    let at = (root_page as usize - 1) * 4096;
    bytes[at..at + 4096].fill(0xab);
    std::fs::write(&path, &bytes).unwrap();
    let journal = vec![0u8; 512];
    std::fs::write(root.join("registry.db-journal"), &journal).unwrap();
    assert!(damage(&path).is_some(), "the fixture is damaged");
    (bytes, journal)
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Sets the registry aside, and is killed at the step it is given.
#[test]
#[ignore = "the child of the kill test"]
fn set_aside_child() {
    let Some(root) = std::env::var_os(CHILD_ROOT) else {
        return;
    };
    let root = PathBuf::from(root);
    let step = std::env::var(CHILD_STEP).unwrap();
    let at = |now: Step| {
        if format!("{now:?}") == step {
            // SAFETY: a signal to this process; nothing after it runs.
            unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
        }
    };
    let _ = check_or_set_aside_at(&db(&root), &unreadable(&root), STAMP, Duration::ZERO, &at);
}

#[test]
fn a_set_aside_killed_at_any_step_is_finished_at_the_next_start() {
    let steps = [
        Step::Marked,
        Step::Moved("-journal"),
        Step::Moved(""),
        Step::Aside,
        Step::Copying,
        Step::Salvaged,
        Step::InPlace,
    ];
    for step in steps {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (bytes, journal) = damaged(root);
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "set_aside_child", "--ignored", "--nocapture"])
            .env(CHILD_ROOT, root)
            .env(CHILD_STEP, format!("{step:?}"))
            .output()
            .unwrap();
        assert_eq!(
            child.status.signal(),
            Some(libc::SIGKILL),
            "{step:?} was reached: {}",
            String::from_utf8_lossy(&child.stderr)
        );

        // The next start, with a stamp of its own.
        let set = check_or_set_aside(&db(root), &unreadable(root), "later")
            .unwrap()
            .unwrap_or_else(|| panic!("{step:?}: the set-aside is finished"));
        let to = unreadable(root).join(format!("registry-{STAMP}.db"));
        assert_eq!(set.to, to, "{step:?}");
        assert!(!set.why.is_empty(), "{step:?}");
        assert_eq!(set.salvage.failed, None, "{step:?}");
        assert_eq!(set.salvage.chats, CHATS as u64, "{step:?}: {set:?}");
        assert_eq!(std::fs::read(&to).unwrap(), bytes, "{step:?}");
        let to_journal = unreadable(root).join(format!("registry-{STAMP}.db-journal"));
        assert_eq!(std::fs::read(to_journal).unwrap(), journal, "{step:?}");
        assert_eq!(
            names(&unreadable(root)),
            [
                format!("registry-{STAMP}.db"),
                format!("registry-{STAMP}.db-journal")
            ],
            "{step:?}: only the set-aside copy is left"
        );
        assert_eq!(names(root), ["registry.db", "unreadable"], "{step:?}");
        assert_eq!(damage(&db(root)), None, "{step:?}");
        let count: i64 = Connection::open(db(root))
            .unwrap()
            .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, CHATS, "{step:?}");
        assert_eq!(
            check_or_set_aside(&db(root), &unreadable(root), "again").unwrap(),
            None,
            "{step:?}: done once"
        );
    }
}

#[test]
fn a_copy_set_aside_before_marks_existed_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(unreadable(root)).unwrap();
    let old = unreadable(root).join("registry-20261101T000000Z.db");
    std::fs::write(&old, b"an earlier damaged registry").unwrap();
    Connection::open(db(root))
        .unwrap()
        .execute_batch("CREATE TABLE sessions (id TEXT PRIMARY KEY);")
        .unwrap();
    assert_eq!(
        check_or_set_aside(&db(root), &unreadable(root), "x").unwrap(),
        None
    );
    assert_eq!(std::fs::read(&old).unwrap(), b"an earlier damaged registry");
    assert_eq!(names(&unreadable(root)), ["registry-20261101T000000Z.db"]);
}
