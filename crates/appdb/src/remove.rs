// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Taking an app's data out of one database: its schemas with everything
//! in them, whatever else its role owns or was granted there, and the role.
//!
//! The drops themselves are one transaction, all or none. A removal that
//! fails or is refused after the role was kept from logging in lets it
//! log in again, and the app's next setup does so too (`roles::provision`),
//! so an app whose removal stopped part way, a crash included, keeps
//! working until it is removed. Run again, a removal starts over from
//! what is left; once the role is gone it does nothing.
//!
//! Nothing of another app's goes with them unasked: what other apps made
//! that depends on the app's objects (a view over its table, a function
//! taking its type, a column of its type) is found first, in the same
//! transaction, and the removal is refused, naming each. Forced, it drops
//! the views and functions among them along, and says which; a column, or
//! anything else that holds another app's data or shape, still refuses.

use tokio_postgres::Client;

use std::fmt::Write as _;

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

/// What other apps made that depends on something of the app's, as
/// `<kind> <description>`: `view` (a view or materialized view, its rows
/// made from the app's), `function`, or `other` (a column of the app's
/// type, a constraint, a default, a trigger: what holds another app's data
/// or shape). The app's is everything in the schemas its role owns and
/// everything its role owns anywhere, as `DROP OWNED` takes both. Views and
/// functions are followed further, as a forced removal drops what depends
/// on them too. A dependent is the app's own when it lives in one of its
/// schemas or its role owns it, through its table where it has no schema
/// or owner of its own (a view's rule, a trigger, a default, a policy, a
/// constraint), and default rights by the schema they are for and the role
/// they belong to; one placed nowhere counts as another app's.
pub(crate) const DEPENDENTS: &str = "WITH RECURSIVE me AS (
  SELECT r.oid FROM pg_catalog.pg_roles r WHERE r.rolname = $1
), inside AS (
  SELECT s.oid FROM pg_catalog.pg_namespace s WHERE s.nspowner = (SELECT oid FROM me)
), referenced(classid, objid) AS (
  SELECT 'pg_catalog.pg_class'::pg_catalog.regclass::oid, c.oid FROM pg_catalog.pg_class c
   WHERE c.relnamespace IN (SELECT oid FROM inside) OR c.relowner = (SELECT oid FROM me)
  UNION SELECT 'pg_catalog.pg_type'::pg_catalog.regclass::oid, t.oid FROM pg_catalog.pg_type t
   WHERE t.typnamespace IN (SELECT oid FROM inside) OR t.typowner = (SELECT oid FROM me)
  UNION SELECT 'pg_catalog.pg_proc'::pg_catalog.regclass::oid, p.oid FROM pg_catalog.pg_proc p
   WHERE p.pronamespace IN (SELECT oid FROM inside) OR p.proowner = (SELECT oid FROM me)
  UNION SELECT 'pg_catalog.pg_namespace'::pg_catalog.regclass::oid, oid FROM inside
  UNION SELECT h.classid, h.objid FROM pg_catalog.pg_shdepend h
   WHERE h.deptype = 'o' AND h.refobjid = (SELECT oid FROM me)
     AND h.refclassid = 'pg_catalog.pg_authid'::pg_catalog.regclass::oid
     AND h.dbid = (SELECT oid FROM pg_catalog.pg_database WHERE datname = pg_catalog.current_database())
), edge AS (
  SELECT d.refclassid, d.refobjid,
         CASE WHEN w.oid IS NULL THEN d.classid ELSE 'pg_catalog.pg_class'::pg_catalog.regclass::oid END AS classid,
         CASE WHEN w.oid IS NULL THEN d.objid ELSE w.ev_class END AS objid,
         CASE WHEN w.oid IS NULL THEN d.objsubid ELSE 0 END AS objsubid
    FROM pg_catalog.pg_depend d
    LEFT JOIN pg_catalog.pg_rewrite w
      ON d.classid = 'pg_catalog.pg_rewrite'::pg_catalog.regclass::oid AND w.oid = d.objid
   WHERE d.deptype IN ('n', 'a')
), whose AS (
  SELECT e.*, (SELECT relnamespace FROM pg_catalog.pg_class WHERE oid = x.rel) AS nsp,
    COALESCE(x.owner, (SELECT relowner FROM pg_catalog.pg_class WHERE oid = x.rel)) AS owner,
    x.own_nsp
  FROM edge e CROSS JOIN LATERAL (SELECT
    CASE e.classid
      WHEN 'pg_catalog.pg_class'::pg_catalog.regclass::oid THEN e.objid
      WHEN 'pg_catalog.pg_trigger'::pg_catalog.regclass::oid THEN (SELECT tgrelid FROM pg_catalog.pg_trigger WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_attrdef'::pg_catalog.regclass::oid THEN (SELECT adrelid FROM pg_catalog.pg_attrdef WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_policy'::pg_catalog.regclass::oid THEN (SELECT polrelid FROM pg_catalog.pg_policy WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_constraint'::pg_catalog.regclass::oid THEN (SELECT NULLIF(conrelid, 0) FROM pg_catalog.pg_constraint WHERE oid = e.objid)
    END AS rel,
    CASE e.classid
      WHEN 'pg_catalog.pg_proc'::pg_catalog.regclass::oid THEN (SELECT proowner FROM pg_catalog.pg_proc WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_type'::pg_catalog.regclass::oid THEN (SELECT typowner FROM pg_catalog.pg_type WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_operator'::pg_catalog.regclass::oid THEN (SELECT oprowner FROM pg_catalog.pg_operator WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_statistic_ext'::pg_catalog.regclass::oid THEN (SELECT stxowner FROM pg_catalog.pg_statistic_ext WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_default_acl'::pg_catalog.regclass::oid THEN (SELECT defaclrole FROM pg_catalog.pg_default_acl WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_constraint'::pg_catalog.regclass::oid THEN (SELECT t.typowner FROM pg_catalog.pg_constraint k JOIN pg_catalog.pg_type t ON t.oid = k.contypid WHERE k.oid = e.objid)
    END AS owner,
    CASE e.classid
      WHEN 'pg_catalog.pg_proc'::pg_catalog.regclass::oid THEN (SELECT pronamespace FROM pg_catalog.pg_proc WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_type'::pg_catalog.regclass::oid THEN (SELECT typnamespace FROM pg_catalog.pg_type WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_constraint'::pg_catalog.regclass::oid THEN (SELECT connamespace FROM pg_catalog.pg_constraint WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_operator'::pg_catalog.regclass::oid THEN (SELECT oprnamespace FROM pg_catalog.pg_operator WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_statistic_ext'::pg_catalog.regclass::oid THEN (SELECT stxnamespace FROM pg_catalog.pg_statistic_ext WHERE oid = e.objid)
      WHEN 'pg_catalog.pg_default_acl'::pg_catalog.regclass::oid THEN (SELECT NULLIF(defaclnamespace, 0) FROM pg_catalog.pg_default_acl WHERE oid = e.objid)
    END AS own_nsp) x
), placed AS (
  SELECT w.refclassid, w.refobjid, w.classid, w.objid, w.objsubid,
    (COALESCE(w.nsp, w.own_nsp) IN (SELECT oid FROM inside)
      OR w.owner = (SELECT oid FROM me)) IS TRUE AS mine,
    CASE
      WHEN w.classid = 'pg_catalog.pg_proc'::pg_catalog.regclass::oid THEN 'function'
      WHEN w.classid = 'pg_catalog.pg_class'::pg_catalog.regclass::oid AND w.objsubid = 0
       AND (SELECT relkind FROM pg_catalog.pg_class WHERE oid = w.objid) IN ('v', 'm') THEN 'view'
      ELSE 'other'
    END AS kind
  FROM whose w
), outside(classid, objid, objsubid, kind) AS (
  SELECT p.classid, p.objid, p.objsubid, p.kind FROM placed p JOIN referenced r
      ON p.refclassid = r.classid AND p.refobjid = r.objid
   WHERE NOT p.mine
  UNION
  SELECT p.classid, p.objid, p.objsubid, p.kind FROM placed p JOIN outside o
      ON p.refclassid = o.classid AND p.refobjid = o.objid
   WHERE o.kind <> 'other' AND NOT p.mine
)
SELECT o.kind || ' ' || pg_catalog.pg_describe_object(o.classid, o.objid, o.objsubid)
  FROM outside o ORDER BY 1";

/// What a removal of an app's data dropped.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Removed {
    /// The schemas it dropped.
    pub schemas: Vec<String>,
    /// Other apps' views and functions it dropped along, forced.
    pub dropped: Vec<String>,
    /// Whether the role was still there; `false` when an earlier run had
    /// finished the job.
    pub role: bool,
}

/// Why a removal did not go ahead.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Other apps' objects depend on the app's: each one, described.
    Dependents { forced: bool, found: Vec<String> },
    /// The database refused, with its own message.
    Database(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Database(message) => f.write_str(message),
            Refusal::Dependents { forced, found } => {
                let mut says = String::from(match forced {
                    true => "other apps' data depends on this app's, so it was not removed:",
                    false => "other apps' objects depend on this app's, so it was not removed:",
                });
                for one in found {
                    let _ = write!(says, " {one};");
                }
                f.write_str(says.trim_end_matches(';'))
            }
        }
    }
}

/// Remove `role` and everything it has in the database `admin` is in, as
/// the engine's own role there. The role logs in no more and its open
/// sessions end; then, in one transaction, what other apps made over its
/// objects is found (`DEPENDENTS`) and refused, or with `force` the views
/// and functions among them go along; each schema it owns is dropped with
/// all it holds, which takes every other app's read access to them along;
/// `DROP OWNED` takes the rest it owns and every right it was granted, its
/// default rights for tables to come included; and the role is dropped.
pub(crate) async fn remove(
    admin: &mut Client,
    role: &str,
    force: bool,
) -> Result<Removed, Refusal> {
    let db_error = |e: tokio_postgres::Error| Refusal::Database(crate::pg::message(&e));
    let exists = admin
        .query_opt(EXISTS, &[&role])
        .await
        .map_err(db_error)?
        .is_some();
    if !exists {
        return Ok(Removed::default());
    }
    // Asked first while the app still works, so a refusal changes nothing;
    // asked again in the drops' own transaction, for anything made since.
    let found = dependents(&*admin, role).await?;
    refuse(&found, force)?;
    let r = quote(role);
    admin
        .batch_execute(&format!("ALTER ROLE {r} NOLOGIN"))
        .await
        .map_err(db_error)?;
    let done = drop_all(admin, role, force).await;
    if done.is_err() {
        // Not removed: the app logs in again (as its next setup would make
        // it anyway), and the first error is the one told.
        let _ = admin.batch_execute(&format!("ALTER ROLE {r} LOGIN")).await;
    }
    done
}

/// Past `NOLOGIN`: end the role's sessions, then look again and drop, in
/// one transaction.
async fn drop_all(admin: &mut Client, role: &str, force: bool) -> Result<Removed, Refusal> {
    let db_error = |e: tokio_postgres::Error| Refusal::Database(crate::pg::message(&e));
    let r = quote(role);
    admin
        .query(END_SESSIONS, &[&role])
        .await
        .map_err(db_error)?;
    let tx = admin.transaction().await.map_err(db_error)?;
    let schemas: Vec<String> = tx
        .query(OWNED, &[&role])
        .await
        .map_err(db_error)?
        .iter()
        .map(|row| row.get(0))
        .collect();
    let found = dependents(&tx, role).await?;
    refuse(&found, force)?;
    let mut drops = String::new();
    for schema in &schemas {
        drops.push_str(&format!("DROP SCHEMA IF EXISTS {} CASCADE;", quote(schema)));
    }
    drops.push_str(&format!(
        "DROP OWNED BY {r} CASCADE; DROP ROLE IF EXISTS {r};"
    ));
    tx.batch_execute(&drops).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    let dropped = found
        .iter()
        .filter_map(|one| one.split_once(' ').map(|(_, what)| what.to_string()))
        .collect();
    Ok(Removed {
        schemas,
        dropped,
        role: true,
    })
}

async fn dependents(
    client: &impl tokio_postgres::GenericClient,
    role: &str,
) -> Result<Vec<String>, Refusal> {
    let rows = client.query(DEPENDENTS, &[&role]).await;
    let rows = rows.map_err(|e| Refusal::Database(crate::pg::message(&e)))?;
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

/// Refused unless nothing depends, or, forced, only views and functions.
fn refuse(found: &[String], force: bool) -> Result<(), Refusal> {
    let other = |one: &&String| one.starts_with("other ");
    if found.is_empty() || (force && !found.iter().any(|one| other(&one))) {
        return Ok(());
    }
    let found = match force {
        true => found.iter().filter(other).cloned().collect(),
        false => found.to_vec(),
    };
    Err(Refusal::Dependents {
        forced: force,
        found,
    })
}
