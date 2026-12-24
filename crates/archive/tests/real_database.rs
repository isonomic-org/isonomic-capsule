// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A real database server saved and started again on another computer
//! (`ISONOMIC_TEST_POSTGRES_BIN`, a non-root user).

use std::path::PathBuf;
use std::time::Duration;

use archive::{apply, fetch, save, ArchiveKey, Error, Folder, Quiet};
use capsule_core::{CapsulePaths, Profile, Tier};
use supervisor::{postgres, ChildEnv, Stack};
use tokio_postgres::Client;

/// Starts the server the way the engine does.
async fn start(paths: &CapsulePaths) -> (Stack, Client) {
    let bin = std::env::var_os("ISONOMIC_TEST_POSTGRES_BIN").expect("bin dir");
    let bin = PathBuf::from(bin);
    paths.create_dirs().unwrap();
    let layout = postgres::PostgresLayout {
        postgres: bin.join("postgres"),
        initdb: bin.join("initdb"),
        data_dir: paths.service_dir(postgres::NAME),
        socket_dir: paths.service_socket_dir(postgres::NAME),
    };
    let prepared = postgres::prepare(&layout, Profile::Low, ChildEnv::minimal());
    let mut stack = Stack::new(None);
    stack.add(postgres::NAME, Tier::T1, prepared.await.unwrap().config);
    stack.start_tier_0_1().await.unwrap();
    let mut config = tokio_postgres::Config::new();
    config
        .host_path(&layout.socket_dir)
        .port(postgres::SOCKET_PORT)
        .user(postgres::SUPERUSER)
        .dbname(postgres::DATABASE);
    let (client, connection) = config.connect(tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(connection);
    (stack, client)
}

async fn stop(stack: Stack, client: Client) {
    drop(client);
    tokio::time::timeout(Duration::from_secs(60), stack.shutdown())
        .await
        .unwrap();
}

async fn rows(client: &Client) -> (i64, i64) {
    let query = "SELECT count(*), sum(length(body)) FROM app.notes";
    let row = client.query_one(query, &[]).await.unwrap();
    (row.get(0), row.get(1))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_database_starts_on_another_computer_with_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let old = CapsulePaths::new(dir.path().join("old"));
    let new = CapsulePaths::new(dir.path().join("new"));
    drop(registry::Store::open(&old.registry_db()).unwrap());
    let (stack, client) = start(&old).await;
    client
        .batch_execute(
            "CREATE ROLE reader NOLOGIN;
             CREATE SCHEMA app;
             CREATE TABLE app.notes (id int PRIMARY KEY, body text);
             GRANT SELECT ON app.notes TO reader;
             INSERT INTO app.notes
                 SELECT n, repeat(md5(n::text), 10) FROM generate_series(1, 20000) n;",
        )
        .await
        .unwrap();
    // A server that still runs is not saved, even with no engine there.
    assert!(matches!(Quiet::hold(&old), Err(Error::DatabaseNotStopped)));
    stop(stack, client).await;

    let key = ArchiveKey::generate(1).unwrap();
    let to = Folder::new(dir.path().join("backup"));
    let quiet = Quiet::hold(&old).unwrap();
    let first = save(&quiet, &key, &to, None, "0", 1).unwrap();
    drop(quiet);

    // The new computer has started an engine, so it has a server of its own.
    drop(registry::Store::open(&new.registry_db()).unwrap());
    let (stack, client) = start(&new).await;
    stop(stack, client).await;
    fetch(&new, &key, &to, &first.head).unwrap();
    let quiet = Quiet::hold(&new).unwrap();
    apply(&quiet, "stamp").unwrap().unwrap();
    drop(quiet);

    let (stack, client) = start(&new).await;
    assert_eq!(rows(&client).await, (20_000, 6_400_000));
    let may = "SELECT has_table_privilege('reader', 'app.notes', 'SELECT')";
    let may: bool = client.query_one(may, &[]).await.unwrap().get(0);
    assert!(may);
    client
        .batch_execute("INSERT INTO app.notes VALUES (0, 'written here')")
        .await
        .unwrap();
    assert_eq!(rows(&client).await.0, 20_001);
    stop(stack, client).await;
}
