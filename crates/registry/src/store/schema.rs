// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Every table in `registry.db`, and how a connection to it is set up.
//!
//! The schema is a list of steps, applied in order. `PRAGMA user_version`
//! records how many have run, so a later build adds a step and never edits
//! an earlier one. Each step names the Capsule format it belongs to
//! (`capsule_core::format::CAPSULE_FORMAT`): a step that changes a table's
//! shape comes with a format bump, a step that only adds a table does not.
//!
//! A database from a build before this list has `user_version` 0 and some
//! or all of step 1's tables; step 1 only makes what is missing, so it
//! adopts that database as it is.

use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};

/// How long any connection waits for another's lock before `SQLITE_BUSY`.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// One schema step.
pub struct Step {
    /// The Capsule format this step belongs to.
    pub format: u32,
    pub sql: &'static str,
}

/// The steps, oldest first. Append only.
pub const STEPS: &[Step] = &[
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS services (
            name TEXT PRIMARY KEY,
            port INTEGER,
            socket TEXT,
            state TEXT NOT NULL DEFAULT 'stopped',
            restart_count INTEGER NOT NULL DEFAULT 0,
            last_healthy_unix INTEGER
        );
        CREATE TABLE IF NOT EXISTS grants (
            app TEXT PRIMARY KEY,
            manifest TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS tokens (
            digest TEXT PRIMARY KEY,
            app TEXT NOT NULL REFERENCES grants(app)
        );
        CREATE TABLE IF NOT EXISTS session_events (
            session TEXT NOT NULL,
            seq INTEGER NOT NULL,
            schema INTEGER NOT NULL,
            payload TEXT NOT NULL,
            PRIMARY KEY (session, seq)
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS sessions (
            id TEXT PRIMARY KEY,
            app TEXT NOT NULL,
            meta TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS sessions_by_app ON sessions (app);
        CREATE TABLE IF NOT EXISTS blobs (
            handle TEXT PRIMARY KEY,
            owner TEXT,
            content_type TEXT NOT NULL,
            size INTEGER NOT NULL,
            written INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS id_resources (
            id BLOB PRIMARY KEY,
            kind TEXT NOT NULL,
            app TEXT NOT NULL,
            name TEXT NOT NULL,
            parent BLOB,
            collection BLOB NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS id_resources_by_name
            ON id_resources (kind, app, name);",
    },
    // What the person lets each app's sessions reach: linked folders, kit
    // switches and the signed grants that stand for them. `bookmark` is
    // reserved: a build distributed through an app store keeps a stored
    // bookmark per folder there. A build from before this step made the
    // same tables itself, so the step only makes what is missing.
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS id_folders (
            n INTEGER PRIMARY KEY AUTOINCREMENT,
            app TEXT NOT NULL,
            name TEXT NOT NULL,
            path TEXT NOT NULL,
            access TEXT NOT NULL,
            resource BLOB NOT NULL,
            bookmark BLOB
        );
        CREATE TABLE IF NOT EXISTS id_kit_switches (
            app TEXT NOT NULL,
            kit TEXT NOT NULL,
            state TEXT NOT NULL,
            PRIMARY KEY (app, kit)
        );
        CREATE TABLE IF NOT EXISTS id_kit_grants (
            n INTEGER PRIMARY KEY AUTOINCREMENT,
            app TEXT NOT NULL,
            effect TEXT NOT NULL,
            kind TEXT NOT NULL,
            scope TEXT NOT NULL,
            label TEXT NOT NULL,
            ask_first INTEGER NOT NULL,
            remembered INTEGER NOT NULL,
            resource BLOB NOT NULL,
            signed BLOB NOT NULL
        );",
    },
    // Which sessions an app's blob is attached to, so a purge knows which
    // blobs no other session still uses. `made` marks a blob the host
    // stored itself for the session: the only kind a purge deletes.
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS session_blobs (
            session TEXT NOT NULL,
            handle TEXT NOT NULL,
            made INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (session, handle)
        );
        CREATE INDEX IF NOT EXISTS session_blobs_by_handle ON session_blobs (handle);",
    },
    // The sends whose message the host has not yet taken, for each link of
    // `session_blobs` one of them made. A refused send removes the link
    // only when no other such send holds it; a taken one clears them all.
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS session_blob_sends (
            n INTEGER PRIMARY KEY AUTOINCREMENT,
            session TEXT NOT NULL,
            handle TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS session_blob_sends_by_link
            ON session_blob_sends (session, handle);",
    },
    // The one-use approvals already used, by approval id, kept until they
    // expire so a used approval is never accepted again.
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS id_approvals_used (
            id BLOB PRIMARY KEY,
            expires INTEGER NOT NULL
        ) WITHOUT ROWID;",
    },
    // The device network, at this engine: which of the person's other
    // devices may do what here (one row per device key fingerprint; roles
    // and the apps whose sessions it may see, one name per line), and this
    // engine's own network settings by name.
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS device_access (
            device TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            roles TEXT NOT NULL,
            apps TEXT NOT NULL,
            added INTEGER NOT NULL,
            last_seen INTEGER,
            suspended INTEGER NOT NULL DEFAULT 0
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS device_settings (
            name TEXT PRIMARY KEY,
            value TEXT NOT NULL
        ) WITHOUT ROWID;",
    },
    // Memory: one row per memory, and its kept revisions, each with its
    // own salt. `n` orders memories by when they were made. Deleting a
    // memory deletes its revisions (and their salts) with it.
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS memories (
            n INTEGER PRIMARY KEY AUTOINCREMENT,
            id TEXT NOT NULL UNIQUE,
            scope TEXT NOT NULL,
            owner TEXT NOT NULL,
            container TEXT,
            current INTEGER NOT NULL,
            normalized TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS memories_by_scope ON memories (scope, owner, container);
        CREATE TABLE IF NOT EXISTS memory_revisions (
            memory INTEGER NOT NULL REFERENCES memories (n) ON DELETE CASCADE,
            revision INTEGER NOT NULL,
            text TEXT NOT NULL,
            salt BLOB NOT NULL,
            hash TEXT NOT NULL,
            at INTEGER NOT NULL,
            PRIMARY KEY (memory, revision)
        );",
    },
    // Local automations: each automation's description (`spec`, JSON),
    // whether it is on, and how far its schedule has been looked at; and
    // the ledger of its runs and skipped fires. `fire` names the fire a
    // run is for (`at:<unix>`, or `manual:<n>` for one the person asked
    // for), so a fire is never started twice.
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS automations (
            id TEXT PRIMARY KEY,
            app TEXT NOT NULL,
            spec TEXT NOT NULL,
            enabled INTEGER NOT NULL,
            paused_until INTEGER,
            checked_until INTEGER NOT NULL,
            created INTEGER NOT NULL,
            updated INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS automations_by_app ON automations (app);
        CREATE TABLE IF NOT EXISTS automation_runs (
            n INTEGER PRIMARY KEY AUTOINCREMENT,
            automation TEXT NOT NULL REFERENCES automations(id) ON DELETE CASCADE,
            fire TEXT NOT NULL,
            cause TEXT NOT NULL,
            scheduled_for INTEGER NOT NULL,
            missed INTEGER NOT NULL DEFAULT 1,
            status TEXT NOT NULL,
            reason TEXT,
            session TEXT,
            started INTEGER,
            ended INTEGER,
            result TEXT,
            input_tokens INTEGER,
            output_tokens INTEGER,
            UNIQUE (automation, fire)
        );
        CREATE INDEX IF NOT EXISTS automation_runs_by_status ON automation_runs (status);",
    },
    // What the window and each app keep under a key of their own: one JSON
    // value per key. `app` is empty for the window's own.
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS settings (
            app TEXT NOT NULL,
            key TEXT NOT NULL,
            value TEXT NOT NULL,
            PRIMARY KEY (app, key)
        ) WITHOUT ROWID;",
    },
    // Each version of each preset an app stored, as the app wrote it, so a
    // chat made from one still loads after the engine restarts.
    Step {
        format: 1,
        sql: "CREATE TABLE IF NOT EXISTS session_presets (
            owner TEXT NOT NULL,
            id TEXT NOT NULL,
            version INTEGER NOT NULL,
            text TEXT NOT NULL,
            PRIMARY KEY (owner, id, version)
        ) WITHOUT ROWID;",
    },
];

/// The `user_version` of a database with every step applied.
pub const SCHEMA_VERSION: u32 = STEPS.len() as u32;

/// An error that is ours, not SQLite's, in SQLite's error type, so callers
/// keep one error type.
pub(crate) fn failure(message: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
        Some(message.into()),
    )
}

fn busy(error: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    matches!(
        error.sqlite_error_code(),
        Some(DatabaseBusy | DatabaseLocked)
    )
}

/// Set up the one connection that writes. Returns the journal mode in use.
///
/// - `busy_timeout`: a lock held elsewhere is waited for, not failed on.
/// - `journal_mode=WAL` (files only): readers never wait for the writer.
///   The mode is kept in the file, so it is asked for at every open and is
///   a no-op after the first. If another process holds the file in the
///   older mode past the busy timeout, this run stays in that mode, which
///   is slower and just as safe.
/// - `synchronous=FULL`: a commit is on disk before the call returns, so
///   a power cut loses nothing that was acknowledged.
/// - `foreign_keys=ON`: a token always belongs to a recorded approval.
pub(crate) fn configure_writer(conn: &Connection, on_disk: bool) -> rusqlite::Result<String> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    if on_disk {
        match conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0)) {
            Ok(_) => {}
            Err(e) if busy(&e) => {}
            Err(e) => return Err(e),
        }
    }
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.set_prepared_statement_cache_capacity(64);
    conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))
}

/// Set up a connection that only reads.
pub(crate) fn configure_reader(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "query_only", "ON")?;
    conn.set_prepared_statement_cache_capacity(64);
    Ok(())
}

/// Bring the schema up to this build's, one step at a time, in one
/// transaction that holds the write lock from its start, so two openers
/// cannot both run a step. A database from a later build is refused and
/// left as it is.
pub(crate) fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: u32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > SCHEMA_VERSION {
        return Err(failure(format!(
            "the registry was written by a later build (schema {found}, this build reads up to \
             {SCHEMA_VERSION}); it was left as it is"
        )));
    }
    if found == SCHEMA_VERSION {
        return Ok(());
    }
    for step in &STEPS[found as usize..] {
        tx.execute_batch(step.sql)?;
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()
}
