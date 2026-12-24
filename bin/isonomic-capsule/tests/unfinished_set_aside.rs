// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An engine that cannot finish setting a damaged registry aside stops
//! before it opens the registry, so it takes no data that the next start,
//! which finishes the set-aside, would replace. It exits with its own code,
//! names what is in the way, and writes a problem report for the window.

use std::process::Command;

#[test]
fn an_unfinished_set_aside_stops_the_engine_before_the_registry_opens() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let registry = b"a registry an earlier start began to set aside".repeat(50);
    std::fs::write(root.join("registry.db"), &registry).unwrap();
    std::fs::write(root.join("registry.db-journal"), [0u8; 512]).unwrap();
    let unreadable = root.join("unreadable");
    std::fs::create_dir(&unreadable).unwrap();
    let mark = unreadable.join("registry-20261208T120000Z.db.salvaging");
    std::fs::write(&mark, "file is not a database").unwrap();
    // Something in the way of the journal's move, so the set-aside fails.
    let blocked = unreadable.join("registry-20261208T120000Z.db-journal");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(blocked.join("kept"), b"kept").unwrap();

    let engine = Command::new(env!("CARGO_BIN_EXE_isonomic-capsule"))
        .env_clear()
        .env("ISONOMIC_CAPSULE_DIR", root)
        .env("HOME", root)
        .output()
        .unwrap();
    let file = std::fs::read_to_string(root.join("logs/engine.log")).unwrap_or_default();
    let log = format!("{}{file}", String::from_utf8_lossy(&engine.stderr));
    assert_eq!(engine.status.code(), Some(75), "{log}");
    assert!(log.contains("setting the registry aside as"), "{log}");
    assert!(log.contains("did not finish"), "{log}");
    assert!(log.contains("next start can finish it"), "{log}");
    // It names what is in the way, and what to do about it.
    assert!(log.contains(&blocked.display().to_string()), "{log}");
    assert!(
        log.contains("If this happens again, check the permissions"),
        "{log}"
    );
    assert!(log.contains(&unreadable.display().to_string()), "{log}");
    assert!(log.contains("start 1 in a row"), "{log}");
    // A problem report the window can show.
    let pending = root.join("reports/pending");
    let reports: Vec<String> = std::fs::read_dir(&pending)
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert!(reports[0].contains("did not finish"), "{}", reports[0]);
    assert!(reports[0].contains("registry"), "{}", reports[0]);
    assert!(!root.join("run/engine.sock").exists(), "the socket is gone");
    assert!(!root.join("run/window.sock").exists(), "the socket is gone");
    assert_eq!(std::fs::read(root.join("registry.db")).unwrap(), registry);
    assert!(
        !root.join("registry.db-wal").exists(),
        "the store never opened it"
    );
    assert!(mark.exists(), "the next start finishes it");
}
