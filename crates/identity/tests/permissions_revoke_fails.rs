// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A revocation that is recorded but whose rows cannot be removed. The
//! grant is in the revoked list on disk, so it allows nothing from that
//! moment on, in this process as after a restart; it stays listed for the
//! person, and revoking it again removes it.

mod support;

use isonomic_proto::agents::kits::GrantAnswer;
use isonomic_proto::agents::AppId;
use isonomic_proto::permissions::{FolderAccess, Revocable};
use support::*;

/// Run `sql` on the Capsule's database, as a fault in it would.
fn database(world: &World, sql: &str) {
    let db = rusqlite::Connection::open(world.capsule().join("registry.db")).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(30)).unwrap();
    db.execute_batch(sql).unwrap();
}

#[test]
fn a_grant_recorded_as_revoked_allows_nothing_though_its_row_stays() {
    let world = World::new();
    let p = world.service().permissions();
    let chat = AppId::from(CHAT);
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::Read).unwrap();
    let design = held.folders[0].id.clone();
    assert_eq!(check(&p, CHAT, "s1", &READ, &design), GrantAnswer::Allow);
    assert_eq!(p.held(&chat, &session("s1")).len(), 1);

    // The grants' rows cannot be deleted; the revoked list is a file and
    // can still be written.
    database(
        &world,
        "CREATE TRIGGER keep_grants BEFORE DELETE ON id_kit_grants
         BEGIN SELECT RAISE(ABORT, 'the row stays'); END;",
    );
    let failed = revoke(&p, CHAT, Revocable::Folder(design.clone()));
    assert!(failed.is_err(), "the revocation is reported as failed");
    let revoked = std::fs::read_to_string(world.capsule().join("identity/revoked")).unwrap();
    assert_eq!(revoked.lines().count(), 1, "and is recorded all the same");

    // At once, and after a restart: nothing is allowed, no session holds
    // the grant, and the folder is still listed so it can be revoked.
    for p in [p.clone(), world.service().permissions()] {
        assert!(denied(check(&p, CHAT, "s1", &READ, &design)));
        assert!(p.held(&chat, &session("s1")).is_empty());
        assert_eq!(list(&p, CHAT).folders.len(), 1);
    }

    // The fault gone, the same revocation goes through.
    database(&world, "DROP TRIGGER keep_grants;");
    revoke(&p, CHAT, Revocable::Folder(design.clone())).unwrap();
    for p in [p, world.service().permissions()] {
        assert!(denied(check(&p, CHAT, "s1", &READ, &design)));
        assert!(list(&p, CHAT).folders.is_empty());
    }
}
