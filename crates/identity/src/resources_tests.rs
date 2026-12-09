// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The resources cache never keeps a row read while a write was under
//! way. Each test runs the write at a fixed point: after a read has its
//! row, before it is kept.

use super::*;

fn opened(dir: &Path) -> Resources {
    let owner = PrincipalId::new("did:iso:person").unwrap();
    Resources::open(&dir.join("registry.db"), owner).unwrap()
}

#[test]
fn a_record_read_before_a_claim_commits_is_not_kept_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let resources = opened(dir.path());
    let schema = resources.schema("notes", 1).unwrap();
    // The read finds the schema with no owner; the claim commits before
    // the read keeps what it found.
    *resources.after_read.lock().unwrap() = Some(Box::new(|r: &Resources| {
        r.within("com.isonomic.notes", kind::SCHEMA, "notes", 2)
            .unwrap();
    }));
    assert_eq!(resources.resource(&schema).unwrap().parent, None);
    let space = resources.find("com.isonomic.notes", kind::SPACE, "com.isonomic.notes");
    assert!(space.is_some());
    assert_eq!(
        resources.resource(&schema).unwrap().parent,
        space,
        "the next read sees the claim"
    );
    assert!(!resources.schema_free_for("com.isonomic.chat", "notes"));
}

#[test]
fn a_name_read_before_its_removal_commits_is_not_kept_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let resources = opened(dir.path());
    let blob = resources
        .within("com.isonomic.notes", kind::BLOB, "b1", 1)
        .unwrap();
    *resources.after_read.lock().unwrap() = Some(Box::new(move |r: &Resources| {
        r.remove(&blob).unwrap();
    }));
    assert_eq!(
        resources.find("com.isonomic.notes", kind::BLOB, "b1"),
        Some(blob)
    );
    assert_eq!(
        resources.find("com.isonomic.notes", kind::BLOB, "b1"),
        None,
        "the removal is seen"
    );
}

#[test]
fn a_read_with_no_write_beside_it_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let resources = opened(dir.path());
    let blob = resources
        .within("com.isonomic.notes", kind::BLOB, "b1", 1)
        .unwrap();
    assert!(resources
        .find("com.isonomic.notes", kind::BLOB, "b1")
        .is_some());
    let generation = resources.generation();
    assert!(resources.resource(&blob).is_some());
    assert!(resources.cached().found.values().any(|id| *id == blob));
    assert!(resources.cached().metas.contains_key(&blob));
    assert_eq!(resources.generation(), generation, "a read clears nothing");
}
