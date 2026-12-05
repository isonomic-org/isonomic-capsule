// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The shared knowledge base: documents everyone in the Capsule can read
//! (the person through the window, agents, Chat), stored in the editor's
//! format with a Markdown shadow kept in step, and indexed for search.
//! Design: `docs/knowledge-base.md`.
//!
//! [`KnowledgeBase`] is synchronous and does its own disk work; callers on
//! the runtime go through [`wire::Wire`] or the agent [`tools`], which run
//! it on a blocking thread.

pub mod doc;
pub mod import;
pub mod markdown;
pub mod search;
mod store;
mod sync;
pub mod tools;
pub mod wire;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use capsule_core::Clock;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

pub use doc::{Block, Document, Inline, Mark};
pub use search::Hit;
pub use store::valid_id;
pub use sync::SyncReport;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("There is no document with that id.")]
    NotFound,
    /// The caller's revision is not the current one.
    #[error("The document changed since revision {expected}; it is at revision {current} now.")]
    Conflict { expected: u64, current: u64 },
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Storage(String),
}

/// A document as listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub id: String,
    pub title: String,
    /// Starts at 1 and goes up by one with every saved change.
    pub revision: u64,
    /// Unix seconds of the last saved change.
    pub updated_at: i64,
}

/// A whole document: its editor form and its Markdown shadow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub summary: Summary,
    pub document: Document,
    pub markdown: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Saved,
    Deleted,
}

/// One saved change, announced once it is on disk and in the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub id: String,
    /// The new revision; for a deletion, the last one.
    pub revision: u64,
    pub kind: ChangeKind,
}

pub struct KnowledgeBase {
    store: Mutex<store::Store>,
    clock: Arc<dyn Clock>,
    changes: broadcast::Sender<Change>,
}

impl std::fmt::Debug for KnowledgeBase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KnowledgeBase").finish_non_exhaustive()
    }
}

fn summary(row: &store::Row) -> Summary {
    Summary {
        id: row.id.clone(),
        title: row.title.clone(),
        revision: row.revision,
        updated_at: row.updated_at,
    }
}

impl KnowledgeBase {
    /// Open (or make) the knowledge base in `dir` and bring every
    /// document into agreement, hashing every file once.
    pub fn open(dir: &Path, clock: Arc<dyn Clock>) -> Result<(Self, SyncReport), Error> {
        let kb = Self {
            store: Mutex::new(store::Store::open(dir)?),
            clock,
            changes: broadcast::channel(256).0,
        };
        let report = kb.pass(true, |pass| pass.all())?.1;
        Ok((kb, report))
    }

    /// Changes from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    fn lock(&self) -> MutexGuard<'_, store::Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Run `f` under the lock, then announce what it saved.
    fn pass<T>(
        &self,
        force: bool,
        f: impl FnOnce(&mut sync::Pass<'_>) -> Result<T, Error>,
    ) -> Result<(T, SyncReport), Error> {
        let mut store = self.lock();
        let mut pass = sync::Pass {
            store: &mut store,
            now: self.clock.now_unix(),
            force,
            report: SyncReport::default(),
            changes: Vec::new(),
        };
        let result = f(&mut pass);
        let (report, changes) = (pass.report, pass.changes);
        drop(store);
        // Persist, then publish: every change here is already committed,
        // even when a later step of the same pass failed.
        for change in changes {
            let _ = self.changes.send(change);
        }
        result.map(|value| (value, report))
    }

    /// Look for changes made outside the engine (only files whose size or
    /// time moved are read).
    pub fn sync(&self) -> Result<SyncReport, Error> {
        Ok(self.pass(false, |pass| pass.all())?.1)
    }

    /// Every document, the most recently changed first.
    pub fn list(&self) -> Result<Vec<Summary>, Error> {
        let (rows, _) = self.pass(false, |pass| {
            pass.all()?;
            pass.store.rows()
        })?;
        Ok(rows.iter().map(summary).collect())
    }

    pub fn get(&self, id: &str) -> Result<Entry, Error> {
        if !valid_id(id) {
            return Err(Error::NotFound);
        }
        let (entry, _) = self.pass(false, |pass| {
            let row = pass.one(id)?.ok_or(Error::NotFound)?;
            let document = pass.load(id)?;
            Ok(Entry {
                summary: summary(&row),
                markdown: markdown::render(&document),
                document,
            })
        })?;
        Ok(entry)
    }

    /// Save a document. With no id, a new one is made. With one, the
    /// document must exist and, if `base_revision` is given, be at that
    /// revision. Saving what is already there changes nothing.
    pub fn put(
        &self,
        id: Option<&str>,
        base_revision: Option<u64>,
        document: Document,
    ) -> Result<Summary, Error> {
        let document = document.normalized().map_err(|e| Error::Invalid(e.0))?;
        self.write(id, base_revision, |_| Ok(document))
    }

    /// Save Markdown, read into the editor's format. A missing front
    /// matter title keeps the document's current title.
    pub fn put_markdown(
        &self,
        id: Option<&str>,
        base_revision: Option<u64>,
        text: &str,
    ) -> Result<Summary, Error> {
        self.write(id, base_revision, |current| {
            import::import(text, current.map(|d| d.title.as_str())).map_err(|e| Error::Invalid(e.0))
        })
    }

    fn write(
        &self,
        id: Option<&str>,
        base_revision: Option<u64>,
        make: impl FnOnce(Option<&Document>) -> Result<Document, Error>,
    ) -> Result<Summary, Error> {
        if id.is_some_and(|id| !valid_id(id)) {
            return Err(Error::NotFound);
        }
        let (row, _) = self.pass(false, |pass| {
            let Some(id) = id else {
                let document = make(None)?;
                return pass.save(&store::new_id()?, &document, None);
            };
            // Edits made outside the engine count as revisions first.
            let row = pass.one(id)?.ok_or(Error::NotFound)?;
            check(base_revision, &row)?;
            let current = pass.load(id)?;
            let document = make(Some(&current))?;
            if document == current {
                return Ok(row);
            }
            pass.save(id, &document, Some(&row))
        })?;
        Ok(summary(&row))
    }

    /// Remove a document and both its files.
    pub fn delete(&self, id: &str, base_revision: Option<u64>) -> Result<(), Error> {
        if !valid_id(id) {
            return Err(Error::NotFound);
        }
        self.pass(false, |pass| {
            let row = pass.one(id)?.ok_or(Error::NotFound)?;
            check(base_revision, &row)?;
            // The editor file goes first: once it is gone the document is.
            store::remove(&pass.store.editor_path(id))?;
            store::remove(&pass.store.shadow_path(id))?;
            pass.store.delete_row(id)?;
            pass.changes.push(Change {
                id: id.to_owned(),
                revision: row.revision,
                kind: ChangeKind::Deleted,
            });
            Ok(())
        })
        .map(drop)
    }

    /// Search titles and text. See [`search`] for the rules.
    pub fn search(&self, query: &str, limit: Option<usize>) -> Result<Vec<Hit>, Error> {
        let (hits, _) = self.pass(false, |pass| {
            pass.all()?;
            search::search(&pass.store.db, query, limit)
        })?;
        Ok(hits)
    }
}

fn check(base_revision: Option<u64>, row: &store::Row) -> Result<(), Error> {
    match base_revision {
        Some(expected) if expected != row.revision => Err(Error::Conflict {
            expected,
            current: row.revision,
        }),
        _ => Ok(()),
    }
}
