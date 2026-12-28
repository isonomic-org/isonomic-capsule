// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Real linked folders for the file service's tests: a Capsule and a home
//! folder in one temporary directory, two approved apps, the identity
//! library's in-memory key store and a fixed clock. Folders are linked
//! through the same `permissions.grant` call the window makes. Changes
//! keep what they replace in the Capsule's blob store, and trashed items
//! go to the desktop trash in a data folder of the same directory.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use agents::EngineFiles;
use broker::{Apps, TokenKey};
use capsule_core::ManualClock;
use harness_core::access::Scope;
use harness_core::future::BoxFuture;
use harness_core::{AppId, Effect, ScopeKind};
use harness_toolkit::files::{FileSystem, FsResult, Hit, Mode, Place, Query};
use identity::permissions::Permissions;
use identity::{memory_backend, IdentityService, Person};
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::permissions::{
    FolderAccess, GrantPermission, Grantable, LinkFolder, Revocable, RevokePermission,
};
use isonomic_proto::{Call, Capabilities, Manifest, Reply};
use registry::GrantStore;

pub const CHAT: &str = "com.isonomic.chat";
pub const NOTES: &str = "com.isonomic.notes";
/// What a file outside every linked folder holds; no read may return it.
pub const SECRET: &str = "TOP SECRET";

fn manifest(id: &str) -> Manifest {
    Manifest {
        id: id.into(),
        name: "App".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess {
                skills: None,
                kits: vec!["files".into()],
            }),
            ..Default::default()
        },
        schemas: vec![],
    }
}

pub struct Bench {
    pub dir: tempfile::TempDir,
    pub permissions: Permissions,
    pub files: EngineFiles,
    pub blobs: broker::Blobs,
    pub attachments: agents::EngineBlobs,
}

impl Bench {
    /// Chat and Notes approved; `outside/secret.txt` beside the home folder.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        for sub in ["capsule", "home", "outside", "data"] {
            std::fs::create_dir_all(base.join(sub)).unwrap();
        }
        std::fs::write(base.join("outside/secret.txt"), SECRET).unwrap();
        let store = GrantStore::open(&base.join("capsule/registry.db")).unwrap();
        let apps = Arc::new(Apps::new(store, TokenKey::fixed([3; 32])));
        for app in [CHAT, NOTES] {
            apps.grant(&manifest(app)).unwrap();
        }
        let person = Person::new(
            &base.join("capsule"),
            "dddddddddddddddddddddddddddddddd",
            memory_backend(),
            Arc::new(ManualClock::at(1_800_000_000)),
        );
        let service = IdentityService::new(person)
            .with_apps(apps)
            .with_home(&base.join("home"));
        let permissions = service.permissions();
        let db = base.join("capsule/registry.db");
        let blobs = broker::Blobs::open(&base.join("capsule/blobs"), &db).unwrap();
        let attachments =
            agents::EngineBlobs::new(blobs.clone(), registry::Store::open(&db).unwrap());
        let files = Self::service(&base, &permissions, &attachments);
        Self {
            dir,
            permissions,
            files,
            blobs,
            attachments,
        }
    }

    /// A service over the same folders, blobs and Trash.
    fn service(base: &Path, permissions: &Permissions, blobs: &agents::EngineBlobs) -> EngineFiles {
        let trash = agents::files::Trash::Desktop(base.join("data/Trash"));
        let clock = Arc::new(ManualClock::at(1_800_000_000));
        EngineFiles::new(permissions.clone()).with_changes(blobs.clone(), trash, clock)
    }

    /// Another service over the same folders, blobs and Trash.
    pub fn another(&self) -> EngineFiles {
        Self::service(&self.base(), &self.permissions, &self.attachments)
    }

    /// The desktop trash.
    pub fn trash(&self) -> PathBuf {
        self.base().join("data/Trash")
    }

    /// Let `app` change files in the folder `id` without asking first.
    pub fn allow_changes(&self, app: &str, id: &str, label: &str) {
        let scope = Scope {
            kind: ScopeKind::Folder,
            id: id.into(),
            label: label.into(),
        };
        let write = Effect::ModifiesData;
        self.permissions.issue(app, &write, &scope, false).unwrap();
    }

    /// Every path in the folder `label`, with its bytes (`None` for a
    /// folder or a link), in path order.
    pub fn snapshot(&self, label: &str) -> Vec<(String, Option<Vec<u8>>)> {
        let root = self.folder(label);
        let mut out = Vec::new();
        let mut todo = vec![String::new()];
        while let Some(dir) = todo.pop() {
            for e in std::fs::read_dir(root.join(&dir)).unwrap() {
                let e = e.unwrap();
                let name = e.file_name().to_string_lossy().into_owned();
                let path = if dir.is_empty() {
                    name
                } else {
                    format!("{dir}/{name}")
                };
                let kind = e.file_type().unwrap();
                if kind.is_dir() {
                    todo.push(path.clone());
                    out.push((path, None));
                } else if kind.is_file() {
                    out.push((path.clone(), Some(std::fs::read(root.join(&path)).unwrap())));
                } else {
                    out.push((path, None));
                }
            }
        }
        out.sort();
        out
    }

    pub fn base(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path()).unwrap()
    }

    /// The folder `label` in the home folder, made if missing.
    pub fn folder(&self, label: &str) -> PathBuf {
        let path = self.base().join("home").join(label);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// Link `label` for `app`, as the window does; its id.
    pub fn link(&self, app: &str, label: &str, access: FolderAccess) -> String {
        let path = self.folder(label);
        let request = GrantPermission {
            app: AppId::from(app),
            grant: Grantable::Folder(LinkFolder {
                path: path.to_string_lossy().into_owned(),
                access,
            }),
            session: None,
            expires_at: None,
        };
        let reply = self
            .permissions
            .answer(None, Call::PermissionsGrant(request));
        let Ok(Reply::Permissions(listed)) = reply else {
            panic!("not linked: {reply:?}");
        };
        let found = listed.folders.iter().find(|f| f.name == label);
        found.expect("the folder is listed").id.clone()
    }

    /// Unlink it, as the window does.
    pub fn unlink(&self, app: &str, id: &str) {
        let request = RevokePermission {
            app: AppId::from(app),
            permission: Revocable::Folder(id.into()),
        };
        let reply = self
            .permissions
            .answer(None, Call::PermissionsRevoke(request));
        reply.expect("unlinked");
    }

    /// Put a file, making its parents.
    pub fn put(&self, label: &str, path: &str, text: &[u8]) {
        let at = self.folder(label).join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }

    /// Put a link on disk at `path` in `label`, to `to` as written.
    pub fn symlink(&self, label: &str, path: &str, to: impl AsRef<Path>) {
        let at = self.folder(label).join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(to, at).unwrap();
    }
}

/// A place, whatever a caller puts in one.
pub fn at(app: &str, folder: &str, label: &str, path: &str) -> Place {
    Place {
        app: AppId::from(app),
        folder: folder.into(),
        label: label.into(),
        read_only: false,
        path: path.into(),
    }
}

/// Names (`text` false) or plain text found under `at`, every hit, through
/// the service's `find`.
pub fn search<'a>(
    fs: &'a impl FileSystem,
    at: &'a Place,
    query: &'a str,
    text: bool,
) -> BoxFuture<'a, FsResult<Vec<Hit>>> {
    Box::pin(async move {
        let mode = if text { Mode::Text } else { Mode::Names };
        let q = Query {
            mode,
            query,
            only: None,
            after: None,
            limit: usize::MAX,
        };
        fs.find(at, &q).await.map(|found| found.hits)
    })
}
