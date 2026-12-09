// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `sql` interface (SDK request R5) above the apps' database: which
//! schema a call runs in, live queries, and the frame limit.
//!
//! `proto::auth::authorize_schema` picks the schema and refuses what the
//! manifest does not allow; the database's roles enforce it again. A live
//! query is run again after every committed transaction that wrote, through
//! any method or engine path that shares the database, whoever wrote and
//! wherever (`appdb::Written::concerns`). Running only the queries that may
//! see a write is built but off (`appdb::SCOPED_RERUNS`) until an app that
//! reads another's schema through a right granted at run time is followed
//! too. Its subscriber is sent the whole new result only when it changed.
//!
//! Every run of a live query uses its app's approval as it stands then,
//! not the one the query was opened under. When a new approval no longer
//! lets the app read the query's schema, the live query ends.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use appdb::{sql_error, Database, Runner, Written};
use isonomic_proto::auth::authorize_schema;
use isonomic_proto::{
    Call, ErrorCode, Event, Manifest, Reply, Rows, ServerMessage, SqlValue, WireError,
    MAX_FRAME_BYTES,
};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

/// Room left in a frame for everything around the rows.
const FRAME_MARGIN: usize = 4096;

pub struct Sql {
    db: Arc<dyn Database>,
    /// Each app's approval as it stands now, for its live queries.
    approvals: Mutex<HashMap<String, watch::Sender<Arc<Manifest>>>>,
}

/// What a sql call leads to.
pub enum Answer {
    Reply(Reply),
    /// `sql.subscribe`: the first result, and the query to keep running.
    Live(Rows, Box<LiveQuery>),
}

fn runner(manifest: Option<&Manifest>) -> Runner<'_> {
    manifest.map_or(Runner::Shell, Runner::App)
}

/// A result must fit in one frame; apps page larger ones with `limit`.
fn fits(rows: Rows) -> Result<Rows, WireError> {
    let size = serde_json::to_vec(&rows).map_or(usize::MAX, |b| b.len());
    if size > MAX_FRAME_BYTES - FRAME_MARGIN {
        return Err(sql_error(format!(
            "the result is {size} bytes, more than one message holds; page it with limit"
        )));
    }
    Ok(rows)
}

impl Sql {
    pub fn new(db: Arc<dyn Database>) -> Self {
        Self {
            db,
            approvals: Mutex::default(),
        }
    }

    fn lock_approvals(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, watch::Sender<Arc<Manifest>>>> {
        self.approvals.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The app's current approval, followed from now on. `seen` is the
    /// approval a call was resolved under; if it is no longer the current
    /// one, the receiver starts out marked as changed.
    fn follow(&self, seen: &Manifest) -> watch::Receiver<Arc<Manifest>> {
        let mut approvals = self.lock_approvals();
        let sender = approvals
            .entry(seen.id.clone())
            .or_insert_with(|| watch::channel(Arc::new(seen.clone())).0);
        let mut receiver = sender.subscribe();
        if **receiver.borrow() != *seen {
            receiver.mark_changed();
        }
        receiver
    }

    /// An app was granted: its live queries follow the new approval, and
    /// its database access is set up again, now, in the background (the
    /// reply does not wait; a statement would do it anyway).
    pub fn granted(&self, manifest: &Manifest) {
        self.db.forget(&manifest.id);
        {
            let approval = Arc::new(manifest.clone());
            let mut approvals = self.lock_approvals();
            match approvals.get(&manifest.id) {
                Some(sender) => {
                    sender.send_replace(approval);
                }
                None => {
                    approvals.insert(manifest.id.clone(), watch::channel(approval).0);
                }
            }
        }
        if manifest.capabilities.sql.is_none() && manifest.schemas.is_empty() {
            return;
        }
        let db = Arc::clone(&self.db);
        let manifest = manifest.clone();
        tokio::spawn(async move {
            let _ = db.prepare(&manifest).await;
        });
    }

    /// Answer one sql call for `manifest` (`None` is the shell). The caller
    /// has already run `proto::auth::authorize`.
    pub async fn answer(
        &self,
        manifest: Option<&Manifest>,
        call: Call,
    ) -> Result<Answer, WireError> {
        let who = runner(manifest);
        match call {
            Call::SqlQuery {
                sql,
                params,
                schema,
            } => {
                let schema = authorize_schema(manifest, schema.as_deref(), false)?;
                let rows = self.db.query(who, &schema, &sql, &params).await?;
                Ok(Answer::Reply(Reply::Rows(fits(rows)?)))
            }
            Call::SqlExecute {
                sql,
                params,
                schema,
            } => {
                let schema = authorize_schema(manifest, schema.as_deref(), true)?;
                let rows_affected = self.db.execute(who, &schema, &sql, &params).await?;
                Ok(Answer::Reply(Reply::Executed { rows_affected }))
            }
            Call::SqlBatch { statements, schema } => {
                let schema = authorize_schema(manifest, schema.as_deref(), true)?;
                let rows_affected = self.db.batch(who, &schema, &statements).await?;
                Ok(Answer::Reply(Reply::ExecutedBatch { rows_affected }))
            }
            Call::SqlSubscribe {
                sql,
                params,
                schema,
            } => {
                let schema = authorize_schema(manifest, schema.as_deref(), false)?;
                // Listen before the first run, so no write falls between.
                let written = self.db.written();
                let rows = fits(self.db.read(who, &schema, &sql, &params).await?)?;
                let live = LiveQuery {
                    db: Arc::clone(&self.db),
                    approval: manifest.map(|m| self.follow(m)),
                    schema,
                    sql,
                    params,
                    last: rows.clone(),
                    written,
                };
                Ok(Answer::Live(rows, Box::new(live)))
            }
            other => Err(WireError::new(
                ErrorCode::UnknownMethod,
                format!("{} is not a sql method", other.method()),
            )),
        }
    }
}

/// A live query between its first result and its forwarding task.
pub struct LiveQuery {
    db: Arc<dyn Database>,
    /// The app's approval as it stands now; `None` for the shell.
    approval: Option<watch::Receiver<Arc<Manifest>>>,
    schema: String,
    sql: String,
    params: Vec<SqlValue>,
    last: Rows,
    written: broadcast::Receiver<Written>,
}

/// Why a live query runs again.
enum Wake {
    Run,
    End,
}

/// The next reason to run: a write the query may see, or a new approval
/// for the app. Whether a write concerns the query is judged by the app's
/// approval as it stands then.
async fn wake(
    written: &mut broadcast::Receiver<Written>,
    approval: &mut Option<watch::Receiver<Arc<Manifest>>>,
) -> Wake {
    let current = approval.clone();
    let write = async {
        loop {
            match written.recv().await {
                Ok(write) => {
                    let reader = current.as_ref().map(|a| Arc::clone(&a.borrow()));
                    if write.concerns(reader.as_deref()) {
                        return Wake::Run;
                    }
                }
                // Behind is fine: one run catches up with every write.
                Err(broadcast::error::RecvError::Lagged(_)) => return Wake::Run,
                Err(broadcast::error::RecvError::Closed) => return Wake::End,
            }
        }
    };
    let Some(approval) = approval else {
        return write.await;
    };
    tokio::select! {
        biased;
        changed = approval.changed() => match changed {
            Ok(()) => Wake::Run,
            Err(_) => Wake::End,
        },
        wake = write => wake,
    }
}

impl LiveQuery {
    /// Run the query again after each write, or when the app's approval
    /// changes, and send `rows_changed` on `subscription` when the result
    /// differs, until either side goes away or the app may no longer read
    /// the schema.
    pub fn start(self, subscription: u64, outbox: crate::Outbox) -> JoinHandle<()> {
        let LiveQuery {
            db,
            mut approval,
            schema,
            sql,
            params,
            mut last,
            mut written,
        } = self;
        tokio::spawn(async move {
            loop {
                if let Wake::End = wake(&mut written, &mut approval).await {
                    return;
                }
                // The run below sees every write committed so far, so the
                // writes already waiting need no run of their own.
                while matches!(
                    written.try_recv(),
                    Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_))
                ) {}
                let current = approval
                    .as_mut()
                    .map(|a| Arc::clone(&a.borrow_and_update()));
                // The app's approval as it stands now must still let it
                // read this schema; if not, the live query ends.
                if authorize_schema(current.as_deref(), Some(&schema), false).is_err() {
                    return;
                }
                let who = runner(current.as_deref());
                // A failed run (the database restarting, say) sends nothing;
                // the next write tries again.
                let Ok(rows) = db.read(who, &schema, &sql, &params).await else {
                    continue;
                };
                let Ok(rows) = fits(rows) else { continue };
                if rows == last {
                    continue;
                }
                last = rows.clone();
                let message = ServerMessage::Event {
                    subscription,
                    event: Event::RowsChanged(rows),
                };
                if outbox.send(message).await.is_err() {
                    return;
                }
            }
        })
    }
}

#[cfg(test)]
#[path = "sql_tests.rs"]
mod tests;
