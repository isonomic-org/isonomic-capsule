// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The presets apps stored, kept in `registry.db`. A chat records only the
//! name and version of its preset and never runs on another one, so they
//! must outlast the engine.

use harness_core::future::BoxFuture;
use harness_core::{AppId, PresetId};
use harness_host::{PresetRecord, PresetStore};
use harness_log::StoreError;
use rusqlite::params;

use crate::store::{backend, text};
use crate::SqliteSessionStore;

impl PresetStore for SqliteSessionStore {
    fn put<'a>(&'a self, record: &'a PresetRecord) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let owner = text(&record.owner)?;
            let id = text(&record.id)?;
            let (version, preset) = (record.version, record.text.clone());
            self.on_writer(move |conn| {
                conn.prepare_cached(
                    "INSERT INTO session_presets (owner, id, version, text)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(owner, id, version) DO UPDATE SET text = excluded.text",
                )
                .map_err(backend)?
                .execute(params![owner, id, version, preset])
                .map_err(backend)?;
                Ok(())
            })
            .await
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<PresetRecord>, StoreError>> {
        Box::pin(async move {
            let rows = self
                .on_reader(|conn| {
                    let mut statement = conn
                        .prepare_cached("SELECT owner, id, version, text FROM session_presets")
                        .map_err(backend)?;
                    let rows = statement
                        .query_map([], |row| {
                            let owner: String = row.get(0)?;
                            let id: String = row.get(1)?;
                            Ok((owner, id, row.get::<_, u32>(2)?, row.get::<_, String>(3)?))
                        })
                        .map_err(backend)?;
                    rows.collect::<Result<Vec<_>, _>>().map_err(backend)
                })
                .await?;
            Ok(rows
                .into_iter()
                .map(|(owner, id, version, text)| PresetRecord {
                    owner: AppId::from(owner.as_str()),
                    id: PresetId::from(id.as_str()),
                    version,
                    text,
                })
                .collect())
        })
    }

    fn remove<'a>(&'a self, owner: &'a AppId) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let owner = text(owner)?;
            self.on_writer(move |conn| {
                conn.prepare_cached("DELETE FROM session_presets WHERE owner = ?1")
                    .map_err(backend)?
                    .execute(params![owner])
                    .map_err(backend)?;
                Ok(())
            })
            .await
        })
    }
}
