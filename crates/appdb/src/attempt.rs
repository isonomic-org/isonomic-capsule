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
/// for it alone, the statements, and whether they wrote. Leaving early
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
