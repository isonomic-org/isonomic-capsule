// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The memory tables in `registry.db`, as SQL on one connection. Every
//! function here runs on the registry store's own threads; a write runs
//! inside one transaction, so a memory and its revisions always change
//! together.
//!
//! `memories` holds one row per memory: where it lives, its current
//! revision's number and that revision's text in the form two texts are
//! compared in. `memory_revisions` holds the kept revisions, each with
//! its text, its salt and its salted hash. Deleting a memory's row
//! deletes its revisions with it.

use harness_core::{MemoryId, MemoryOp, MemoryRef, MemoryScope, Millis};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};

use crate::model::{
    check_text, errors, normalized, salted_hash, Memory, MemoryError, Place, Saved, Write,
    MAX_PER_SCOPE, REVISIONS_KEPT,
};

/// How many random bytes a revision's salt has.
pub(crate) const SALT_BYTES: usize = 16;

/// What a write needs from outside the database: a fresh id for a new
/// memory and a fresh salt for each revision.
pub(crate) trait Fresh: Send + Sync {
    /// A new memory's id.
    fn id(&self) -> Result<MemoryId, MemoryError>;
    /// A new revision's salt: [`SALT_BYTES`] bytes.
    fn salt(&self) -> Result<Vec<u8>, MemoryError>;
}

pub(crate) fn backend(error: rusqlite::Error) -> MemoryError {
    MemoryError::new(errors::BACKEND, format!("The memory store failed: {error}"))
}

fn not_found(id: &MemoryId) -> MemoryError {
    MemoryError::new(errors::NOT_FOUND, format!("There is no memory {id}."))
}

fn scope_name(scope: &MemoryScope) -> Option<&'static str> {
    match scope {
        MemoryScope::User => Some("user"),
        MemoryScope::App => Some("app"),
        MemoryScope::Agent => Some("agent"),
        _ => None,
    }
}

fn scope_of(name: &str) -> MemoryScope {
    match name {
        "user" => MemoryScope::User,
        "app" => MemoryScope::App,
        "agent" => MemoryScope::Agent,
        other => MemoryScope::Other(other.to_owned()),
    }
}

/// The place's scope as stored, when the place is one a memory can live
/// in: the user's (no owner, no container), one app's (in a container or
/// not) or one agent's (no container).
pub(crate) fn valid(place: &Place) -> Result<&'static str, MemoryError> {
    let ok = match place.scope {
        MemoryScope::User => place.owner.is_empty() && place.container.is_none(),
        MemoryScope::App => !place.owner.is_empty(),
        MemoryScope::Agent => !place.owner.is_empty() && place.container.is_none(),
        _ => false,
    };
    match scope_name(&place.scope) {
        Some(name) if ok => Ok(name),
        _ => Err(MemoryError::new(
            errors::BAD_PLACE,
            "A memory is the user's, one app's (in a container or not) or one agent's.",
        )),
    }
}

/// The columns every read of a memory's revision selects, in this order.
const COLUMNS: &str = "m.n, m.id, m.scope, m.owner, m.container, r.revision, r.hash, r.text, r.at";

/// A memory's revision as read, with the row number of its memory.
pub(crate) struct Read {
    pub n: i64,
    pub memory: Memory,
}

fn read(row: &Row<'_>) -> rusqlite::Result<Read> {
    let scope: String = row.get(2)?;
    let at: i64 = row.get(8)?;
    Ok(Read {
        n: row.get(0)?,
        memory: Memory {
            reference: MemoryRef {
                id: MemoryId::new(row.get::<_, String>(1)?),
                revision: row.get(5)?,
                hash: row.get(6)?,
            },
            place: Place {
                scope: scope_of(&scope),
                owner: row.get(3)?,
                container: row.get(4)?,
            },
            text: row.get(7)?,
            at: at.max(0) as Millis,
        },
    })
}

fn collect(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Read>> {
    let mut statement = conn.prepare_cached(sql)?;
    let rows = statement.query_map(params, read)?;
    rows.collect()
}

/// Run `work` in one write transaction with `secure_delete` on, so a
/// revision or memory it deletes is overwritten in the file, not only
/// unlinked. The setting is put back afterwards: the connection is the
/// registry's one writer, shared with every other table.
fn deleting<T>(
    conn: &mut Connection,
    work: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T, MemoryError>,
) -> Result<T, MemoryError> {
    let before: i64 = conn
        .query_row("PRAGMA secure_delete", [], |r| r.get(0))
        .map_err(backend)?;
    conn.pragma_update(None, "secure_delete", true)
        .map_err(backend)?;
    let done = (|| {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend)?;
        let out = work(&tx)?;
        tx.commit().map_err(backend)?;
        Ok(out)
    })();
    let _ = conn.pragma_update(None, "secure_delete", before);
    done
}

/// Copy what the write-ahead log holds into the file and empty the log,
/// so text a delete overwrote is not left in an earlier frame of it. Best
/// effort: a reader in the middle of a read keeps the log until it ends,
/// and the next checkpoint empties it.
fn flush_log(conn: &Connection) {
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
}

fn add_revision(
    tx: &rusqlite::Transaction<'_>,
    n: i64,
    revision: u32,
    write: &Write,
    salt: &[u8],
) -> Result<String, MemoryError> {
    let hash = salted_hash(salt, &write.text);
    let at = i64::try_from(write.at).unwrap_or(i64::MAX);
    tx.prepare_cached(
        "INSERT INTO memory_revisions (memory, revision, text, salt, hash, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .and_then(|mut s| s.execute(params![n, revision, write.text, salt, hash, at]))
    .map_err(backend)?;
    Ok(hash)
}

/// Create a memory, or a new revision of one: of `write.replaces`, or of
/// the memory in the same place whose text matches.
pub(crate) fn save(
    conn: &mut Connection,
    fresh: &dyn Fresh,
    write: Write,
) -> Result<Saved, MemoryError> {
    check_text(&write.text)?;
    let scope = valid(&write.place)?;
    let place = &write.place;
    let same = normalized(&write.text);
    let salt = fresh.salt()?;
    let saved = deleting(conn, |tx| {
        let target: Option<(i64, u32)> = match &write.replaces {
            Some(id) => {
                let found = tx
                    .query_row(
                        "SELECT n, scope, owner, container, current FROM memories WHERE id = ?1",
                        [id.as_str()],
                        |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, u32>(4)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(backend)?;
                let (n, s, owner, container, current) = found.ok_or_else(|| not_found(id))?;
                if s != scope || owner != place.owner || container != place.container {
                    return Err(MemoryError::new(
                        errors::OTHER_PLACE,
                        "A revision stays where its memory is.",
                    ));
                }
                Some((n, current))
            }
            None => tx
                .query_row(
                    "SELECT n, current FROM memories
                     WHERE scope = ?1 AND owner = ?2 AND container IS ?3 AND normalized = ?4
                     ORDER BY n LIMIT 1",
                    params![scope, place.owner, place.container, same],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(backend)?,
        };
        if let Some((n, current)) = target {
            let revision = current + 1;
            add_revision(tx, n, revision, &write, &salt)?;
            tx.execute(
                "UPDATE memories SET current = ?2, normalized = ?3 WHERE n = ?1",
                params![n, revision, same],
            )
            .map_err(backend)?;
            // Only the latest revisions are kept; an older one goes with
            // its salt.
            let oldest_kept = revision.saturating_sub(REVISIONS_KEPT as u32 - 1);
            tx.execute(
                "DELETE FROM memory_revisions WHERE memory = ?1 AND revision < ?2",
                params![n, oldest_kept],
            )
            .map_err(backend)?;
            return Ok((MemoryOp::Revised, n, revision));
        }
        let held: i64 = tx
            .query_row(
                "SELECT count(*) FROM memories WHERE scope = ?1 AND owner = ?2",
                params![scope, place.owner],
                |r| r.get(0),
            )
            .map_err(backend)?;
        if held >= MAX_PER_SCOPE as i64 {
            return Err(MemoryError::new(
                errors::SCOPE_FULL,
                format!("This scope already holds {MAX_PER_SCOPE} memories."),
            ));
        }
        let id = fresh.id()?;
        tx.execute(
            "INSERT INTO memories (id, scope, owner, container, current, normalized)
             VALUES (?1, ?2, ?3, ?4, 1, ?5)",
            params![id.as_str(), scope, place.owner, place.container, same],
        )
        .map_err(backend)?;
        let n = tx.last_insert_rowid();
        add_revision(tx, n, 1, &write, &salt)?;
        Ok((MemoryOp::Created, n, 1))
    })?;
    let (op, n, revision) = saved;
    if op == MemoryOp::Revised && revision > REVISIONS_KEPT as u32 {
        flush_log(conn);
    }
    let memory = revision_of(conn, n, revision)
        .map_err(backend)?
        .ok_or_else(|| MemoryError::new(errors::BACKEND, "The memory written is not there."))?;
    Ok(Saved { op, memory })
}

fn revision_of(conn: &Connection, n: i64, revision: u32) -> rusqlite::Result<Option<Memory>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM memories m JOIN memory_revisions r ON r.memory = m.n
         WHERE m.n = ?1 AND r.revision = ?2"
    );
    Ok(collect(conn, &sql, params![n, revision])?
        .pop()
        .map(|r| r.memory))
}

/// The kept revision a reference names, with its salt, whatever its hash.
pub(crate) fn kept(
    conn: &Connection,
    reference: &MemoryRef,
) -> rusqlite::Result<Option<(Memory, Vec<u8>)>> {
    let sql = format!(
        "SELECT {COLUMNS}, r.salt FROM memories m JOIN memory_revisions r ON r.memory = m.n
         WHERE m.id = ?1 AND r.revision = ?2"
    );
    let mut statement = conn.prepare_cached(&sql)?;
    statement
        .query_row(params![reference.id.as_str(), reference.revision], |row| {
            Ok((read(row)?.memory, row.get::<_, Vec<u8>>(9)?))
        })
        .optional()
}

/// The kept revisions of a memory, oldest first.
pub(crate) fn revisions(conn: &Connection, id: &MemoryId) -> rusqlite::Result<Vec<Memory>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM memories m JOIN memory_revisions r ON r.memory = m.n
         WHERE m.id = ?1 ORDER BY r.revision"
    );
    let found = collect(conn, &sql, [id.as_str()])?;
    Ok(found.into_iter().map(|r| r.memory).collect())
}

/// The current revision of every memory within `place`, oldest memory
/// first, from after row `after`, at most `limit`.
pub(crate) fn within(
    conn: &Connection,
    place: &Place,
    after: i64,
    limit: usize,
) -> rusqlite::Result<Vec<Read>> {
    let Some(scope) = scope_name(&place.scope) else {
        return Ok(Vec::new());
    };
    let sql = format!(
        "SELECT {COLUMNS} FROM memories m JOIN memory_revisions r
           ON r.memory = m.n AND r.revision = m.current
         WHERE m.scope = ?1 AND m.owner = ?2 AND (?3 IS NULL OR m.container = ?3) AND m.n > ?4
         ORDER BY m.n LIMIT ?5"
    );
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    collect(
        conn,
        &sql,
        params![scope, place.owner, place.container, after, limit],
    )
}

/// The current revision of every memory, oldest first, from after row
/// `after`, at most `limit`.
pub(crate) fn every(conn: &Connection, after: i64, limit: usize) -> rusqlite::Result<Vec<Read>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM memories m JOIN memory_revisions r
           ON r.memory = m.n AND r.revision = m.current
         WHERE m.n > ?1 ORDER BY m.n LIMIT ?2"
    );
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    collect(conn, &sql, params![after, limit])
}

/// The current revision of every memory within any of `places` (every
/// memory, for `None`) whose text holds every one of `words` (already in
/// lower case): the most recent revision first, of two at once the newer
/// memory, at most `limit`. A scope holds at most a few thousand short
/// texts, so they are read and matched here, exactly as the harness's
/// contract asks: a word matches anywhere in the text, ignoring case.
pub(crate) fn search(
    conn: &Connection,
    words: &[String],
    places: Option<&[Place]>,
    limit: usize,
) -> rusqlite::Result<Vec<Memory>> {
    let candidates = match places {
        None => every(conn, 0, usize::MAX)?,
        Some(places) => {
            let mut seen = std::collections::HashSet::new();
            let mut all: Vec<Read> = Vec::new();
            for place in places {
                let rows = within(conn, place, 0, usize::MAX)?;
                all.extend(rows.into_iter().filter(|r| seen.insert(r.n)));
            }
            all
        }
    };
    let mut found: Vec<Read> = candidates
        .into_iter()
        .filter(|r| {
            let text = r.memory.text.to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        })
        .collect();
    found.sort_by(|a, b| b.memory.at.cmp(&a.memory.at).then(b.n.cmp(&a.n)));
    found.truncate(limit);
    Ok(found.into_iter().map(|r| r.memory).collect())
}

/// Delete the memories `ids` names, each with every revision and salt, in
/// one transaction. Returns the revision that was current for each one
/// deleted, with its place; an id that names no memory is passed over.
pub(crate) fn delete(
    conn: &mut Connection,
    ids: &[MemoryId],
) -> Result<Vec<(MemoryRef, Place)>, MemoryError> {
    let gone = deleting(conn, |tx| {
        let mut gone = Vec::new();
        for id in ids {
            let sql = format!(
                "SELECT {COLUMNS} FROM memories m JOIN memory_revisions r
                   ON r.memory = m.n AND r.revision = m.current
                 WHERE m.id = ?1"
            );
            let Some(found) = collect(tx, &sql, [id.as_str()]).map_err(backend)?.pop() else {
                continue;
            };
            tx.execute("DELETE FROM memories WHERE n = ?1", [found.n])
                .map_err(backend)?;
            gone.push((found.memory.reference, found.memory.place));
        }
        Ok(gone)
    })?;
    if !gone.is_empty() {
        flush_log(conn);
    }
    Ok(gone)
}
