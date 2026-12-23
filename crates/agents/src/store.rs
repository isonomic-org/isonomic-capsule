// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The harness host's `SessionStore` on SQLite: one row per event, appended
//! in one transaction, and one registry row per session.
//!
//! Rows are never updated or deleted except by `purge`. Each event row keeps
//! the schema version it was written under, so a later schema can migrate
//! old rows instead of failing on them.

use std::path::Path;

use harness_core::future::BoxFuture;
use harness_core::{AppId, Seq, SessionEvent, SessionId, SCHEMA_VERSION};
use harness_log::{SessionMeta, SessionStore, StoreError};
use registry::Store;
use rusqlite::{params, Connection, OptionalExtension};

pub struct SqliteSessionStore {
    store: Store,
}

pub(crate) fn backend(error: impl std::fmt::Display) -> StoreError {
    StoreError::Backend(error.to_string())
}

/// An id's text, as it is written in the log.
pub(crate) fn text<T: serde::Serialize>(id: &T) -> Result<String, StoreError> {
    match serde_json::to_value(id).map_err(backend)? {
        serde_json::Value::String(text) => Ok(text),
        other => Err(backend(format!("an id is not text: {other}"))),
    }
}

/// One event of a batch, made ready on the caller's thread so the writer
/// thread only checks and inserts.
struct Line {
    seq: Seq,
    /// Whether the event names the session it is appended to.
    belongs: bool,
    payload: Result<String, StoreError>,
}

impl SqliteSessionStore {
    /// The store in the database at `path`.
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        Ok(Self::on(Store::open(path)?))
    }

    /// An in-memory store (tests).
    pub fn in_memory() -> rusqlite::Result<Self> {
        Ok(Self::on(Store::in_memory()?))
    }

    /// The sessions in `store`.
    pub fn on(store: Store) -> Self {
        Self { store }
    }

    /// Run `work` on the registry's writer thread.
    pub(crate) async fn on_writer<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let done = self.store.write(move |conn| Ok(work(conn))).await;
        done.map_err(backend)?
    }

    /// Run `work` on one of the registry's reader threads.
    pub(crate) async fn on_reader<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let done = self.store.read(move |conn| Ok(work(conn))).await;
        done.map_err(backend)?
    }

    async fn append_now(
        &self,
        session: &SessionId,
        events: &[SessionEvent],
    ) -> Result<(), StoreError> {
        let id = text(session)?;
        let lines: Vec<Line> = events
            .iter()
            .map(|event| Line {
                seq: event.seq,
                belongs: &event.session == session,
                payload: serde_json::to_string(event).map_err(backend),
            })
            .collect();
        self.on_writer(move |conn| {
            let tx = conn.transaction().map_err(backend)?;
            let last: Option<Seq> = tx
                .prepare_cached("SELECT MAX(seq) FROM session_events WHERE session = ?1")
                .map_err(backend)?
                .query_row(params![id], |row| row.get(0))
                .map_err(backend)?;
            let first = last.map_or(1, |seq| seq + 1);
            for (next, line) in (first..).zip(lines) {
                if line.seq != next || !line.belongs {
                    return Err(StoreError::Conflict {
                        expected: next,
                        found: line.seq,
                    });
                }
                tx.prepare_cached(
                    "INSERT INTO session_events (session, seq, schema, payload)
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(backend)?
                .execute(params![id, line.seq, SCHEMA_VERSION, line.payload?])
                .map_err(backend)?;
            }
            tx.commit().map_err(backend)
        })
        .await
    }

    async fn read_now(
        &self,
        session: &SessionId,
        after: Seq,
        limit: usize,
    ) -> Result<Vec<SessionEvent>, StoreError> {
        let id = text(session)?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let payloads = self
            .on_reader(move |conn| {
                let mut statement = conn
                    .prepare_cached(
                        "SELECT payload FROM session_events WHERE session = ?1 AND seq > ?2
                         ORDER BY seq LIMIT ?3",
                    )
                    .map_err(backend)?;
                let rows = statement
                    .query_map(params![id, after, limit], |row| row.get::<_, String>(0))
                    .map_err(backend)?;
                let page: Vec<String> = rows.collect::<Result<_, _>>().map_err(backend)?;
                if !page.is_empty() {
                    return Ok(page);
                }
                // Only an empty page needs to know whether the session is
                // there at all.
                conn.prepare_cached("SELECT 1 FROM session_events WHERE session = ?1 LIMIT 1")
                    .map_err(backend)?
                    .query_row(params![id], |_| Ok(()))
                    .optional()
                    .map_err(backend)?
                    .map(|()| page)
                    .ok_or(StoreError::NotFound)
            })
            .await?;
        payloads
            .iter()
            .map(|payload| serde_json::from_str(payload).map_err(backend))
            .collect()
    }

    async fn put_meta_now(&self, meta: &SessionMeta) -> Result<(), StoreError> {
        let row = serde_json::to_string(meta).map_err(backend)?;
        let (id, app) = (text(&meta.id)?, text(&meta.app)?);
        self.on_writer(move |conn| {
            conn.prepare_cached(
                "INSERT INTO sessions (id, app, meta) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET app = excluded.app, meta = excluded.meta",
            )
            .map_err(backend)?
            .execute(params![id, app, row])
            .map_err(backend)?;
            Ok(())
        })
        .await
    }

    async fn get_meta_now(&self, session: &SessionId) -> Result<Option<SessionMeta>, StoreError> {
        let id = text(session)?;
        let meta = self
            .on_reader(move |conn| {
                conn.prepare_cached("SELECT meta FROM sessions WHERE id = ?1")
                    .map_err(backend)?
                    .query_row(params![id], |row| row.get::<_, String>(0))
                    .optional()
                    .map_err(backend)
            })
            .await?;
        meta.map(|meta| serde_json::from_str(&meta).map_err(backend))
            .transpose()
    }

    /// One page of rows in ascending order of id, after `after`.
    async fn list_meta_now(
        &self,
        owner: Option<&AppId>,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<Vec<SessionMeta>, StoreError> {
        let owner = owner.map(text).transpose()?;
        // No id is empty, so every id comes after "".
        let after = after.map(text).transpose()?.unwrap_or_default();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let metas = self
            .on_reader(move |conn| {
                // Two statements, so one app's sessions are found by the
                // index on `app`.
                let row = |row: &rusqlite::Row<'_>| row.get::<_, String>(0);
                let rows: Result<Vec<String>, _> = match &owner {
                    Some(app) => conn
                        .prepare_cached(
                            "SELECT meta FROM sessions WHERE app = ?1 AND id > ?2
                             ORDER BY id LIMIT ?3",
                        )
                        .map_err(backend)?
                        .query_map(params![app, after, limit], row)
                        .map_err(backend)?
                        .collect(),
                    None => conn
                        .prepare_cached(
                            "SELECT meta FROM sessions WHERE id > ?1 ORDER BY id LIMIT ?2",
                        )
                        .map_err(backend)?
                        .query_map(params![after, limit], row)
                        .map_err(backend)?
                        .collect(),
                };
                rows.map_err(backend)
            })
            .await?;
        metas
            .iter()
            .map(|meta| serde_json::from_str(meta).map_err(backend))
            .collect()
    }

    async fn purge_now(&self, sessions: &[SessionId]) -> Result<u64, StoreError> {
        let ids: Vec<String> = sessions.iter().map(text).collect::<Result<_, _>>()?;
        self.on_writer(move |conn| {
            let tx = conn.transaction().map_err(backend)?;
            let mut gone = 0;
            for id in ids {
                gone += tx
                    .execute("DELETE FROM session_events WHERE session = ?1", params![id])
                    .map_err(backend)? as u64;
                tx.execute("DELETE FROM sessions WHERE id = ?1", params![id])
                    .map_err(backend)?;
            }
            tx.commit().map_err(backend)?;
            Ok(gone)
        })
        .await
    }
}

// SQLite runs on the registry store's own threads; these futures only wait
// for its answer.
impl SessionStore for SqliteSessionStore {
    fn append<'a>(
        &'a self,
        session: &'a SessionId,
        events: &'a [SessionEvent],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.append_now(session, events))
    }

    fn read<'a>(
        &'a self,
        session: &'a SessionId,
        after: Seq,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<SessionEvent>, StoreError>> {
        Box::pin(self.read_now(session, after, limit))
    }

    fn put_meta<'a>(&'a self, meta: &'a SessionMeta) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.put_meta_now(meta))
    }

    fn get_meta<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Option<SessionMeta>, StoreError>> {
        Box::pin(self.get_meta_now(session))
    }

    fn list_meta<'a>(
        &'a self,
        owner: Option<&'a AppId>,
        after: Option<&'a SessionId>,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<SessionMeta>, StoreError>> {
        Box::pin(self.list_meta_now(owner, after, limit))
    }

    fn purge<'a>(&'a self, sessions: &'a [SessionId]) -> BoxFuture<'a, Result<u64, StoreError>> {
        Box::pin(self.purge_now(sessions))
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
