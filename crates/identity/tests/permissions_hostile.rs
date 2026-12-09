// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Hostile rows for linked folders and revocation (capsule issue 88). A
//! row is never deleted, only added.
//!
//! - A linked folder swapped for a link is not opened again, in the same
//!   process or after a restart, wherever the link points.
//! - What was revoked stays revoked after a restart: the rows fail if a
//!   revocation is kept in memory only.
//! - A path that is not full, a home folder that is not known, and an app
//!   calling grant or revoke are refused.

mod support;

use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::Arc;

use identity::permissions::Permissions;
use identity::{memory_backend, IdentityService, Person};
use isonomic_proto::agents::kits::{Effect, GrantAnswer, Remember, Scope, ScopeKind};
use isonomic_proto::agents::AppId;
use isonomic_proto::permissions::{
    FolderAccess, GrantPermission, Grantable, Revocable, RevokePermission,
};
use isonomic_proto::{Call, ErrorCode};
use support::*;

fn reachable(p: &Permissions, id: &str) -> bool {
    let held = list(p, CHAT);
    held.folders.iter().find(|f| f.id == id).unwrap().reachable
}

/// Link a folder, move it away, and put a link of the same name in its
/// place.
#[test]
fn a_linked_folder_swapped_for_a_link_is_never_opened_again() {
    let world = World::new();
    let p = world.service().permissions();
    let home = world.home();
    for name in [".ssh", "Other"] {
        std::fs::create_dir_all(home.join(name)).unwrap();
        std::fs::write(home.join(name).join("secret"), "not for an app").unwrap();
    }
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::Read).unwrap();
    let design = held.folders[0].id.clone();
    assert!(reachable(&p, &design));
    assert!(p.folder(CHAT, &design).is_some());

    let (path, away) = (home.join("Design"), home.join("Design-away"));
    std::fs::rename(&path, &away).unwrap();
    // Moved away: not reachable, and the handle held since the link goes.
    assert!(!reachable(&p, &design));
    assert!(p.folder(CHAT, &design).is_none());
    for target in [".ssh", "Other"] {
        symlink(home.join(target), &path).unwrap();
        // In the same process, by the list and by the handle alone.
        assert!(!reachable(&p, &design), "{target}");
        assert!(p.folder(CHAT, &design).is_none(), "{target}");
        // And after a restart, when no handle is held.
        let restarted = world.service().permissions();
        assert!(restarted.folder(CHAT, &design).is_none(), "{target}");
        assert!(!reachable(&restarted, &design), "{target}");
        // Linking the name again judges the place the link points at.
        let again = link(&restarted, CHAT, path.to_str().unwrap(), FolderAccess::Read);
        if target == ".ssh" {
            assert_eq!(again.unwrap_err().code, ErrorCode::NotLinkable);
        }
        std::fs::remove_file(&path).unwrap();
    }
    // Put back, it is the linked folder again.
    std::fs::rename(&away, &path).unwrap();
    assert!(reachable(&p, &design));
    let dir = p.folder(CHAT, &design).expect("the folder itself opens");
    assert!(
        dir.read_dir(".").unwrap().next().is_none(),
        "it is the empty folder"
    );
}

fn revoked_count(world: &World) -> usize {
    let file = world.capsule().join("identity/revoked");
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.lines().filter(|l| !l.trim().is_empty()).count()
}

/// A revoked web kit, a folder narrowed to read and a revoked "always"
/// approval are each still ended after a restart, and each ended grant is
/// in the revoked list.
#[test]
fn what_was_revoked_stays_revoked_after_a_restart() {
    let world = World::new();
    let p = world.service().permissions();
    let chat = AppId::from(CHAT);
    let s1 = session("s1");
    let scope = |kind, id: &str| Scope {
        kind,
        id: id.into(),
        label: id.into(),
    };
    let pages = scope(ScopeKind::Web, "pages");
    let site = scope(ScopeKind::Site, "example.org");
    let (fetch, act) = (Effect::IngestsUntrustedContent, Effect::ActsOutward);

    kit_on(&p, CHAT, "web").unwrap();
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::ReadWrite).unwrap();
    let design = held.folders[0].id.clone();
    let held = link(&p, CHAT, &world.folder("Notes"), FolderAccess::ReadWrite).unwrap();
    let notes = held.folders[1].id.clone();
    p.remember(&chat, &s1, &WRITE, &folder_scope(&notes), &Remember::Always);
    assert_eq!(p.check(&chat, &s1, &fetch, &pages), GrantAnswer::Allow);
    assert_eq!(check(&p, CHAT, "s1", &WRITE, &design), GrantAnswer::Ask);
    assert_eq!(check(&p, CHAT, "s2", &WRITE, &notes), GrantAnswer::Allow);
    assert_eq!(revoked_count(&world), 0);

    // The web kit: two grants end.
    revoke(&p, CHAT, Revocable::Kit("web".into())).unwrap();
    assert_eq!(revoked_count(&world), 2);
    // The folder narrowed to read: its write grant ends.
    link(&p, CHAT, &world.folder("Design"), FolderAccess::Read).unwrap();
    assert_eq!(revoked_count(&world), 3);
    // The "always" approval: that one grant ends.
    let approval = list(&p, CHAT).approvals[0].id.clone();
    revoke(&p, CHAT, Revocable::Approval(approval)).unwrap();
    assert_eq!(revoked_count(&world), 4);

    for p in [p, world.service().permissions()] {
        assert!(denied(p.check(&chat, &s1, &fetch, &pages)));
        assert!(denied(p.check(&chat, &s1, &act, &site)));
        assert_eq!(check(&p, CHAT, "s1", &READ, &design), GrantAnswer::Allow);
        assert!(denied(check(&p, CHAT, "s1", &WRITE, &design)));
        assert_eq!(check(&p, CHAT, "s2", &WRITE, &notes), GrantAnswer::Ask);
        assert_eq!(check(&p, CHAT, "s2", &READ, &notes), GrantAnswer::Allow);
        assert!(list(&p, CHAT).approvals.is_empty());
        // What still stands: read on two folders, write asking on one.
        assert_eq!(p.held(&chat, &s1).len(), 3);
    }
}

#[test]
fn a_path_that_is_not_full_is_refused_and_nothing_is_written() {
    let world = World::new();
    let p = world.service().permissions();
    world.folder("Design");
    assert!(list(&p, CHAT).folders.is_empty());
    let before = snapshot(world.dir.path());
    for path in ["Design", "./Design", "src", "", "~/Design", "home/Design"] {
        let error = link(&p, CHAT, path, FolderAccess::Read).expect_err(path);
        assert_eq!(error.code, ErrorCode::NotLinkable, "{path}");
    }
    assert_eq!(before, snapshot(world.dir.path()));
}

/// An engine that does not know the person's home folder cannot tell its
/// private places apart, so it links nothing.
#[test]
fn without_a_home_folder_nothing_is_linked() {
    let world = World::new();
    let clock = Arc::new(capsule_core::ManualClock::at(1_800_000_000));
    let capsule = world.capsule();
    let person = Person::new(
        &capsule,
        "dddddddddddddddddddddddddddddddd",
        memory_backend(),
        clock,
    );
    let service = IdentityService::new(person).with_apps(Arc::clone(&world.apps));
    let p = service.permissions();
    assert!(list(&p, CHAT).folders.is_empty());
    let before = snapshot(world.dir.path());
    for path in [world.folder("Design"), world.folder(".ssh")] {
        let error = link(&p, CHAT, &path, FolderAccess::Read).unwrap_err();
        assert_eq!(error.code, ErrorCode::NotLinkable, "{path}");
    }
    // The test made folders under home since; the Capsule is unchanged.
    let capsule_before: Vec<_> = before
        .into_iter()
        .filter(|(f, _)| f.starts_with(&capsule))
        .collect();
    assert_eq!(capsule_before, snapshot(Path::new(&capsule)));
}

/// Only the window grants and revokes: the service itself refuses an app,
/// whatever was checked before the call reached it.
#[test]
fn an_app_is_refused_grant_and_revoke_at_the_service() {
    let world = World::new();
    let p = world.service().permissions();
    let own = manifest(CHAT, &["files", "web"]);
    let grant = |grant| {
        Call::PermissionsGrant(GrantPermission {
            app: AppId::from(CHAT),
            grant,
            session: None,
            expires_at: None,
        })
    };
    let folder = isonomic_proto::permissions::LinkFolder {
        path: world.folder("Design"),
        access: FolderAccess::Read,
    };
    let revoke = Call::PermissionsRevoke(RevokePermission {
        app: AppId::from(CHAT),
        permission: Revocable::Kit("web".into()),
    });
    let calls = [
        grant(Grantable::Kit("web".into())),
        grant(Grantable::Folder(folder)),
        revoke,
    ];
    for call in calls {
        let refused = p.answer(Some(&own), call).unwrap_err();
        assert_eq!(refused.code, ErrorCode::CapabilityDenied);
    }
    let held = list(&p, CHAT);
    assert!(held.folders.is_empty());
    assert_eq!(
        held.kits[0].state,
        isonomic_proto::permissions::KitState::NotAsked
    );
}

/// The empty session id is no session's: nothing is remembered or
/// approved once under it, so the standing grants' answer is theirs alone.
#[test]
fn nothing_is_held_for_the_empty_session() {
    let world = World::new();
    let p = world.service().permissions();
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::ReadWrite).unwrap();
    let id = held.folders[0].id.clone();
    let (app, none) = (AppId::from(CHAT), session(""));
    let scope = folder_scope(&id);
    p.remember(&app, &none, &WRITE, &scope, &Remember::Session);
    assert_eq!(p.standing(&app, &WRITE, &scope), GrantAnswer::Ask);
    let call = isonomic_proto::agents::CallId::from("cal_0001");
    let once = p.approve_once(&app, &none, &WRITE, &scope, &call).unwrap();
    assert!(once.is_none());
    assert_eq!(p.standing(&app, &WRITE, &scope), GrantAnswer::Ask);
    assert_eq!(p.standing(&app, &READ, &scope), GrantAnswer::Allow);
    assert!(list(&p, CHAT).approvals.is_empty());
}
