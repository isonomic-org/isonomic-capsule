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
//! the connection's prepared statements. The database then refuses it, as
//! it is run, with one of a few codes ([`stale`]); the caller forgets what
//! the connection kept and runs the call again from the start, once.
//!
//! Only a refusal of a kept statement itself, as it runs, is looked at
//! that way ([`Refused::Kept`]). A statement prepared in this very try has
//! nothing stale about it: a syntax error or a missing table is the
//! caller's answer, however many kept statements ran before it in the
//! same call.

use std::collections::HashMap;

use isonomic_proto::{SqlValue, WireError};
use tokio_postgres::error::SqlState;
use tokio_postgres::{Client, Statement, Transaction};

use crate::link::Canceller;
use crate::pool::Pooled;
use crate::sql_error;

/// Statements kept for each connection. Past this, all are forgotten: an
/// app that writes values into its statements' text would otherwise grow
/// the connection without bound.
pub(crate) const KEPT: usize = 64;

pub(crate) struct Conn {
    pub client: Client,
    pub kept: Kept,
    /// Set while a call runs on the connection. A call given up part way
    /// leaves it set: the server may still be running its statement, so
    /// the connection is not used again, and the statement is stopped.
    pub busy: bool,
    canceller: Canceller,
}

impl Conn {
    pub(crate) fn new(client: Client, canceller: Canceller) -> Self {
        Self {
            client,
            kept: Kept::default(),
            busy: false,
            canceller,
        }
    }
}

impl Pooled for Conn {
    fn closed(&self) -> bool {
        self.busy || self.client.is_closed()
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if self.busy && !self.client.is_closed() {
            self.canceller.cancel();
        }
    }
}

#[derive(Default)]
pub(crate) struct Kept {
    /// By schema, then statement text.
    statements: HashMap<String, HashMap<String, Statement>>,
    count: usize,
}

/// A statement to run, and whether it was kept from an earlier call.
pub(crate) struct Prepared {
    pub statement: Statement,
    kept: bool,
}

impl Prepared {
    /// The database's refusal to run this statement: one that preparing
    /// it afresh might not meet, if it was kept from before.
    pub(crate) fn refused(&self, error: tokio_postgres::Error) -> Refused {
        if self.kept && stale(&error) {
            Refused::Kept(error)
        } else {
            Refused::Database(error)
        }
    }
}

/// A refusal that a statement prepared afresh might not meet: its result
/// type changed under it, it is no longer on the connection, or what it
/// names changed since it was prepared (class 42: a column's type no
/// longer fits the parameters worked out then, a table was replaced).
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

    /// `sql` in `schema`, prepared now or kept from before, checked to
    /// take as many parameters as were given.
    pub(crate) async fn statement(
        &mut self,
        tx: &Transaction<'_>,
        schema: &str,
        sql: &str,
        params: &[SqlValue],
    ) -> Result<Prepared, Refused> {
        let found = self.statements.get(schema).and_then(|s| s.get(sql));
        let (statement, kept) = match found {
            Some(statement) => (statement.clone(), true),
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
                (statement, false)
            }
        };
        if statement.params().len() != params.len() {
            return Err(Refused::Call(sql_error(format!(
                "the statement takes {} parameters, {} were given",
                statement.params().len(),
                params.len()
            ))));
        }
        Ok(Prepared { statement, kept })
    }
}

/// Why a call did not run.
pub(crate) enum Refused {
    /// The database said no.
    Database(tokio_postgres::Error),
    /// The database refused a statement kept from an earlier call, in a
    /// way one prepared afresh might not be refused.
    Kept(tokio_postgres::Error),
    /// The call itself was wrong; the database was not asked.
    Call(WireError),
}

impl From<tokio_postgres::Error> for Refused {
    fn from(error: tokio_postgres::Error) -> Self {
        Self::Database(error)
    }
}
