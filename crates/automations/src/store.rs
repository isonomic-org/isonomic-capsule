// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The automations' tables in `registry.db`: each automation, and the
//! ledger of its runs. Every function here runs on the registry's writer
//! or a reader, inside one call, so a change and what it implies (a run
//! queued and the schedule moved on) commit together.

use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};

use crate::plan::{Cause, Missed};
use crate::spec::Spec;

/// The runs kept per automation; older ones that have ended are deleted.
pub const KEEP_RUNS: i64 = 200;

/// The longest result kept from a run, in bytes.
pub const MAX_RESULT: usize = 16 * 1024;

/// An automation as it is stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Automation {
    pub id: String,
    /// The app it belongs to; its runs are that app's sessions.
    pub app: String,
    pub spec: Spec,
    pub enabled: bool,
    /// Fires before this time (Unix seconds) are passed over silently.
    pub paused_until: Option<i64>,
    /// How far its schedule has been looked at.
    pub checked_until: i64,
    pub created: i64,
    pub updated: i64,
}

/// Where a run stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Waiting for a free slot.
    Queued,
    Running,
    /// Its turn ended as it should.
    Succeeded,
    Failed,
    /// It asked for an approval or put a question, which nobody was there
    /// to answer; its turn was stopped and its session kept.
    Blocked,
    /// It ran out of time; its turn was stopped.
    TimedOut,
    /// The person, or the engine's shutdown, stopped it.
    Cancelled,
    /// The engine stopped while it was queued or running.
    Interrupted,
    /// Never started: see its reason (`missed` or `overlap`).
    Skipped,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Succeeded => "succeeded",
            Status::Failed => "failed",
            Status::Blocked => "blocked",
            Status::TimedOut => "timed_out",
            Status::Cancelled => "cancelled",
            Status::Interrupted => "interrupted",
            Status::Skipped => "skipped",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [
            Status::Queued,
            Status::Running,
            Status::Succeeded,
            Status::Failed,
            Status::Blocked,
            Status::TimedOut,
            Status::Cancelled,
            Status::Interrupted,
            Status::Skipped,
        ]
        .into_iter()
        .find(|s| s.as_str() == text)
    }

    /// Whether the run is over.
    pub fn ended(self) -> bool {
        !matches!(self, Status::Queued | Status::Running)
    }
}

/// The reason a skipped fire gives.
pub const SKIP_MISSED: &str = "missed";
pub const SKIP_OVERLAP: &str = "overlap";

/// One row of the ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub n: i64,
    pub automation: String,
    pub cause: Cause,
    /// The fire it is for (for a manual run, when it was asked for).
    pub scheduled_for: i64,
    /// How many fires a skipped row stands for (1 otherwise).
    pub missed: u64,
    pub status: Status,
    pub reason: Option<String>,
    /// The session it ran in.
    pub session: Option<String>,
    pub started: Option<i64>,
    pub ended: Option<i64>,
    /// The agent's last reply.
    pub result: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// A run as it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub status: Status,
    pub reason: Option<String>,
    pub result: Option<String>,
    pub usage: Option<(u64, u64)>,
}

fn bad_row(what: &str) -> rusqlite::Error {
    rusqlite::Error::InvalidColumnType(0, what.into(), rusqlite::types::Type::Text)
}

fn automation(row: &Row<'_>) -> rusqlite::Result<Automation> {
    let spec: String = row.get(2)?;
    Ok(Automation {
        id: row.get(0)?,
        app: row.get(1)?,
        spec: serde_json::from_str(&spec).map_err(|_| bad_row("spec"))?,
        enabled: row.get(3)?,
        paused_until: row.get(4)?,
        checked_until: row.get(5)?,
        created: row.get(6)?,
        updated: row.get(7)?,
    })
}

const AUTOMATION: &str =
    "SELECT id, app, spec, enabled, paused_until, checked_until, created, updated FROM automations";

fn run(row: &Row<'_>) -> rusqlite::Result<Run> {
    let cause: String = row.get(2)?;
    let status: String = row.get(5)?;
    Ok(Run {
        n: row.get(0)?,
        automation: row.get(1)?,
        cause: Cause::parse(&cause).ok_or_else(|| bad_row("cause"))?,
        scheduled_for: row.get(3)?,
        missed: row.get::<_, i64>(4)?.max(0) as u64,
        status: Status::parse(&status).ok_or_else(|| bad_row("status"))?,
        reason: row.get(6)?,
        session: row.get(7)?,
        started: row.get(8)?,
        ended: row.get(9)?,
        result: row.get(10)?,
        input_tokens: row.get::<_, Option<i64>>(11)?.map(|n| n.max(0) as u64),
        output_tokens: row.get::<_, Option<i64>>(12)?.map(|n| n.max(0) as u64),
    })
}

const RUN: &str = "SELECT n, automation, cause, scheduled_for, missed, status, reason, session, \
                   started, ended, result, input_tokens, output_tokens FROM automation_runs";

fn spec_text(spec: &Spec) -> rusqlite::Result<String> {
    serde_json::to_string(spec).map_err(|_| bad_row("spec"))
}

/// Add an automation, on and looked at up to `now`; its new id.
pub fn insert(conn: &Connection, app: &str, spec: &Spec, now: i64) -> rusqlite::Result<String> {
    conn.query_row(
        "INSERT INTO automations (id, app, spec, enabled, checked_until, created, updated)
         VALUES ('aut_' || lower(hex(randomblob(12))), ?1, ?2, 1, ?3, ?3, ?3)
         RETURNING id",
        params![app, spec_text(spec)?, now],
        |r| r.get(0),
    )
}

/// One of `app`'s automations.
pub fn get(conn: &Connection, app: &str, id: &str) -> rusqlite::Result<Option<Automation>> {
    let sql = format!("{AUTOMATION} WHERE id = ?1 AND app = ?2");
    conn.query_row(&sql, params![id, app], automation)
        .optional()
}

/// `app`'s automations, or every app's, oldest first.
pub fn list(conn: &Connection, app: Option<&str>) -> rusqlite::Result<Vec<Automation>> {
    let sql = format!("{AUTOMATION} WHERE ?1 IS NULL OR app = ?1 ORDER BY created, id");
    let mut statement = conn.prepare_cached(&sql)?;
    let rows = statement.query_map(params![app], automation)?;
    rows.collect()
}

/// Replace an automation's description. Its schedule starts again from
/// `now`, so a changed schedule has no backlog.
pub fn update(
    conn: &Connection,
    app: &str,
    id: &str,
    spec: &Spec,
    now: i64,
) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "UPDATE automations SET spec = ?3, checked_until = max(checked_until, ?4), updated = ?4
         WHERE id = ?1 AND app = ?2",
        params![id, app, spec_text(spec)?, now],
    )?;
    Ok(n == 1)
}

/// Turn an automation on or off. One turned on starts from `now`: the
/// fires it was off for are not caught up.
pub fn set_enabled(
    conn: &Connection,
    app: &str,
    id: &str,
    enabled: bool,
    now: i64,
) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "UPDATE automations SET enabled = ?3, updated = ?4,
             checked_until = CASE WHEN ?3 AND NOT enabled THEN max(checked_until, ?4)
                                  ELSE checked_until END
         WHERE id = ?1 AND app = ?2",
        params![id, app, enabled, now],
    )?;
    Ok(n == 1)
}

/// Pause an automation until `until`, or end its pause (`None`); the
/// fires a pause ended early passed over are not caught up.
pub fn set_paused(
    conn: &Connection,
    app: &str,
    id: &str,
    until: Option<i64>,
    now: i64,
) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "UPDATE automations SET paused_until = ?3, updated = ?4,
             checked_until = CASE WHEN ?3 IS NULL AND paused_until IS NOT NULL
                                  THEN max(checked_until, min(paused_until, ?4))
                                  ELSE checked_until END
         WHERE id = ?1 AND app = ?2",
        params![id, app, until, now],
    )?;
    Ok(n == 1)
}

/// Remove an automation and its ledger. Its sessions stay its app's.
pub fn remove(conn: &Connection, app: &str, id: &str) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "DELETE FROM automations WHERE id = ?1 AND app = ?2",
        params![id, app],
    )?;
    Ok(n == 1)
}

/// Whether one of the automation's runs is queued or running.
fn active(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM automation_runs
                        WHERE automation = ?1 AND status IN ('queued', 'running'))",
        params![id],
        |r| r.get(0),
    )
}

/// A ledger row to add.
struct NewRow<'a> {
    fire: &'a str,
    cause: Cause,
    at: i64,
    missed: u64,
    status: Status,
    reason: Option<&'a str>,
}

fn insert_run(conn: &Connection, id: &str, row: NewRow<'_>) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "INSERT INTO automation_runs (automation, fire, cause, scheduled_for, missed, status, reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (automation, fire) DO NOTHING
         RETURNING n",
        params![
            id,
            row.fire,
            row.cause.as_str(),
            row.at,
            row.missed as i64,
            row.status.as_str(),
            row.reason
        ],
        |r| r.get(0),
    )
    .optional()
}

fn prune(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM automation_runs WHERE automation = ?1
             AND status NOT IN ('queued', 'running')
             AND n NOT IN (SELECT n FROM automation_runs WHERE automation = ?1
                           ORDER BY n DESC LIMIT ?2)",
        params![id, KEEP_RUNS],
    )?;
    Ok(())
}

/// What a look at one automation's schedule wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Looked {
    /// The run it queued.
    pub queued: Option<i64>,
    /// The rows it recorded as skipped.
    pub skipped: Vec<i64>,
}

/// Write what a look decided, in one transaction: missed fires as one
/// skipped row, the fire to run as queued (or skipped, if a run of the
/// automation is still going), and the schedule looked at up to
/// `checked_until`. A one-time automation turns itself off. `expected`
/// is the `checked_until` the look started from: if another look has
/// moved it since, nothing is written.
pub fn record_look(
    conn: &mut Connection,
    id: &str,
    expected: i64,
    checked_until: i64,
    missed: Option<Missed>,
    run: Option<(i64, Cause)>,
    once: bool,
) -> rusqlite::Result<Looked> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let moved = tx.execute(
        "UPDATE automations SET checked_until = ?3 WHERE id = ?1 AND checked_until = ?2",
        params![id, expected, checked_until],
    )?;
    let mut looked = Looked::default();
    if moved == 0 {
        return Ok(looked);
    }
    if let Some(m) = missed {
        let fire = format!("at:{}", m.newest);
        let row = NewRow {
            fire: &fire,
            cause: Cause::Schedule,
            at: m.newest,
            missed: m.count,
            status: Status::Skipped,
            reason: Some(SKIP_MISSED),
        };
        let row = insert_run(&tx, id, row)?;
        looked.skipped.extend(row);
    }
    if let Some((at, cause)) = run {
        let fire = format!("at:{at}");
        let busy = active(&tx, id)?;
        let row = NewRow {
            fire: &fire,
            cause,
            at,
            missed: 1,
            status: if busy {
                Status::Skipped
            } else {
                Status::Queued
            },
            reason: busy.then_some(SKIP_OVERLAP),
        };
        let row = insert_run(&tx, id, row)?;
        match busy {
            true => looked.skipped.extend(row),
            false => looked.queued = row,
        }
    }
    if once && (run.is_some() || missed.is_some()) {
        tx.execute(
            "UPDATE automations SET enabled = 0 WHERE id = ?1",
            params![id],
        )?;
    }
    prune(&tx, id)?;
    tx.commit()?;
    Ok(looked)
}

/// Queue a run the person asked for; `None` if one is queued or running.
pub fn insert_manual(conn: &mut Connection, id: &str, now: i64) -> rusqlite::Result<Option<i64>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if active(&tx, id)? {
        return Ok(None);
    }
    let asked: i64 = tx.query_row(
        "SELECT count(*) FROM automation_runs WHERE automation = ?1 AND cause = 'manual'",
        params![id],
        |r| r.get(0),
    )?;
    // Unique among this automation's manual runs, even after pruning.
    let fire = format!("manual:{now}:{asked}");
    let row = NewRow {
        fire: &fire,
        cause: Cause::Manual,
        at: now,
        missed: 1,
        status: Status::Queued,
        reason: None,
    };
    let n = insert_run(&tx, id, row)?;
    prune(&tx, id)?;
    tx.commit()?;
    Ok(n)
}

/// A queued run starts.
pub fn set_running(conn: &Connection, n: i64, now: i64) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "UPDATE automation_runs SET status = 'running', started = ?2
         WHERE n = ?1 AND status = 'queued'",
        params![n, now],
    )?;
    Ok(changed == 1)
}

/// A running run's session.
pub fn set_session(conn: &Connection, n: i64, session: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE automation_runs SET session = ?2 WHERE n = ?1",
        params![n, session],
    )?;
    Ok(())
}

fn cut(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A run ended (or never started, if it was still queued).
pub fn finish(conn: &Connection, n: i64, ended: &Ended, now: i64) -> rusqlite::Result<bool> {
    let result = ended.result.as_deref().map(|r| cut(r, MAX_RESULT));
    let reason = ended.reason.as_deref().map(|r| cut(r, 1024));
    let (input, output) = match ended.usage {
        Some((i, o)) => (Some(i as i64), Some(o as i64)),
        None => (None, None),
    };
    let changed = conn.execute(
        "UPDATE automation_runs SET status = ?2, reason = ?3, result = ?4, ended = ?5,
             input_tokens = ?6, output_tokens = ?7
         WHERE n = ?1 AND status IN ('queued', 'running')",
        params![n, ended.status.as_str(), reason, result, now, input, output],
    )?;
    Ok(changed == 1)
}

/// Mark every run left queued or running by an engine that stopped; how
/// many there were. A run that was cut off is not started again: it may
/// already have acted.
pub fn interrupt_open(conn: &Connection, now: i64) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE automation_runs SET status = 'interrupted', ended = ?1,
             reason = 'the engine stopped during the run'
         WHERE status IN ('queued', 'running')",
        params![now],
    )
}

/// One run of one of `app`'s automations.
pub fn get_run(conn: &Connection, app: &str, n: i64) -> rusqlite::Result<Option<Run>> {
    let sql =
        format!("{RUN} WHERE n = ?1 AND automation IN (SELECT id FROM automations WHERE app = ?2)");
    conn.query_row(&sql, params![n, app], run).optional()
}

/// The newest `limit` rows of an automation's ledger, newest first.
pub fn runs(conn: &Connection, id: &str, limit: u32) -> rusqlite::Result<Vec<Run>> {
    let sql = format!("{RUN} WHERE automation = ?1 ORDER BY n DESC LIMIT ?2");
    let mut statement = conn.prepare_cached(&sql)?;
    let rows = statement.query_map(params![id, limit], run)?;
    rows.collect()
}
