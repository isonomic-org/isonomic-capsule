// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A schema an app only lists for reading, against a real server. Not part
//! of the hermetic suite: it needs the server binaries and must not run as
//! root.
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p appdb --test real_read_only -- --ignored
//!
//! The reader's role may read the listed schema and nothing more: no table
//! made there by any route, no row changed, no temporary table, and no
//! right anyone (`PUBLIC` included) holds lets it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use appdb::{Database, PgDatabase, Runner};
use capsule_core::{CapsulePaths, Profile, Tier};
use isonomic_proto::manifest::{Schema, SqlAccess};
use isonomic_proto::{Capabilities, Manifest, SqlValue};
use supervisor::{postgres, ChildEnv, Stack};

fn app(name: &str, schemas: &[&str], reads: &[&str]) -> Manifest {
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
        schemas: schemas
            .iter()
            .map(|s| Schema {
                name: s.to_string(),
            })
            .collect(),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_schema_listed_for_reading_can_only_be_read() {
    let bin = PathBuf::from(std::env::var_os("ISONOMIC_TEST_POSTGRES_BIN").expect("bin dir"));
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    paths.create_dirs().unwrap();
    let layout = postgres::PostgresLayout {
        postgres: bin.join("postgres"),
        initdb: bin.join("initdb"),
        data_dir: paths.service_dir(postgres::NAME),
        socket_dir: paths.service_socket_dir(postgres::NAME),
    };
    let prepared = postgres::prepare(&layout, Profile::Low, ChildEnv::minimal())
        .await
        .unwrap();
    let mut stack = Stack::new(None);
    stack.add(postgres::NAME, Tier::T1, prepared.config);
    let stack = Arc::new(stack);
    stack.start_tier_0_1().await.unwrap();
    let db = PgDatabase::new(
        layout.socket_dir.clone(),
        postgres::SOCKET_PORT,
        postgres::SUPERUSER,
        postgres::DATABASE,
    );

    let notes = app("notes", &["notes"], &[]);
    let reader = app("reader", &["reader"], &["notes"]);
    let (n, r) = (Runner::App(&notes), Runner::App(&reader));
    db.execute(
        n,
        "notes",
        "create table items (id int8 primary key, body text)",
        &[],
    )
    .await
    .unwrap();
    db.execute(n, "notes", "insert into items values (1, 'first')", &[])
        .await
        .unwrap();
    db.query(r, "reader", "select 1", &[]).await.unwrap();
    let read = db
        .query(r, "notes", "select body from items", &[])
        .await
        .unwrap();
    assert_eq!(read.rows, [[SqlValue::Text("first".into())]]);

    // No write of any kind, through any method, in the listed schema.
    for sql in [
        "create table notes.made (i int)",
        "create table made as select 1 as i",
        "explain analyze create table made as select 1 as i",
        "explain (analyze) select * into made from items",
        "create view seen as select * from items",
        "create temporary table scratch (i int)",
        "insert into items values (2, 'second')",
        "update items set body = 'changed'",
        "delete from items",
        "truncate items",
        "create index on items (body)",
        "alter table items add column extra text",
        "create function f() returns int language sql as 'select 1'",
        "copy items from stdin",
        "lock table items in access exclusive mode",
        "select * from items for update",
    ] {
        let by_query = db.query(r, "notes", sql, &[]).await;
        let by_execute = db.execute(r, "notes", sql, &[]).await;
        assert!(by_query.is_err(), "reading allowed {sql:?} through query");
        assert!(
            by_execute.is_err(),
            "reading allowed {sql:?} through execute"
        );
    }
    let count = db
        .query(n, "notes", "select count(*) from items", &[])
        .await
        .unwrap();
    assert_eq!(count.rows, [[SqlValue::Int(1)]]);
    let tables = "select count(*) from pg_class c join pg_namespace s on s.oid = c.relnamespace \
                  where s.nspname = 'notes'";
    let before = db.query(n, "notes", tables, &[]).await.unwrap();

    // No right anyone holds lets the reader change the schema.
    let rights = "select has_schema_privilege($1, 'notes', 'CREATE')::text, \
                  has_database_privilege($1, 'apps', 'TEMP')::text, \
                  has_table_privilege($1, 'notes.items', 'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')::text";
    let role = SqlValue::Text(appdb::role_name(&reader.id));
    // Asked as the schema's owner, who may see its own rights table.
    let held = db.query(n, "notes", rights, &[role]).await.unwrap();
    let no = SqlValue::Text("false".into());
    assert_eq!(held.rows, [[no.clone(), no.clone(), no]]);
    let public = "select count(*) from pg_namespace n, aclexplode(coalesce(n.nspacl, acldefault('n', n.nspowner))) a \
                  where n.nspname = 'notes' and a.grantee = 0";
    let open = db
        .query(Runner::Shell, "public", public, &[])
        .await
        .unwrap();
    assert_eq!(
        open.rows,
        [[SqlValue::Int(0)]],
        "PUBLIC holds a right on the schema"
    );
    let after = db.query(n, "notes", tables, &[]).await.unwrap();
    assert_eq!(
        before.rows, after.rows,
        "something was made in the listed schema"
    );

    // A read where the app may only read runs where nothing can change.
    let mode = "select current_setting('transaction_read_only')";
    let on = SqlValue::Text("on".into());
    let off = SqlValue::Text("off".into());
    let seen = db.query(r, "notes", mode, &[]).await.unwrap();
    assert_eq!(seen.rows, [[on.clone()]]);
    let own = db.query(r, "reader", mode, &[]).await.unwrap();
    assert_eq!(own.rows, [[off]]);
    // A live query's runs change nothing, even in the app's own schema.
    let live = db.read(n, "notes", mode, &[]).await.unwrap();
    assert_eq!(live.rows, [[on]]);
    let write = "insert into items values (3, 'third') returning id";
    assert!(
        db.read(n, "notes", write, &[]).await.is_err(),
        "a live query wrote"
    );

    // A call starts with the session as it was, whatever the last one set:
    // the limit an app's connection is opened with.
    db.execute(n, "notes", "set statement_timeout = 1234", &[])
        .await
        .unwrap();
    let timeout = "select current_setting('statement_timeout')";
    for _ in 0..4 {
        let now = db.query(n, "notes", timeout, &[]).await.unwrap();
        assert_eq!(now.rows, [[SqlValue::Text("1min".into())]]);
    }

    // A call given up while its statement runs has the statement stopped.
    let sleep = "select pg_sleep(50)::text";
    let active = "select count(*) from pg_catalog.pg_stat_activity \
                  where query = 'select pg_sleep(50)::text' and state = 'active'";
    let running = || async {
        let rows = db.query(n, "notes", active, &[]).await.unwrap();
        rows.rows[0][0] == SqlValue::Int(1)
    };
    {
        let call = db.query(n, "notes", sleep, &[]);
        tokio::pin!(call);
        let started = tokio::time::Instant::now();
        while !running().await {
            assert!(started.elapsed() < Duration::from_secs(20), "never ran");
            tokio::select! {
                _ = &mut call => panic!("the sleep answered"),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    }
    let stopped = tokio::time::Instant::now();
    while running().await {
        assert!(stopped.elapsed() < Duration::from_secs(20), "it still runs");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Text holding a NUL character is refused, as statement or value.
    let nul = db.query(n, "notes", "select 1\0", &[]).await;
    assert!(nul.unwrap_err().message.contains("NUL"));
    let value = [SqlValue::Text("a\0b".into())];
    let nul = db.query(n, "notes", "select $1::text", &value).await;
    assert!(nul.unwrap_err().message.contains("NUL"));

    // A function the owner makes runs for nobody else, even one that runs
    // with the owner's rights and is called from the reader's own schema.
    let raise = "create function add_row() returns int language sql security definer \
                 as 'insert into notes.items values (9, ''nine'') returning 1'";
    db.execute(n, "notes", raise, &[]).await.unwrap();
    db.prepare(&notes).await.unwrap();
    let called = db.query(r, "reader", "select notes.add_row()", &[]).await;
    assert!(called.unwrap_err().message.contains("permission denied"));
    // Made after the setup, too: closed by default.
    let later = "create function later() returns int language sql security definer \
                 as 'insert into notes.items values (10, ''ten'') returning 1'";
    db.execute(n, "notes", later, &[]).await.unwrap();
    let called = db.query(r, "reader", "select notes.later()", &[]).await;
    assert!(called.unwrap_err().message.contains("permission denied"));
    let count = db
        .query(n, "notes", "select count(*) from items", &[])
        .await
        .unwrap();
    assert_eq!(count.rows, [[SqlValue::Int(1)]]);
    // The owner still runs its own.
    db.query(n, "notes", "select later()", &[]).await.unwrap();

    // The reader's own schema stays its own.
    db.execute(r, "reader", "create table mine (i int)", &[])
        .await
        .unwrap();
    stack.shutdown().await;
}
