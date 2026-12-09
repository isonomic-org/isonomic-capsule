// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which schemas an app's manifest may list, against a fake server that
//! speaks the real protocol: the database's own are refused before any
//! statement runs. Hermetic.

#[allow(dead_code)]
mod support;

use appdb::{Database, PgDatabase, Runner};
use isonomic_proto::manifest::{Schema, SqlAccess};
use isonomic_proto::{Capabilities, ErrorCode, Manifest};
use support::{FakeDatabase, PORT};

fn app(own: &str, reads: &str) -> Manifest {
    Manifest {
        id: "com.isonomic.prying".into(),
        name: "prying".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            sql: Some(SqlAccess {
                schemas: vec![reads.into()],
            }),
            ..Default::default()
        },
        schemas: vec![Schema { name: own.into() }],
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_databases_own_schemas_are_never_granted_to_an_app() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeDatabase::start(dir.path());
    let db = PgDatabase::new(server.dir(), PORT, "isonomic", "postgres");
    for (own, reads, says) in [
        ("mine", "pg_catalog", "cannot be listed for reading"),
        ("mine", "information_schema", "cannot be listed for reading"),
        ("mine", "public", "cannot be listed for reading"),
        ("pg_catalog", "mine", "the database's own"),
        ("public", "mine", "the database's own"),
    ] {
        let manifest = app(own, reads);
        let error = db
            .query(Runner::App(&manifest), own, "select 1", &[])
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::SqlError, "{own} {reads}");
        assert!(error.message.contains(says), "{own} {reads}: {error:?}");
        assert_eq!(server.ran("select 1"), 0, "{own} {reads}");
    }
}
