// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Apps' databases (SDK request R5): the engine side of the `sql`
//! interface, below the capability check.
//!
//! The broker decides which schema a call runs in (`proto::auth::
//! authorize_schema`) and hands it here with who is running it. The real
//! guard is the database's own: each app has a login role that owns its
//! schemas and may only read the schemas its manifest lists, and its
//! statements run on a connection logged in as that role, so no statement
//! can step outside it. The shell's statements run as the role of the app
//! that owns the schema they name, else as a role that owns nothing and is
//! granted nothing; never as the engine's own.
//!
//! [`PgDatabase`] is the real database over the Capsule's Unix socket;
//! [`StandIn`] answers without one, for hermetic tests of the layers above.

mod attempt;
mod control;
mod link;
mod pg;
mod placement;
mod pool;
mod remove;
mod roles;
mod standin;
mod statements;
mod values;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use isonomic_proto::sql::Statement;
use isonomic_proto::{ErrorCode, Manifest, Rows, SqlValue, WireError};

pub use pg::{PgDatabase, APPS_DATABASE, IDLE_ENDED, STATEMENT_STOPPED};
pub use placement::{Place, Placement};
pub use pool::{MAX_OPEN, RESERVED};
#[cfg(feature = "test-removal")]
pub use remove::Removed;
pub use roles::{role_name, SHELL_ROLE};
pub use standin::StandIn;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Who a statement runs as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runner<'a> {
    /// The window: as the role of the app that owns the schema, else as a
    /// role with no rights of its own.
    Shell,
    /// An app, as its own role. Its manifest says what that role may do.
    App(&'a Manifest),
}

/// What the broker needs from the apps' database.
pub trait Database: Send + Sync + 'static {
    /// Run one read, in `schema`.
    fn query<'a>(
        &'a self,
        runner: Runner<'a>,
        schema: &'a str,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> BoxFuture<'a, Result<Rows, WireError>>;

    /// Run one read that may change nothing, in `schema`: a live query's
    /// runs. The database refuses any write in it, whatever the role may
    /// do elsewhere.
    fn read<'a>(
        &'a self,
        runner: Runner<'a>,
        schema: &'a str,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> BoxFuture<'a, Result<Rows, WireError>> {
        self.query(runner, schema, sql, params)
    }

    /// Run one write, in `schema`; how many rows it changed.
    fn execute<'a>(
        &'a self,
        runner: Runner<'a>,
        schema: &'a str,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> BoxFuture<'a, Result<u64, WireError>>;

    /// Run every statement in one transaction: all or none.
    fn batch<'a>(
        &'a self,
        runner: Runner<'a>,
        schema: &'a str,
        statements: &'a [Statement],
    ) -> BoxFuture<'a, Result<Vec<u64>, WireError>>;

    /// An app's approval changed: its role, schemas and read access are
    /// set up again before its next statement.
    fn forget(&self, app: &str);

    /// Ticks after every committed transaction that wrote, whichever
    /// method or engine path ran it, with whose schemas it may have
    /// changed.
    fn written(&self) -> tokio::sync::broadcast::Receiver<Written>;

    /// Set an app's role, schemas and read access up now, as its approval
    /// stands. Statements do it themselves when it has not happened, so a
    /// failure here (the database still starting) costs nothing.
    fn prepare<'a>(&'a self, manifest: &'a Manifest) -> BoxFuture<'a, Result<(), WireError>>;
}

/// Whether a live query runs again only for the writes it may see
/// ([`Written::concerns_scoped`]). Off: every write runs every live query
/// again. What a write reaches, readers through rights granted at run
/// time included, is worked out either way.
pub const SCOPED_RERUNS: bool = false;

/// What a committed write may have changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    /// One app's role wrote: in the schemas placed for it, and in any
    /// other schema it changed rows in through rights another app granted
    /// it. Every placed app that lists one of those for reading, or holds a
    /// right granted at run time on one of them or on anything in it, is a
    /// reader (`readers`, by id), and its schemas count too, and so on: a
    /// view such an app made over them shows the change. When it holds a
    /// right whose changes the database does not count (a `TRUNCATE` or a
    /// schema's `CREATE` on what another owns, or running another app's
    /// function with that app's rights), when it changed a large object or
    /// the catalogue's schemas, tables, columns, functions or default
    /// rights, or when everyone, or a role no placed app has, holds a right
    /// on one of them, its write is `Any` instead.
    App {
        app: String,
        schemas: Arc<[String]>,
        readers: Arc<[String]>,
    },
    /// Who wrote is not known: anything may have changed.
    Any,
}

impl Written {
    /// A write by `manifest`'s role, in the schemas it declares and any
    /// others placed for it.
    pub fn by(manifest: &Manifest, placed: &[String]) -> Self {
        let mut schemas: Vec<String> = manifest.schemas.iter().map(|s| s.name.clone()).collect();
        schemas.extend(placed.iter().cloned());
        schemas.sort();
        schemas.dedup();
        Written::App {
            app: manifest.id.clone(),
            schemas: schemas.into(),
            readers: Arc::new([]),
        }
    }

    /// Whether a live query run for `reader` (`None` for the window) runs
    /// again after this write: always while [`SCOPED_RERUNS`] is off, else
    /// as [`Written::concerns_scoped`] says.
    pub fn concerns(&self, reader: Option<&Manifest>) -> bool {
        !SCOPED_RERUNS || self.concerns_scoped(reader)
    }

    /// Whether a live query run for `reader` (`None` for the window) may
    /// see what this write changed: a write by the reader's own app, one
    /// that reached the reader's app as a reader, or one in a schema the
    /// reader declares or lists for reading. The window's live queries may
    /// read any app's schemas, so every write concerns them.
    pub fn concerns_scoped(&self, reader: Option<&Manifest>) -> bool {
        let (
            Written::App {
                app,
                schemas,
                readers,
            },
            Some(reader),
        ) = (self, reader)
        else {
            return true;
        };
        if *app == reader.id || readers.contains(&reader.id) {
            return true;
        }
        let listed = reader.capabilities.sql.iter().flat_map(|sql| &sql.schemas);
        let owned = reader.schemas.iter().map(|s| &s.name);
        listed.chain(owned).any(|name| schemas.contains(name))
    }
}

/// The database refused, with its own message.
pub fn sql_error(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::SqlError, message)
}

/// Quote an identifier for the database: double quotes, with any double
/// quote inside doubled.
pub fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use isonomic_proto::manifest::{Schema, SqlAccess};
    use isonomic_proto::Capabilities;

    use super::*;

    fn app(name: &str, reads: &[&str]) -> Manifest {
        Manifest {
            id: format!("com.isonomic.{name}"),
            name: name.into(),
            version: "0.1.0".into(),
            icon: "sparkle".into(),
            capabilities: Capabilities {
                sql: Some(SqlAccess {
                    schemas: reads.iter().map(|s| s.to_string()).collect(),
                }),
                ..Default::default()
            },
            schemas: vec![Schema { name: name.into() }],
        }
    }

    #[test]
    fn while_scoped_reruns_are_off_every_write_concerns_every_query() {
        let write = Written::by(&app("a", &[]), &[]);
        const { assert!(!SCOPED_RERUNS) };
        assert!(write.concerns(Some(&app("b", &[]))));
    }

    #[test]
    fn a_scoped_write_concerns_its_own_app_and_readers_of_its_schemas() {
        let write = Written::by(&app("a", &[]), &[]);
        assert!(write.concerns_scoped(Some(&app("a", &[]))));
        assert!(write.concerns_scoped(Some(&app("reader", &["a"]))));
        assert!(!write.concerns_scoped(Some(&app("b", &[]))));
        assert!(write.concerns_scoped(None), "the window's");
        assert!(Written::Any.concerns_scoped(Some(&app("b", &[]))));
    }

    #[test]
    fn a_scoped_write_concerns_each_app_it_reached_as_a_reader() {
        // A reader with no schema of its own that the write could name.
        let mut reader = app("reader", &[]);
        reader.schemas.clear();
        let write = Written::App {
            app: "com.isonomic.a".into(),
            schemas: vec!["a".to_string()].into(),
            readers: vec![reader.id.clone()].into(),
        };
        assert!(write.concerns_scoped(Some(&reader)));
        assert!(!write.concerns_scoped(Some(&app("b", &[]))));
    }
}
