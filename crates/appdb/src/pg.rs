// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The apps' database on the Capsule's own server, over its Unix socket.
//!
//! One database holds every app's schemas. Each statement runs in a
//! transaction, on a connection logged in as the caller's role, with the
//! search path set to the chosen schema for that transaction only.
//! Placeholders use the extended protocol, so one call is one statement.
//!
//! Connections are pooled by role (`pool`) and keep the statements
//! prepared on them (`statements`).
//!
//! The engine's own role sets things up and runs nothing an app or the
//! window wrote. Its connections search `pg_catalog` alone, so no object an
//! app names can stand in for a system one there.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex as SyncMutex;

use isonomic_proto::sql::{Column, Statement};
use isonomic_proto::{ErrorCode, Manifest, Rows, SqlValue, WireError};
use tokio::sync::{broadcast, Mutex, OnceCell};
use tokio_postgres::error::SqlState;
use tokio_postgres::types::ToSql;
use tokio_postgres::{Client, Config, SimpleQueryMessage, Transaction};

use crate::link::{self, Canceller};
use crate::pool::{Lease, Pools};
use crate::roles::{self, role_name, Setup};
use crate::statements::{Conn, Refused};
use crate::values::{Cell, Param};
use crate::{control, quote, sql_error, BoxFuture, Database, Runner};

/// Every role but the engine's own: a statement is stopped after a minute,
/// and so is a transaction left open and idle for as long. A call given up
/// part way has its statement stopped at once (`Conn::busy`).
const APP_LIMITS: &str = "-c statement_timeout=60s -c idle_in_transaction_session_timeout=60s";

/// The database that holds every app's schemas.
pub const APPS_DATABASE: &str = "apps";

pub struct PgDatabase {
    socket_dir: PathBuf,
    port: u16,
    /// The engine's own role: the cluster's bootstrap superuser. Only for
    /// setup; no statement from an app or the window runs as it.
    admin: String,
    /// A database that always exists, to create the apps' one from.
    bootstrap: String,
    created: OnceCell<()>,
    /// Each role's connections (`pool`): one app's slow statement holds
    /// up no other app.
    pools: Pools<Conn>,
    /// One app is set up at a time, whichever connection does it.
    provisioning: Mutex<()>,
    /// Apps whose setup is complete for their current manifest.
    /// Each app set up, with the approval it was set up under: another
    /// approval sets it up again.
    ready: SyncMutex<HashMap<String, String>>,
    written: broadcast::Sender<()>,
}

/// The database's own message for an error, else the driver's.
pub(crate) fn message(error: &tokio_postgres::Error) -> String {
    if let Some(db) = error.as_db_error() {
        return db.message().to_string();
    }
    match std::error::Error::source(error) {
        Some(source) => format!("{error}: {source}"),
        None => error.to_string(),
    }
}

/// What an app is told when one of its limits (`APP_LIMITS`) stopped it.
/// The limits are 60 s unless the call set its own: an app may lower (or
/// raise) `statement_timeout` within a call, so the words name the default
/// and still say plainly that the time ran out.
pub const STATEMENT_STOPPED: &str =
    "The statement ran past its time limit (60 s unless the call set its own) and was stopped.";
pub const IDLE_ENDED: &str = "The transaction was left idle past its time limit (60 s unless the \
     call set its own) and was ended; run the call again.";

fn failure(error: tokio_postgres::Error) -> WireError {
    // A limit that stopped the call says so plainly. A statement the
    // engine cancels itself is one whose call was given up: nobody is
    // there to be told, and its refusal ("user request") is not this one.
    if let Some(db) = error.as_db_error() {
        let code = db.code();
        if *code == SqlState::QUERY_CANCELED && db.message().contains("statement timeout") {
            return sql_error(STATEMENT_STOPPED);
        }
        // On a real server the session ended by this limit is closed as
        // the error is sent, so the app may instead see a closed
        // connection ("the database is not available") below.
        if *code == SqlState::IDLE_IN_TRANSACTION_SESSION_TIMEOUT {
            return sql_error(IDLE_ENDED);
        }
    }
    if error.as_db_error().is_none() && error.is_closed() {
        return WireError::new(ErrorCode::Internal, "the database is not available");
    }
    sql_error(message(&error))
}

fn unavailable(error: impl std::fmt::Display) -> WireError {
    WireError::new(
        ErrorCode::Internal,
        format!("the database is not available: {error}"),
    )
}

/// One call, as the three methods put it.
enum Call<'a> {
    /// A read; the flag runs it where nothing can be changed.
    Query(&'a str, &'a [SqlValue], bool),
    Execute(&'a str, &'a [SqlValue]),
    Batch(&'a [Statement]),
}

enum Answer {
    Rows(Rows),
    Count(u64),
    Counts(Vec<u64>),
}

impl PgDatabase {
    /// The server listening in `socket_dir` (socket `.s.PGSQL.<port>`),
    /// reached as `admin`, the cluster's superuser, from `bootstrap`.
    pub fn new(socket_dir: PathBuf, port: u16, admin: &str, bootstrap: &str) -> Self {
        Self {
            socket_dir,
            port,
            admin: admin.to_string(),
            bootstrap: bootstrap.to_string(),
            created: OnceCell::new(),
            pools: Pools::new(),
            provisioning: Mutex::new(()),
            ready: SyncMutex::new(HashMap::new()),
            written: broadcast::channel(64).0,
        }
    }

    /// A connection as `role` to `database`; `held` is dropped once the
    /// server has closed it. Every role but the engine's own has its
    /// statements and its idle transactions cut short ([`APP_LIMITS`]).
    async fn connect(
        &self,
        role: &str,
        database: &str,
        held: impl Send + 'static,
    ) -> Result<(Client, Canceller), WireError> {
        let mut config = Config::new();
        config
            .user(role)
            .dbname(database)
            .application_name("isonomic-capsule");
        match role == self.admin {
            true => config.options("-c search_path=pg_catalog"),
            false => config.options(APP_LIMITS),
        };
        let socket = link::socket(&self.socket_dir, self.port);
        link::open(&socket, &config, held)
            .await
            .map_err(unavailable)
    }

    /// The apps' database exists and only owners reach `public`.
    async fn ensure_created(&self) -> Result<(), WireError> {
        self.created
            .get_or_try_init(|| async {
                let (boot, _) = self.connect(&self.admin, &self.bootstrap, ()).await?;
                let found = boot
                    .query_opt(
                        "SELECT 1 FROM pg_database WHERE datname = $1",
                        &[&APPS_DATABASE],
                    )
                    .await
                    .map_err(failure)?;
                if found.is_none() {
                    let create = format!("CREATE DATABASE {}", quote(APPS_DATABASE));
                    boot.batch_execute(&create).await.map_err(failure)?;
                }
                let admin = self.lease(&self.admin).await?;
                roles::lock_down(&admin.client, APPS_DATABASE)
                    .await
                    .map_err(failure)
            })
            .await
            .map(|_| ())
    }

    /// A connection logged in as `role`, for one call: one of the role's
    /// own that is free and still open, else a new one. Waiting for it
    /// holds nothing another role needs. The engine's own role and the
    /// window's may take the places kept from the apps.
    async fn lease(&self, role: &str) -> Result<Lease<Conn>, WireError> {
        let open = |slot| async move {
            let (client, canceller) = self.connect(role, APPS_DATABASE, slot).await?;
            Ok(Conn::new(client, canceller))
        };
        let engine = role == self.admin || role == roles::SHELL_ROLE;
        self.pools.lease(role, engine, open).await
    }

    /// The role a runner's statements in `schema` run as, set up first if
    /// need be. The window's run as the app's role that owns `schema`, else
    /// as the role that owns nothing (`roles::SHELL_ROLE`).
    async fn role_for(&self, runner: Runner<'_>, schema: &str) -> Result<String, WireError> {
        self.ensure_created().await?;
        let Runner::App(manifest) = runner else {
            let admin = self.lease(&self.admin).await?;
            let owner = roles::app_owner(&admin.client, schema).await;
            return Ok(owner
                .map_err(sql_error)?
                .unwrap_or_else(|| roles::SHELL_ROLE.to_string()));
        };
        let approval = approval_of(manifest);
        let current = |ready: &HashMap<String, String>| ready.get(&manifest.id) == Some(&approval);
        if !current(&self.lock_ready()) {
            let _one = self.provisioning.lock().await;
            // Another call may have set the app up meanwhile.
            if !current(&self.lock_ready()) {
                let admin = self.lease(&self.admin).await?;
                match roles::provision(&admin.client, APPS_DATABASE, manifest).await {
                    Ok(Setup::Complete) => {
                        self.lock_ready().insert(manifest.id.clone(), approval);
                    }
                    Ok(Setup::Waiting) => {}
                    Err(message) => return Err(sql_error(message)),
                }
            }
        }
        Ok(role_name(&manifest.id))
    }

    /// Run one call in its own transaction, as the runner's role, and tick
    /// `written` if it wrote. When a statement kept on the connection is
    /// refused as one gone stale, the call is tried once more with nothing
    /// kept: the first try was rolled back whole.
    async fn run(
        &self,
        runner: Runner<'_>,
        schema: &str,
        call: Call<'_>,
    ) -> Result<Answer, WireError> {
        let role = self.role_for(runner, schema).await?;
        let mut conn = self.lease(&role).await?;
        // Left set if this call is given up part way (`Conn::busy`).
        conn.busy = true;
        let mut done = attempt(&mut conn, schema, &call).await;
        if let Err(Refused::Kept(_)) = &done {
            conn.kept.forget();
            done = attempt(&mut conn, schema, &call).await;
        }
        conn.busy = false;
        match done {
            Ok((answer, wrote)) => {
                if wrote {
                    let _ = self.written.send(());
                }
                Ok(answer)
            }
            Err(Refused::Database(error) | Refused::Kept(error)) => Err(failure(error)),
            Err(Refused::Call(error)) => Err(error),
        }
    }

    fn lock_ready(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.ready.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Asks whether the transaction has written: the database assigns a
/// transaction id only on a write.
const WROTE: &str = "SELECT txid_current_if_assigned() IS NOT NULL";

/// Whether the transaction has written anything. Asked as a plain query:
/// nothing is prepared for it, so nothing an app's statement does to the
/// connection's prepared statements can make the question fail.
async fn wrote(tx: &Transaction<'_>) -> Result<bool, tokio_postgres::Error> {
    let answer = tx.simple_query(WROTE).await?;
    Ok(answer.iter().any(|message| match message {
        SimpleQueryMessage::Row(row) => row.get(0) == Some("t"),
        _ => false,
    }))
}

fn refs(params: &[SqlValue]) -> Vec<Param<'_>> {
    params.iter().map(Param).collect()
}

fn dyn_refs<'a>(params: &'a [Param<'a>]) -> Vec<&'a (dyn ToSql + Sync)> {
    params.iter().map(|p| p as &(dyn ToSql + Sync)).collect()
}

fn rows_of(
    statement: &tokio_postgres::Statement,
    rows: &[tokio_postgres::Row],
) -> Result<Rows, Refused> {
    let columns = statement
        .columns()
        .iter()
        .map(|c| Column {
            name: c.name().to_string(),
            kind: c.type_().name().to_string(),
        })
        .collect::<Vec<_>>();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut values = Vec::with_capacity(columns.len());
        for i in 0..columns.len() {
            let Cell(value) = row
                .try_get(i)
                .map_err(|e| Refused::Call(sql_error(message(&e))))?;
            values.push(value);
        }
        out.push(values);
    }
    Ok(Rows { columns, rows: out })
}

/// Whether a read in `schema` must change nothing: an app's read in a
/// schema it does not own, one it only lists for reading.
fn only_reads(runner: Runner<'_>, schema: &str) -> bool {
    match runner {
        Runner::App(manifest) => !manifest.schemas.iter().any(|s| s.name == schema),
        Runner::Shell => false,
    }
}

/// The approval an app is set up under, as one comparable string.
fn approval_of(manifest: &Manifest) -> String {
    format!("{manifest:?}")
}

/// Text holding a NUL character is refused before it reaches the
/// database: statement text and text values alike.
fn refuse_nul(call: &Call<'_>) -> Result<(), Refused> {
    let nul = |sql: &str, params: &[SqlValue]| {
        sql.contains('\0')
            || params
                .iter()
                .any(|p| matches!(p, SqlValue::Text(t) if t.contains('\0')))
    };
    let found = match *call {
        Call::Query(sql, params, _) | Call::Execute(sql, params) => nul(sql, params),
        Call::Batch(statements) => statements.iter().any(|s| nul(&s.sql, &s.params)),
    };
    match found {
        true => Err(Refused::Call(sql_error(
            "text may not hold a NUL character",
        ))),
        false => Ok(()),
    }
}

/// A statement that would begin, end or change the call's transaction is
/// refused (`control`): every call is one transaction already.
fn refuse_control(call: &Call<'_>) -> Result<(), Refused> {
    let found = match *call {
        Call::Query(sql, _, _) | Call::Execute(sql, _) => control::controls_transaction(sql),
        Call::Batch(statements) => statements
            .iter()
            .any(|s| control::controls_transaction(&s.sql)),
    };
    match found {
        true => Err(Refused::Call(sql_error(
            "a statement may not begin, end or change the transaction: \
             each call runs in a transaction of its own, all or nothing",
        ))),
        false => Ok(()),
    }
}

/// One try at a call: a transaction with the search path set to `schema`
/// for it alone, the statements, and whether they wrote. Leaving early
/// drops the transaction, which rolls it back.
///
/// The question whether a single statement wrote is sent along with the
/// statement, not after its answer: any statement may write, whichever
/// method ran it, so the question is always asked, but it costs no round
/// trip of its own.
async fn attempt(
    conn: &mut Conn,
    schema: &str,
    call: &Call<'_>,
) -> Result<(Answer, bool), Refused> {
    refuse_nul(call)?;
    refuse_control(call)?;
    let Conn { client, kept, .. } = conn;
    let read_only = matches!(call, Call::Query(_, _, true));
    let tx = client
        .build_transaction()
        .read_only(read_only)
        .start()
        .await?;
    // Whatever an earlier call on this connection set for the session goes
    // first: its settings, what it listened for and the locks it holds.
    let path = format!(
        "RESET ALL; UNLISTEN *; SELECT pg_advisory_unlock_all(); SET LOCAL search_path TO {}",
        quote(schema)
    );
    tx.batch_execute(&path).await?;
    let (answer, wrote) = match *call {
        Call::Query(sql, params, _) => {
            let prepared = kept.statement(&tx, schema, sql, params).await?;
            let values = refs(params);
            let values = dyn_refs(&values);
            let (rows, wrote) = tokio::join!(tx.query(&prepared.statement, &values), wrote(&tx));
            let rows = rows.map_err(|e| prepared.refused(e))?;
            (Answer::Rows(rows_of(&prepared.statement, &rows)?), wrote?)
        }
        Call::Execute(sql, params) => {
            let prepared = kept.statement(&tx, schema, sql, params).await?;
            let values = refs(params);
            let values = dyn_refs(&values);
            let (n, wrote) = tokio::join!(tx.execute(&prepared.statement, &values), wrote(&tx));
            (Answer::Count(n.map_err(|e| prepared.refused(e))?), wrote?)
        }
        Call::Batch(statements) => {
            let mut counts = Vec::with_capacity(statements.len());
            for one in statements {
                let prepared = kept.statement(&tx, schema, &one.sql, &one.params).await?;
                let values = refs(&one.params);
                let n = tx.execute(&prepared.statement, &dyn_refs(&values)).await;
                counts.push(n.map_err(|e| prepared.refused(e))?);
            }
            (Answer::Counts(counts), wrote(&tx).await?)
        }
    };
    tx.commit().await?;
    Ok((answer, wrote))
}

impl Database for PgDatabase {
    fn query<'a>(
        &'a self,
        runner: Runner<'a>,
        schema: &'a str,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> BoxFuture<'a, Result<Rows, WireError>> {
        Box::pin(async move {
            match self
                .run(
                    runner,
                    schema,
                    Call::Query(sql, params, only_reads(runner, schema)),
                )
                .await?
            {
                Answer::Rows(rows) => Ok(rows),
                _ => Err(unavailable("a query answered without rows")),
            }
        })
    }

    fn read<'a>(
        &'a self,
        runner: Runner<'a>,
        schema: &'a str,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> BoxFuture<'a, Result<Rows, WireError>> {
        Box::pin(async move {
            match self
                .run(runner, schema, Call::Query(sql, params, true))
                .await?
            {
                Answer::Rows(rows) => Ok(rows),
                _ => Err(unavailable("a query answered without rows")),
            }
        })
    }

    fn execute<'a>(
        &'a self,
        runner: Runner<'a>,
        schema: &'a str,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> BoxFuture<'a, Result<u64, WireError>> {
        Box::pin(async move {
            match self.run(runner, schema, Call::Execute(sql, params)).await? {
                Answer::Count(n) => Ok(n),
                _ => Err(unavailable("a write answered without a count")),
            }
        })
    }

    fn batch<'a>(
        &'a self,
        runner: Runner<'a>,
        schema: &'a str,
        statements: &'a [Statement],
    ) -> BoxFuture<'a, Result<Vec<u64>, WireError>> {
        Box::pin(async move {
            match self.run(runner, schema, Call::Batch(statements)).await? {
                Answer::Counts(counts) => Ok(counts),
                _ => Err(unavailable("a batch answered without its counts")),
            }
        })
    }

    fn forget(&self, app: &str) {
        self.lock_ready().remove(app);
    }

    fn written(&self) -> broadcast::Receiver<()> {
        self.written.subscribe()
    }

    fn prepare<'a>(&'a self, manifest: &'a Manifest) -> BoxFuture<'a, Result<(), WireError>> {
        Box::pin(async move { self.role_for(Runner::App(manifest), "").await.map(|_| ()) })
    }
}
