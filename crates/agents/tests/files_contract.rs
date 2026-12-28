// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The harness's whole files contract against the real service, over real
//! linked folders: reads, writes, moves, the Trash, undo and forget; and
//! its reading rows against the service with nowhere to keep what a change
//! replaces, which only reads.
//! Hermetic: temporary folders, the identity library's in-memory key
//! store, a fixed clock, the desktop trash in a temporary data folder.
//!
//! The contract names its apps and folders itself (`chat`, `other`; `f1`
//! to `f3`); the bench maps them to the engine's approved apps and the ids
//! the engine gave the folders it linked, both ways.

mod files_bench;

use std::collections::HashMap;
use std::sync::Mutex;

use agents::EngineFiles;
use files_bench::{Bench, CHAT, NOTES};
use harness_core::future::BoxFuture;
use harness_core::{AppId, SessionId};
use harness_toolkit::files::contract;
use harness_toolkit::files::{Change, ChangeId, Entry, FileSystem, FsResult, Hit, Linked, Place};
use isonomic_proto::permissions::FolderAccess;

struct Contract {
    b: Bench,
    /// The service that only reads, when the rows run against it.
    reads_only: Option<EngineFiles>,
    /// The contract's folder id: the engine's id and the folder's label.
    folders: Mutex<HashMap<String, (String, String)>>,
}

fn app(name: &str) -> &'static str {
    match name {
        "chat" => CHAT,
        _ => NOTES,
    }
}

impl Contract {
    fn new() -> Self {
        Self {
            b: Bench::new(),
            reads_only: None,
            folders: Mutex::default(),
        }
    }

    fn reading() -> Self {
        let b = Bench::new();
        let reads_only = Some(EngineFiles::new(b.permissions.clone()));
        Self {
            b,
            reads_only,
            folders: Mutex::default(),
        }
    }

    /// The service under the contract.
    fn fs(&self) -> &EngineFiles {
        self.reads_only.as_ref().unwrap_or(&self.b.files)
    }

    fn folder(&self, id: &str) -> Option<(String, String)> {
        self.folders.lock().unwrap().get(id).cloned()
    }

    /// The place as the engine knows it. A folder id the contract never
    /// linked stays as it is, and so is refused.
    fn real(&self, at: &Place) -> Place {
        let folder = self.folder(&at.folder).map_or(at.folder.clone(), |f| f.0);
        Place {
            app: AppId::from(app(at.app.as_str())),
            folder,
            ..at.clone()
        }
    }

    fn label(&self, id: &str) -> String {
        self.folder(id).expect("a folder the contract linked").1
    }
}

impl FileSystem for Contract {
    fn linked(&self, of: &AppId) -> Vec<Linked> {
        let ids = self.folders.lock().unwrap().clone();
        let back = |real: &str| {
            ids.iter()
                .find(|(_, (r, _))| r == real)
                .map(|(id, _)| id.clone())
        };
        let linked = self.fs().linked(&AppId::from(app(of.as_str())));
        let linked = linked.into_iter().filter_map(|l| {
            Some(Linked {
                id: back(&l.id)?,
                ..l
            })
        });
        linked.collect()
    }

    fn stat<'a>(&'a self, at: &'a Place) -> BoxFuture<'a, FsResult<Option<Entry>>> {
        let at = self.real(at);
        Box::pin(async move { self.fs().stat(&at).await })
    }

    fn list<'a>(&'a self, at: &'a Place) -> BoxFuture<'a, FsResult<Vec<Entry>>> {
        let at = self.real(at);
        Box::pin(async move { self.fs().list(&at).await })
    }

    fn read<'a>(&'a self, at: &'a Place, max: usize) -> BoxFuture<'a, FsResult<String>> {
        let at = self.real(at);
        Box::pin(async move { self.fs().read(&at, max).await })
    }

    fn search<'a>(
        &'a self,
        at: &'a Place,
        query: &'a str,
        text: bool,
    ) -> BoxFuture<'a, FsResult<Vec<Hit>>> {
        let at = self.real(at);
        // The trait still asks for it; forwarded as it is.
        #[allow(deprecated)]
        Box::pin(async move { self.fs().search(&at, query, text).await })
    }

    fn write<'a>(
        &'a self,
        at: &'a Place,
        text: &'a str,
        append: bool,
        expect: Option<&'a str>,
        by: &'a ChangeId,
    ) -> BoxFuture<'a, FsResult<()>> {
        let at = self.real(at);
        Box::pin(async move { self.fs().write(&at, text, append, expect, by).await })
    }

    fn rename<'a>(
        &'a self,
        from: &'a Place,
        to: &'a Place,
        by: &'a ChangeId,
    ) -> BoxFuture<'a, FsResult<()>> {
        let (from, to) = (self.real(from), self.real(to));
        Box::pin(async move { self.fs().rename(&from, &to, by).await })
    }

    fn trash<'a>(&'a self, at: &'a Place, by: &'a ChangeId) -> BoxFuture<'a, FsResult<()>> {
        let at = self.real(at);
        Box::pin(async move { self.fs().trash(&at, by).await })
    }

    fn changes<'a>(
        &'a self,
        of: &'a AppId,
        session: &'a SessionId,
        max: usize,
    ) -> BoxFuture<'a, Vec<Change>> {
        let of = AppId::from(app(of.as_str()));
        let ids = self.folders.lock().unwrap().clone();
        Box::pin(async move {
            let listed = FileSystem::changes(self.fs(), &of, session, max).await;
            let back = |mut c: Change| {
                let id = ids.iter().find(|(_, (real, _))| *real == c.folder);
                c.folder = id.map_or(c.folder.clone(), |(id, _)| id.clone());
                c
            };
            listed.into_iter().map(back).collect()
        })
    }

    fn undo<'a>(&'a self, of: &'a AppId, by: &'a ChangeId) -> BoxFuture<'a, FsResult<()>> {
        let of = AppId::from(app(of.as_str()));
        Box::pin(async move { self.fs().undo(&of, by).await })
    }

    fn undo_with<'a>(
        &'a self,
        of: &'a AppId,
        by: &'a ChangeId,
        overwrite: bool,
    ) -> BoxFuture<'a, FsResult<()>> {
        let of = AppId::from(app(of.as_str()));
        Box::pin(async move { self.fs().undo_with(&of, by, overwrite).await })
    }

    fn reversible(&self, folder: &str) -> bool {
        let real = self.folder(folder).map_or(folder.to_owned(), |f| f.0);
        self.fs().reversible(&real)
    }

    fn reversible_at(&self, at: &Place) -> bool {
        self.fs().reversible_at(&self.real(at))
    }

    fn forget<'a>(&'a self, sessions: &'a [SessionId]) -> BoxFuture<'a, FsResult<()>> {
        self.fs().forget(sessions)
    }
}

impl contract::Bench for Contract {
    fn link(&self, of: &str, id: &str, label: &str, read_only: bool) {
        let access = match read_only {
            true => FolderAccess::Read,
            false => FolderAccess::ReadWrite,
        };
        let real = self.b.link(app(of), label, access);
        if !read_only {
            self.b.allow_changes(app(of), &real, label);
        }
        let entry = (real, label.to_owned());
        self.folders.lock().unwrap().insert(id.to_owned(), entry);
    }

    fn unlink(&self, of: &str, id: &str) {
        let (real, _) = self.folder(id).expect("a folder the contract linked");
        self.b.unlink(app(of), &real);
    }

    fn put(&self, folder: &str, path: &str, text: &str) {
        self.b.put(&self.label(folder), path, text.as_bytes());
    }

    fn symlink(&self, folder: &str, path: &str, to: Option<(&str, &str)>) {
        let target = match to {
            Some((f, "")) => self.b.folder(&self.label(f)),
            Some((f, p)) => self.b.folder(&self.label(f)).join(p),
            None => self.b.base().join("outside"),
        };
        self.b.symlink(&self.label(folder), path, target);
    }

    fn snapshot(&self, folder: &str) -> Vec<(String, Option<String>)> {
        let shown = |(path, bytes): (String, Option<Vec<u8>>)| {
            (
                path,
                bytes.map(|b| String::from_utf8_lossy(&b).into_owned()),
            )
        };
        let snap = self.b.snapshot(&self.label(folder));
        snap.into_iter().map(shown).collect()
    }
}

/// Every row of the contract, the change rows included.
#[test]
fn the_real_service_passes_the_whole_files_contract() {
    contract::run(Contract::new);
}

/// The reading rows, against the service that cannot change files.
#[test]
fn the_service_that_only_reads_passes_the_reading_rows() {
    contract::run_reads(Contract::reading);
}
