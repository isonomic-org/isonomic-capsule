// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What can still be read from a registry that failed its check, copied
//! into the new one before the engine starts, so a disk fault costs as
//! little as possible: the chats first, then the list of stored files, then
//! the approvals.
//!
//! The set-aside copy is never opened. The work is done on a throwaway
//! duplicate of it (with its `-wal` or `-journal`, so the latest writes
//! are read and a commit cut short is undone), which is removed at the end.
//!
//! A damaged page in SQLite costs only the rows on it, if each row is
//! looked up by its key rather than read in one scan, so:
//!
//! - **Tables with rowids** (sessions, stored files, approvals, tokens, ID
//!   resources) are read one rowid at a time. A row that fails to read is
//!   counted as lost, and a row that is not there was deleted. A run of
//!   deleted rows is jumped over by asking for the next rowid that is
//!   there, so rows after a long gap are not left out.
//! - **`session_events`** has no rowids. For each recovered chat, its events
//!   are read one sequence number at a time, upward, until [`GAP`] numbers
//!   in a row are absent.
//! - **Indexes** are made anew after the rows are in, so a damaged index
//!   costs nothing.
//!
//! The rows of `services` are not copied: they are the engine's own
//! observations, and are written again at start.
//!
//! The new registry is written into a work file and is whole before
//! [`crate::check`] renames it into place, so a salvage cut short leaves
//! nothing that looks like a registry.

use std::path::Path;

use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection, OpenFlags, OptionalExtension};

/// How many absent keys in a row end a probe.
pub const GAP: i64 = 64;
/// How many keys in a row that fail, or are absent where the next present
/// one cannot be found, end a probe whatever else it knows: a table whose
/// root is damaged fails every lookup.
pub const GIVE_UP: i64 = 10_000;

/// Tables copied, most important first. Others are copied after them.
const FIRST: &[&str] = &["sessions", "blobs", "grants", "tokens", "id_resources"];
/// Tables made but never filled.
const SKIP: &[&str] = &["services"];

/// What a salvage got back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Salvage {
    /// Chats recovered.
    pub chats: u64,
    /// Of those, how many lost some of their history.
    pub chats_partial: u64,
    /// Chats that could not be read.
    pub chats_lost: u64,
    /// Approved apps recovered, and approvals that could not be read.
    pub apps: u64,
    pub apps_lost: u64,
    /// Stored files recovered and lost.
    pub files: u64,
    pub files_lost: u64,
    /// Whether anything at all could be read (the schema survived).
    pub readable: bool,
    /// Tables that failed to read with no way to count what was lost.
    pub uncounted: Vec<String>,
    /// Why the copy failed, when it did: the new registry was not made.
    pub failed: Option<String>,
}

/// A point in setting a registry aside, named for tests that stop the
/// engine there.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The set-aside is recorded as begun.
    Marked,
    /// One file was moved aside: `-wal`, `-shm`, `-journal`, or `""` for
    /// the database itself.
    Moved(&'static str),
    /// Every file is aside and both folders are synced.
    Aside,
    /// Some rows are in the work file, not yet committed.
    Copying,
    /// The work file is whole, not yet in place.
    Salvaged,
    /// The new registry is in place; the set-aside is not yet recorded as
    /// done.
    InPlace,
}

/// Copy what can be read from `damaged` into a new registry at `into`,
/// working on a duplicate in `work`. An error means the copy failed, not
/// that nothing could be read; what was written to `into` is then partial.
pub fn salvage(damaged: &Path, into: &Path, work: &Path) -> std::io::Result<Salvage> {
    salvage_at(damaged, into, work, &|_| {})
}

pub(crate) fn salvage_at(
    damaged: &Path,
    into: &Path,
    work: &Path,
    at: &dyn Fn(Step),
) -> std::io::Result<Salvage> {
    let _ = std::fs::remove_dir_all(work);
    std::fs::create_dir_all(work)?;
    let copy = work.join("registry.db");
    for suffix in crate::check::BESIDE {
        let from = format!("{}{suffix}", damaged.display());
        if Path::new(&from).exists() {
            std::fs::copy(&from, format!("{}{suffix}", copy.display()))?;
        }
    }
    let result = salvage_from(&copy, into, at);
    let _ = std::fs::remove_dir_all(work);
    result.map_err(std::io::Error::other)
}

fn salvage_from(copy: &Path, into: &Path, at: &dyn Fn(Step)) -> rusqlite::Result<Salvage> {
    let source = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .or_else(|_| Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY))?;
    let mut found = Salvage::default();
    let schema = match schema(&source) {
        Ok(schema) if !schema.is_empty() => schema,
        _ => return Ok(found),
    };
    found.readable = true;
    let mut target = Connection::open(into)?;
    let tx = target.transaction()?;
    let mut tables: Vec<&(String, String, String)> =
        schema.iter().filter(|(kind, ..)| kind == "table").collect();
    tables.sort_by_key(|(_, name, _)| FIRST.iter().position(|f| f == name).unwrap_or(FIRST.len()));
    for (_, name, sql) in &tables {
        // Every table is made as the old registry had it, so the new one
        // is whole at the old one's schema step, copied below.
        tx.execute_batch(sql)?;
        if SKIP.contains(&name.as_str()) || name == "session_events" {
            continue; // not copied, or copied after the chats, by their ids
        }
        let (copied, lost) = copy_by_rowid(&source, &tx, name, &mut found.uncounted)?;
        match name.as_str() {
            "sessions" => (found.chats, found.chats_lost) = (copied, lost),
            "grants" => (found.apps, found.apps_lost) = (copied, lost),
            "blobs" => (found.files, found.files_lost) = (copied, lost),
            _ => {}
        }
        at(Step::Copying);
    }
    if tables.iter().any(|(_, name, _)| name == "session_events") {
        found.chats_partial = copy_events(&source, &tx)?;
    }
    for (kind, _, sql) in &schema {
        if kind == "index" {
            let _ = tx.execute_batch(sql);
        }
    }
    // The new registry is at the schema step the old one was, so the store
    // runs only the steps it had not seen.
    if let Ok(version) = source.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0)) {
        tx.pragma_update(None, "user_version", version)?;
    }
    tx.commit()?;
    Ok(found)
}

/// The damaged file's own definitions: (kind, name, sql), tables and
/// indexes it made itself.
fn schema(source: &Connection) -> rusqlite::Result<Vec<(String, String, String)>> {
    let mut statement = source.prepare(
        "SELECT type, name, sql FROM sqlite_master
         WHERE type IN ('table', 'index') AND sql IS NOT NULL
           AND name NOT LIKE 'sqlite_%' ORDER BY type DESC, rowid",
    )?;
    let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    rows.collect()
}

/// One row's values, `None` when absent, an error when unreadable.
fn row(source: &Connection, sql: &str, key: &[Value]) -> rusqlite::Result<Option<Vec<Value>>> {
    let mut statement = source.prepare_cached(sql)?;
    let width = statement.column_count();
    statement
        .query_row(params_from_iter(key.iter()), |r| {
            (0..width).map(|i| r.get::<_, Value>(i)).collect()
        })
        .optional()
}

fn insert(target: &Connection, table: &str, values: &[Value]) -> rusqlite::Result<()> {
    let marks = vec!["?"; values.len()].join(", ");
    let sql = format!("INSERT OR IGNORE INTO \"{table}\" VALUES ({marks})");
    target
        .prepare_cached(&sql)?
        .execute(params_from_iter(values.iter()))?;
    Ok(())
}

/// The next rowid after `after` that is there, if the way to it reads.
fn next_rowid(source: &Connection, sql: &str, after: i64) -> Option<i64> {
    let mut statement = source.prepare_cached(sql).ok()?;
    statement
        .query_row([after], |r| r.get::<_, Option<i64>>(0))
        .ok()
        .flatten()
}

/// Every row of a rowid table that still reads: (copied, unreadable). A
/// failed row is counted only below the highest rowid known, so a table
/// that cannot be read at all is not counted here: it goes in `uncounted`.
fn copy_by_rowid(
    source: &Connection,
    target: &Connection,
    table: &str,
    uncounted: &mut Vec<String>,
) -> rusqlite::Result<(u64, u64)> {
    let has_rowid = source
        .prepare(&format!("SELECT rowid FROM \"{table}\" LIMIT 0"))
        .is_ok();
    if !has_rowid {
        return Ok((0, 0));
    }
    // The highest rowid, if the right edge of the table still reads.
    let highest: Option<i64> = source
        .query_row(&format!("SELECT max(rowid) FROM \"{table}\""), [], |r| {
            r.get::<_, Option<i64>>(0)
        })
        .ok()
        .flatten();
    let sql = format!("SELECT * FROM \"{table}\" WHERE rowid = ?1");
    let next = format!("SELECT min(rowid) FROM \"{table}\" WHERE rowid > ?1");
    let (mut copied, mut absent, mut since, mut rowid) = (0u64, 0i64, 0i64, 0i64);
    let (mut last_found, mut failed) = (0i64, Vec::new());
    loop {
        let past_end = rowid >= highest.unwrap_or(0);
        if since >= GIVE_UP || (past_end && absent >= GAP) {
            break;
        }
        rowid += 1;
        match row(source, &sql, &[Value::Integer(rowid)]) {
            Ok(Some(values)) => {
                insert(target, table, &values)?;
                copied += 1;
                (absent, since, last_found) = (0, 0, rowid);
            }
            Ok(None) => match next_rowid(source, &next, rowid) {
                // A deleted run: go on just before the next row there is.
                Some(n) if n > rowid + 1 => (absent, since, rowid) = (0, 0, n - 1),
                // None follows, or the way to the next one is damaged.
                _ => (absent, since) = (absent + 1, since + 1),
            },
            Err(_) => {
                failed.push(rowid);
                (absent, since) = (0, since + 1);
            }
        }
    }
    let bound = highest.unwrap_or(0).max(last_found);
    let lost = failed.iter().filter(|&&r| r <= bound).count() as u64;
    if failed.len() as u64 > lost {
        uncounted.push(table.to_string());
    }
    Ok((copied, lost))
}

/// The events of every recovered chat, one sequence number at a time; how
/// many chats lost some of theirs.
fn copy_events(source: &Connection, target: &Connection) -> rusqlite::Result<u64> {
    let ids: Vec<String> = {
        let mut statement = target.prepare("SELECT id FROM sessions")?;
        let rows = statement.query_map([], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let sql = "SELECT * FROM session_events WHERE session = ?1 AND seq = ?2";
    let mut partial = 0;
    for id in ids {
        let (mut seq, mut absent, mut since, mut lost) = (-1i64, 0i64, 0i64, false);
        while absent < GAP && since < GIVE_UP {
            seq += 1;
            match row(source, sql, &[Value::Text(id.clone()), Value::Integer(seq)]) {
                Ok(Some(values)) => {
                    insert(target, "session_events", &values)?;
                    (absent, since) = (0, 0);
                }
                Ok(None) => (absent, since) = (absent + 1, since + 1),
                Err(_) => {
                    lost = true;
                    (absent, since) = (0, since + 1);
                }
            }
        }
        partial += u64::from(lost);
    }
    Ok(partial)
}
