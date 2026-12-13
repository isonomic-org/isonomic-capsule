// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The registry writes behind attachment links (`session_blobs`), each one
//! transaction on the registry's writer.
//!
//! A send that makes a link it may have to undo records itself in
//! `session_blob_sends` in the same transaction. Two sends of the same new
//! blob to one session both hold the link: a refused one removes only its
//! own record, and the link only when no other send still holds it; a
//! taken one clears every record, and the link stays. A crash leaves at
//! worst records of sends never answered, which keep their link.
//!
//! `made` is on every link of a blob the host stored, so whichever session
//! lets go of it last deletes it.

use rusqlite::{params, OptionalExtension, Transaction};

/// One link a send holds: its record in `session_blob_sends` and the blob.
pub(crate) type Held = (i64, String);

/// Whether `handle` is a whole blob of `app` in this transaction.
fn whole_of(tx: &Transaction, app: &str, handle: &str) -> rusqlite::Result<bool> {
    let row = tx
        .prepare_cached("SELECT 1 FROM blobs WHERE handle = ?1 AND owner = ?2 AND written = size")?
        .query_row(params![handle, app], |_| Ok(()))
        .optional()?;
    Ok(row.is_some())
}

fn held_elsewhere(tx: &Transaction, session: &str, handle: &str) -> rusqlite::Result<bool> {
    let row = tx
        .prepare_cached("SELECT 1 FROM session_blob_sends WHERE session = ?1 AND handle = ?2")?
        .query_row(params![session, handle], |_| Ok(()))
        .optional()?;
    Ok(row.is_some())
}

/// Link `handles` to `session` for a send of `app`'s. `None`, with nothing
/// written, when one is no longer a whole blob of the app (a purge or a
/// delete took it). Otherwise the links this send holds until the host
/// answers: the new ones, and those other unanswered sends hold.
pub(crate) fn hold(
    tx: &Transaction,
    app: &str,
    session: &str,
    handles: &[String],
) -> rusqlite::Result<Option<Vec<Held>>> {
    let mut held = Vec::new();
    for handle in handles {
        if !whole_of(tx, app, handle)? {
            return Ok(None);
        }
        let made: bool = tx
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM session_blobs WHERE handle = ?1 AND made = 1)",
            )?
            .query_row(params![handle], |r| r.get(0))?;
        let added = tx.execute(
            "INSERT OR IGNORE INTO session_blobs (session, handle, made) VALUES (?1, ?2, ?3)",
            params![session, handle, made],
        )?;
        if added == 1 || held_elsewhere(tx, session, handle)? {
            tx.execute(
                "INSERT INTO session_blob_sends (session, handle) VALUES (?1, ?2)",
                params![session, handle],
            )?;
            held.push((tx.last_insert_rowid(), handle.clone()));
        }
    }
    Ok(Some(held))
}

/// The host took the message: the links stay, no send can undo them.
pub(crate) fn taken(tx: &Transaction, session: &str, held: &[Held]) -> rusqlite::Result<()> {
    for (_, handle) in held {
        tx.execute(
            "DELETE FROM session_blob_sends WHERE session = ?1 AND handle = ?2",
            params![session, handle],
        )?;
    }
    Ok(())
}

/// The host refused the message: drop this send's records, and each link
/// no other send holds and none took. Returns the host's blobs that are now
/// linked to no session, to delete in the same transaction.
pub(crate) fn refused(
    tx: &Transaction,
    session: &str,
    held: &[Held],
) -> rusqlite::Result<Vec<String>> {
    let mut orphans = Vec::new();
    for (n, handle) in held {
        let mine = tx.execute("DELETE FROM session_blob_sends WHERE n = ?1", params![n])?;
        if mine == 0 || held_elsewhere(tx, session, handle)? {
            continue;
        }
        let made: Option<bool> = tx
            .prepare_cached("SELECT made FROM session_blobs WHERE session = ?1 AND handle = ?2")?
            .query_row(params![session, handle], |r| r.get(0))
            .optional()?;
        tx.execute(
            "DELETE FROM session_blobs WHERE session = ?1 AND handle = ?2",
            params![session, handle],
        )?;
        if made == Some(true) && users(tx, handle)?.is_empty() {
            orphans.push(handle.clone());
        }
    }
    Ok(orphans)
}

fn users(tx: &Transaction, handle: &str) -> rusqlite::Result<Vec<String>> {
    tx.prepare_cached("SELECT session FROM session_blobs WHERE handle = ?1")?
        .query_map(params![handle], |r| r.get(0))?
        .collect()
}

/// Remove every link and record of `sessions`. Returns the host's blobs
/// that were linked only to them, to delete in the same transaction; a
/// host blob another session still links stays, marked `made` there.
pub(crate) fn purge(tx: &Transaction, sessions: &[String]) -> rusqlite::Result<Vec<String>> {
    let mut made = Vec::new();
    for s in sessions {
        let handles: Vec<String> = tx
            .prepare_cached("SELECT handle FROM session_blobs WHERE session = ?1 AND made = 1")?
            .query_map(params![s], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for handle in handles {
            if !made.contains(&handle) {
                made.push(handle);
            }
        }
        tx.execute("DELETE FROM session_blobs WHERE session = ?1", params![s])?;
        tx.execute(
            "DELETE FROM session_blob_sends WHERE session = ?1",
            params![s],
        )?;
    }
    let mut orphans = Vec::new();
    for handle in made {
        if users(tx, &handle)?.is_empty() {
            orphans.push(handle);
        } else {
            tx.execute(
                "UPDATE session_blobs SET made = 1 WHERE handle = ?1",
                params![handle],
            )?;
        }
    }
    Ok(orphans)
}

/// Link a blob the host is storing for `session`, in the transaction that
/// makes the blob's row.
pub(crate) fn made(tx: &Transaction, session: &str, handle: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO session_blobs (session, handle, made) VALUES (?1, ?2, 1)",
        params![session, handle],
    )?;
    Ok(())
}
