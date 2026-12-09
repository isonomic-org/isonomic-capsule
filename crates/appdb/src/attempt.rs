// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One call's run on a leased connection: its own transaction, the search
//! path set for it alone, and whether it wrote.

use isonomic_proto::sql::{Column, Statement};
use isonomic_proto::{Rows, SqlValue};
use tokio_postgres::types::ToSql;
use tokio_postgres::{SimpleQueryMessage, Transaction};

use crate::pg::message;
use crate::statements::{Conn, Refused};
use crate::values::{Cell, Param};
use crate::{control, quote, sql_error};
/// One call, as the three methods put it.
pub(crate) enum Call<'a> {
    /// A read; the flag runs it where nothing can be changed.
    Query(&'a str, &'a [SqlValue], bool),
    Execute(&'a str, &'a [SqlValue]),
    Batch(&'a [Statement]),
}

pub(crate) enum Answer {
    Rows(Rows),
    Count(u64),
    Counts(Vec<u64>),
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

/// What a write may have changed, asked in its own transaction once it
/// has written: each schema holding a table that has rows inserted,
/// updated or deleted in it (as `s:<schema>`), and `any` when the role
/// holds a right that lets it change what those counts do not show (a
/// `TRUNCATE` or a schema's `CREATE` on what it does not own, or `EXECUTE`
/// on a function another app's role owns that runs with its owner's
/// rights), whether granted to it or to everyone. Also `any` when the
/// write changed a large object, which belongs to no schema, or the
/// catalogue's schemas, tables, columns, functions or default rights: a
/// right taken back, or an object dropped, changes what another app's
/// live query sees, and the rights read below are those after the change.
/// Every name is the system catalogue's own, so nothing an app made can
/// stand in for one.
///
/// It also names every role, other than a schema's owner, that holds any
/// right on an app's schema or on anything in it (a table, sequence or
/// view, one of their columns, a function), or owns something in it,
/// directly or as everyone (an empty name), as
/// `g:<length of the schema's name in bytes>:<schema><role>`. Such a role
/// may read what is written there: a view or function it made checks the
/// schema's `USAGE` only when it is made (`Placement::written_by`).
///
/// The counts also hold what earlier transactions on the connection did
/// until the server files them away, so the question ends by asking it to
/// do that before the connection's next call. A write that failed still
/// counts for the next one, which only runs a live query once more.
const TOUCHED: &str =
    "WITH me AS (SELECT oid FROM pg_catalog.pg_roles WHERE rolname = current_user),
apps AS (
  SELECT n.oid, n.nspname, n.nspowner, n.nspacl FROM pg_catalog.pg_namespace n
  JOIN pg_catalog.pg_roles o ON o.oid = n.nspowner WHERE NOT o.rolsuper
),
holders AS (
  SELECT n.oid AS nsp, a.grantee FROM apps n, pg_catalog.aclexplode(n.nspacl) a
  UNION
  SELECT c.relnamespace, a.grantee FROM pg_catalog.pg_class c
  JOIN apps n ON n.oid = c.relnamespace, pg_catalog.aclexplode(c.relacl) a
  UNION
  SELECT c.relnamespace, c.relowner FROM pg_catalog.pg_class c JOIN apps n ON n.oid = c.relnamespace
  UNION
  SELECT c.relnamespace, a.grantee FROM pg_catalog.pg_attribute t
  JOIN pg_catalog.pg_class c ON c.oid = t.attrelid JOIN apps n ON n.oid = c.relnamespace,
  pg_catalog.aclexplode(t.attacl) a WHERE t.attacl IS NOT NULL
  UNION
  SELECT p.pronamespace, a.grantee FROM pg_catalog.pg_proc p JOIN apps n ON n.oid = p.pronamespace,
  pg_catalog.aclexplode(COALESCE(p.proacl, pg_catalog.acldefault('f', p.proowner))) a
  UNION
  SELECT p.pronamespace, p.proowner FROM pg_catalog.pg_proc p JOIN apps n ON n.oid = p.pronamespace
)
SELECT 's:' || schemaname::text FROM pg_catalog.pg_stat_xact_user_tables
 WHERE n_tup_ins + n_tup_upd + n_tup_del > 0
UNION ALL
SELECT 'any' WHERE EXISTS (
  SELECT 1 FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) a, me
   WHERE a.privilege_type = 'TRUNCATE' AND c.relowner <> me.oid AND a.grantee IN (0, me.oid)
) OR EXISTS (
  SELECT 1 FROM pg_catalog.pg_namespace n, pg_catalog.aclexplode(n.nspacl) a, me
   WHERE a.privilege_type = 'CREATE' AND n.nspowner <> me.oid AND a.grantee IN (0, me.oid)
) OR EXISTS (
  SELECT 1 FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_roles o ON o.oid = p.proowner, me,
       pg_catalog.aclexplode(COALESCE(p.proacl, pg_catalog.acldefault('f', p.proowner))) a
   WHERE p.prosecdef AND NOT o.rolsuper AND p.proowner <> me.oid
     AND a.privilege_type = 'EXECUTE' AND a.grantee IN (0, me.oid)
) OR EXISTS (
  SELECT 1 FROM pg_catalog.pg_stat_xact_sys_tables
   WHERE schemaname = 'pg_catalog' AND n_tup_ins + n_tup_upd + n_tup_del > 0
     AND relname IN ('pg_largeobject', 'pg_largeobject_metadata', 'pg_namespace',
                     'pg_class', 'pg_attribute', 'pg_proc', 'pg_default_acl')
)
UNION ALL
SELECT 'g:' || pg_catalog.octet_length(n.nspname::text)::text || ':' || n.nspname::text
       || COALESCE(r.rolname::text, '')
  FROM holders h JOIN apps n ON n.oid = h.nsp
  LEFT JOIN pg_catalog.pg_roles r ON r.oid = h.grantee
 WHERE h.grantee <> n.nspowner;
SELECT pg_catalog.pg_stat_force_next_flush()";

/// What one call's write may have changed (`TOUCHED`).
#[derive(Debug, Default)]
pub(crate) struct Touched {
    /// The schemas whose tables it changed rows in.
    pub schemas: Vec<String>,
    /// It may have changed anything.
    pub any: bool,
    /// Each role holding a right on a schema it does not own or on
    /// anything in it, or owning something in it, by schema; `None` for
    /// everyone.
    pub usage: Vec<(String, Option<String>)>,
}

/// A `g:` row of `TOUCHED`: the schema and the role, `None` for everyone.
fn usage(row: &str) -> Option<(String, Option<String>)> {
    let (length, rest) = row.split_once(':')?;
    let length: usize = length.parse().ok()?;
    let (schema, role) = (rest.get(..length)?, rest.get(length..)?);
    let role = (!role.is_empty()).then(|| role.to_string());
    Some((schema.to_string(), role))
}

async fn touched(tx: &Transaction<'_>) -> Result<Touched, tokio_postgres::Error> {
    let mut found = Touched::default();
    for message in tx.simple_query(TOUCHED).await? {
        let SimpleQueryMessage::Row(row) = message else {
            continue;
        };
        // The flush's own row says nothing.
        match row.get(0) {
            Some("any") => found.any = true,
            Some(name) => {
                if let Some(schema) = name.strip_prefix("s:") {
                    found.schemas.push(schema.to_string());
                } else if let Some(grant) = name.strip_prefix("g:") {
                    // A row that does not read as one may name anyone.
                    match usage(grant) {
                        Some(grant) => found.usage.push(grant),
                        None => found.any = true,
                    }
                }
            }
            None => {}
        }
    }
    Ok(found)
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
/// for it alone, the statements, and what they wrote, if anything
/// (`TOUCHED`, asked only once they have). Leaving early
/// drops the transaction, which rolls it back.
///
/// The question whether a single statement wrote is sent along with the
/// statement, not after its answer: any statement may write, whichever
/// method ran it, so the question is always asked, but it costs no round
/// trip of its own.
pub(crate) async fn attempt(
    conn: &mut Conn,
    schema: &str,
    call: &Call<'_>,
) -> Result<(Answer, Option<Touched>), Refused> {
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
    let touched = match wrote {
        true => Some(touched(&tx).await?),
        false => None,
    };
    tx.commit().await?;
    Ok((answer, touched))
}

#[cfg(test)]
mod tests {
    use super::usage;

    #[test]
    fn a_usage_row_splits_on_the_schemas_length_in_bytes() {
        let some = |s: &str| Some(s.to_string());
        assert_eq!(usage("1:ab"), Some(("a".into(), some("b"))));
        assert_eq!(usage("4:a:é\"x"), Some(("a:é".into(), some("\"x"))));
        assert_eq!(usage("6:schema"), Some(("schema".into(), None)));
        assert_eq!(usage("9:short"), None);
        assert_eq!(usage("1:é"), None, "not on a character's boundary");
        assert_eq!(usage("x:a"), None);
    }
}
