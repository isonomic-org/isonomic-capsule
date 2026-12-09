// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `blobs` interface (SDK request R3): byte objects an app stores and
//! reads back by handle.
//!
//! Each blob is a file in the Capsule's blob directory, named by its
//! handle, with a row in the registry database: owner, content type, size
//! and bytes written. A write's bytes are synced to disk before the row
//! counts them, and the row is committed before the answer, so a client
//! that saw `written: n` can resume at `n` after a restart. Bytes past the
//! row's count (a write cut short by a crash) are dropped at the next
//! write. Handles are random, never derived from content.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use isonomic_proto::auth::too_large;
use isonomic_proto::blobs::CHUNK_BYTES;
use isonomic_proto::{BlobInfo, Bytes, Call, ErrorCode, Reply, WireError};
use registry::Store;
use rusqlite::{params, OptionalExtension, TransactionBehavior};

/// The engine's own limit on one blob, on top of each manifest's: 64 MiB.
pub const DEFAULT_LIMIT: u64 = 64 * 1024 * 1024;

/// The most bytes one app may store in blobs, all its blobs together:
/// 2 GiB. A blob counts at the size it was created with, written or not.
/// The shell has no such limit.
pub const APP_QUOTA: u64 = 2 * 1024 * 1024 * 1024;

/// A clone shares the same lock, so the agents host reads blobs in the
/// same order as the broker writes them.
#[derive(Clone)]
pub struct Blobs {
    dir: PathBuf,
    store: Store,
    /// Held for a whole call, so each blob's file and row change together
    /// and in order. The rows themselves are read and written on the
    /// registry store's threads.
    order: Arc<Mutex<()>>,
    limit: u64,
    quota: u64,
}

struct Row {
    owner: Option<String>,
    info: BlobInfo,
}

fn internal(error: impl std::fmt::Display) -> WireError {
    WireError::new(ErrorCode::Internal, format!("blob store: {error}"))
}

/// Whether `name` is a blob file's name: `blob-` and 32 lowercase hex
/// digits, as [`Blobs`] makes them.
fn is_handle(name: &str) -> bool {
    name.strip_prefix("blob-").is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn unknown(handle: &str) -> WireError {
    WireError::new(ErrorCode::UnknownBlob, format!("no blob {handle}"))
}

impl Blobs {
    /// Blobs in `dir`, with their rows in the database at `db`.
    pub fn open(dir: &Path, db: &Path) -> Result<Self, WireError> {
        std::fs::create_dir_all(dir).map_err(internal)?;
        {
            use std::os::unix::fs::PermissionsExt;
            let user_only = std::fs::Permissions::from_mode(0o700);
            std::fs::set_permissions(dir, user_only).map_err(internal)?;
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            store: Store::open(db).map_err(internal)?,
            order: Arc::new(Mutex::new(())),
            limit: DEFAULT_LIMIT,
            quota: APP_QUOTA,
        })
    }

    /// Replace the engine's own limit (tests).
    pub fn with_limit(mut self, limit: u64) -> Self {
        self.limit = limit;
        self
    }

    /// Replace the per-app quota (tests).
    pub fn with_quota(mut self, quota: u64) -> Self {
        self.quota = quota;
        self
    }

    /// Refuse a new blob of `size` bytes that would take `app` past its
    /// quota, counting every blob it has at its created size.
    fn within_quota(&self, app: Option<&str>, size: u64) -> Result<(), WireError> {
        let Some(app) = app else { return Ok(()) };
        let owner = app.to_string();
        let used: i64 = self
            .store
            .read_blocking(move |conn| {
                conn.prepare_cached("SELECT COALESCE(SUM(size), 0) FROM blobs WHERE owner = ?1")?
                    .query_row(params![owner], |row| row.get(0))
            })
            .map_err(internal)?;
        let used = u64::try_from(used).unwrap_or(u64::MAX);
        if used.saturating_add(size) > self.quota {
            let quota = self.quota;
            return Err(WireError::new(
                ErrorCode::TooLarge,
                format!(
                    "{app} stores {used} bytes of blobs, and {size} more would pass its \
                     limit of {quota}; delete some first"
                ),
            ));
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.order.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Run one statement on the registry's writer thread.
    fn execute(
        &self,
        sql: &'static str,
        params: impl rusqlite::Params + Send + 'static,
    ) -> Result<(), WireError> {
        let done = self
            .store
            .write_blocking(move |conn| conn.prepare_cached(sql)?.execute(params));
        done.map(|_| ()).map_err(internal)
    }

    fn path(&self, handle: &str) -> PathBuf {
        self.dir.join(handle)
    }

    /// Answer one blobs call for `app` (`None` is the shell). The caller
    /// has already run `proto::auth::authorize`. Blocking: file and
    /// database work, so call it off the async runtime.
    pub fn answer(&self, app: Option<&str>, call: Call) -> Result<Reply, WireError> {
        // One lock for the rows and the files keeps each blob's writes in
        // order.
        let _order = self.lock();
        match call {
            Call::BlobsPut { content_type, data } => {
                let size = data.0.len() as u64;
                let max = self.limit.min(CHUNK_BYTES);
                if size > max {
                    return Err(too_large(size, max));
                }
                self.within_quota(app, size)?;
                let info = self.create(app, content_type, size)?;
                self.write(app, &info.handle, 0, data).map(Reply::Blob)
            }
            Call::BlobsCreate { size, .. } if size > self.limit => Err(too_large(size, self.limit)),
            Call::BlobsCreate { content_type, size } => {
                self.within_quota(app, size)?;
                self.create(app, content_type, size).map(Reply::Blob)
            }
            Call::BlobsWrite {
                handle,
                offset,
                data,
            } => self.write(app, &handle, offset, data).map(Reply::Blob),
            Call::BlobsGet {
                handle,
                offset,
                length,
            } => self.get(app, &handle, offset, length),
            Call::BlobsInfo { handle } => Ok(Reply::Blob(self.mine(app, &handle)?.info)),
            Call::BlobsDelete { handle } => {
                self.mine(app, &handle)?;
                self.execute("DELETE FROM blobs WHERE handle = ?1", (handle.clone(),))?;
                match std::fs::remove_file(self.path(&handle)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(internal(e)),
                    _ => {}
                }
                Ok(Reply::Deleted {})
            }
            other => Err(WireError::new(
                ErrorCode::UnknownMethod,
                format!("{} is not a blobs method", other.method()),
            )),
        }
    }

    fn create(
        &self,
        app: Option<&str>,
        content_type: String,
        size: u64,
    ) -> Result<BlobInfo, WireError> {
        self.create_and(app, content_type, size, |_, _| Ok(()))
    }

    /// `blobs.create` for `app`, with `also` run in the same registry
    /// transaction as the new row, given its handle: both are written or
    /// neither is. Blocking.
    pub fn create_with<F>(
        &self,
        app: Option<&str>,
        content_type: String,
        size: u64,
        also: F,
    ) -> Result<BlobInfo, WireError>
    where
        F: FnOnce(&rusqlite::Transaction, &str) -> rusqlite::Result<()> + Send + 'static,
    {
        let _order = self.lock();
        if size > self.limit {
            return Err(too_large(size, self.limit));
        }
        self.within_quota(app, size)?;
        self.create_and(app, content_type, size, also)
    }

    /// Delete the blobs `pick` chooses, in one registry write transaction
    /// that `pick` runs in first (it may change other tables in it), then
    /// their files. Returns how many rows were deleted. A handle whose row
    /// is already gone counts for nothing, so a rerun after a crash is
    /// harmless; a crash between the rows and the files leaves files with
    /// no row, which count in no quota. Blocking.
    pub fn delete_picked<F>(&self, pick: F) -> Result<u64, WireError>
    where
        F: FnOnce(&rusqlite::Transaction) -> rusqlite::Result<Vec<String>> + Send + 'static,
    {
        let _order = self.lock();
        let (picked, deleted) = self
            .store
            .write_blocking(move |conn| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let picked = pick(&tx)?;
                let mut deleted = 0;
                for handle in &picked {
                    deleted +=
                        tx.execute("DELETE FROM blobs WHERE handle = ?1", params![handle])?;
                }
                tx.commit()?;
                Ok((picked, deleted as u64))
            })
            .map_err(internal)?;
        for handle in picked {
            match std::fs::remove_file(self.path(&handle)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(internal(e)),
                _ => {}
            }
        }
        Ok(deleted)
    }

    fn create_and<F>(
        &self,
        app: Option<&str>,
        content_type: String,
        size: u64,
        also: F,
    ) -> Result<BlobInfo, WireError>
    where
        F: FnOnce(&rusqlite::Transaction, &str) -> rusqlite::Result<()> + Send + 'static,
    {
        let handle = format!(
            "blob-{}",
            crate::random::hex(&crate::random::bytes::<16>().map_err(internal)?)
        );
        File::create(self.path(&handle))
            .and_then(|f| f.sync_all())
            .map_err(internal)?;
        let (key, owner, kind) = (
            handle.clone(),
            app.map(str::to_string),
            content_type.clone(),
        );
        let row = self.store.write_blocking(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "INSERT INTO blobs (handle, owner, content_type, size, written)
                 VALUES (?1, ?2, ?3, ?4, 0)",
                params![key, owner, kind, size],
            )?;
            also(&tx, &key)?;
            tx.commit()
        });
        if let Err(e) = row {
            let _ = std::fs::remove_file(self.path(&handle));
            return Err(internal(e));
        }
        Ok(BlobInfo {
            handle,
            content_type,
            size,
            written: 0,
        })
    }

    fn write(
        &self,
        app: Option<&str>,
        handle: &str,
        offset: u64,
        data: Bytes,
    ) -> Result<BlobInfo, WireError> {
        let mut info = self.mine(app, handle)?.info;
        if offset != info.written {
            let message = format!("{handle} expects offset {}", info.written);
            return Err(WireError::new(ErrorCode::BadRequest, message));
        }
        let end = offset + data.0.len() as u64;
        if data.0.len() as u64 > CHUNK_BYTES || end > info.size {
            return Err(too_large(end, info.size.min(offset + CHUNK_BYTES)));
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path(handle))
            .map_err(internal)?;
        // Drop any bytes a crash left past the count, then append.
        file.set_len(offset).map_err(internal)?;
        file.seek(SeekFrom::Start(offset)).map_err(internal)?;
        file.write_all(&data.0).map_err(internal)?;
        file.sync_data().map_err(internal)?;
        self.execute(
            "UPDATE blobs SET written = ?2 WHERE handle = ?1",
            (handle.to_string(), end),
        )?;
        info.written = end;
        Ok(info)
    }

    fn get(
        &self,
        app: Option<&str>,
        handle: &str,
        offset: u64,
        length: Option<u64>,
    ) -> Result<Reply, WireError> {
        let info = self.mine(app, handle)?.info;
        if !info.complete() {
            let message = format!("{handle} has {} of {} bytes", info.written, info.size);
            return Err(WireError::new(ErrorCode::Incomplete, message));
        }
        let start = offset.min(info.size);
        let take = length.unwrap_or(CHUNK_BYTES).min(CHUNK_BYTES);
        let end = (start + take).min(info.size);
        let mut data = vec![0u8; (end - start) as usize];
        let mut file = File::open(self.path(handle)).map_err(internal)?;
        file.seek(SeekFrom::Start(start)).map_err(internal)?;
        file.read_exact(&mut data).map_err(internal)?;
        Ok(Reply::BlobData {
            info,
            offset: start,
            data: Bytes(data),
        })
    }

    /// A whole blob an app owns, for the agents host: its owner, its row
    /// and its bytes. `None` for an unknown handle, a blob the shell owns
    /// and one not yet written to its size. Blocking.
    pub fn whole(&self, handle: &str) -> Result<Option<(String, BlobInfo, Vec<u8>)>, WireError> {
        let _order = self.lock();
        let Some((owner, info)) = self.whole_row_locked(handle)? else {
            return Ok(None);
        };
        let mut data = Vec::new();
        let file = File::open(self.path(handle)).map_err(internal)?;
        file.take(info.size)
            .read_to_end(&mut data)
            .map_err(internal)?;
        if data.len() as u64 != info.size {
            return Err(internal(format!("{handle} is shorter than its row")));
        }
        Ok(Some((owner, info, data)))
    }

    /// What [`Blobs::whole`] answers, without reading the file: the owner
    /// and row of a whole blob an app owns. Blocking.
    pub fn whole_row(&self, handle: &str) -> Result<Option<(String, BlobInfo)>, WireError> {
        let _order = self.lock();
        self.whole_row_locked(handle)
    }

    fn whole_row_locked(&self, handle: &str) -> Result<Option<(String, BlobInfo)>, WireError> {
        let row = match self.mine(None, handle) {
            Ok(row) => row,
            Err(e) if e.code == ErrorCode::UnknownBlob => return Ok(None),
            Err(e) => return Err(e),
        };
        match row.owner {
            Some(owner) if row.info.complete() => Ok(Some((owner, row.info))),
            _ => Ok(None),
        }
    }

    /// Delete the blob files that have no row: what a crash between a
    /// file and its row leaves ([`Blobs::delete_picked`]). Only regular
    /// files in the blob directory named as blob files are looked at;
    /// anything else there stays. Returns how many were deleted. Blocking.
    pub fn sweep_unlisted(&self) -> Result<u64, WireError> {
        let _order = self.lock();
        let mut swept = 0;
        for entry in std::fs::read_dir(&self.dir).map_err(internal)? {
            let entry = entry.map_err(internal)?;
            let Some(handle) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !is_handle(&handle) || !entry.file_type().map_err(internal)?.is_file() {
                continue;
            }
            let key = handle.clone();
            let listed = self
                .store
                .read_blocking(move |conn| {
                    conn.prepare_cached("SELECT 1 FROM blobs WHERE handle = ?1")?
                        .query_row(params![key], |_| Ok(()))
                        .optional()
                })
                .map_err(internal)?;
            if listed.is_none() {
                match std::fs::remove_file(entry.path()) {
                    Ok(()) => swept += 1,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(internal(e)),
                }
            }
        }
        Ok(swept)
    }

    /// The caller's blob. Another app's handle answers exactly as an unknown
    /// one; the shell reaches every blob.
    fn mine(&self, app: Option<&str>, handle: &str) -> Result<Row, WireError> {
        let key = handle.to_string();
        let row = self
            .store
            .read_blocking(move |conn| {
                conn.prepare_cached(
                    "SELECT owner, content_type, size, written FROM blobs WHERE handle = ?1",
                )?
                .query_row(params![key], |row| {
                    Ok(Row {
                        owner: row.get(0)?,
                        info: BlobInfo {
                            handle: key.clone(),
                            content_type: row.get(1)?,
                            size: row.get(2)?,
                            written: row.get(3)?,
                        },
                    })
                })
                .optional()
            })
            .map_err(internal)?;
        match row {
            Some(row) if app.is_none() || row.owner.as_deref() == app => Ok(row),
            _ => Err(unknown(handle)),
        }
    }
}

#[cfg(test)]
#[path = "blobs_tests.rs"]
mod tests;
