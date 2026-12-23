// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Linked folders, kit switches and remembered approvals, at the service
//! the broker asks (capsule issue 88). Hermetic: a temporary Capsule and
//! home folder, the identity library's in-memory key store.

mod support;

use isonomic_proto::agents::kits::{Effect, GrantAnswer, Remember, Scope, ScopeKind};
use isonomic_proto::agents::AppId;
use isonomic_proto::permissions::{Asked, FolderAccess, KitState, RequestPermission, Revocable};
use isonomic_proto::{Call, ErrorCode};
use support::*;

/// The Capsule directory, a key store, a system folder and the home folder
/// itself answer `not_linkable`, and nothing is written.
#[test]
fn a_never_linkable_place_is_refused_and_nothing_is_written() {
    let world = World::new();
    let p = world.service().permissions();
    let keys = world.folder(".ssh");
    let app_data = world.folder("Library/Application Support/Notes");
    let inside = world.capsule().join("blobs");
    std::fs::create_dir_all(&inside).unwrap();
    // A link to a refused place is refused as that place.
    let alias = world.home().join("Shortcut");
    std::os::unix::fs::symlink("/usr", &alias).unwrap();
    // Open the service's tables first, so only a link could add to them.
    assert!(list(&p, CHAT).folders.is_empty());
    let before = snapshot(world.dir.path());
    let home = world.home();
    let capsule = world.capsule();
    let refused = [
        capsule.to_str().unwrap(),
        inside.to_str().unwrap(),
        world.dir.path().to_str().unwrap(),
        home.to_str().unwrap(),
        keys.as_str(),
        app_data.as_str(),
        alias.to_str().unwrap(),
        "/usr",
        "/etc",
        "/",
        "/tmp",
    ];
    for path in refused {
        for access in [FolderAccess::Read, FolderAccess::ReadWrite] {
            let error = link(&p, CHAT, path, access).expect_err(path);
            assert_eq!(error.code, ErrorCode::NotLinkable, "{path}");
            assert!(!error.message.is_empty());
        }
    }
    // A folder that is not there cannot be opened, so it cannot be linked.
    let missing = home.join("Missing");
    let error = link(&p, CHAT, missing.to_str().unwrap(), FolderAccess::Read).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotLinkable);
    assert_eq!(before, snapshot(world.dir.path()), "something was written");
    assert!(list(&p, CHAT).folders.is_empty());
    assert!(p.held(&AppId::from(CHAT), &session("s1")).is_empty());
}

#[test]
fn a_linked_folder_is_read_without_asking_and_changed_asking_first() {
    let world = World::new();
    let p = world.service().permissions();
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::ReadWrite).unwrap();
    let design = &held.folders[0];
    assert_eq!(
        (design.name.as_str(), design.path.as_str()),
        ("Design", "~/Design")
    );
    assert_eq!(design.access, FolderAccess::ReadWrite);
    assert!(design.reachable);
    assert!(
        p.folder(CHAT, &design.id).is_some(),
        "the folder is held open"
    );
    assert_eq!(check(&p, CHAT, "s1", &READ, &design.id), GrantAnswer::Allow);
    assert_eq!(check(&p, CHAT, "s1", &WRITE, &design.id), GrantAnswer::Ask);
    // No grant lets a command run there, and no other app reaches it.
    assert!(denied(check(
        &p,
        CHAT,
        "s1",
        &Effect::ExecutesCode,
        &design.id
    )));
    assert!(denied(check(&p, NOTES, "s1", &READ, &design.id)));
    assert!(list(&p, NOTES).folders.is_empty());

    // A second folder of the same name gets its own; a read-only folder
    // refuses a change outright.
    let other = link(&p, CHAT, &world.folder("Work/Design"), FolderAccess::Read).unwrap();
    let second = &other.folders[1];
    assert_eq!(second.name, "Design 2");
    assert_eq!(check(&p, CHAT, "s1", &READ, &second.id), GrantAnswer::Allow);
    assert!(denied(check(&p, CHAT, "s1", &WRITE, &second.id)));

    // Linking the same path again changes its access and keeps its id.
    let narrowed = link(&p, CHAT, &world.folder("Design"), FolderAccess::Read).unwrap();
    assert_eq!(narrowed.folders[0].id, design.id);
    assert_eq!(narrowed.folders[0].access, FolderAccess::Read);
    assert!(denied(check(&p, CHAT, "s1", &WRITE, &design.id)));
    let widened = link(&p, CHAT, &world.folder("Design"), FolderAccess::ReadWrite).unwrap();
    assert_eq!(widened.folders.len(), 2);
    assert_eq!(check(&p, CHAT, "s1", &WRITE, &design.id), GrantAnswer::Ask);
}

/// A revoked folder is refused on the next check, also after a restart;
/// what was not revoked still stands after it.
#[test]
fn a_revoked_folder_is_refused_on_the_next_check_and_after_a_restart() {
    let world = World::new();
    let p = world.service().permissions();
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::ReadWrite).unwrap();
    let design = held.folders[0].id.clone();
    let held = link(&p, CHAT, &world.folder("Notes"), FolderAccess::ReadWrite).unwrap();
    let notes = held.folders[1].id.clone();
    let chat = AppId::from(CHAT);
    let scope = folder_scope(&design);
    p.remember(&chat, &session("s1"), &WRITE, &scope, &Remember::Session);
    p.remember(&chat, &session("s1"), &WRITE, &scope, &Remember::Always);
    assert_eq!(check(&p, CHAT, "s2", &WRITE, &design), GrantAnswer::Allow);
    assert_eq!(list(&p, CHAT).approvals.len(), 2);

    revoke(&p, CHAT, Revocable::Folder(design.clone())).unwrap();
    for effect in [&READ, &WRITE] {
        assert!(denied(check(&p, CHAT, "s1", effect, &design)));
    }
    assert!(
        list(&p, CHAT).approvals.is_empty(),
        "they rested on the folder"
    );
    assert!(p.folder(CHAT, &design).is_none());
    let again = revoke(&p, CHAT, Revocable::Folder(design.clone())).unwrap_err();
    assert_eq!(again.code, ErrorCode::NotFound);

    // The engine starts again: its key store is new, its memory empty.
    let p = world.service().permissions();
    for effect in [&READ, &WRITE] {
        assert!(denied(check(&p, CHAT, "s1", effect, &design)));
    }
    assert_eq!(check(&p, CHAT, "s1", &READ, &notes), GrantAnswer::Allow);
    assert_eq!(check(&p, CHAT, "s1", &WRITE, &notes), GrantAnswer::Ask);
    let held = list(&p, CHAT);
    assert_eq!(held.folders.len(), 1);
    assert_eq!(
        (held.folders[0].id.as_str(), held.folders[0].name.as_str()),
        (notes.as_str(), "Notes")
    );
    assert!(
        p.folder(CHAT, &notes).is_some(),
        "opened again after the restart"
    );
    revoke(&p, CHAT, Revocable::Folder(notes.clone())).unwrap();
    let p = world.service().permissions();
    assert!(denied(check(&p, CHAT, "s1", &READ, &notes)));
    // A key store that lost the person's key can end grants, not issue them.
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::Read);
    let unavailable = held.expect_err("the new key store cannot sign for the person");
    assert_eq!(unavailable.code, ErrorCode::IdentityUnavailable);
    assert!(list(&p, CHAT).folders.is_empty());
}

/// "Always" is the grant again without "ask first": listed, kept across a
/// restart, and ended by its id alone.
#[test]
fn an_always_approval_is_a_grant_that_can_be_revoked() {
    let world = World::new();
    let p = world.service().permissions();
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::ReadWrite).unwrap();
    let design = held.folders[0].id.clone();
    let chat = AppId::from(CHAT);
    let scope = Scope {
        label: "Design".into(),
        ..folder_scope(&design)
    };
    p.remember(&chat, &session("s1"), &WRITE, &scope, &Remember::Always);
    let p = world.service().permissions();
    assert_eq!(check(&p, CHAT, "s9", &WRITE, &design), GrantAnswer::Allow);
    let approvals = list(&p, CHAT).approvals;
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].remember, Remember::Always);
    assert_eq!(approvals[0].effect, Some(WRITE));
    assert_eq!(approvals[0].scope, Some(scope));
    // Another app's name does not reach it.
    let wrong = revoke(&p, NOTES, Revocable::Approval(approvals[0].id.clone())).unwrap_err();
    assert_eq!(wrong.code, ErrorCode::NotFound);
    revoke(&p, CHAT, Revocable::Approval(approvals[0].id.clone())).unwrap();
    assert_eq!(check(&p, CHAT, "s9", &WRITE, &design), GrantAnswer::Ask);
    assert_eq!(check(&p, CHAT, "s9", &READ, &design), GrantAnswer::Allow);
}

/// Two tools with the same effect on the same scope leave one "allow for
/// this chat": revoking it by its id ends it, and the session asks again.
#[test]
fn a_session_approval_is_kept_once_and_ended_by_its_id() {
    let world = World::new();
    let p = world.service().permissions();
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::ReadWrite).unwrap();
    let design = held.folders[0].id.clone();
    let chat = AppId::from(CHAT);
    let scope = folder_scope(&design);
    for _ in 0..2 {
        p.remember(&chat, &session("s1"), &WRITE, &scope, &Remember::Session);
    }
    // Another session's approval is its own.
    p.remember(&chat, &session("s2"), &WRITE, &scope, &Remember::Session);
    let approvals = list(&p, CHAT).approvals;
    assert_eq!(approvals.len(), 2, "{approvals:?}");
    let mine = approvals.iter().find(|a| a.session == Some(session("s1")));
    revoke(&p, CHAT, Revocable::Approval(mine.unwrap().id.clone())).unwrap();
    assert_eq!(check(&p, CHAT, "s1", &WRITE, &design), GrantAnswer::Ask);
    assert_eq!(check(&p, CHAT, "s2", &WRITE, &design), GrantAnswer::Allow);
    assert_eq!(list(&p, CHAT).approvals.len(), 1);
}

#[test]
fn a_kit_switch_has_three_states_and_web_access_is_two_grants() {
    let world = World::new();
    let p = world.service().permissions();
    let web = |p: &identity::permissions::Permissions, app: &str| list(p, app).kits[0].state;
    assert_eq!(web(&p, CHAT), KitState::NotAsked);
    let chat = AppId::from(CHAT);
    let scope = |kind, id: &str| Scope {
        kind,
        id: id.into(),
        label: id.into(),
    };
    let pages = scope(ScopeKind::Web, "pages");
    let site = scope(ScopeKind::Site, "example.org");
    let fetch = Effect::IngestsUntrustedContent;
    let act = Effect::ActsOutward;
    let s1 = session("s1");
    assert!(denied(p.check(&chat, &s1, &fetch, &pages)));

    assert_eq!(kit_on(&p, CHAT, "web").unwrap().kits[0].state, KitState::On);
    assert_eq!(web(&p, NOTES), KitState::NotAsked);
    assert_eq!(p.check(&chat, &s1, &fetch, &pages), GrantAnswer::Allow);
    assert_eq!(p.check(&chat, &s1, &act, &site), GrantAnswer::Ask);
    // A site is remembered for the session at most, never for good.
    p.remember(&chat, &s1, &act, &site, &Remember::Always);
    assert_eq!(p.check(&chat, &s1, &act, &site), GrantAnswer::Ask);
    p.remember(&chat, &s1, &act, &site, &Remember::Session);
    assert_eq!(p.check(&chat, &s1, &act, &site), GrantAnswer::Allow);
    let elsewhere = scope(ScopeKind::Site, "example.net");
    assert_eq!(p.check(&chat, &s1, &act, &elsewhere), GrantAnswer::Ask);
    // Turning it on again issues nothing twice.
    kit_on(&p, CHAT, "web").unwrap();
    assert_eq!(p.held(&chat, &session("s2")).len(), 2);

    // A no is a revoke: off from then on, also after a restart.
    revoke(&p, CHAT, Revocable::Kit("web".into())).unwrap();
    assert_eq!(web(&p, CHAT), KitState::Off);
    assert!(denied(p.check(&chat, &s1, &fetch, &pages)));
    assert!(denied(p.check(&chat, &s1, &act, &site)));
    let p = world.service().permissions();
    assert_eq!(web(&p, CHAT), KitState::Off);

    // The files kit has no switch; an unknown kit is no kit.
    for kit in ["files", "telepathy"] {
        let error = revoke(&p, CHAT, Revocable::Kit(kit.into())).unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{kit}");
    }
    assert_eq!(
        kit_on(&p, CHAT, "files").unwrap_err().code,
        ErrorCode::BadRequest
    );
    let never = kit_on(&p, "com.isonomic.never", "web").unwrap_err();
    assert_eq!(never.code, ErrorCode::NotFound);
}

/// A manifest approved again with fewer kits ends, at that moment,
/// everything the app held for each kit it dropped.
#[tokio::test(flavor = "multi_thread")]
async fn a_narrowed_manifest_drops_what_it_no_longer_names() {
    use broker::Identity as _;
    let world = World::new();
    let service = world.service();
    let p = service.permissions();
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::Read).unwrap();
    let design = held.folders[0].id.clone();
    kit_on(&p, CHAT, "web").unwrap();
    let narrowed = manifest(CHAT, &["web"]);
    world.apps.grant(&narrowed).unwrap();
    service.granted(&narrowed).await.unwrap();
    assert!(denied(check(&p, CHAT, "s1", &READ, &design)));
    let held = list(&p, CHAT);
    assert!(held.folders.is_empty());
    assert_eq!(held.kits[0].state, KitState::On);
    let unnamed = link(&p, CHAT, &world.folder("Design"), FolderAccess::Read).unwrap_err();
    assert_eq!(unnamed.code, ErrorCode::CapabilityDenied);

    let none = manifest(CHAT, &[]);
    world.apps.grant(&none).unwrap();
    service.granted(&none).await.unwrap();
    assert!(p.held(&AppId::from(CHAT), &session("s1")).is_empty());
    // Naming the kit again brings nothing back: the person is asked anew.
    let again = manifest(CHAT, &["files", "web"]);
    world.apps.grant(&again).unwrap();
    service.granted(&again).await.unwrap();
    let held = list(&p, CHAT);
    assert!(held.folders.is_empty());
    assert_eq!(held.kits[0].state, KitState::NotAsked);
}

#[test]
fn what_is_not_built_is_refused_in_plain_words() {
    use isonomic_proto::permissions::{GrantPermission, Grantable};
    let world = World::new();
    let p = world.service().permissions();
    let timed = |session: Option<&str>, expires_at| GrantPermission {
        app: AppId::from(CHAT),
        grant: Grantable::Kit("web".into()),
        session: session.map(support::session),
        expires_at,
    };
    for request in [
        timed(Some("s1"), None),
        timed(None, Some(1_900_000_000_000)),
    ] {
        let error = p.answer(None, Call::PermissionsGrant(request)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
    }
    assert_eq!(list(&p, CHAT).kits[0].state, KitState::NotAsked);
    // No token for a permission request can be minted yet, so none is
    // accepted, whatever it says.
    let own = manifest(CHAT, &["files", "web"]);
    for user_action in [None, Some("ua:made-up".to_string())] {
        let request = RequestPermission {
            ask: Asked::Kit("web".into()),
            user_action: user_action.map(isonomic_proto::agents::UserActionToken::new),
        };
        let refused = p.answer(Some(&own), Call::PermissionsRequest(request));
        assert_eq!(refused.unwrap_err().code, ErrorCode::MissingUserAction);
    }
    assert_eq!(list(&p, CHAT).kits[0].state, KitState::NotAsked);
}
