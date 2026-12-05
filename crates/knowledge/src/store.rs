// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The files and the index. Each document is two files in `docs/`:
//! `<id>.editor.json`, the editor's format and the truth, and `<id>.md`,
//! its Markdown shadow. `index.db` holds what the engine knows of each
//! (revision, time, the hash and stamp of both files) and the search
//! table. Files are replaced whole: written beside, synced, renamed.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use crate::doc::Document;
use crate::Error;

pub(crate) const EDITOR_EXT: &str = ".editor.json";
pub(crate) const SHADOW_EXT: &str = ".md";
pub(crate) const CONFLICT_EXT: &str = ".conflict.md";

/// What the index holds for one document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub id: String,
    pub title: String,
    pub revision: u64,
    pub updated_at: i64,
    pub doc_sha: String,
    pub doc_stamp: String,
    pub shadow_sha: String,
    pub shadow_stamp: String,
}

pub(crate) struct Store {
    pub docs: PathBuf,
    pub db: Connection,
}

/// A new document id: `kb_` and 16 lowercase hex digits.
pub(crate) fn new_id() -> Result<String, Error> {
    let mut bytes = [0u8; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(io)?;
    Ok(format!(
        "kb_{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

/// Whether `id` is one this engine could have made, so it is safe in a
/// file name.
pub fn valid_id(id: &str) -> bool {
    id.strip_prefix("kb_").is_some_and(|hex| {
        hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

pub(crate) fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn io(error: impl std::fmt::Display) -> Error {
    Error::Storage(format!(
        "The knowledge base could not be read or written: {error}"
    ))
}

/// File number, size and modification time; a changed stamp means the
/// file may have changed, an unchanged one that it has not. (An edit in
/// place within one clock tick that keeps the size is caught only by the
/// full pass when the engine starts.)
pub(crate) fn stamp(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(format!("{}:{}:{modified}", meta.ino(), meta.len()))
}

/// Replace `path` whole: write a hidden file beside it, sync, rename, and
/// sync the folder.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let dir = path.parent().ok_or_else(|| io("no parent folder"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io("bad file name"))?;
    let tmp = dir.join(format!(".{name}.tmp"));
    {
        let mut file = std::fs::File::create(&tmp).map_err(io)?;
        file.write_all(bytes).map_err(io)?;
        file.sync_all().map_err(io)?;
    }
    std::fs::rename(&tmp, path).map_err(io)?;
    std::fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(io)
}

pub(crate) fn remove(path: &Path) -> Result<(), Error> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(e)),
    }
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, Error> {
        let docs = dir.join("docs");
        std::fs::create_dir_all(&docs).map_err(io)?;
        let db = Connection::open(dir.join("index.db")).map_err(io)?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             CREATE TABLE IF NOT EXISTS docs (
                 id TEXT PRIMARY KEY,
                 title TEXT NOT NULL,
                 revision INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL,
                 doc_sha TEXT NOT NULL,
                 doc_stamp TEXT NOT NULL,
                 shadow_sha TEXT NOT NULL,
                 shadow_stamp TEXT NOT NULL
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS docs_fts USING fts5(
                 title, body, id UNINDEXED,
                 tokenize = 'porter unicode61 remove_diacritics 2'
             );",
        )
        .map_err(io)?;
        Ok(Self { docs, db })
    }

    pub fn editor_path(&self, id: &str) -> PathBuf {
        self.docs.join(format!("{id}{EDITOR_EXT}"))
    }

    pub fn shadow_path(&self, id: &str) -> PathBuf {
        self.docs.join(format!("{id}{SHADOW_EXT}"))
    }

    pub fn conflict_path(&self, id: &str) -> PathBuf {
        self.docs.join(format!("{id}{CONFLICT_EXT}"))
    }

    pub fn row(&self, id: &str) -> Result<Option<Row>, Error> {
        self.db
            .query_row(
                "SELECT id, title, revision, updated_at, doc_sha, doc_stamp, shadow_sha, shadow_stamp
                 FROM docs WHERE id = ?1",
                [id],
                read_row,
            )
            .optional()
            .map_err(io)
    }

    pub fn rows(&self) -> Result<Vec<Row>, Error> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT id, title, revision, updated_at, doc_sha, doc_stamp, shadow_sha, shadow_stamp
                 FROM docs ORDER BY updated_at DESC, title, id",
            )
            .map_err(io)?;
        let rows = stmt
            .query_map([], read_row)
            .map_err(io)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(io)?;
        Ok(rows)
    }

    /// Record a document and its words in one transaction.
    pub fn put_row(&mut self, row: &Row, doc: &Document) -> Result<(), Error> {
        let tx = self.db.transaction().map_err(io)?;
        tx.execute(
            "INSERT INTO docs (id, title, revision, updated_at, doc_sha, doc_stamp, shadow_sha, shadow_stamp)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET title = ?2, revision = ?3, updated_at = ?4,
                 doc_sha = ?5, doc_stamp = ?6, shadow_sha = ?7, shadow_stamp = ?8",
            params![
                row.id,
                row.title,
                row.revision as i64,
                row.updated_at,
                row.doc_sha,
                row.doc_stamp,
                row.shadow_sha,
                row.shadow_stamp
            ],
        )
        .map_err(io)?;
        tx.execute("DELETE FROM docs_fts WHERE id = ?1", [&row.id])
            .map_err(io)?;
        tx.execute(
            "INSERT INTO docs_fts (title, body, id) VALUES (?1, ?2, ?3)",
            params![doc.title, doc.plain_text(), row.id],
        )
        .map_err(io)?;
        tx.commit().map_err(io)
    }

    /// Only the shadow's hash and stamp changed.
    pub fn put_shadow(&self, id: &str, sha: &str, stamp: &str) -> Result<(), Error> {
        self.db
            .execute(
                "UPDATE docs SET shadow_sha = ?2, shadow_stamp = ?3 WHERE id = ?1",
                params![id, sha, stamp],
            )
            .map(drop)
            .map_err(io)
    }

    /// Only the editor file's stamp changed (same bytes).
    pub fn put_doc_stamp(&self, id: &str, stamp: &str) -> Result<(), Error> {
        self.db
            .execute(
                "UPDATE docs SET doc_stamp = ?2 WHERE id = ?1",
                params![id, stamp],
            )
            .map(drop)
            .map_err(io)
    }

    pub fn delete_row(&mut self, id: &str) -> Result<(), Error> {
        let tx = self.db.transaction().map_err(io)?;
        tx.execute("DELETE FROM docs WHERE id = ?1", [id])
            .map_err(io)?;
        tx.execute("DELETE FROM docs_fts WHERE id = ?1", [id])
            .map_err(io)?;
        tx.commit().map_err(io)
    }

    /// The ids of editor files and the stems of other Markdown files in
    /// `docs/`. Hidden files (unfinished writes) and conflict copies are
    /// left out.
    pub fn scan(&self) -> Result<(Vec<String>, Vec<String>), Error> {
        let mut editors = Vec::new();
        let mut markdown = Vec::new();
        for entry in std::fs::read_dir(&self.docs).map_err(io)? {
            let entry = entry.map_err(io)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') || name.ends_with(CONFLICT_EXT) {
                continue;
            }
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            if let Some(id) = name.strip_suffix(EDITOR_EXT) {
                if valid_id(id) {
                    editors.push(id.to_owned());
                }
            } else if let Some(stem) = name.strip_suffix(SHADOW_EXT) {
                markdown.push(stem.to_owned());
            }
        }
        editors.sort();
        markdown.sort();
        Ok((editors, markdown))
    }
}

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        title: r.get(1)?,
        revision: r.get::<_, i64>(2)? as u64,
        updated_at: r.get(3)?,
        doc_sha: r.get(4)?,
        doc_stamp: r.get(5)?,
        shadow_sha: r.get(6)?,
        shadow_stamp: r.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_safe_in_file_names() {
        let id = new_id().unwrap();
        assert!(valid_id(&id), "{id}");
        for bad in [
            "",
            "kb_",
            "kb_../../etc/pass",
            "kb_0123456789ABCDEF",
            "x_0123456789abcdef",
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
    }
}
