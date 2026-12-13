// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Attachments: the host's blob store over the blobs apps store with
//! `blobs.*`, and the checks `sessions.send` makes before an attachment
//! reaches the host.
//!
//! A blob an app attaches stays the app's: the same file and registry row,
//! counted in its quota. A session reads it back, after a restart too,
//! because the blob itself persists; nothing about reading depends on a
//! link. `session_blobs` records which sessions it is attached to, so a
//! purge knows when the last session lets go of a blob the host stored
//! (see [`crate::blob_links`]).
//!
//! A purge removes the purged sessions' links and leaves the app's own
//! blobs alone: the app may use them elsewhere. It deletes only the blobs
//! the host stored itself (`put`, marked `made` on their links), once no
//! other session links them. Choosing them, removing the links and
//! deleting their rows is one registry transaction, so a send that links
//! such a blob from another session comes either before (the blob stays)
//! or after (the send answers `not_found`).

use std::sync::Arc;

use harness_core::future::BoxFuture;
use harness_core::{AppId, BlobId, Block, SessionId};
use harness_host::{Accepted, Blob, BlobMeta, BlobStore, Caller, Host, HostError, Input};
use harness_log::StoreError;
use isonomic_proto::blobs::CHUNK_BYTES;
use isonomic_proto::{BlobInfo, Bytes, Call, ErrorCode, Reply, WireError};
use registry::Store;
use rusqlite::{params, Transaction, TransactionBehavior};

use crate::blob_links::{self, Held};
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
    ///
    /// `blobs` must be the broker's own `Blobs` (a clone of it), not a
    /// second one opened on the same folder: a clone shares its lock, so
    /// the host's writes and deletes and the apps' calls take turns. A
    /// second instance would have a lock of its own.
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

    /// Before the host starts: forget the sends a crash left unanswered
    /// (their records only; the links they hold stay, as for a send the
    /// host took) and delete the blob files that have no row.
    pub async fn at_start(&self) -> Result<u64, StoreError> {
        self.store
            .write(|conn| conn.execute("DELETE FROM session_blob_sends", []))
            .await
            .map_err(backend)?;
        let blobs = self.blobs.clone();
        blocking(move || blobs.sweep_unlisted().map_err(|e| backend(e.message))).await
    }

    /// Link `handles` to `session`, as a message the host took would.
    #[cfg(test)]
    pub(crate) async fn link(&self, session: &str, handles: Vec<String>) -> rusqlite::Result<()> {
        let session = session.to_string();
        self.store
            .write(move |conn| {
                let tx = conn.transaction()?;
                for handle in handles {
                    tx.execute(
                        "INSERT OR IGNORE INTO session_blobs (session, handle) VALUES (?1, ?2)",
                        params![session, handle],
                    )?;
                }
                tx.commit()
            })
            .await
    }

    /// Hold the links of `handles` to `session` for a send of `app`'s
    /// ([`blob_links::hold`]).
    async fn hold(
        &self,
        app: &str,
        session: &str,
        handles: Vec<String>,
    ) -> rusqlite::Result<Option<Vec<Held>>> {
        let (app, session) = (app.to_string(), session.to_string());
        self.store
            .write(move |conn| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let held = blob_links::hold(&tx, &app, &session, &handles)?;
                if held.is_some() {
                    tx.commit()?;
                }
                Ok(held)
            })
            .await
    }

    /// The host took the send that holds `held`.
    async fn taken(&self, session: &str, held: Vec<Held>) -> rusqlite::Result<()> {
        let session = session.to_string();
        self.store
            .write(move |conn| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                blob_links::taken(&tx, &session, &held)?;
                tx.commit()
            })
            .await
    }

    /// The host refused the send that holds `held`: let go of its links,
    /// and delete a host blob no session links any more.
    async fn refused(&self, session: &str, held: Vec<Held>) -> Result<u64, StoreError> {
        let (blobs, session) = (self.blobs.clone(), session.to_string());
        blocking(move || {
            let pick = move |tx: &Transaction| blob_links::refused(tx, &session, &held);
            blobs.delete_picked(pick).map_err(|e| backend(e.message))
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

    /// The first step of `put`: a new blob of `owner`, linked to `session`
    /// in the transaction that makes its row, so no crash leaves a host
    /// blob that no purge would delete. Its bytes come after.
    fn begin_put(
        &self,
        owner: &str,
        session: &str,
        media_type: &str,
        size: u64,
    ) -> Result<String, WireError> {
        let session = session.to_string();
        let link = move |tx: &Transaction, handle: &str| blob_links::made(tx, &session, handle);
        let info = self
            .blobs
            .create_with(Some(owner), media_type.to_string(), size, link)?;
        Ok(info.handle)
    }

    /// Store `bytes` as a new blob of `owner` for `session`, in chunks. A
    /// failed write deletes the blob and its link together.
    fn put_blocking(
        &self,
        owner: &str,
        session: &str,
        media_type: &str,
        bytes: Vec<u8>,
    ) -> Result<String, WireError> {
        let handle = self.begin_put(owner, session, media_type, bytes.len() as u64)?;
        let mut offset = 0;
        for chunk in bytes.chunks(CHUNK_BYTES as usize) {
            let write = Call::BlobsWrite {
                handle: handle.clone(),
                offset,
                data: Bytes(chunk.to_vec()),
            };
            if let Err(e) = self.blobs.answer(Some(owner), write) {
                let key = handle.clone();
                let _ = self.blobs.delete_picked(move |tx| {
                    tx.execute("DELETE FROM session_blobs WHERE handle = ?1", params![key])?;
                    Ok(vec![key])
                });
                return Err(e);
            }
            offset += chunk.len() as u64;
        }
        Ok(handle)
    }
}

impl EngineBlobs {
    /// Keep `bytes`, what a change to one of the person's files replaces,
    /// as a blob of `owner` the host made for `session`: in the app's
    /// quota, deleted with the session's other host blobs when it is
    /// purged. Blocking.
    pub(crate) fn keep(
        &self,
        owner: &str,
        session: &str,
        bytes: Vec<u8>,
    ) -> Result<String, WireError> {
        self.put_blocking(owner, session, "application/octet-stream", bytes)
    }

    /// The whole content of the blob `handle`, if it is `owner`'s.
    /// Blocking.
    pub(crate) fn kept(&self, owner: &str, handle: &str) -> Option<Vec<u8>> {
        match self.blobs.whole(handle) {
            Ok(Some((of, _, bytes))) if of == owner => Some(bytes),
            _ => None,
        }
    }

    /// Delete the blobs `handles` and their links. Blocking.
    pub(crate) fn let_go(&self, handles: Vec<String>) {
        let _ = self.blobs.delete_picked(move |tx| {
            for handle in &handles {
                tx.execute(
                    "DELETE FROM session_blobs WHERE handle = ?1",
                    params![handle],
                )?;
            }
            Ok(handles)
        });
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
            let handle = blocking(move || {
                me.put_blocking(&owner, &s, &media_type, bytes)
                    .map_err(|e| backend(e.message))
            })
            .await?;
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

    /// What [`get`](Self::get) answers, from the blob's row alone: the
    /// host's owner check on an attachment reads no bytes. So a complete
    /// row whose file is missing or shorter than the row says passes the
    /// owner check here; it is caught only when the bytes are read.
    fn meta(&self, id: &BlobId) -> BoxFuture<'static, Result<BlobMeta, StoreError>> {
        let (me, handle) = (self.clone(), id.as_str().to_string());
        Box::pin(async move {
            let blobs = me.blobs.clone();
            let key = handle.clone();
            let row = blocking(move || blobs.whole_row(&key).map_err(|e| backend(e.message)));
            let Some((owner, info)) = row.await? else {
                return Err(StoreError::NotFound);
            };
            let linked = me.sessions_of(&handle).await.map_err(backend)?;
            Ok(BlobMeta {
                owner: AppId::new(owner),
                session: SessionId::new(linked.into_iter().next().unwrap_or_default()),
                media_type: info.content_type,
                size: info.size,
            })
        })
    }

    /// Remove the sessions' links and delete the blobs the host stored for
    /// them that no other session links, rows in the same transaction,
    /// files after. An app's own blob is never deleted here. A rerun after
    /// a crash finds nothing left to delete.
    fn delete_for(&self, sessions: &[SessionId]) -> BoxFuture<'static, Result<u64, StoreError>> {
        let blobs = self.blobs.clone();
        let ids: Vec<String> = sessions.iter().map(|s| s.as_str().to_string()).collect();
        Box::pin(blocking(move || {
            let pick = move |tx: &Transaction| blob_links::purge(tx, &ids);
            blobs.delete_picked(pick).map_err(|e| backend(e.message))
        }))
    }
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
/// app whose size and media type are the ones the block gives. The links
/// are written before the host takes the message and let go of if it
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
        owner.as_str(),
        session.as_str(),
        handles,
        host.send(who, session, input),
    )
    .await
}

/// Link `handles` to `session` for `app`, then `send`. A handle that is no
/// longer a whole blob of the app by then answers `not_found` and sends
/// nothing. If the host refuses the message, this send lets go of the links
/// it holds: one an earlier message made, or another send took, stays.
pub(crate) async fn linked<T>(
    blobs: &EngineBlobs,
    app: &str,
    session: &str,
    handles: Vec<String>,
    send: impl std::future::Future<Output = Result<T, HostError>>,
) -> Result<T, WireError> {
    let internal = |e: rusqlite::Error| WireError::new(ErrorCode::Internal, e.to_string());
    let held = blobs.hold(app, session, handles).await.map_err(internal)?;
    let Some(held) = held else {
        return Err(convert::error(HostError::NotFound));
    };
    match send.await {
        Ok(sent) => {
            // Records left by a failure here only keep links that stay anyway.
            let _ = blobs.taken(session, held).await;
            Ok(sent)
        }
        Err(refused) => {
            // The host's answer is the one to give; links left by a failed
            // cleanup are only kept longer.
            if let Err(e) = blobs.refused(session, held).await {
                capsule_core::log::line(&format!(
                    "agents: could not let go of a refused send's attachments: {e}"
                ));
            }
            Err(convert::error(refused))
        }
    }
}

#[cfg(test)]
#[path = "blobs_tests.rs"]
mod tests;
