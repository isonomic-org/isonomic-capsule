// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Attachments: the host's blob store over the blobs apps store with
//! `blobs.*`, and the checks `sessions.send` makes before an attachment
//! reaches the host.
//!
//! A blob an app attaches stays the app's: the same file and registry row,
//! counted in its quota. `session_blobs` records which sessions it is
//! attached to. The link is written before the host takes the message, so
//! a session that was sent an attachment can read it back after a
//! restart, and removed again if the host refuses the message. A crash in
//! between leaves at worst a link to a message that was never taken.
//!
//! A purge removes the purged sessions' links and leaves the app's own
//! blobs alone: the app may use them elsewhere. It deletes only the blobs
//! the host stored itself (`put`, marked `made` on their link) for those
//! sessions, once no other session links them.

use std::sync::Arc;

use harness_core::future::BoxFuture;
use harness_core::{AppId, BlobId, Block, SessionId};
use harness_host::{Accepted, Blob, BlobStore, Caller, Host, HostError, Input};
use harness_log::StoreError;
use isonomic_proto::blobs::CHUNK_BYTES;
use isonomic_proto::{BlobInfo, Bytes, Call, ErrorCode, Reply, WireError};
use registry::Store;
use rusqlite::params;

use crate::convert;

/// The owner of a session the window made for the person itself. Blobs
/// the shell stores have no owner app, so none is ever its attachment.
const SHELL: &str = "shell";

/// The engine's blobs, as the agents host reads and writes them.
#[derive(Clone)]
pub struct EngineBlobs {
    blobs: broker::Blobs,
    /// The registry, for `session_blobs`.
    store: Store,
}

fn backend(error: impl std::fmt::Display) -> StoreError {
    StoreError::Backend(error.to_string())
}

/// Run blocking file and database work off the async runtime.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    tokio::task::spawn_blocking(work).await.map_err(backend)?
}

impl EngineBlobs {
    /// The blobs in `blobs`, linked to sessions in the registry `store`.
    pub fn new(blobs: broker::Blobs, store: Store) -> Self {
        Self { blobs, store }
    }

    /// The blob `handle` as `app` sees it with `blobs.info`; `None` when
    /// it is not the app's.
    async fn info(&self, app: &str, handle: &str) -> Result<Option<BlobInfo>, WireError> {
        let (blobs, app, handle) = (self.blobs.clone(), app.to_string(), handle.to_string());
        let call = Call::BlobsInfo { handle };
        let answer = tokio::task::spawn_blocking(move || blobs.answer(Some(&app), call)).await;
        match answer.map_err(|e| WireError::new(ErrorCode::Internal, e.to_string()))? {
            Ok(Reply::Blob(info)) => Ok(Some(info)),
            Ok(_) => Ok(None),
            Err(e) if e.code == ErrorCode::UnknownBlob => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Link `handles` to `session`; returns the links that are new.
    pub async fn link(&self, session: &str, handles: Vec<String>) -> rusqlite::Result<Vec<String>> {
        self.link_as(session, handles, false).await
    }

    /// The same; `made` marks blobs the host stored itself for `session`.
    async fn link_as(
        &self,
        session: &str,
        handles: Vec<String>,
        made: bool,
    ) -> rusqlite::Result<Vec<String>> {
        let session = session.to_string();
        self.store
            .write(move |conn| {
                let tx = conn.transaction()?;
                let mut new = Vec::new();
                for handle in handles {
                    let added = tx.execute(
                        "INSERT OR IGNORE INTO session_blobs (session, handle, made)
                         VALUES (?1, ?2, ?3)",
                        params![session, handle, made],
                    )?;
                    if added == 1 {
                        new.push(handle);
                    }
                }
                tx.commit()?;
                Ok(new)
            })
            .await
    }

    /// Remove the links of `handles` to `session`.
    pub async fn unlink(&self, session: &str, handles: Vec<String>) -> rusqlite::Result<()> {
        let session = session.to_string();
        self.store
            .write(move |conn| {
                let tx = conn.transaction()?;
                for handle in handles {
                    tx.execute(
                        "DELETE FROM session_blobs WHERE session = ?1 AND handle = ?2",
                        params![session, handle],
                    )?;
                }
                tx.commit()
            })
            .await
    }

    /// The sessions `handle` is attached to, oldest link first.
    pub async fn sessions_of(&self, handle: &str) -> rusqlite::Result<Vec<String>> {
        let handle = handle.to_string();
        self.store
            .read(move |conn| {
                let mut statement = conn.prepare_cached(
                    "SELECT session FROM session_blobs WHERE handle = ?1 ORDER BY rowid",
                )?;
                let rows = statement.query_map(params![handle], |r| r.get(0))?;
                rows.collect()
            })
            .await
    }

    /// Store `bytes` as a new blob of `owner`, in chunks.
    fn put_blocking(
        &self,
        owner: &str,
        media_type: &str,
        bytes: Vec<u8>,
    ) -> Result<String, WireError> {
        let create = Call::BlobsCreate {
            content_type: media_type.to_string(),
            size: bytes.len() as u64,
        };
        let Reply::Blob(info) = self.blobs.answer(Some(owner), create)? else {
            return Err(WireError::new(
                ErrorCode::Internal,
                "blobs.create answered no blob",
            ));
        };
        let mut offset = 0;
        for chunk in bytes.chunks(CHUNK_BYTES as usize) {
            let write = Call::BlobsWrite {
                handle: info.handle.clone(),
                offset,
                data: Bytes(chunk.to_vec()),
            };
            if let Err(e) = self.blobs.answer(Some(owner), write) {
                let delete = Call::BlobsDelete {
                    handle: info.handle.clone(),
                };
                let _ = self.blobs.answer(Some(owner), delete);
                return Err(e);
            }
            offset += chunk.len() as u64;
        }
        Ok(info.handle)
    }
}

impl BlobStore for EngineBlobs {
    /// A new blob of `owner`, counted in its quota, attached to `s`.
    fn put(
        &self,
        owner: &AppId,
        s: &SessionId,
        media_type: &str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'static, Result<BlobId, StoreError>> {
        let (me, owner, s, media_type) = (
            self.clone(),
            owner.as_str().to_string(),
            s.as_str().to_string(),
            media_type.to_string(),
        );
        Box::pin(async move {
            let writer = me.clone();
            let handle = blocking(move || {
                writer
                    .put_blocking(&owner, &media_type, bytes)
                    .map_err(|e| backend(e.message))
            })
            .await?;
            let linked = me.link_as(&s, vec![handle.clone()], true).await;
            linked.map_err(backend)?;
            Ok(BlobId::new(handle))
        })
    }

    /// Only a whole blob an app owns: another app's is told apart by its
    /// owner, and a half-written one and the shell's are not found.
    fn get(&self, id: &BlobId) -> BoxFuture<'static, Result<Blob, StoreError>> {
        let (me, handle) = (self.clone(), id.as_str().to_string());
        Box::pin(async move {
            let blobs = me.blobs.clone();
            let key = handle.clone();
            let whole = blocking(move || blobs.whole(&key).map_err(|e| backend(e.message))).await?;
            let Some((owner, info, bytes)) = whole else {
                return Err(StoreError::NotFound);
            };
            let linked = me.sessions_of(&handle).await.map_err(backend)?;
            Ok(Blob {
                owner: AppId::new(owner),
                session: SessionId::new(linked.into_iter().next().unwrap_or_default()),
                media_type: info.content_type,
                bytes,
            })
        })
    }

    /// Delete the blobs the host stored for these sessions that no other
    /// session links, then the sessions' links. An app's own blob is never
    /// deleted here. A crash in between leaves only links to blobs that
    /// are gone.
    fn delete_for(&self, sessions: &[SessionId]) -> BoxFuture<'static, Result<u64, StoreError>> {
        let me = self.clone();
        let ids: Vec<String> = sessions.iter().map(|s| s.as_str().to_string()).collect();
        Box::pin(async move {
            let purged = ids.clone();
            let only_theirs: Vec<String> = me
                .store
                .read(move |conn| only_linked_by(conn, &purged))
                .await
                .map_err(backend)?;
            let blobs = me.blobs.clone();
            let deleted = blocking(move || {
                let mut deleted = 0;
                for handle in only_theirs {
                    match blobs.answer(None, Call::BlobsDelete { handle }) {
                        Ok(_) => deleted += 1,
                        Err(e) if e.code == ErrorCode::UnknownBlob => {}
                        Err(e) => return Err(backend(e.message)),
                    }
                }
                Ok(deleted)
            })
            .await?;
            me.store
                .write(move |conn| {
                    let tx = conn.transaction()?;
                    for s in &ids {
                        tx.execute("DELETE FROM session_blobs WHERE session = ?1", params![s])?;
                    }
                    tx.commit()
                })
                .await
                .map_err(backend)?;
            Ok(deleted)
        })
    }
}

/// The blobs the host stored for one of `sessions`, linked to no session
/// outside them.
fn only_linked_by(
    conn: &rusqlite::Connection,
    sessions: &[String],
) -> rusqlite::Result<Vec<String>> {
    let mut linked =
        conn.prepare_cached("SELECT handle FROM session_blobs WHERE session = ?1 AND made = 1")?;
    let mut all = conn.prepare_cached("SELECT session FROM session_blobs WHERE handle = ?1")?;
    let mut found = Vec::new();
    for s in sessions {
        let handles: Vec<String> = linked
            .query_map(params![s], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for handle in handles {
            let users: Vec<String> = all
                .query_map(params![handle], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            if users.iter().all(|u| sessions.contains(u)) && !found.contains(&handle) {
                found.push(handle);
            }
        }
    }
    Ok(found)
}

fn mismatch(
    handle: &str,
    what: &str,
    said: impl std::fmt::Display,
    is: impl std::fmt::Display,
) -> WireError {
    WireError::new(
        ErrorCode::BadRequest,
        format!("the attachment {handle} says its {what} is {said}, the blob's is {is}"),
    )
}

/// `sessions.send`: each attachment must be a whole blob of the session's
/// app whose size and media type are the ones the block gives. The new
/// links are written before the host takes the message and removed if it
/// refuses it. Without `blobs`, the host's own store answers.
pub(crate) async fn send(
    host: &Host,
    blobs: Option<&Arc<EngineBlobs>>,
    who: &Caller,
    session: &SessionId,
    input: Input,
) -> Result<Accepted, WireError> {
    let attached: Vec<&harness_core::Attachment> = input
        .content
        .iter()
        .filter_map(|b| match b {
            Block::Attachment(a) => Some(a),
            _ => None,
        })
        .collect();
    let Some(blobs) = blobs.filter(|_| !attached.is_empty()) else {
        return host.send(who, session, input).await.map_err(convert::error);
    };
    let snapshot = host.open_session(who, session).await;
    let owner = snapshot.map_err(convert::error)?.summary.app;
    let mut handles = Vec::new();
    for a in attached {
        let handle = a.blob.as_str();
        let info = match owner.as_str() {
            SHELL => None,
            app => blobs.info(app, handle).await?,
        };
        let Some(info) = info.filter(BlobInfo::complete) else {
            return Err(convert::error(HostError::NotFound));
        };
        if info.size != a.bytes {
            return Err(mismatch(handle, "size", a.bytes, info.size));
        }
        if info.content_type != a.media_type {
            return Err(mismatch(
                handle,
                "media type",
                &a.media_type,
                &info.content_type,
            ));
        }
        handles.push(handle.to_string());
    }
    linked(
        blobs,
        session.as_str(),
        handles,
        host.send(who, session, input),
    )
    .await
}

/// Link `handles` to `session`, then `send`; if it is refused, remove the
/// links this call made (a link an earlier message made stays).
pub(crate) async fn linked<T>(
    blobs: &EngineBlobs,
    session: &str,
    handles: Vec<String>,
    send: impl std::future::Future<Output = Result<T, HostError>>,
) -> Result<T, WireError> {
    let internal = |e: rusqlite::Error| WireError::new(ErrorCode::Internal, e.to_string());
    let new = blobs.link(session, handles).await.map_err(internal)?;
    match send.await {
        Ok(sent) => Ok(sent),
        Err(refused) => {
            blobs.unlink(session, new).await.map_err(internal)?;
            Err(convert::error(refused))
        }
    }
}

#[cfg(test)]
#[path = "blobs_tests.rs"]
mod tests;
