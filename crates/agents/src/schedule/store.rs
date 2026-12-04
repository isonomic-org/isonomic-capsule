// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Schedules and their runs on SQLite, beside the session log. Each row
//! keeps the whole record as JSON, with the columns the scheduler looks
//! up by beside it.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use harness_core::{AppId, Millis};
use rusqlite::{params, Connection, OptionalExtension};

use super::{Outcome, Run, Schedule, ScheduleError, State, MAX_ACTIVE_PER_APP};

pub struct ScheduleStore {
    conn: Mutex<Connection>,
}

fn store(e: impl std::fmt::Display) -> ScheduleError {
    ScheduleError::Store(e.to_string())
}

fn state(s: State) -> &'static str {
    match s {
        State::Active => "active",
        State::Done => "done",
        State::Cancelled => "cancelled",
    }
}

fn outcome(o: Outcome) -> &'static str {
    match o {
        Outcome::Started => "started",
        Outcome::Sent => "sent",
        Outcome::Failed => "failed",
    }
}

fn decode<T: serde::de::DeserializeOwned>(
    body: rusqlite::Result<String>,
) -> Result<T, ScheduleError> {
    serde_json::from_str(&body.map_err(store)?).map_err(store)
}

fn write_schedule(conn: &Connection, s: &Schedule) -> Result<(), ScheduleError> {
    let body = serde_json::to_string(s).map_err(store)?;
    conn.execute(
        "UPDATE schedules SET state = ?2, next_at = ?3, body = ?4 WHERE id = ?1",
        params![s.id, state(s.state), s.next_at, body],
    )
    .map_err(store)?;
    Ok(())
}

fn write_run(conn: &Connection, r: &Run) -> Result<(), ScheduleError> {
    let body = serde_json::to_string(r).map_err(store)?;
    conn.execute(
        "INSERT INTO schedule_runs (schedule, n, outcome, body) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(schedule, n) DO UPDATE SET outcome = excluded.outcome, body = excluded.body",
        params![r.schedule, r.n, outcome(r.outcome), body],
    )
    .map_err(store)?;
    Ok(())
}

impl ScheduleStore {
    /// The store in the database at `path` (the session log's database).
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        Self::init(Connection::open(path)?)
    }

    /// An in-memory store (tests).
    pub fn in_memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> rusqlite::Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schedules (
                seq INTEGER PRIMARY KEY,
                id TEXT NOT NULL UNIQUE,
                app TEXT NOT NULL,
                state TEXT NOT NULL,
                next_at INTEGER,
                body TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS schedules_due ON schedules (state, next_at);
            CREATE TABLE IF NOT EXISTS schedule_runs (
                schedule TEXT NOT NULL,
                n INTEGER NOT NULL,
                outcome TEXT NOT NULL,
                body TEXT NOT NULL,
                PRIMARY KEY (schedule, n)
            ) WITHOUT ROWID;",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Keep a new schedule, its `id` assigned here; refused when its owner
    /// already holds [`MAX_ACTIVE_PER_APP`] active ones.
    pub fn insert(&self, mut s: Schedule) -> Result<Schedule, ScheduleError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(store)?;
        let active: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM schedules WHERE app = ?1 AND state = 'active'",
                params![s.owner.as_str()],
                |row| row.get(0),
            )
            .map_err(store)?;
        if active as usize >= MAX_ACTIVE_PER_APP {
            return Err(ScheduleError::TooMany);
        }
        let seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM schedules",
                [],
                |row| row.get(0),
            )
            .map_err(store)?;
        s.id = format!("sch-{seq}");
        let body = serde_json::to_string(&s).map_err(store)?;
        tx.execute(
            "INSERT INTO schedules (seq, id, app, state, next_at, body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![seq, s.id, s.owner.as_str(), state(s.state), s.next_at, body],
        )
        .map_err(store)?;
        tx.commit().map_err(store)?;
        Ok(s)
    }

    pub fn get(&self, id: &str) -> Result<Option<Schedule>, ScheduleError> {
        let conn = self.lock();
        let body = conn
            .query_row(
                "SELECT body FROM schedules WHERE id = ?1",
                params![id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(store)?;
        body.map(|b| decode(Ok(b))).transpose()
    }

    /// Every schedule of `owner` (all of them for `None`), oldest first.
    pub fn list(&self, owner: Option<&AppId>) -> Result<Vec<Schedule>, ScheduleError> {
        let conn = self.lock();
        let mut statement = conn
            .prepare("SELECT body FROM schedules WHERE ?1 IS NULL OR app = ?1 ORDER BY seq")
            .map_err(store)?;
        let rows = statement
            .query_map(params![owner.map(AppId::as_str)], |row| row.get(0))
            .map_err(store)?;
        rows.map(decode).collect()
    }

    pub fn put(&self, s: &Schedule) -> Result<(), ScheduleError> {
        write_schedule(&self.lock(), s)
    }

    /// The active schedules due at `now`, the earliest first.
    pub fn due(&self, now: Millis) -> Result<Vec<Schedule>, ScheduleError> {
        let conn = self.lock();
        let mut statement = conn
            .prepare(
                "SELECT body FROM schedules WHERE state = 'active' AND next_at <= ?1
                 ORDER BY next_at, seq",
            )
            .map_err(store)?;
        let rows = statement
            .query_map(params![now], |row| row.get(0))
            .map_err(store)?;
        rows.map(decode).collect()
    }

    /// When the next active schedule is due.
    pub fn next_due(&self) -> Result<Option<Millis>, ScheduleError> {
        self.lock()
            .query_row(
                "SELECT MIN(next_at) FROM schedules WHERE state = 'active'",
                [],
                |row| row.get(0),
            )
            .map_err(store)
    }

    /// Claim a run: the schedule moved on and the run begun, in one
    /// transaction, so a run is never claimed twice. The schedule moves on
    /// only if it is still active and still due at `due_at`, as
    /// [`ScheduleStore::due`] read it; otherwise (it was cancelled or moved
    /// on meanwhile) nothing is written and the claim is `false`.
    pub fn claim(&self, s: &Schedule, due_at: Millis, run: &Run) -> Result<bool, ScheduleError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(store)?;
        let body = serde_json::to_string(s).map_err(store)?;
        let moved = tx
            .execute(
                "UPDATE schedules SET state = ?2, next_at = ?3, body = ?4
                 WHERE id = ?1 AND state = 'active' AND next_at = ?5",
                params![s.id, state(s.state), s.next_at, body, due_at],
            )
            .map_err(store)?;
        if moved == 0 {
            return Ok(false);
        }
        write_run(&tx, run)?;
        tx.commit().map_err(store)?;
        Ok(true)
    }

    pub fn put_run(&self, run: &Run) -> Result<(), ScheduleError> {
        write_run(&self.lock(), run)
    }

    /// How many runs `schedule` has had.
    pub fn run_count(&self, schedule: &str) -> Result<u32, ScheduleError> {
        self.lock()
            .query_row(
                "SELECT COUNT(*) FROM schedule_runs WHERE schedule = ?1",
                params![schedule],
                |row| row.get(0),
            )
            .map_err(store)
    }

    /// The runs of `schedule`, the first first.
    pub fn runs(&self, schedule: &str) -> Result<Vec<Run>, ScheduleError> {
        let conn = self.lock();
        let mut statement = conn
            .prepare("SELECT body FROM schedule_runs WHERE schedule = ?1 ORDER BY n")
            .map_err(store)?;
        let rows = statement
            .query_map(params![schedule], |row| row.get(0))
            .map_err(store)?;
        rows.map(decode).collect()
    }

    /// Runs claimed but never finished: an engine stopped during them.
    pub fn unfinished(&self) -> Result<Vec<Run>, ScheduleError> {
        let conn = self.lock();
        let mut statement = conn
            .prepare("SELECT body FROM schedule_runs WHERE outcome = 'started'")
            .map_err(store)?;
        let rows = statement.query_map([], |row| row.get(0)).map_err(store)?;
        rows.map(decode).collect()
    }
}
