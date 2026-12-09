// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Taking an app's data out of one database: its schemas with everything
//! in them, whatever else its role owns or was granted there, and the role.
//!
//! Every step can run again: run after a crash part way, it finds what is
//! left and finishes; run once more, it finds the role gone and does
//! nothing. The drops themselves are one transaction, all or none.

use tokio_postgres::Client;

use crate::quote;

/// The statement that says whether a role exists, as setup asks it.
const EXISTS: &str = "SELECT 1 FROM pg_roles WHERE rolname = $1";

/// The schemas a role owns in the database it is asked in.
pub(crate) const OWNED: &str = "SELECT n.nspname::text FROM pg_namespace n
     WHERE n.nspowner = (SELECT oid FROM pg_roles WHERE rolname = $1)";

/// Ends every session logged in as a role, so none holds a lock the drops
/// would wait on.
const END_SESSIONS: &str =
    "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1";

/// What a removal found and dropped.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Removed {
    /// The schemas it dropped.
    pub schemas: Vec<String>,
    /// Whether the role was still there; `false` when an earlier run
    /// finished the job.
    pub role: bool,
}

/// Remove `role` and everything it has in `database`, as the engine's own
/// role there. The role logs in no more, its open sessions end, then in
/// one transaction: each schema it owns is dropped with all it holds, which
/// takes every other app's read access to them along; `DROP OWNED` takes
/// the rest it owns and every right it was granted, its default rights for
/// tables to come included; and the role is dropped.
pub(crate) async fn remove(admin: &Client, role: &str) -> Result<Removed, String> {
    let db_error = |e: tokio_postgres::Error| crate::pg::message(&e);
    let exists = admin
        .query_opt(EXISTS, &[&role])
        .await
        .map_err(db_error)?
        .is_some();
    if !exists {
        return Ok(Removed::default());
    }
    let r = quote(role);
    admin
        .batch_execute(&format!("ALTER ROLE {r} NOLOGIN"))
        .await
        .map_err(db_error)?;
    admin
        .query(END_SESSIONS, &[&role])
        .await
        .map_err(db_error)?;
    let schemas: Vec<String> = admin
        .query(OWNED, &[&role])
        .await
        .map_err(db_error)?
        .iter()
        .map(|row| row.get(0))
        .collect();
    let mut drops = String::new();
    for schema in &schemas {
        drops.push_str(&format!("DROP SCHEMA IF EXISTS {} CASCADE;", quote(schema)));
    }
    drops.push_str(&format!(
        "DROP OWNED BY {r} CASCADE; DROP ROLE IF EXISTS {r};"
    ));
    admin.batch_execute(&drops).await.map_err(db_error)?;
    Ok(Removed {
        schemas,
        role: true,
    })
}
