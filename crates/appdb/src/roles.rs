// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Each app's role, schemas and read access, set up from its manifest.
//!
//! An app's role logs in (over the user-only socket, as every role does)
//! but is no superuser and cannot create roles or databases. It owns the
//! schemas its manifest declares. For each schema listed under
//! `capabilities.sql.schemas` it gets usage and select, on the tables there
//! now and on those the schema's owner creates later; a schema the manifest
//! no longer lists is taken back. Only an app's schema can be listed: the
//! system's own (`pg_*`, `information_schema`, `public`) and any schema no
//! app's role owns are refused, and read access to them is taken back.
//! Nobody but owners reaches the `public` schema.
//!
//! The window's statements never run as the engine's own role: in a schema
//! an app owns they run as that app's role, so whatever the app left there
//! (a view, a function, a trigger) runs with no more than the app's own
//! rights; anywhere else they run as [`SHELL_ROLE`], which owns nothing and
//! is granted nothing.

use isonomic_proto::Manifest;
use sha2::{Digest, Sha256};
use tokio_postgres::Client;

use crate::quote;

/// The database role for an app id. A digest, so any id maps to a short,
/// plain name and two ids never share one.
pub fn role_name(app: &str) -> String {
    let digest = Sha256::digest(app.as_bytes());
    let hex: String = digest[..10].iter().map(|b| format!("{b:02x}")).collect();
    format!("app_{hex}")
}

/// The role the window's statements run as outside any app's schemas: it
/// logs in but owns nothing, is granted nothing, and is no superuser.
pub const SHELL_ROLE: &str = "shell";

/// A literal string for the database: single quotes, doubled inside.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Whether `schema` is one of the database's own, never an app's.
fn is_system_schema(schema: &str) -> bool {
    schema.starts_with("pg_") || schema == "information_schema" || schema == "public"
}

/// How far an app's setup got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Setup {
    /// Everything its manifest asks for is in place.
    Complete,
    /// A schema it may read does not exist yet; set up again next time.
    Waiting,
}

/// The attributes of every role the engine creates for others: it logs in,
/// and nothing more.
const PLAIN: &str = "LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS";

/// The database-wide rules, once: only owners reach `public`, and the
/// window's own role exists with nothing but the right to connect. A role
/// by that name made earlier is set back to those attributes.
pub(crate) async fn lock_down(admin: &Client, database: &str) -> Result<(), tokio_postgres::Error> {
    let shell = quote(SHELL_ROLE);
    let exists = admin
        .query_opt("SELECT 1 FROM pg_roles WHERE rolname = $1", &[&SHELL_ROLE])
        .await?
        .is_some();
    let make = if exists { "ALTER" } else { "CREATE" };
    admin
        .batch_execute(&format!(
            "REVOKE ALL ON SCHEMA public FROM PUBLIC;
             REVOKE ALL ON DATABASE {db} FROM PUBLIC;
             {make} ROLE {shell} {PLAIN};
             GRANT CONNECT ON DATABASE {db} TO {shell};",
            db = quote(database)
        ))
        .await
}

/// The app role that owns `schema`, if an app's role does: one the engine
/// made for an app, never a superuser.
pub(crate) async fn app_owner(admin: &Client, schema: &str) -> Result<Option<String>, String> {
    let row = admin
        .query_opt(
            "SELECT r.rolname::text FROM pg_namespace n JOIN pg_roles r ON r.oid = n.nspowner
             WHERE n.nspname = $1 AND NOT r.rolsuper",
            &[&schema],
        )
        .await
        .map_err(|e| crate::pg::message(&e))?;
    Ok(row
        .map(|row| row.get::<_, String>(0))
        .filter(|role| is_app_role(role)))
}

/// Whether `role` has the shape of an app's role (`role_name`).
fn is_app_role(role: &str) -> bool {
    role.strip_prefix("app_")
        .is_some_and(|hex| hex.len() == 20 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Set up `manifest`'s role, schemas and read access, as the engine's own
/// role. Idempotent. A schema another app already owns is refused.
pub(crate) async fn provision(
    admin: &Client,
    database: &str,
    manifest: &Manifest,
) -> Result<Setup, String> {
    let role = role_name(&manifest.id);
    let db_error = |e: tokio_postgres::Error| crate::pg::message(&e);
    let exists = admin
        .query_opt("SELECT 1 FROM pg_roles WHERE rolname = $1", &[&role])
        .await
        .map_err(db_error)?
        .is_some();
    // A role made earlier is set back to those attributes, as the window's
    // is (`lock_down`): one a removal stopped part way logs in again.
    let make = if exists { "ALTER" } else { "CREATE" };
    admin
        .batch_execute(&format!("{make} ROLE {r} {PLAIN}", r = quote(&role)))
        .await
        .map_err(db_error)?;
    admin
        .batch_execute(&format!(
            "GRANT CONNECT ON DATABASE {db} TO {r}",
            db = quote(database),
            r = quote(&role)
        ))
        .await
        .map_err(db_error)?;

    for schema in &manifest.schemas {
        if is_system_schema(&schema.name) {
            return Err(format!(
                "schema {} is the database's own, not an app's",
                literal(&schema.name)
            ));
        }
        let owner: Option<String> = admin
            .query_opt(
                "SELECT pg_get_userbyid(nspowner)::text FROM pg_namespace WHERE nspname = $1",
                &[&schema.name],
            )
            .await
            .map_err(db_error)?
            .map(|row| row.get(0));
        match owner {
            None => admin
                .batch_execute(&format!(
                    "CREATE SCHEMA {s} AUTHORIZATION {r}",
                    s = quote(&schema.name),
                    r = quote(&role)
                ))
                .await
                .map_err(db_error)?,
            Some(owner) if owner == role => {}
            Some(_) => {
                return Err(format!(
                    "schema {} belongs to another app",
                    literal(&schema.name)
                ))
            }
        }
    }

    // Functions an app makes run for nobody else unless it says so: no
    // `EXECUTE` through `PUBLIC`, for the functions there now and those it
    // makes later, so no reader can run one with the owner's rights. One it
    // does grant, if it runs with its owner's rights, makes every write by
    // the grantee one that may have changed anything (`attempt::TOUCHED`):
    // what it writes is the owner's, and is not counted as the grantee's.
    let mut closed = format!(
        "ALTER DEFAULT PRIVILEGES FOR ROLE {r} REVOKE EXECUTE ON ROUTINES FROM PUBLIC;",
        r = quote(&role)
    );
    for schema in &manifest.schemas {
        closed.push_str(&format!(
            "REVOKE EXECUTE ON ALL ROUTINES IN SCHEMA {s} FROM PUBLIC;",
            s = quote(&schema.name)
        ));
    }
    admin.batch_execute(&closed).await.map_err(db_error)?;

    let listed: Vec<&String> = manifest
        .capabilities
        .sql
        .iter()
        .flat_map(|sql| &sql.schemas)
        .collect();

    // Which listed schemas may be read: an app's, as far as they exist.
    let mut setup = Setup::Complete;
    let mut readable: Vec<(&String, String)> = Vec::new();
    let mut refused: Option<&String> = None;
    for schema in listed {
        if is_system_schema(schema) {
            refused = refused.or(Some(schema));
            continue;
        }
        let owner: Option<String> = admin
            .query_opt(
                "SELECT pg_get_userbyid(nspowner)::text FROM pg_namespace WHERE nspname = $1",
                &[schema],
            )
            .await
            .map_err(db_error)?
            .map(|row| row.get(0));
        match owner {
            None => setup = Setup::Waiting,
            Some(owner) if is_app_role(&owner) => readable.push((schema, owner)),
            Some(_) => refused = refused.or(Some(schema)),
        }
    }

    // Read access it may not have is taken back: every schema this role
    // was granted usage on but does not own, that is not readable now.
    let granted = admin
        .query(
            "SELECT n.nspname::text, pg_get_userbyid(n.nspowner)::text
             FROM pg_namespace n, aclexplode(n.nspacl) a
             WHERE a.grantee = (SELECT oid FROM pg_roles WHERE rolname = $1)
               AND a.privilege_type = 'USAGE' AND n.nspowner <> a.grantee",
            &[&role],
        )
        .await
        .map_err(db_error)?;
    for row in granted {
        let (schema, owner): (String, String) = (row.get(0), row.get(1));
        if readable.iter().any(|(s, _)| **s == schema) {
            continue;
        }
        admin
            .batch_execute(&format!(
                "ALTER DEFAULT PRIVILEGES FOR ROLE {o} IN SCHEMA {s} REVOKE SELECT ON TABLES FROM {r};
                 REVOKE ALL ON ALL TABLES IN SCHEMA {s} FROM {r};
                 REVOKE USAGE ON SCHEMA {s} FROM {r};",
                s = quote(&schema),
                r = quote(&role),
                o = quote(&owner)
            ))
            .await
            .map_err(db_error)?;
    }
    if let Some(schema) = refused {
        return Err(format!(
            "schema {} is not an app's, so it cannot be listed for reading",
            literal(schema)
        ));
    }

    for (schema, owner) in readable {
        admin
            .batch_execute(&format!(
                "GRANT USAGE ON SCHEMA {s} TO {r};
                 GRANT SELECT ON ALL TABLES IN SCHEMA {s} TO {r};
                 ALTER DEFAULT PRIVILEGES FOR ROLE {o} IN SCHEMA {s} GRANT SELECT ON TABLES TO {r};",
                s = quote(schema),
                r = quote(&role),
                o = quote(&owner)
            ))
            .await
            .map_err(db_error)?;
    }
    Ok(setup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_names_are_short_plain_and_distinct() {
        let a = role_name("com.isonomic.chat");
        assert!(a.starts_with("app_") && a.len() == 24);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        assert_ne!(role_name("com.isonomic.a-b"), role_name("com.isonomic.a.b"));
        assert_eq!(a, role_name("com.isonomic.chat"));
        assert!(is_app_role(&a));
    }

    #[test]
    fn only_an_app_roles_shape_counts_as_an_app_role() {
        for not in [
            SHELL_ROLE,
            "isonomic",
            "app_",
            "app_zz",
            "app_0123456789abcdef012x",
        ] {
            assert!(!is_app_role(not), "{not}");
        }
    }

    #[test]
    fn the_databases_own_schemas_are_never_an_apps() {
        for system in ["pg_catalog", "pg_toast", "information_schema", "public"] {
            assert!(is_system_schema(system), "{system}");
        }
        for app in ["notes", "chat", "pgx", "publications"] {
            assert!(!is_system_schema(app), "{app}");
        }
    }

    #[test]
    fn quoting_doubles_what_would_end_the_quote() {
        assert_eq!(quote("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(literal("it's"), "'it''s'");
    }
}
