// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One connection and the statements prepared on it.
//!
//! Apps run the same few statements over and over. A statement prepared
//! once on a connection is kept there and run again without being parsed
//! again, which saves a round trip to the database on every call.
//!
//! A kept statement is found by the schema it was prepared in and its
//! text: the same text names different tables in different schemas. It can
//! still go stale, when a table it reads is altered or the app discards
//! the connection's prepared statements. The database then refuses it with
//! one of a few codes ([`stale`]); the caller forgets what the connection
//! kept and runs the call again from the start, once.

use std::collections::HashMap;

use isonomic_proto::{SqlValue, WireError};
use tokio_postgres::error::SqlState;
use tokio_postgres::{Client, Statement, Transaction};

use crate::pool::Pooled;
use crate::sql_error;

/// Statements kept for each connection. Past this, all are forgotten: an
/// app that writes values into its statements' text would otherwise grow
/// the connection without bound.
pub(crate) const KEPT: usize = 64;

/// Whether the transaction has written: the database assigns a
/// transaction id only on a write.
const WROTE: &str = "SELECT txid_current_if_assigned() IS NOT NULL";

pub(crate) struct Conn {
    pub client: Client,
    pub kept: Kept,
}

impl Conn {
    pub(crate) fn new(client: Client) -> Self {
        Self {
            client,
            kept: Kept::default(),
        }
    }
}

impl Pooled for Conn {
    fn closed(&self) -> bool {
        self.client.is_closed()
    }
}

#[derive(Default)]
pub(crate) struct Kept {
    /// By schema, then statement text.
    statements: HashMap<String, HashMap<String, Statement>>,
    count: usize,
    wrote: Option<Statement>,
    /// A kept statement was handed out in the try now running.
    used: bool,
}

/// A refusal that a statement prepared afresh might not meet: its result
/// type changed under it, it is no longer on the connection, or what it
/// names changed (a syntax or access error it did not have when it was
/// prepared).
fn stale(error: &tokio_postgres::Error) -> bool {
    let Some(code) = error.code() else {
        return false;
    };
    // A missing privilege is never stale: it is checked on every run.
    if *code == SqlState::INSUFFICIENT_PRIVILEGE {
        return false;
    }
    *code == SqlState::FEATURE_NOT_SUPPORTED
        || *code == SqlState::INVALID_SQL_STATEMENT_NAME
        || code.code().starts_with("42")
}

impl Kept {
    /// Forget every statement kept on this connection.
    pub(crate) fn forget(&mut self) {
        *self = Self::default();
    }

    /// A new try at a call begins.
    pub(crate) fn begin(&mut self) {
        self.used = false;
    }

    /// The question whether the transaction wrote was refused, though the
    /// statement before it ran: the kept question itself is in doubt.
    pub(crate) fn doubt(&mut self) {
        self.used = self.wrote.is_some();
    }

    /// Whether `error` may come from a kept statement gone stale, so the
    /// call is worth running again without it.
    pub(crate) fn may_be_stale(&self, error: &tokio_postgres::Error) -> bool {
        self.used && stale(error)
    }

    /// `sql` in `schema`, prepared now or kept from before, checked to
    /// take as many parameters as were given.
    pub(crate) async fn statement(
        &mut self,
        tx: &Transaction<'_>,
        schema: &str,
        sql: &str,
        params: &[SqlValue],
    ) -> Result<Statement, Refused> {
        let kept = self.statements.get(schema).and_then(|s| s.get(sql));
        let statement = match kept {
            Some(statement) => {
                self.used = true;
                statement.clone()
            }
            None => {
                let statement = tx.prepare(sql).await.map_err(Refused::Database)?;
                if self.count >= KEPT {
                    self.statements.clear();
                    self.count = 0;
                }
                self.statements
                    .entry(schema.to_string())
                    .or_default()
                    .insert(sql.to_string(), statement.clone());
                self.count += 1;
                statement
            }
        };
        if statement.params().len() != params.len() {
            return Err(Refused::Call(sql_error(format!(
                "the statement takes {} parameters, {} were given",
                statement.params().len(),
                params.len()
            ))));
        }
        Ok(statement)
    }

    /// The statement that asks whether the transaction has written.
    pub(crate) async fn wrote(
        &mut self,
        tx: &Transaction<'_>,
    ) -> Result<Statement, tokio_postgres::Error> {
        if let Some(statement) = &self.wrote {
            return Ok(statement.clone());
        }
        let statement = tx.prepare(WROTE).await?;
        self.wrote = Some(statement.clone());
        Ok(statement)
    }
}

/// Why a call did not run.
pub(crate) enum Refused {
    /// The database said no.
    Database(tokio_postgres::Error),
    /// The call itself was wrong; the database was not asked.
    Call(WireError),
}

impl From<tokio_postgres::Error> for Refused {
    fn from(error: tokio_postgres::Error) -> Self {
        Self::Database(error)
    }
}
