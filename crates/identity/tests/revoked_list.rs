// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The revoked grants list, when it cannot be read or is not whole. A
//! grant it lists never counts as live: while the list cannot be read no
//! grant is honoured, and the list is never replaced by a shorter one.

mod support;

use std::sync::Arc;

use broker::Identity;
use capsule_core::ManualClock;
use identity::apps::{grant_ids, AppIds};
use identity::{memory_backend, IdentityService, Person};
use isonomic_proto::agents::kits::GrantAnswer;
use isonomic_proto::agents::AppId;
use isonomic_proto::manifest::{Schema, SqlAccess};
use isonomic_proto::permissions::FolderAccess;
use isonomic_proto::{Call, ErrorCode};
use support::*;

fn revoked_file(world: &World) -> std::path::PathBuf {
    world.capsule().join("identity/revoked")
}

/// Ways the list can go wrong: a line that is not a grant id, and a file
/// that cannot be read at all.
fn spoil(world: &World, how: usize) {
    let file = revoked_file(world);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    if how == 0 {
        let mut text = std::fs::read_to_string(&file).unwrap_or_default();
        text.push_str("not a grant id\n");
        std::fs::write(&file, text).unwrap();
    } else {
        let _ = std::fs::remove_file(&file);
        std::fs::create_dir_all(&file).unwrap();
    }
}

/// The list made whole again, holding `ids` where it could not be read.
fn mend(world: &World, ids: &[String]) {
    let file = revoked_file(world);
    if file.is_dir() {
        std::fs::remove_dir_all(&file).unwrap();
        let text: String = ids.iter().map(|id| format!("{id}\n")).collect();
        std::fs::write(&file, text).unwrap();
    } else {
        let text = std::fs::read_to_string(&file).unwrap();
        let whole: String = text
            .lines()
            .filter(|l| *l != "not a grant id")
            .map(|l| format!("{l}\n"))
            .collect();
        std::fs::write(&file, whole).unwrap();
    }
}

#[test]
fn an_unreadable_list_is_an_error_and_never_an_empty_one() {
    for how in 0..2 {
        let world = World::new();
        let apps = AppIds::new(&world.capsule());
        assert!(apps.revoked().unwrap().is_empty(), "no list: none revoked");
        spoil(&world, how);
        assert!(apps.revoked().is_err(), "spoiled {how}");
    }
}

#[test]
fn no_linked_folder_is_honoured_while_the_list_cannot_be_read() {
    for how in 0..2 {
        let world = World::new();
        let p = world.service().permissions();
        let chat = AppId::from(CHAT);
        let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::Read).unwrap();
        let design = held.folders[0].id.clone();
        assert_eq!(check(&p, CHAT, "s1", &READ, &design), GrantAnswer::Allow);

        spoil(&world, how);
        let restarted = world.service().permissions();
        assert!(denied(check(&restarted, CHAT, "s1", &READ, &design)));
        assert!(restarted.held(&chat, &session("s1")).is_empty());

        mend(&world, &[]);
        let mended = world.service().permissions();
        assert_eq!(
            check(&mended, CHAT, "s1", &READ, &design),
            GrantAnswer::Allow
        );
    }
}

fn notes() -> isonomic_proto::Manifest {
    let mut notes = manifest(NOTES, &[]);
    notes.schemas = vec![Schema {
        name: "notes".into(),
    }];
    notes
}

fn service(world: &World, approved: &Arc<broker::Apps>) -> IdentityService {
    let person = Person::new(
        &world.capsule(),
        "dddddddddddddddddddddddddddddddd",
        memory_backend(),
        Arc::new(ManualClock::at(1_800_000_000)),
    );
    IdentityService::new(person).with_apps(Arc::clone(approved))
}

fn query() -> Call {
    Call::SqlQuery {
        sql: "select 1".into(),
        params: vec![],
        schema: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_app_data_call_is_allowed_while_the_list_cannot_be_read() {
    for how in 0..2 {
        let world = World::new();
        let notes = notes();
        world.apps.grant(&notes).unwrap();
        let svc = service(&world, &world.apps);
        svc.get().await.unwrap();
        svc.check(&notes, &query()).await.unwrap();

        // The app's grants revoked and kept, then the list spoiled.
        let ids = grant_ids(&AppIds::new(&world.capsule()).grants(&notes.id));
        std::fs::write(revoked_file(&world), ids.join("\n") + "\n").unwrap();
        spoil(&world, how);
        let restarted = service(&world, &world.apps);
        let refused = restarted.check(&notes, &query()).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::IdentityUnavailable, "{refused:?}");
        assert!(refused.message.contains("revoked"), "{}", refused.message);

        mend(&world, &ids);
        let mended = service(&world, &world.apps);
        let refused = mended.check(&notes, &query()).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::CapabilityDenied, "still revoked");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_that_cannot_be_read_is_never_written_over() {
    let world = World::new();
    let notes = notes();
    world.apps.grant(&notes).unwrap();
    let svc = service(&world, &world.apps);
    svc.get().await.unwrap();
    svc.granted(&notes).await.unwrap();
    let before = AppIds::new(&world.capsule()).grants(&notes.id);

    std::fs::write(revoked_file(&world), "earlier\n").unwrap();
    // Reading another schema changes the grants: the old ones are revoked.
    let mut changed = notes.clone();
    changed.capabilities.sql = Some(SqlAccess {
        schemas: vec!["other".into()],
    });
    let refused = svc.granted(&changed).await;
    assert!(refused.is_err(), "the change waits for a readable list");
    assert_eq!(
        std::fs::read_to_string(revoked_file(&world)).unwrap(),
        "earlier\n",
        "kept as it was"
    );
    assert_eq!(AppIds::new(&world.capsule()).grants(&notes.id), before);
}
