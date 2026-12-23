// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A grant made while the shell approves a manifest that names fewer kits,
//! interleaved both ways at fixed points: the app never ends up holding a
//! folder, a switch or a grant for a kit its manifest no longer names.

use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use broker::{Apps, TokenKey};
use capsule_core::ManualClock;
use isonomic_proto::agents::{AppId, SessionId};
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::permissions::{
    FolderAccess, GrantPermission, Grantable, KitState, LinkFolder, ListPermissions,
    Permissions as Listed,
};
use isonomic_proto::{Call, Capabilities, ErrorCode, Manifest, Reply, WireError};
use registry::GrantStore;

use super::{Permissions, Point};
use crate::{memory_backend, IdentityService, Person};

const CHAT: &str = "com.isonomic.chat";

fn manifest(kits: &[&str]) -> Manifest {
    Manifest {
        id: CHAT.into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess {
                skills: None,
                kits: kits.iter().map(|k| k.to_string()).collect(),
            }),
            ..Default::default()
        },
        schemas: vec![],
    }
}

struct World {
    dir: tempfile::TempDir,
    apps: Arc<Apps>,
    permissions: Permissions,
}

/// Chat approved naming the files and web kits.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let (capsule, home) = (dir.path().join("capsule"), dir.path().join("home"));
    std::fs::create_dir_all(&capsule).unwrap();
    std::fs::create_dir_all(home.join("Design")).unwrap();
    let store = GrantStore::open(&capsule.join("registry.db")).unwrap();
    let apps = Arc::new(Apps::new(store, TokenKey::fixed([3; 32])));
    apps.grant(&manifest(&["files", "web"])).unwrap();
    let clock = Arc::new(ManualClock::at(1_800_000_000));
    let key = "dddddddddddddddddddddddddddddddd";
    let person = Person::new(&capsule, key, memory_backend(), clock);
    let service = IdentityService::new(person)
        .with_apps(Arc::clone(&apps))
        .with_home(&home);
    let permissions = service.permissions();
    World {
        dir,
        apps,
        permissions,
    }
}

/// What the test grants: a folder, or web access.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Folder,
    Web,
}

impl Kind {
    /// The manifest that drops this kind's kit and keeps the other.
    fn narrowed(self) -> Manifest {
        match self {
            Kind::Folder => manifest(&["web"]),
            Kind::Web => manifest(&["files"]),
        }
    }
}

fn grant(w: &World, kind: Kind) -> Result<Reply, WireError> {
    let path = w.dir.path().join("home/Design");
    let grant = match kind {
        Kind::Folder => Grantable::Folder(LinkFolder {
            path: path.to_string_lossy().into_owned(),
            access: FolderAccess::ReadWrite,
        }),
        Kind::Web => Grantable::Kit("web".into()),
    };
    let request = GrantPermission {
        app: AppId::from(CHAT),
        grant,
        session: None,
        expires_at: None,
    };
    w.permissions.answer(None, Call::PermissionsGrant(request))
}

fn list(p: &Permissions) -> Listed {
    let request = ListPermissions {
        app: Some(AppId::from(CHAT)),
    };
    match p.answer(None, Call::PermissionsList(request)).unwrap() {
        Reply::Permissions(listed) => *listed,
        other => panic!("not a permissions reply: {other:?}"),
    }
}

/// Nothing is left for the kit `kind` stands for, nor anything at all:
/// the other kit was never granted.
fn nothing_held(w: &World, kind: Kind) {
    let listed = list(&w.permissions);
    assert!(listed.folders.is_empty(), "{kind:?}: a folder is left");
    for kit in &listed.kits {
        assert_eq!(kit.state, KitState::NotAsked, "{kind:?}: a switch is left");
    }
    let held = w
        .permissions
        .held(&AppId::from(CHAT), &SessionId::from("s1"));
    assert!(held.is_empty(), "{kind:?}: grants are left: {held:?}");
}

fn hook(w: &World, at: Point, reached: Sender<()>, go: Option<std::sync::mpsc::Receiver<()>>) {
    let go = Mutex::new(go);
    let hook = move |point: Point| {
        if point == at {
            reached.send(()).unwrap();
            if let Some(go) = go.lock().unwrap().as_ref() {
                go.recv().unwrap();
            }
        }
    };
    *w.permissions.0.permissions.hook.lock().unwrap() = Some(Arc::new(hook));
}

/// The grant is judged and holds the lock when the new manifest is
/// recorded: the approval narrows after it, and drops what it granted.
#[test]
fn an_approval_after_a_judged_grant_drops_what_it_granted() {
    for kind in [Kind::Folder, Kind::Web] {
        let w = world();
        let (reached, at) = channel();
        let (go, wait) = channel();
        hook(&w, Point::Judged, reached, Some(wait));
        let granted = thread::scope(|s| {
            let granting = s.spawn(|| grant(&w, kind));
            at.recv().unwrap();
            let narrowed = kind.narrowed();
            w.apps.grant(&narrowed).unwrap();
            let p = w.permissions.clone();
            let approving = s.spawn(move || p.approved(&narrowed));
            go.send(()).unwrap();
            let granted = granting.join().unwrap();
            approving.join().unwrap().unwrap();
            granted
        });
        // Judged under the manifest current then, so it was granted.
        assert!(granted.is_ok(), "{kind:?}: {granted:?}");
        nothing_held(&w, kind);
    }
}

/// The new manifest is recorded and its narrowing holds the lock while
/// the grant waits for it: the grant is judged under the new manifest,
/// and refused.
#[test]
fn a_grant_waiting_on_an_approval_is_judged_under_the_new_manifest() {
    for kind in [Kind::Folder, Kind::Web] {
        let w = world();
        let (reached, at) = channel();
        hook(&w, Point::Waiting, reached, None);
        let granted = thread::scope(|s| {
            let mut kept = w.permissions.open().unwrap();
            let granting = s.spawn(|| grant(&w, kind));
            // The grant has started and is about to take the lock.
            at.recv().unwrap();
            let narrowed = kind.narrowed();
            w.apps.grant(&narrowed).unwrap();
            let open = kept.as_mut().unwrap();
            w.permissions.narrow(open, &narrowed).unwrap();
            drop(kept);
            granting.join().unwrap()
        });
        let refused = granted.expect_err("granted for a dropped kit");
        assert_eq!(refused.code, ErrorCode::CapabilityDenied, "{kind:?}");
        nothing_held(&w, kind);
    }
}
