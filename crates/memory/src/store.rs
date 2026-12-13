// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! [`MemoryRecords`]: the memory store over `registry.db`. Its calls are
//! the harness's memory store and resolver, one for one: `save`, `get`,
//! `revisions`, `search`, `list`, `delete` and `resolve`.
//!
//! Every change is written, and committed, before it is published on
//! [`MemoryRecords::subscribe`], and changes are published in the order
//! they were committed; a change names the revision and its place, never
//! the text.

use std::sync::Arc;

use harness_core::{MemoryId, MemoryOp, MemoryRef};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::sync::{broadcast, Mutex};

use crate::model::{checked, errors, MemoryError, Place, Resolved, Saved, Write};
use crate::rows::{self, backend, Fresh, SALT_BYTES};
use crate::{Change, Memory};

/// How many changes a subscriber may fall behind before it misses some.
const FEED: usize = 256;

/// Ids and salts from the system's secure random source.
struct SystemFresh(SystemRandom);

impl SystemFresh {
    fn bytes<const N: usize>(&self) -> Result<[u8; N], MemoryError> {
        let mut out = [0u8; N];
        self.0
            .fill(&mut out)
            .map_err(|_| MemoryError::new(errors::BACKEND, "The system's random source failed."))?;
        Ok(out)
    }
}

impl Fresh for SystemFresh {
    fn id(&self) -> Result<MemoryId, MemoryError> {
        let bytes = self.bytes::<16>()?;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        Ok(MemoryId::new(format!("mem_{hex}")))
    }

    fn salt(&self) -> Result<Vec<u8>, MemoryError> {
        Ok(self.bytes::<SALT_BYTES>()?.to_vec())
    }
}

/// The memory store in `registry.db`. Cheap to share behind an `Arc`.
pub struct MemoryRecords {
    db: registry::Store,
    fresh: Arc<dyn Fresh>,
    changes: broadcast::Sender<Change>,
    /// Held from a change's write until it is published, so subscribers
    /// hear of changes in the order they were committed.
    turn: Mutex<()>,
}

impl MemoryRecords {
    /// The store over the registry `db`, whose schema has the memory
    /// tables.
    pub fn new(db: registry::Store) -> Self {
        Self {
            db,
            fresh: Arc::new(SystemFresh(SystemRandom::new())),
            changes: broadcast::channel(FEED).0,
            turn: Mutex::new(()),
        }
    }

    /// The store over the registry at `path`, opened (and migrated) if it
    /// is not open in this process already.
    pub fn open(path: &std::path::Path) -> rusqlite::Result<Self> {
        Ok(Self::new(registry::Store::open(path)?))
    }

    /// Every change from now on, each published once it is committed.
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    fn publish(&self, op: MemoryOp, reference: MemoryRef, place: Place) {
        // Nobody listening is not an error.
        let _ = self.changes.send(Change {
            op,
            reference,
            place,
        });
    }

    async fn read<T, F>(&self, work: F) -> Result<T, MemoryError>
    where
        F: FnOnce(&rusqlite::Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.db.read(work).await.map_err(backend)
    }

    /// A page of current revisions, oldest memory first: within `place`,
    /// or of every memory for `None`, from after row `after`, at most
    /// `limit`. Each comes with its row number, the page's cursor.
    pub(crate) async fn page(
        &self,
        place: Option<Place>,
        after: i64,
        limit: usize,
    ) -> Result<Vec<(i64, Memory)>, MemoryError> {
        let found = self
            .read(move |conn| match &place {
                Some(place) => rows::within(conn, place, after, limit),
                None => rows::every(conn, after, limit),
            })
            .await?;
        Ok(found.into_iter().map(|r| (r.n, r.memory)).collect())
    }

    /// [`MemoryStore::search`], or over every memory for `None`.
    pub(crate) async fn find(
        &self,
        query: &str,
        places: Option<Vec<Place>>,
        limit: usize,
    ) -> Result<Vec<Memory>, MemoryError> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        self.read(move |conn| rows::search(conn, &words, places.as_deref(), limit))
            .await
    }

    /// The kept revision a reference names, with its salt, whatever its
    /// hash.
    pub(crate) async fn kept(
        &self,
        reference: &MemoryRef,
    ) -> Result<Option<(Memory, Vec<u8>)>, MemoryError> {
        let reference = reference.clone();
        self.read(move |conn| rows::kept(conn, &reference)).await
    }

    /// Delete every memory within `place` (a whole scope, or one
    /// container) with its revisions and salts, in one transaction.
    /// Returns the revision that was current for each.
    pub(crate) async fn delete_within(&self, place: Place) -> Result<Vec<MemoryRef>, MemoryError> {
        let _turn = self.turn.lock().await;
        let gone = self
            .db
            .write(move |conn| {
                let ids = rows::within(conn, &place, 0, usize::MAX)?
                    .into_iter()
                    .map(|r| r.memory.reference.id)
                    .collect::<Vec<_>>();
                Ok(rows::delete(conn, &ids))
            })
            .await
            .map_err(backend)??;
        Ok(self.published(gone))
    }

    /// The kept revisions of a memory, oldest first; empty once deleted.
    /// A store failure is an error, not an empty list.
    pub(crate) async fn kept_revisions(&self, id: &MemoryId) -> Result<Vec<Memory>, MemoryError> {
        let id = id.clone();
        self.read(move |conn| rows::revisions(conn, &id)).await
    }

    fn published(&self, gone: Vec<(MemoryRef, Place)>) -> Vec<MemoryRef> {
        gone.into_iter()
            .map(|(reference, place)| {
                self.publish(MemoryOp::Deleted, reference.clone(), place);
                reference
            })
            .collect()
    }
}

/// The harness's memory store and resolver.
impl MemoryRecords {
    /// Create a memory, or a new revision of one: of `write.replaces`, or
    /// of the memory in the same place whose text matches ignoring case
    /// and spacing. A new revision keeps the memory's id and place, takes
    /// the next number and a new random salt; only the latest
    /// [`REVISIONS_KEPT`](crate::REVISIONS_KEPT) are kept. Refused over
    /// the limits.
    pub async fn save(&self, write: Write) -> Result<Saved, MemoryError> {
        let fresh = Arc::clone(&self.fresh);
        let _turn = self.turn.lock().await;
        let saved = self
            .db
            .write(move |conn| Ok(rows::save(conn, &*fresh, write)))
            .await
            .map_err(backend)??;
        let m = &saved.memory;
        self.publish(saved.op.clone(), m.reference.clone(), m.place.clone());
        Ok(saved)
    }

    /// The revision a reference names, while it is kept and its hash is
    /// the reference's; `None` otherwise.
    pub async fn get(&self, reference: &MemoryRef) -> Option<Memory> {
        let found = self.kept(reference).await.ok().flatten();
        found
            .map(|(memory, _)| memory)
            .filter(|m| m.reference == *reference)
    }

    /// The kept revisions of a memory, oldest first; empty once deleted.
    pub async fn revisions(&self, id: &MemoryId) -> Vec<Memory> {
        self.kept_revisions(id).await.unwrap_or_default()
    }

    /// The latest revision of every memory within `places` whose text
    /// holds every word of `query`, ignoring case: those with the most
    /// recent revision first, at most `limit`.
    pub async fn search(&self, query: &str, places: &[Place], limit: usize) -> Vec<Memory> {
        self.find(query, Some(places.to_vec()), limit)
            .await
            .unwrap_or_default()
    }

    /// The latest revision of every memory within `place` (a whole scope,
    /// or one container), oldest memory first.
    pub async fn list(&self, place: &Place) -> Vec<Memory> {
        let page = self.page(Some(place.clone()), 0, usize::MAX).await;
        page.unwrap_or_default()
            .into_iter()
            .map(|(_, m)| m)
            .collect()
    }

    /// Delete a memory with every revision and salt. Returns the revision
    /// that was current.
    pub async fn delete(&self, id: &MemoryId) -> Result<MemoryRef, MemoryError> {
        let ids = vec![id.clone()];
        let _turn = self.turn.lock().await;
        let gone = self
            .db
            .write(move |conn| Ok(rows::delete(conn, &ids)))
            .await
            .map_err(backend)??;
        self.published(gone)
            .pop()
            .ok_or_else(|| MemoryError::new(errors::NOT_FOUND, format!("There is no memory {id}.")))
    }

    /// The text of the revision `reference` names, checked against its
    /// hash ([`errors::HASH_MISMATCH`] when it does not match), or
    /// [`Resolved::Deleted`] once the revision is gone.
    pub async fn resolve(&self, reference: &MemoryRef) -> Result<Resolved, MemoryError> {
        match self.kept(reference).await? {
            Some((memory, salt)) => checked(reference, &salt, &memory.text),
            None => Ok(Resolved::Deleted),
        }
    }
}
