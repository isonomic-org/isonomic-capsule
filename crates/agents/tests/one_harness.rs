// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine and the SDK build against one copy of the harness, so the
//! session event types they exchange are the same types.

fn read(path: &str) -> String {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    std::fs::read_to_string(format!("{root}/{path}")).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Every harness revision a manifest pins.
fn revisions(manifest: &str) -> Vec<String> {
    let pins = manifest
        .lines()
        .filter(|line| line.starts_with("harness-") && line.contains("isonomic-harness.git"));
    let mut found: Vec<String> = pins
        .filter_map(|line| line.split("rev = \"").nth(1))
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_string)
        .collect();
    found.sort();
    found.dedup();
    found
}

#[test]
fn the_engine_and_the_sdk_pin_the_same_harness() {
    let engine = revisions(&read("Cargo.toml"));
    let sdk = revisions(&read("../isonomic-sdk/Cargo.toml"));
    assert_eq!(engine.len(), 1, "the engine pins one revision: {engine:?}");
    assert_eq!(
        engine, sdk,
        "the engine and the SDK pin different revisions"
    );
}

#[test]
fn the_lock_file_holds_one_copy_of_the_event_types() {
    let lock = read("Cargo.lock");
    let copies = lock.matches("name = \"harness-core\"").count();
    assert_eq!(copies, 1);
}
