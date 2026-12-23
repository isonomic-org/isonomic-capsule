// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A Capsule, a home folder and an app for the permissions tests, all in
//! one temporary directory. The key store is the identity library's
//! in-memory one.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use broker::{Apps, TokenKey};
use capsule_core::ManualClock;
use identity::permissions::Permissions;
use identity::{memory_backend, IdentityService, Person};
use isonomic_proto::agents::kits::{Effect, GrantAnswer, Scope, ScopeKind};
use isonomic_proto::agents::{AppId, SessionId};
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::permissions::{
    FolderAccess, GrantPermission, Grantable, LinkFolder, ListPermissions, Permissions as Listed,
    Revocable, RevokePermission,
};
use isonomic_proto::{Call, Capabilities, Manifest, Reply, WireError};
use registry::GrantStore;

pub const CHAT: &str = "com.isonomic.chat";
pub const NOTES: &str = "com.isonomic.notes";

pub fn manifest(id: &str, kits: &[&str]) -> Manifest {
    Manifest {
        id: id.into(),
        name: "App".into(),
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

/// One temporary directory: `capsule` and `home` inside it.
pub struct World {
    pub dir: tempfile::TempDir,
    pub apps: Arc<Apps>,
}

impl World {
    /// Chat and Notes approved, each naming the files and web kits.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("capsule")).unwrap();
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        let store = GrantStore::open(&dir.path().join("capsule/registry.db")).unwrap();
        let apps = Arc::new(Apps::new(store, TokenKey::fixed([3; 32])));
        for app in [CHAT, NOTES] {
            apps.grant(&manifest(app, &["files", "web"])).unwrap();
        }
        Self { dir, apps }
    }

    pub fn capsule(&self) -> PathBuf {
        self.dir.path().join("capsule")
    }

    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// A folder under the home folder, made if missing.
    pub fn folder(&self, name: &str) -> String {
        let path = self.home().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// The engine's service on this Capsule, as after a start: its key
    /// store is new each time, as a scratch Capsule's is after a restart.
    pub fn service(&self) -> IdentityService {
        let clock = Arc::new(ManualClock::at(1_800_000_000));
        let capsule = self.capsule();
        let person = Person::new(
            &capsule,
            "dddddddddddddddddddddddddddddddd",
            memory_backend(),
            clock,
        );
        IdentityService::new(person)
            .with_apps(Arc::clone(&self.apps))
            .with_home(&self.home())
    }
}

pub fn link(
    p: &Permissions,
    app: &str,
    path: &str,
    access: FolderAccess,
) -> Result<Listed, WireError> {
    let request = GrantPermission {
        app: AppId::from(app),
        grant: Grantable::Folder(LinkFolder {
            path: path.into(),
            access,
        }),
        session: None,
        expires_at: None,
    };
    listed(p.answer(None, Call::PermissionsGrant(request)))
}

pub fn kit_on(p: &Permissions, app: &str, kit: &str) -> Result<Listed, WireError> {
    let request = GrantPermission {
        app: AppId::from(app),
        grant: Grantable::Kit(kit.into()),
        session: None,
        expires_at: None,
    };
    listed(p.answer(None, Call::PermissionsGrant(request)))
}

pub fn list(p: &Permissions, app: &str) -> Listed {
    let request = ListPermissions {
        app: Some(AppId::from(app)),
    };
    listed(p.answer(None, Call::PermissionsList(request))).unwrap()
}

pub fn revoke(p: &Permissions, app: &str, permission: Revocable) -> Result<(), WireError> {
    let request = RevokePermission {
        app: AppId::from(app),
        permission,
    };
    p.answer(None, Call::PermissionsRevoke(request)).map(|_| ())
}

fn listed(reply: Result<Reply, WireError>) -> Result<Listed, WireError> {
    match reply? {
        Reply::Permissions(listed) => Ok(*listed),
        other => panic!("not a permissions reply: {other:?}"),
    }
}

pub fn folder_scope(id: &str) -> Scope {
    Scope {
        kind: ScopeKind::Folder,
        id: id.into(),
        label: id.into(),
    }
}

pub fn session(id: &str) -> SessionId {
    SessionId::from(id)
}

pub const READ: Effect = Effect::ReadsPrivateData;
pub const WRITE: Effect = Effect::ModifiesData;

pub fn check(p: &Permissions, app: &str, s: &str, effect: &Effect, folder: &str) -> GrantAnswer {
    p.check(
        &AppId::from(app),
        &session(s),
        effect,
        &folder_scope(folder),
    )
}

pub fn denied(answer: GrantAnswer) -> bool {
    matches!(answer, GrantAnswer::Deny(reason) if !reason.is_empty())
}

/// Every file under `root` with its bytes, to show nothing was written.
pub fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            // A link is not followed: it may point at a system folder.
            let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
            if kind.is_dir() {
                todo.push(path);
            } else if kind.is_file() {
                out.push((path.clone(), std::fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}
