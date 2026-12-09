// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A revocation that is recorded but whose rows cannot be removed. The
//! grant is in the revoked list on disk, so it allows nothing from that
//! moment on, in this process as after a restart; it stays listed for the
//! person, and revoking it again removes it. No approval renews it.

mod support;

use isonomic_proto::agents::kits::{Effect, GrantAnswer, Remember, Scope, ScopeKind};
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

/// A revoked grant whose row stays is never renewed by "Always", nor
/// answered by "this chat": it comes back only when granted again.
#[test]
fn an_approval_after_a_revoke_brings_nothing_back() {
    let world = World::new();
    let p = world.service().permissions();
    let chat = AppId::from(CHAT);
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::ReadWrite).unwrap();
    let design = held.folders[0].id.clone();
    assert_eq!(check(&p, CHAT, "s1", &WRITE, &design), GrantAnswer::Ask);

    database(
        &world,
        "CREATE TRIGGER keep_grants BEFORE DELETE ON id_kit_grants
         BEGIN SELECT RAISE(ABORT, 'the row stays'); END;",
    );
    assert!(revoke(&p, CHAT, Revocable::Folder(design.clone())).is_err());
    // The person's answers to the question asked before the revoke.
    let scope = folder_scope(&design);
    p.remember(&chat, &session("s1"), &WRITE, &scope, &Remember::Always);
    p.remember(&chat, &session("s1"), &WRITE, &scope, &Remember::Session);
    for p in [p.clone(), world.service().permissions()] {
        assert!(denied(check(&p, CHAT, "s1", &WRITE, &design)));
        assert!(denied(check(&p, CHAT, "s9", &WRITE, &design)));
        assert!(p.held(&chat, &session("s1")).is_empty());
        let approvals = list(&p, CHAT).approvals;
        assert!(
            approvals.iter().all(|a| a.remember != Remember::Always),
            "no grant was made"
        );
    }
}

/// An answer that comes after its grant was revoked is not kept for a
/// grant made later on the same scope.
#[test]
fn a_late_answer_does_not_carry_over_to_a_new_grant() {
    let world = World::new();
    let p = world.service().permissions();
    let chat = AppId::from(CHAT);
    let s1 = session("s1");
    let site = Scope {
        kind: ScopeKind::Site,
        id: "example.org".into(),
        label: "example.org".into(),
    };
    let act = Effect::ActsOutward;
    kit_on(&p, CHAT, "web").unwrap();
    assert_eq!(p.check(&chat, &s1, &act, &site), GrantAnswer::Ask);
    revoke(&p, CHAT, Revocable::Kit("web".into())).unwrap();
    p.remember(&chat, &s1, &act, &site, &Remember::Session);
    p.remember(&chat, &s1, &act, &site, &Remember::Always);
    assert!(denied(p.check(&chat, &s1, &act, &site)));

    // Granted again through the shell: asked again, as a new grant is.
    kit_on(&p, CHAT, "web").unwrap();
    assert_eq!(p.check(&chat, &s1, &act, &site), GrantAnswer::Ask);
    assert!(list(&p, CHAT).approvals.is_empty());
}
