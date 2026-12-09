// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The apps' database on the Capsule's own server, over its Unix socket.
//!
//! Each schema lives in the database its [`Placement`] gives; one database
//! holds every app's schemas for now. Each statement runs in a
//! transaction (`attempt`), on a connection logged in as the caller's role
//! to that database, with the search path set to the chosen schema for that
//! transaction only. Placeholders use the extended protocol, so one call is
//! one statement.
//!
//! Connections are pooled by role and database (`pool`) and keep the
//! statements prepared on them (`statements`).
//!
//! The engine's own role sets things up and runs nothing an app or the
//! window wrote. Its connections search `pg_catalog` alone, so no object an
//! app names can stand in for a system one there.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex as SyncMutex;

use isonomic_proto::sql::Statement;
use isonomic_proto::{ErrorCode, Manifest, Rows, SqlValue, WireError};
use tokio::sync::{broadcast, Mutex, OnceCell};
use tokio_postgres::error::SqlState;
use tokio_postgres::{Client, Config};

use crate::attempt::{attempt, Answer, Call, Touched};
use crate::link::{self, Canceller};
use crate::placement::Placement;
use crate::pool::{Lease, Pools};
use crate::remove::{self, Removed};
use crate::roles::{self, role_name, Setup};
use crate::statements::{Conn, Refused};
use crate::{quote, sql_error, BoxFuture, Database, Runner, Written};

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
    /// Each role's connections in each database (`pool`): one app's slow
    /// statement holds up no other app.
    pools: Pools<Conn>,
    /// Where each schema lives and who owns it.
    placement: SyncMutex<Placement>,
    /// One app is set up at a time, whichever connection does it.
    provisioning: Mutex<()>,
    /// Apps whose setup is complete for their current manifest.
    /// Each app set up, with the approval it was set up under: another
    /// approval sets it up again.
    ready: SyncMutex<HashMap<String, String>>,
    written: broadcast::Sender<Written>,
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
            placement: SyncMutex::new(Placement::new()),
            provisioning: Mutex::new(()),
            ready: SyncMutex::new(HashMap::new()),
            written: broadcast::channel(64).0,
        }
    }

    /// The approved apps the engine's records hold, placed before any of
    /// them is set up: each one's schemas in the database they live in.
    pub fn placed<'a>(self, manifests: impl IntoIterator<Item = &'a Manifest>) -> Self {
        *self.lock_placement() = Placement::from_manifests(manifests);
        self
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
                let admin = self.lease(&self.admin, APPS_DATABASE).await?;
                roles::lock_down(&admin.client, APPS_DATABASE)
                    .await
                    .map_err(failure)
            })
            .await
            .map(|_| ())
    }

    /// A connection logged in as `role` to `database`, for one call: one of
    /// the role's own there that is free and still open, else a new one.
    /// Waiting for it holds nothing another role needs. The engine's own
    /// role and the window's may take the places kept from the apps.
    async fn lease(&self, role: &str, database: &str) -> Result<Lease<Conn>, WireError> {
        let open = |slot| async move {
            let (client, canceller) = self.connect(role, database, slot).await?;
            Ok(Conn::new(client, canceller))
        };
        let engine = role == self.admin || role == roles::SHELL_ROLE;
        self.pools.lease(role, database, engine, open).await
    }

    /// The role a runner's statements in `schema` run as, and the database
    /// they run in, the app set up first if need be. The window's run as
    /// the app's role that owns `schema`, else as the role that owns nothing
    /// (`roles::SHELL_ROLE`). The owner comes from the placement once that
    /// app has been set up during this run; before then, and for a schema no
    /// app is placed in, the database is asked.
    async fn role_for(
        &self,
        runner: Runner<'_>,
        schema: &str,
    ) -> Result<(String, String), WireError> {
        self.ensure_created().await?;
        let Runner::App(manifest) = runner else {
            if let Some(place) = self.lock_placement().owner(schema) {
                return Ok((place.role.clone(), place.database.clone()));
            }
            let admin = self.lease(&self.admin, APPS_DATABASE).await?;
            let owner = roles::app_owner(&admin.client, schema).await;
            let role = owner
                .map_err(sql_error)?
                .unwrap_or_else(|| roles::SHELL_ROLE.to_string());
            return Ok((role, APPS_DATABASE.to_string()));
        };
        let database = self.lock_placement().database_for(&manifest.id);
        let approval = approval_of(manifest);
        let current = |ready: &HashMap<String, String>| ready.get(&manifest.id) == Some(&approval);
        if !current(&self.lock_ready()) {
            let _one = self.provisioning.lock().await;
            // Another call may have set the app up meanwhile.
            if !current(&self.lock_ready()) {
                let admin = self.lease(&self.admin, &database).await?;
                match roles::provision(&admin.client, &database, manifest).await {
                    Ok(Setup::Complete) => {
                        self.lock_placement().set_up(manifest);
                        self.lock_ready().insert(manifest.id.clone(), approval);
                    }
                    Ok(Setup::Waiting) => self.lock_placement().set_up(manifest),
                    Err(message) => return Err(sql_error(message)),
                }
            }
        }
        Ok((role_name(&manifest.id), database))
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
        let (role, database) = self.role_for(runner, schema).await?;
        let mut conn = self.lease(&role, &database).await?;
        // Left set if this call is given up part way (`Conn::busy`).
        conn.busy = true;
        let mut done = attempt(&mut conn, schema, &call).await;
        if let Err(Refused::Kept(_)) = &done {
            conn.kept.forget();
            done = attempt(&mut conn, schema, &call).await;
        }
        conn.busy = false;
        match done {
            Ok((answer, touched)) => {
                if let Some(touched) = touched {
                    let _ = self.written.send(self.written_by(&role, touched));
                }
                Ok(answer)
            }
            Err(Refused::Database(error) | Refused::Kept(error)) => Err(failure(error)),
            Err(Refused::Call(error)) => Err(error),
        }
    }

    /// Remove an app's data from the database: its schemas and all they
    /// hold, every right other apps had to read them, whatever else its role
    /// owns or was granted, and the role; then its place and its pooled
    /// connections. Apps that listed its schemas for reading are set up
    /// again at their next statement, and wait for those schemas.
    ///
    /// What other apps made over its objects is never dropped unasked: the
    /// removal is refused, naming each (`remove`). With `force`, other
    /// apps' views and functions over them are dropped along and named in
    /// the answer; a column of another app's table typed with its type, or
    /// anything else that holds another app's data, still refuses.
    ///
    /// Engine-internal, waiting for an uninstall call: nothing on the wire
    /// or outside this crate can reach it yet (the crate's own tests turn
    /// on the `test-removal` feature to). Its
    /// caller stops the app's calls first (its approval taken back), so no
    /// statement sets the app up again meanwhile, and forgets the app's
    /// records only once this has answered. One that fails or is refused
    /// leaves the app able to log in and work, a crash part way included
    /// (its next setup lets it log in again); run again, it starts over
    /// from what is left, and once done it does nothing more.
    #[cfg(not(feature = "test-removal"))]
    #[allow(dead_code)] // Waiting for an uninstall call.
    pub(crate) async fn remove_app(&self, app: &str, force: bool) -> Result<Removed, WireError> {
        self.removal(app, force).await
    }

    /// [`PgDatabase::remove_app`], reachable for the crate's own tests.
    #[cfg(feature = "test-removal")]
    pub async fn remove_app(&self, app: &str, force: bool) -> Result<Removed, WireError> {
        self.removal(app, force).await
    }

    async fn removal(&self, app: &str, force: bool) -> Result<Removed, WireError> {
        self.ensure_created().await?;
        let role = role_name(app);
        let database = self.lock_placement().database_for(app);
        // No setup runs meanwhile, for this app or a reader of its schemas.
        let _one = self.provisioning.lock().await;
        self.lock_ready().remove(app);
        self.pools.close(&role);
        let mut admin = self.lease(&self.admin, &database).await?;
        let removed = remove::remove(&mut admin.client, &role, force)
            .await
            .map_err(|refused| sql_error(refused.to_string()))?;
        drop(admin);
        // Any connection of its that was out meanwhile is not kept either.
        self.pools.close(&role);
        let mut schemas = self.lock_placement().remove(app);
        self.lock_ready().clear();
        schemas.extend(removed.schemas.iter().cloned());
        schemas.sort();
        schemas.dedup();
        let app = app.to_string();
        let schemas = schemas.into();
        // Other apps' views and functions dropped along change what their
        // own live queries may see.
        let written = match removed.dropped.is_empty() {
            true => Written::App { app, schemas },
            false => Written::Any,
        };
        let _ = self.written.send(written);
        Ok(removed)
    }

    /// What a write by `role` may have changed: the schemas placed for its
    /// app, and any other schema it changed rows in through rights another
    /// app granted it; then the schemas of every app that reads any of
    /// those, through views it made over them, and so on. Anything, when it
    /// holds a right whose changes the database does not count, or when it
    /// is the window's own role or one no app is placed with.
    fn written_by(&self, role: &str, touched: Touched) -> Written {
        if touched.any {
            return Written::Any;
        }
        let placement = self.lock_placement();
        let Some(app) = placement.app_of_role(role) else {
            return Written::Any;
        };
        let mut schemas = placement.schemas_of(app);
        schemas.extend(touched.schemas);
        schemas.sort();
        schemas.dedup();
        // A view another app made over them changes too, and one over that.
        let schemas = placement.read_through(schemas);
        Written::App {
            app: app.to_string(),
            schemas: schemas.into(),
        }
    }

    fn lock_placement(&self) -> std::sync::MutexGuard<'_, Placement> {
        self.placement.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn lock_ready(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.ready.lock().unwrap_or_else(|p| p.into_inner())
    }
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

    fn written(&self) -> broadcast::Receiver<Written> {
        self.written.subscribe()
    }

    fn prepare<'a>(&'a self, manifest: &'a Manifest) -> BoxFuture<'a, Result<(), WireError>> {
        Box::pin(async move { self.role_for(Runner::App(manifest), "").await.map(|_| ()) })
    }
}
