// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Only damage sets a registry aside: a file that is busy, or that cannot
//! be opened, is an error and stays where it is. A salvage that fails is
//! said to have failed, not that nothing could be read.

use std::path::Path;
use std::time::Duration;

use registry::check::{check_or_set_aside, check_or_set_aside_at, inspect, CheckError};
use rusqlite::Connection;

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_registry_another_connection_holds_is_busy_not_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("registry.db");
    // In the older journal mode a writer shuts every reader out.
    let holder = Connection::open(&db).unwrap();
    holder
        .execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY);
             INSERT INTO sessions VALUES ('ses_1');
             BEGIN EXCLUSIVE; INSERT INTO sessions VALUES ('ses_2');",
        )
        .unwrap();
    let unreadable = dir.path().join("unreadable");
    let error = inspect(&db, Duration::ZERO).unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy),
        "{error}"
    );
    let error = check_or_set_aside_at(&db, &unreadable, "x", Duration::ZERO, &|_| Ok(()))
        .expect_err("busy is not damage");
    assert!(matches!(error, CheckError::NotChecked(_)), "{error}");
    assert!(
        error.to_string().contains("could not be checked"),
        "{error}"
    );
    assert!(!unreadable.exists(), "nothing is moved");
    assert!(db.exists());
    holder.execute_batch("COMMIT").unwrap();
    assert_eq!(inspect(&db, Duration::ZERO).unwrap(), None);
}

#[test]
fn a_registry_that_cannot_be_opened_is_left_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    // Not a file SQLite can open at all.
    let db = dir.path().join("registry.db");
    std::fs::create_dir(&db).unwrap();
    std::fs::write(db.join("kept"), b"kept").unwrap();
    let unreadable = dir.path().join("unreadable");
    let error = check_or_set_aside(&db, &unreadable, "x").unwrap_err();
    assert!(matches!(error, CheckError::NotChecked(_)), "{error}");
    assert!(!unreadable.exists());
    assert_eq!(std::fs::read(db.join("kept")).unwrap(), b"kept");
}

#[test]
fn a_salvage_that_fails_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("registry.db");
    std::fs::write(&db, b"not a registry any more".repeat(300)).unwrap();
    // The salvage's own working folder cannot be made.
    let unreadable = dir.path().join("unreadable");
    std::fs::create_dir(&unreadable).unwrap();
    std::fs::write(unreadable.join(".salvage-registry-x"), b"in the way").unwrap();
    let set = check_or_set_aside(&db, &unreadable, "x").unwrap().unwrap();
    assert!(set.salvage.failed.is_some(), "{set:?}");
    let message = set.message();
    assert!(
        message.contains("copying what could still be read from it failed"),
        "{message}"
    );
    assert!(
        !message.contains("nothing in it could be read"),
        "{message}"
    );
    assert!(!db.exists(), "the store starts a new one");
    assert_eq!(
        names(&unreadable),
        [".salvage-registry-x", "registry-x.db"],
        "the set-aside is recorded as done"
    );
}

#[test]
fn a_damaged_registry_that_cannot_be_set_aside_is_said_so_and_left_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("registry.db");
    let damaged = b"not a registry any more".repeat(300);
    std::fs::write(&db, &damaged).unwrap();
    // A file where the folder must go: no mark can be written.
    let unreadable = dir.path().join("unreadable");
    std::fs::write(&unreadable, b"in the way").unwrap();
    let error = check_or_set_aside(&db, &unreadable, "x").unwrap_err();
    assert!(matches!(error, CheckError::NotBegun { .. }), "{error}");
    let text = error.to_string();
    assert!(text.contains("is damaged"), "{text}");
    assert!(text.contains("setting it aside could not begin"), "{text}");
    let next = error.next_step().unwrap();
    let folder = format!(
        "check the permissions and free space of {}",
        unreadable.display()
    );
    assert!(next.contains(&folder), "{next}");
    assert_eq!(std::fs::read(&db).unwrap(), damaged);
}
