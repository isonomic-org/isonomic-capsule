// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An engine that cannot finish setting a damaged registry aside stops
//! before it opens the registry, so it takes no data that the next start,
//! which finishes the set-aside, would replace.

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
    assert!(!engine.status.success(), "{log}");
    assert!(
        log.contains("setting the registry aside did not finish"),
        "{log}"
    );
    assert!(log.contains("next start can finish it"), "{log}");
    assert_eq!(std::fs::read(root.join("registry.db")).unwrap(), registry);
    assert!(
        !root.join("registry.db-wal").exists(),
        "the store never opened it"
    );
    assert!(mark.exists(), "the next start finishes it");
}
