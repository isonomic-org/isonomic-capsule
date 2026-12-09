// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A live query over an app's schema follows a write another app makes
//! there through a right the owner granted, and one over another app's
//! view of it follows a write to it, as does one over a view made through
//! a grant at run time, on a real database server.
//! Not part of the hermetic suite: it needs the server binaries and must
//! not run as root.
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p broker --test real_granted_writes -- --ignored

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use appdb::{role_name, PgDatabase};
use broker::sql::Answer;
use broker::{Outbox, OutboxReceiver, Sql};
use capsule_core::{CapsulePaths, Profile, Tier};
use isonomic_proto::manifest::{Schema, SqlAccess};
use isonomic_proto::{Call, Capabilities, Event, Manifest, ServerMessage, SqlValue};
use supervisor::{postgres, ChildEnv, Stack};

/// Nothing here waits this long unless it is stuck.
const STUCK: Duration = Duration::from_secs(20);

fn manifest(name: &str, reads: &[&str]) -> Manifest {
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

async fn execute(sql: &Sql, app: &Manifest, text: &str) {
    let call = Call::SqlExecute {
        sql: text.into(),
        params: vec![],
        schema: None,
    };
    if let Err(error) = sql.answer(Some(app), call).await {
        panic!("{text}: {error:?}");
    }
}

/// A real server, and the engine's sql interface over it.
async fn start() -> (tempfile::TempDir, Arc<Stack>, Sql) {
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
    (dir, stack, Sql::new(Arc::new(db)))
}

/// `app`'s live query of `text`, started, with where its results go.
async fn live(sql: &Sql, app: &Manifest, text: &str) -> (Vec<Vec<SqlValue>>, OutboxReceiver) {
    let subscribe = Call::SqlSubscribe {
        sql: text.into(),
        params: vec![],
        schema: None,
    };
    let Ok(Answer::Live(rows, live)) = sql.answer(Some(app), subscribe).await else {
        panic!("the subscribe was refused");
    };
    let (tx, rx) = Outbox::new(1 << 20);
    // The task ends with the outbox's receiver.
    drop(live.start(1, tx));
    (rows.rows, rx)
}

/// The live query's next result.
async fn next(rx: &mut OutboxReceiver) -> Vec<Vec<SqlValue>> {
    let next = tokio::time::timeout(STUCK, rx.recv()).await;
    let Ok(Some(ServerMessage::Event {
        event: Event::RowsChanged(rows),
        ..
    })) = next
    else {
        panic!("the live query did not run again: {next:?}");
    };
    rows.rows
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_write_through_a_granted_right_reruns_the_owners_live_query() {
    let (_dir, stack, sql) = start().await;

    let owner = manifest("owner", &[]);
    let writer = manifest("writer", &["owner"]);
    execute(&sql, &owner, "create table items (id int8 primary key)").await;
    execute(&sql, &writer, "create table own (id int8)").await;
    let grant = format!("grant insert on items to \"{}\"", role_name(&writer.id));
    execute(&sql, &owner, &grant).await;

    // The owner's live count over its own table.
    let (rows, mut rx) = live(&sql, &owner, "select count(*) from items").await;
    assert_eq!(rows, [[SqlValue::Int(0)]]);

    // The writer inserts into the owner's table from its own schema.
    execute(&sql, &writer, "insert into owner.items values (1)").await;
    assert_eq!(next(&mut rx).await, [[SqlValue::Int(1)]]);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_write_reruns_a_live_query_over_another_apps_view_of_it() {
    let (_dir, stack, sql) = start().await;
    let source = manifest("source", &[]);
    let middle = manifest("middle", &["source"]);
    let reader = manifest("reader", &["middle"]);
    execute(&sql, &source, "create table items (id int8 primary key)").await;
    let view = "create view seen as select count(*) as n from source.items";
    execute(&sql, &middle, view).await;
    // Set up once the view's schema exists, so it may read it.
    execute(&sql, &reader, "create table own (id int8)").await;
    let (rows, mut rx) = live(&sql, &reader, "select n from middle.seen").await;
    assert_eq!(rows, [[SqlValue::Int(0)]]);

    // The source writes its own table: the reader's query over the middle
    // app's view of it runs again.
    execute(&sql, &source, "insert into items values (1)").await;
    assert_eq!(next(&mut rx).await, [[SqlValue::Int(1)]]);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_write_reruns_a_live_query_over_a_view_made_through_a_run_time_grant() {
    let (_dir, stack, sql) = start().await;
    let source = manifest("source", &[]);
    let reader = manifest("reader", &[]);
    execute(&sql, &source, "create table items (id int8 primary key)").await;
    execute(&sql, &reader, "create table own (id int8)").await;
    // The source lets the reader see its table, though the reader's
    // manifest does not list its schema; the reader makes a view over it.
    let grantee = format!("\"{}\"", role_name(&reader.id));
    execute(
        &sql,
        &source,
        &format!("grant usage on schema source to {grantee}"),
    )
    .await;
    execute(
        &sql,
        &source,
        &format!("grant select on items to {grantee}"),
    )
    .await;
    let view = "create view seen as select count(*) as n from source.items";
    execute(&sql, &reader, view).await;
    let (rows, mut rx) = live(&sql, &reader, "select n from seen").await;
    assert_eq!(rows, [[SqlValue::Int(0)]]);

    // The source writes its own table: the reader's query runs again.
    execute(&sql, &source, "insert into items values (1)").await;
    assert_eq!(next(&mut rx).await, [[SqlValue::Int(1)]]);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn taking_a_right_back_reruns_the_live_query_of_the_app_that_held_it() {
    let (_dir, stack, sql) = start().await;
    let source = manifest("source", &[]);
    let reader = manifest("reader", &[]);
    execute(&sql, &source, "create table items (id int8 primary key)").await;
    execute(&sql, &reader, "create table own (id int8)").await;
    let grantee = format!("\"{}\"", role_name(&reader.id));
    execute(
        &sql,
        &source,
        &format!("grant select on items to {grantee}"),
    )
    .await;
    // The reader's live count of the rights it holds on the source's table,
    // read from the system catalogue.
    let held = "select count(*) from pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) a \
                where c.relname = 'items' and a.grantee = \
                (select oid from pg_catalog.pg_roles where rolname = current_user)";
    let (rows, mut rx) = live(&sql, &reader, held).await;
    assert_eq!(rows, [[SqlValue::Int(1)]]);

    // The source takes it back: that changes no row of an app's table, yet
    // the reader's query runs again and sees the right gone.
    execute(
        &sql,
        &source,
        &format!("revoke select on items from {grantee}"),
    )
    .await;
    assert_eq!(next(&mut rx).await, [[SqlValue::Int(0)]]);

    stack.shutdown().await;
}
