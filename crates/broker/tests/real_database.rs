// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Many apps at once over the engine's socket, on a real database server:
//! each app's SQL in its own schema, under contention, beside blob and
//! event traffic, with a live query following the writes. Not part of the
//! hermetic suite: it needs the server binaries and must not run as root.
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p broker --test real_database -- --ignored

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use appdb::PgDatabase;
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, Tier};
use isonomic_client::{unix_connector, Client, ClientError, Options};
use isonomic_proto::manifest::{BlobAccess, Schema, SqlAccess};
use isonomic_proto::{Capabilities, Manifest, SqlValue};
use registry::GrantStore;
use supervisor::{postgres, ChildEnv, Stack};

const APPS: usize = 12;
const ROWS: i64 = 100;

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
            blobs: Some(BlobAccess::default()),
            ..Default::default()
        },
        schemas: vec![Schema { name: name.into() }],
    }
}

fn count(rows: &isonomic_proto::Rows) -> i64 {
    match rows.rows[0][0] {
        SqlValue::Int(n) => n,
        ref other => panic!("not a count: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn many_apps_write_their_own_schemas_at_once_over_the_socket() {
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

    let services = Services {
        apps: Arc::new(Apps::new(
            GrantStore::open(&paths.registry_db()).unwrap(),
            TokenKey::fixed([5; 32]),
        )),
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(db)),
        agents: Arc::new(broker::NoAgents),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
    };
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(Arc::clone(&stack), None, hardware, Profile::Low);
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    let server = tokio::spawn(broker::serve(bound, system, Arc::new(services)));
    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("real-database"),
    );

    // A reader of app 0's schema, with a live count.
    let first = shell.scoped(shell.grant(manifest("app0", &[])).await.unwrap());
    let create = "create table items (id int8 primary key, body text)";
    first.sql().execute(create, vec![]).await.unwrap();
    let reader = shell.scoped(shell.grant(manifest("reader", &["app0"])).await.unwrap());
    let query = "select count(*) from app0.items";
    let mut live = reader.sql().live(query, vec![]).await.unwrap();
    assert_eq!(count(live.rows()), 0);

    let mut tasks = Vec::new();
    for a in 0..APPS {
        let name = format!("app{a}");
        let app = shell.scoped(shell.grant(manifest(&name, &[])).await.unwrap());
        tasks.push(tokio::spawn(async move {
            if a > 0 {
                app.sql().execute(create, vec![]).await.unwrap();
            }
            let insert = "insert into items (id, body) values ($1, $2)";
            for i in 0..ROWS {
                let params = vec![SqlValue::Int(i), SqlValue::Text(format!("{a}-{i}"))];
                app.sql().execute(insert, params).await.unwrap();
                if i % 25 == 0 {
                    let bytes = vec![a as u8; 64 * 1024];
                    app.blobs()
                        .put("application/octet-stream", &bytes)
                        .await
                        .unwrap();
                    let data = isonomic_proto::Json(serde_json::json!({ "app": a, "row": i }));
                    app.events().publish("progress", data, None).await.unwrap();
                }
            }
            let rows = app.sql().query("select count(*) from items", vec![]).await;
            assert_eq!(count(&rows.unwrap()), ROWS, "app {a} lost rows");
            // Another app's schema is not reachable.
            let theft = app
                .sql()
                .query("select count(*) from reader.nothing", vec![])
                .await;
            assert!(matches!(theft, Err(ClientError::Engine(_))), "{theft:?}");
        }));
    }
    for task in tasks {
        test_support::bound::within("an app's writes and reads", task)
            .await
            .unwrap();
    }

    // The live count catches up with every write of app 0.
    let caught_up = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if count(live.rows()) == ROWS {
                return;
            }
            live.changed().await.expect("the live query ended");
        }
    })
    .await;
    assert!(
        caught_up.is_ok(),
        "the live count stayed at {}",
        count(live.rows())
    );

    server.abort();
    stack.shutdown().await;
}
