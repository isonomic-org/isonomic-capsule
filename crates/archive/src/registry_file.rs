// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `registry.db` on its way out and in.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use crate::Error;

/// Makes `db` one whole file, with nothing left in its write-ahead log, and
/// gives its schema's number. A damaged one is refused.
pub(crate) fn settle(db: &Path) -> Result<u32, Error> {
    if let Some(why) = registry::check::damage(db) {
        return Err(Error::Damaged(why));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db, flags)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if busy != 0 {
        return Err(Error::Running);
    }
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Copies the registry at `db`, which the engine has open, to `copy` as one
/// whole file as it stands now. What was at `copy` goes first.
pub(crate) fn copy_live(db: &Path, copy: &Path) -> Result<(), Error> {
    use crate::error::At;
    if let Some(folder) = copy.parent() {
        capsule_core::private::create_dir_all(folder).at(folder)?;
    }
    match std::fs::remove_file(copy) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).at(copy),
        _ => {}
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db, flags)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let target = copy.to_str().ok_or_else(|| Error::Io {
        what: copy.display().to_string(),
        error: std::io::Error::other("the path is not text"),
    })?;
    conn.execute("VACUUM INTO ?1", [target])?;
    Ok(())
}

/// Whether the person has used the Capsule whose registry is at `db`.
pub(crate) fn used(db: &Path) -> Result<bool, Error> {
    // Brings an older one up to this build's schema first.
    let store = registry::Store::open(db)?;
    Ok(store.read_blocking(|conn| {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sessions)
                 OR EXISTS (SELECT 1 FROM session_events)
                 OR EXISTS (SELECT 1 FROM memories)
                 OR EXISTS (SELECT 1 FROM automations)
                 OR EXISTS (SELECT 1 FROM blobs)",
            [],
            |row| row.get(0),
        )
    })?)
}

/// Makes the registry at `restored` this computer's: what a computer
/// decides for itself comes from `current`, the registry it had. Running it
/// again gives the same result.
///
/// - Tokens, other devices' access, linked folders, kits' switches and
///   remembered approvals are this computer's own. The saved ones were
///   given by another Isonomic ID, or name folders that are not here.
/// - An app approved on either computer stays approved, with this
///   computer's manifest if it has one. It gets its grants from this
///   computer's ID when it is next opened, and a token only then.
/// - Automations come back turned off: the old computer may still be
///   running them.
pub(crate) fn adapt(restored: &Path, current: &Path) -> Result<(), Error> {
    // Both at this build's schema, so the tables have the same columns.
    drop(registry::Store::open(restored)?);
    drop(registry::Store::open(current)?);
    let mut conn = Connection::open(restored)?;
    let path = current
        .to_str()
        .ok_or_else(|| rusqlite::Error::InvalidPath(current.to_path_buf()))?;
    conn.execute("ATTACH DATABASE ?1 AS here", [path])?;
    let tx = conn.transaction()?;
    tx.execute_batch(
        "DELETE FROM main.tokens;
         INSERT INTO main.grants SELECT * FROM here.grants WHERE true
             ON CONFLICT (app) DO UPDATE SET manifest = excluded.manifest;
         INSERT INTO main.tokens SELECT * FROM here.tokens;

         DELETE FROM main.services;
         INSERT INTO main.services SELECT * FROM here.services;
         DELETE FROM main.device_access;
         INSERT INTO main.device_access SELECT * FROM here.device_access;
         DELETE FROM main.device_settings;
         INSERT INTO main.device_settings SELECT * FROM here.device_settings;

         DELETE FROM main.id_folders;
         INSERT INTO main.id_folders SELECT * FROM here.id_folders;
         DELETE FROM main.id_kit_switches;
         INSERT INTO main.id_kit_switches SELECT * FROM here.id_kit_switches;
         DELETE FROM main.id_kit_grants;
         INSERT INTO main.id_kit_grants SELECT * FROM here.id_kit_grants;
         DELETE FROM main.id_resources
             WHERE kind NOT IN ('space', 'schema', 'events', 'blob', 'session');
         INSERT INTO main.id_resources SELECT * FROM here.id_resources
             WHERE kind NOT IN ('space', 'schema', 'events', 'blob', 'session');
         INSERT OR IGNORE INTO main.id_approvals_used SELECT * FROM here.id_approvals_used;

         INSERT OR IGNORE INTO main.settings SELECT * FROM here.settings;
         UPDATE main.automations SET enabled = 0;",
    )?;
    tx.commit()?;
    conn.execute_batch("DETACH DATABASE here")?;
    drop(conn);
    settle(restored)?;
    Ok(())
}
