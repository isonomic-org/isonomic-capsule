// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the check function protects (R7 steps 3 and 4): one record per
//! thing the person owns, in `registry.db`.
//!
//! The person owns every resource; an app reaches its data, its own
//! included, only through a grant from the person. Each app has a `space`
//! (its collection, and later its encryption scope) holding its schemas,
//! its events, its blobs and its sessions. Rows and event topics are not
//! resources: a statement is checked against its schema, an event against
//! its app's events.
//!
//! A resource is found again by what it is in the engine: its app, kind and
//! name (a schema's name, a blob's handle, a session's id). Schema names are
//! one namespace in the database, so a schema is found by name alone: an app
//! may list another's schema before that app is granted, and the record is
//! claimed by its owner's space when it is. Once claimed it stays with that
//! app: another app's claim on it is refused.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use id_core::PrincipalId;
use id_resource::{ResourceId, ResourceLookup, ResourceMeta};
use registry::Store;
use rusqlite::{params, OptionalExtension};

/// The kinds of resource version 1 has.
pub mod kind {
    pub const SPACE: &str = "space";
    pub const SCHEMA: &str = "schema";
    pub const EVENTS: &str = "events";
    pub const BLOB: &str = "blob";
    pub const SESSION: &str = "session";
    /// A folder the person linked to an app. It is not in the app's space:
    /// the app's grant on its own data must not reach the person's files.
    pub const FOLDER: &str = "folder";
}

pub struct Resources {
    store: Store,
    owner: PrincipalId,
    /// What has been looked up, so a warm check reads no database. Any
    /// write clears it, before and after: resources change rarely (an
    /// approval, a schema).
    cache: Mutex<Cache>,
    /// Resources recorded through this handle (`recorded`).
    recorded: AtomicU64,
    /// Run between a read and keeping what it found, in tests only.
    #[cfg(test)]
    after_read: Mutex<Option<AfterRead>>,
}

/// What a test runs between a read and keeping what it found.
#[cfg(test)]
type AfterRead = Box<dyn FnOnce(&Resources) + Send>;

#[derive(Default)]
struct Cache {
    found: HashMap<(String, String, String), ResourceId>,
    metas: HashMap<ResourceId, ResourceMeta>,
    /// Moves on each clearing. A read keeps what it found only if no
    /// write began or ended while it read, so a row read before a write
    /// committed is never kept after it.
    generation: u64,
}

impl Cache {
    fn clear(&mut self) {
        self.found.clear();
        self.metas.clear();
        self.generation += 1;
    }
}

/// Why a resource could not be recorded.
#[derive(Debug)]
pub enum RecordError {
    Db(rusqlite::Error),
    /// The schema of this name is another app's.
    Taken(String),
}

impl From<rusqlite::Error> for RecordError {
    fn from(e: rusqlite::Error) -> Self {
        RecordError::Db(e)
    }
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecordError::Db(e) => write!(f, "{e}"),
            RecordError::Taken(name) => write!(f, "the schema {name:?} is another app's"),
        }
    }
}

impl std::error::Error for RecordError {}

pub(crate) fn id_from(bytes: Vec<u8>) -> Option<ResourceId> {
    let raw: [u8; 16] = bytes.try_into().ok()?;
    Some(ResourceId::from_parts(
        u64::from_be_bytes([0, 0, raw[0], raw[1], raw[2], raw[3], raw[4], raw[5]]),
        raw[6..].try_into().ok()?,
    ))
}

impl Resources {
    /// The resources in the Capsule's `registry.db`, owned by `owner`.
    pub fn open(db: &Path, owner: PrincipalId) -> rusqlite::Result<Self> {
        Ok(Self {
            store: Store::open(db)?,
            owner,
            cache: Mutex::new(Cache::default()),
            recorded: AtomicU64::new(0),
            #[cfg(test)]
            after_read: Mutex::new(None),
        })
    }

    /// One statement on the registry's writer thread: what was cached is
    /// forgotten.
    fn execute(
        &self,
        sql: &'static str,
        params: impl rusqlite::Params + Send + 'static,
    ) -> rusqlite::Result<()> {
        self.cached().clear();
        let written = self
            .store
            .write_blocking(move |conn| conn.prepare_cached(sql)?.execute(params))
            .map(|_| ());
        // A read made while the write was under way may have kept the row
        // as it was: forget that too.
        self.cached().clear();
        written
    }

    /// The cache's generation, taken before a read.
    fn generation(&self) -> u64 {
        self.cached().generation
    }

    /// The cache, once a read is done: what it found is kept only if the
    /// generation is still the one taken before it.
    fn read_done(&self) -> std::sync::MutexGuard<'_, Cache> {
        #[cfg(test)]
        {
            let hook = self.after_read.lock().unwrap().take();
            if let Some(hook) = hook {
                hook(self);
            }
        }
        self.cached()
    }

    fn cached(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A new resource, where `execute` only changes or removes one.
    fn record(
        &self,
        sql: &'static str,
        params: impl rusqlite::Params + Send + 'static,
    ) -> rusqlite::Result<()> {
        self.execute(sql, params)?;
        self.recorded.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// How many resources have been recorded through this handle. It
    /// moves when a name that was not found before may be found now.
    pub fn recorded(&self) -> u64 {
        self.recorded.load(Ordering::SeqCst)
    }

    /// Whom every resource here belongs to.
    pub fn owner(&self) -> &PrincipalId {
        &self.owner
    }

    /// The resource `kind`/`name` of `app`, if recorded.
    pub fn find(&self, app: &str, kind: &str, name: &str) -> Option<ResourceId> {
        let app = if kind == kind::SCHEMA { "" } else { app };
        let key = (kind.to_string(), app.to_string(), name.to_string());
        if let Some(id) = self.cached().found.get(&key) {
            return Some(*id);
        }
        let (kind_, app_, name_) = key.clone();
        let generation = self.generation();
        let id = self
            .store
            .read_blocking(move |conn| {
                conn.prepare_cached(
                    "SELECT id FROM id_resources WHERE kind = ?1 AND app = ?2 AND name = ?3",
                )?
                .query_row(params![kind_, app_, name_], |row| row.get::<_, Vec<u8>>(0))
                .optional()
            })
            .ok()
            .flatten()
            .and_then(id_from)?;
        let mut cache = self.read_done();
        if cache.generation == generation {
            cache.found.insert(key, id);
        }
        Some(id)
    }

    /// An app's space, recorded if it is not yet.
    pub fn space(&self, app: &str, now_ms: u64) -> rusqlite::Result<ResourceId> {
        if let Some(id) = self.find(app, kind::SPACE, app) {
            return Ok(id);
        }
        let id = ResourceId::new(now_ms);
        self.record(
            "INSERT INTO id_resources (id, kind, app, name, parent, collection)
             VALUES (?1, ?2, ?3, ?3, NULL, ?1)",
            (id.as_bytes().to_vec(), kind::SPACE, app.to_string()),
        )?;
        Ok(id)
    }

    /// Whether `app` may have the schema `name`: no record yet, one no
    /// space has claimed, or one its own space holds.
    pub fn schema_free_for(&self, app: &str, name: &str) -> bool {
        let Some(id) = self.find("", kind::SCHEMA, name) else {
            return true;
        };
        match self.resource(&id).and_then(|meta| meta.parent) {
            None => true,
            Some(parent) => self.find(app, kind::SPACE, app) == Some(parent),
        }
    }

    /// `kind`/`name` in `app`'s space, recorded if it is not yet. A schema
    /// recorded earlier without an owner is claimed by this space; one
    /// another app's space holds is refused, and stays that app's.
    pub fn within(
        &self,
        app: &str,
        kind: &str,
        name: &str,
        now_ms: u64,
    ) -> Result<ResourceId, RecordError> {
        let space = self.space(app, now_ms)?;
        // Schemas are found by name alone; their records keep `app` empty.
        let key_app = if kind == kind::SCHEMA { "" } else { app };
        if let Some(id) = self.find(key_app, kind, name) {
            match self.resource(&id).and_then(|meta| meta.parent) {
                Some(parent) if parent == space => {}
                Some(_) => return Err(RecordError::Taken(name.to_string())),
                None => self.execute(
                    "UPDATE id_resources SET parent = ?1, collection = ?1
                     WHERE id = ?2 AND parent IS NULL",
                    (space.as_bytes().to_vec(), id.as_bytes().to_vec()),
                )?,
            }
            return Ok(id);
        }
        let space = space.as_bytes().to_vec();
        let id = ResourceId::new(now_ms);
        self.record(
            "INSERT INTO id_resources (id, kind, app, name, parent, collection)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            (
                id.as_bytes().to_vec(),
                kind.to_string(),
                key_app.to_string(),
                name.to_string(),
                space,
            ),
        )?;
        Ok(id)
    }

    /// A schema named by an app that may not be granted yet: recorded on
    /// its own until its owner's space claims it.
    pub fn schema(&self, name: &str, now_ms: u64) -> rusqlite::Result<ResourceId> {
        if let Some(id) = self.find("", kind::SCHEMA, name) {
            return Ok(id);
        }
        let id = ResourceId::new(now_ms);
        self.record(
            "INSERT INTO id_resources (id, kind, app, name, parent, collection)
             VALUES (?1, ?2, '', ?3, NULL, ?1)",
            (id.as_bytes().to_vec(), kind::SCHEMA, name.to_string()),
        )?;
        Ok(id)
    }

    /// `kind`/`name` of `app` on its own, in no space, recorded if it is
    /// not yet: a linked folder, or what a kit's switch covers. Only a
    /// grant that names it reaches it.
    pub fn alone(
        &self,
        app: &str,
        kind: &str,
        name: &str,
        now_ms: u64,
    ) -> rusqlite::Result<ResourceId> {
        if let Some(id) = self.find(app, kind, name) {
            return Ok(id);
        }
        let id = ResourceId::new(now_ms);
        self.execute(
            "INSERT INTO id_resources (id, kind, app, name, parent, collection)
             VALUES (?1, ?2, ?3, ?4, NULL, ?1)",
            (
                id.as_bytes().to_vec(),
                kind.to_string(),
                app.to_string(),
                name.to_string(),
            ),
        )?;
        Ok(id)
    }

    /// Forget a resource (a deleted blob, a purged session).
    pub fn remove(&self, id: &ResourceId) -> rusqlite::Result<()> {
        self.execute(
            "DELETE FROM id_resources WHERE id = ?1",
            (id.as_bytes().to_vec(),),
        )
    }
}

impl ResourceLookup for Resources {
    fn resource(&self, id: &ResourceId) -> Option<ResourceMeta> {
        if let Some(meta) = self.cached().metas.get(id) {
            return Some(meta.clone());
        }
        let key = id.as_bytes().to_vec();
        let generation = self.generation();
        let row = self
            .store
            .read_blocking(move |conn| {
                conn.prepare_cached(
                    "SELECT kind, parent, collection FROM id_resources WHERE id = ?1",
                )?
                .query_row(params![key], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<Vec<u8>>>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                })
                .optional()
            })
            .ok()??;
        let (kind, parent, collection) = row;
        let meta = ResourceMeta {
            id: *id,
            kind,
            owner: self.owner.clone(),
            parent: parent.and_then(id_from),
            collection: id_from(collection)?,
            derived_from: Vec::new(),
        };
        let mut cache = self.read_done();
        if cache.generation == generation {
            cache.metas.insert(*id, meta.clone());
        }
        Some(meta)
    }
}

#[cfg(test)]
#[path = "resources_tests.rs"]
mod tests;
