// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An engine that finds the registry damaged but cannot begin to set it
//! aside stops rather than open a file it knows is damaged: with its own
//! exit code, the folder to check named, and a problem report.

use std::process::Command;

#[test]
fn a_damaged_registry_that_cannot_be_set_aside_stops_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let registry = b"a registry whose disk failed".repeat(100);
    std::fs::write(root.join("registry.db"), &registry).unwrap();
    // A file where the folder for set-aside copies must go.
    let unreadable = root.join("unreadable");
    std::fs::write(&unreadable, b"in the way").unwrap();

    let engine = Command::new(env!("CARGO_BIN_EXE_isonomic-capsule"))
        .env_clear()
        .env("ISONOMIC_CAPSULE_DIR", root)
        .env("HOME", root)
        .output()
        .unwrap();
    let file = std::fs::read_to_string(root.join("logs/engine.log")).unwrap_or_default();
    let log = format!("{}{file}", String::from_utf8_lossy(&engine.stderr));
    assert_eq!(engine.status.code(), Some(75), "{log}");
    assert!(log.contains("setting it aside could not begin"), "{log}");
    assert!(
        log.contains("rather than open a registry it knows is damaged"),
        "{log}"
    );
    let folder = format!(
        "check the permissions and free space of {}",
        unreadable.display()
    );
    assert!(log.contains(&folder), "{log}");
    assert!(log.contains("start 1 in a row"), "{log}");
    let reports: Vec<String> = std::fs::read_dir(root.join("reports/pending"))
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert!(reports[0].contains("could not begin"), "{}", reports[0]);
    assert_eq!(std::fs::read(root.join("registry.db")).unwrap(), registry);
    assert!(
        !root.join("registry.db-wal").exists(),
        "the store never opened it"
    );
}
