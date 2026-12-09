// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A live query over an app's schema follows a write another app makes
//! there through a right the owner granted, on a real database server.
//! Not part of the hermetic suite: it needs the server binaries and must
//! not run as root.
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p broker --test real_granted_writes -- --ignored

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use appdb::{role_name, PgDatabase};
use broker::sql::Answer;
use broker::{Outbox, Sql};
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

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_write_through_a_granted_right_reruns_the_owners_live_query() {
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
    let sql = Sql::new(Arc::new(db));

    let owner = manifest("owner", &[]);
    let writer = manifest("writer", &["owner"]);
    execute(&sql, &owner, "create table items (id int8 primary key)").await;
    execute(&sql, &writer, "create table own (id int8)").await;
    let grant = format!("grant insert on items to \"{}\"", role_name(&writer.id));
    execute(&sql, &owner, &grant).await;

    // The owner's live count over its own table.
    let subscribe = Call::SqlSubscribe {
        sql: "select count(*) from items".into(),
        params: vec![],
        schema: None,
    };
    let Ok(Answer::Live(rows, live)) = sql.answer(Some(&owner), subscribe).await else {
        panic!("the subscribe was refused");
    };
    assert_eq!(rows.rows, [[SqlValue::Int(0)]]);
    let (tx, mut rx) = Outbox::new(1 << 20);
    let _task = live.start(1, tx);

    // The writer inserts into the owner's table from its own schema.
    execute(&sql, &writer, "insert into owner.items values (1)").await;
    let next = tokio::time::timeout(STUCK, rx.recv()).await;
    let Ok(Some(ServerMessage::Event {
        event: Event::RowsChanged(rows),
        ..
    })) = next
    else {
        panic!("the owner's live query did not run again: {next:?}");
    };
    assert_eq!(rows.rows, [[SqlValue::Int(1)]]);

    stack.shutdown().await;
}
