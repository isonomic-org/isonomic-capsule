// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An engine killed with SIGKILL at each step of setting a damaged
//! registry aside, then started again: the next start finishes the job.
//! Every chat and approval comes back, the set-aside copy and the files
//! beside it are the damaged ones byte for byte, and nothing half-done is
//! left. A fault at a step leaves the set-aside unfinished, for the next
//! start; a second set-aside in the same second never takes the first
//! one's name.
//!
//! The engine is this test binary run again as a child, stopped by a
//! signal of its own at a fixed step. `set_aside_child` is not a test of
//! its own.

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use registry::check::{check_or_set_aside, check_or_set_aside_at, inspect, CheckError, Step};
use rusqlite::Connection;

const CHILD_ROOT: &str = "ISONOMIC_TEST_SET_ASIDE_ROOT";
const CHILD_STEP: &str = "ISONOMIC_TEST_SET_ASIDE_STEP";
const CHATS: i64 = 200;
const APPS: i64 = 3;
const STAMP: &str = "20261208T120000Z";

fn db(root: &Path) -> PathBuf {
    root.join("registry.db")
}

fn unreadable(root: &Path) -> PathBuf {
    root.join("unreadable")
}

fn checked(db: &Path) -> Option<String> {
    inspect(db, Duration::ZERO).unwrap()
}

/// The damaged registry's files, by suffix, as they must be set aside.
struct Fixture(Vec<(&'static str, Vec<u8>)>);

fn fill(conn: &Connection) -> i64 {
    conn.execute_batch(
        "PRAGMA page_size = 4096;
         CREATE TABLE sessions (id TEXT PRIMARY KEY, app TEXT NOT NULL, meta TEXT NOT NULL);
         CREATE TABLE grants (app TEXT PRIMARY KEY, manifest TEXT NOT NULL);",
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
    conn.query_row(
        "SELECT rootpage FROM sqlite_master WHERE name = 'sessions_by_app'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn grant(conn: &Connection) {
    for i in 0..APPS {
        conn.execute(
            "INSERT INTO grants VALUES (?1, '{}')",
            [format!("com.isonomic.app{i}")],
        )
        .unwrap();
    }
}

/// Spoil page `n` of the main file: the index root, which no chat is on.
fn spoil(path: &Path, n: i64) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    let at = (n as usize - 1) * 4096;
    bytes[at..at + 4096].fill(0xab);
    std::fs::write(path, &bytes).unwrap();
    bytes
}

/// In the older journal mode, with an unused journal beside it.
fn rollback(root: &Path) -> Fixture {
    let conn = Connection::open(db(root)).unwrap();
    let index = fill(&conn);
    grant(&conn);
    drop(conn);
    let main = spoil(&db(root), index);
    let journal = vec![0u8; 512];
    std::fs::write(root.join("registry.db-journal"), &journal).unwrap();
    assert!(checked(&db(root)).is_some(), "the fixture is damaged");
    Fixture(vec![("", main), ("-journal", journal)])
}

/// In WAL mode, as a crash leaves it: the approvals only in the log.
fn wal(root: &Path) -> Fixture {
    let live = tempfile::tempdir().unwrap();
    let path = live.path().join("registry.db");
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    let index = fill(&conn);
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    grant(&conn);
    for suffix in ["", "-wal", "-shm"] {
        let from = format!("{}{suffix}", path.display());
        std::fs::copy(from, format!("{}{suffix}", db(root).display())).unwrap();
    }
    drop(conn);
    let main = spoil(&db(root), index);
    let log = std::fs::read(root.join("registry.db-wal")).unwrap();
    assert!(!log.is_empty());
    assert!(checked(&db(root)).is_some(), "the fixture is damaged");
    Fixture(vec![("", main), ("-wal", log)])
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn count(db: &Path, table: &str) -> i64 {
    Connection::open(db)
        .unwrap()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

/// The next start finishes what `step` cut short, and only once.
fn finished(root: &Path, fixture: &Fixture, step: &str) {
    let set = check_or_set_aside(&db(root), &unreadable(root), "later")
        .unwrap()
        .unwrap_or_else(|| panic!("{step}: the set-aside is finished"));
    let to = unreadable(root).join(format!("registry-{STAMP}.db"));
    assert_eq!(set.to, to, "{step}");
    assert!(!set.why.is_empty(), "{step}");
    assert_eq!(set.salvage.failed, None, "{step}");
    assert_eq!(set.salvage.chats, CHATS as u64, "{step}: {set:?}");
    assert_eq!(set.salvage.apps, APPS as u64, "{step}: {set:?}");
    for (suffix, bytes) in &fixture.0 {
        let aside = std::fs::read(format!("{}{suffix}", to.display())).unwrap();
        assert!(aside == *bytes, "{step}: {suffix} kept byte for byte");
    }
    let left = names(&unreadable(root));
    assert!(
        left.iter()
            .all(|n| n.starts_with(&format!("registry-{STAMP}.db")) && !n.ends_with(".salvaging")),
        "{step}: only the set-aside copy is left: {left:?}"
    );
    assert_eq!(names(root), ["registry.db", "unreadable"], "{step}");
    assert_eq!(checked(&db(root)), None, "{step}");
    assert_eq!(count(&db(root), "sessions"), CHATS, "{step}");
    assert_eq!(count(&db(root), "grants"), APPS, "{step}");
    let again = check_or_set_aside(&db(root), &unreadable(root), "again").unwrap();
    assert_eq!(again, None, "{step}: done once");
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
        Ok(())
    };
    let _ = check_or_set_aside_at(&db(&root), &unreadable(&root), STAMP, Duration::ZERO, &at);
}

#[test]
fn a_set_aside_killed_at_any_step_is_finished_at_the_next_start() {
    let rollback_steps = [
        Step::Marked,
        Step::Moved("-journal"),
        Step::Moved(""),
        Step::Aside,
        Step::Copying,
        Step::Salvaged,
        Step::InPlace,
    ];
    let wal_steps = [Step::Moved("-wal"), Step::Moved("-shm"), Step::Moved("")];
    let cases = rollback_steps
        .iter()
        .map(|s| (rollback as fn(&Path) -> Fixture, s))
        .chain(wal_steps.iter().map(|s| (wal as fn(&Path) -> Fixture, s)));
    for (make, step) in cases {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let fixture = make(root);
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
        finished(root, &fixture, &format!("{step:?}"));
    }
}

/// A fault of `kind` at `at`; every other step goes on.
fn fault_at(at: Step, kind: std::io::ErrorKind) -> impl Fn(Step) -> std::io::Result<()> {
    move |now| match now == at {
        true => Err(std::io::Error::new(kind, "the disk said no")),
        false => Ok(()),
    }
}

#[test]
fn a_fault_once_the_mark_is_written_leaves_the_set_aside_unfinished_for_the_next_start() {
    // The step right after the mark is written, one after the move, one
    // with the new registry in place.
    for at in [Step::Marked, Step::Moved(""), Step::InPlace] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let fixture = rollback(root);
        let fault = fault_at(at, std::io::ErrorKind::Other);
        let error =
            check_or_set_aside_at(&db(root), &unreadable(root), STAMP, Duration::ZERO, &fault)
                .unwrap_err();
        let CheckError::Unfinished { copy, .. } = &error else {
            panic!("{at:?}: {error}");
        };
        assert_eq!(*copy, unreadable(root).join(format!("registry-{STAMP}.db")));
        assert!(error.next_step().unwrap().contains("If this happens again"));
        let mark = format!("registry-{STAMP}.db.salvaging");
        assert!(names(&unreadable(root)).contains(&mark), "{at:?}");
        finished(root, &fixture, &format!("{at:?}"));
    }
}

#[test]
fn a_full_disk_while_copying_leaves_the_set_aside_for_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let fixture = rollback(root);
    let full = fault_at(Step::Copying, std::io::ErrorKind::StorageFull);
    let error = check_or_set_aside_at(&db(root), &unreadable(root), STAMP, Duration::ZERO, &full)
        .unwrap_err();
    assert!(matches!(error, CheckError::Unfinished { .. }), "{error}");
    let next = error.next_step().unwrap();
    assert!(next.contains("free some space"), "{next}");
    assert!(!db(root).exists(), "no partial registry is in place");
    finished(root, &fixture, "a full disk");
}

#[test]
fn a_set_aside_that_cannot_move_a_file_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    rollback(root);
    // A set-aside an earlier start began, and a folder where its journal
    // must go.
    std::fs::create_dir(unreadable(root)).unwrap();
    let mark = unreadable(root).join(format!("registry-{STAMP}.db.salvaging"));
    std::fs::write(&mark, "file is not a database").unwrap();
    let blocked = unreadable(root).join(format!("registry-{STAMP}.db-journal"));
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(blocked.join("kept"), b"kept").unwrap();
    let error = check_or_set_aside(&db(root), &unreadable(root), "later").unwrap_err();
    let text = error.to_string();
    assert!(matches!(error, CheckError::Unfinished { .. }), "{text}");
    assert!(text.contains(&blocked.display().to_string()), "{text}");
    let next = error.next_step().unwrap();
    assert!(
        next.contains(&unreadable(root).display().to_string()),
        "{next}"
    );
    assert!(mark.exists() && db(root).exists(), "nothing is lost");
}

#[test]
fn a_set_aside_under_a_numbered_name_is_finished_at_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(unreadable(root)).unwrap();
    let first = unreadable(root).join(format!("registry-{STAMP}.db"));
    std::fs::write(&first, b"the copy set aside a moment ago").unwrap();
    rollback(root);
    let fault = fault_at(Step::Moved(""), std::io::ErrorKind::Other);
    let error = check_or_set_aside_at(&db(root), &unreadable(root), STAMP, Duration::ZERO, &fault)
        .unwrap_err();
    let second = unreadable(root).join(format!("registry-{STAMP}-1.db"));
    assert!(
        matches!(&error, CheckError::Unfinished { copy, .. } if *copy == second),
        "{error}"
    );
    let set = check_or_set_aside(&db(root), &unreadable(root), "later")
        .unwrap()
        .unwrap();
    assert_eq!(set.to, second);
    assert_eq!(set.salvage.chats, CHATS as u64, "{set:?}");
    assert_eq!(
        std::fs::read(&first).unwrap(),
        b"the copy set aside a moment ago"
    );
    assert_eq!(count(&db(root), "sessions"), CHATS);
}

#[test]
fn a_second_set_aside_in_the_same_second_takes_a_name_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(unreadable(root)).unwrap();
    let first = unreadable(root).join(format!("registry-{STAMP}.db"));
    std::fs::write(&first, b"the copy set aside a moment ago").unwrap();
    let fixture = rollback(root);
    let set = check_or_set_aside(&db(root), &unreadable(root), STAMP)
        .unwrap()
        .unwrap();
    let second = unreadable(root).join(format!("registry-{STAMP}-1.db"));
    assert_eq!(set.to, second);
    assert_eq!(
        std::fs::read(&first).unwrap(),
        b"the copy set aside a moment ago"
    );
    assert!(
        std::fs::read(&second).unwrap() == fixture.0[0].1,
        "kept whole"
    );
    assert_eq!(set.salvage.chats, CHATS as u64, "{set:?}");
    assert_eq!(count(&db(root), "sessions"), CHATS);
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
    let set = check_or_set_aside(&db(root), &unreadable(root), "x").unwrap();
    assert_eq!(set, None);
    assert_eq!(std::fs::read(&old).unwrap(), b"an earlier damaged registry");
    assert_eq!(names(&unreadable(root)), ["registry-20261101T000000Z.db"]);
}
