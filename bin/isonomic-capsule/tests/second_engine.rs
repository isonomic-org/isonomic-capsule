// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A second engine for the same Capsule exits cleanly, so a login agent that
//! starts one while another is serving doesn't restart it in a loop.

use std::process::Command;

use capsule_core::CapsulePaths;

#[tokio::test]
async fn a_second_engine_exits_cleanly_while_the_first_serves() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    // Stand in for the first engine: hold its socket and lock.
    let _first = broker::bind(&paths.engine_socket()).unwrap();

    let second = Command::new(env!("CARGO_BIN_EXE_isonomic-capsule"))
        .env_clear()
        .env("ISONOMIC_CAPSULE_DIR", dir.path())
        .env("HOME", dir.path())
        .output()
        .unwrap();
    // Once the Capsule is accepted the engine writes its own log file.
    let file = std::fs::read_to_string(dir.path().join("logs/engine.log")).unwrap_or_default();
    let log = format!("{}{file}", String::from_utf8_lossy(&second.stderr));
    assert!(second.status.success(), "{:?}: {log}", second.status);
    assert!(log.contains("another engine is already serving"), "{log}");
    assert!(log.contains("exiting"), "{log}");
}

#[tokio::test]
async fn a_second_engine_leaves_the_first_engines_files_alone() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let _first = broker::bind(&paths.engine_socket()).unwrap();
    // What the second would take as damage, were it to look.
    let registry = b"not a registry the second engine may judge".repeat(100);
    std::fs::write(paths.registry_db(), &registry).unwrap();
    std::fs::write(
        dir.path().join("registry.db-wal"),
        b"the first engine's log",
    )
    .unwrap();

    let second = Command::new(env!("CARGO_BIN_EXE_isonomic-capsule"))
        .env_clear()
        .env("ISONOMIC_CAPSULE_DIR", dir.path())
        .env("HOME", dir.path())
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&second.stderr);
    assert!(second.status.success(), "{:?}: {log}", second.status);
    assert!(log.contains("another engine is already serving"), "{log}");
    assert_eq!(std::fs::read(paths.registry_db()).unwrap(), registry);
    assert!(dir.path().join("registry.db-wal").exists(), "{log}");
    assert!(!dir.path().join("unreadable").exists(), "{log}");
    assert!(
        !paths.capsule_marker().exists(),
        "the format check waits too"
    );
}
