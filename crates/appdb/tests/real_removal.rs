// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Removing an app's data, against a real server. Not part of the hermetic
//! suite: it needs the server binaries and must not run as root.
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p appdb --test real_removal -- --ignored

use std::path::PathBuf;
use std::sync::Arc;

use appdb::{role_name, Database, PgDatabase, Runner};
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

/// One number the window reads from the catalogue.
async fn count(db: &PgDatabase, sql: &str, params: &[SqlValue]) -> i64 {
    let rows = db
        .query(Runner::Shell, "public", sql, params)
        .await
        .unwrap();
    match rows.rows[..] {
        [ref row] => match row[..] {
            [SqlValue::Int(n)] => n,
            ref other => panic!("{other:?}"),
        },
        ref other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn an_apps_data_is_removed_and_the_removal_can_run_again() {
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

    let notes = app("notes", &["notes", "drafts"], &[]);
    let reader = app("reader", &["reader"], &["notes"]);
    let db = PgDatabase::new(
        layout.socket_dir.clone(),
        postgres::SOCKET_PORT,
        postgres::SUPERUSER,
        postgres::DATABASE,
    )
    .placed([&notes, &reader]);
    let (n, r) = (Runner::App(&notes), Runner::App(&reader));
    let create = "create table items (id int8 primary key, body text)";
    db.execute(n, "notes", create, &[]).await.unwrap();
    db.execute(n, "drafts", create, &[]).await.unwrap();
    let insert = "insert into items (id, body) values (1, 'first')";
    db.execute(n, "notes", insert, &[]).await.unwrap();
    let read = "select body from notes.items";
    let rows = db.query(r, "reader", read, &[]).await.unwrap();
    assert_eq!(rows.rows, [[SqlValue::Text("first".into())]]);
    // The window's read in the app's schema runs as the app's role.
    let who = db
        .query(Runner::Shell, "notes", "select current_user::text", &[])
        .await
        .unwrap();
    let role = role_name(&notes.id);
    assert_eq!(who.rows, [[SqlValue::Text(role.clone())]]);

    db.remove_app(&notes.id).await.unwrap();

    let gone = [SqlValue::Text(role.clone())];
    let roles = "select count(*) from pg_roles where rolname = $1";
    assert_eq!(count(&db, roles, &gone).await, 0, "the role is dropped");
    let schemas = "select count(*) from pg_namespace where nspname in ('notes', 'drafts')";
    assert_eq!(count(&db, schemas, &[]).await, 0, "its schemas are dropped");
    // No rights are left naming a role that is gone: read access to its
    // schemas, default rights for its tables to come, and its own.
    let dangling = "select count(*) from pg_default_acl d
         left join lateral aclexplode(d.defaclacl) a on true
         where not exists (select 1 from pg_roles where oid = d.defaclrole)
            or (a.grantee <> 0 and not exists (select 1 from pg_roles where oid = a.grantee))";
    assert_eq!(count(&db, dangling, &[]).await, 0);
    let granted = "select count(*) from pg_namespace n, aclexplode(n.nspacl) a
         where a.grantee <> 0 and not exists (select 1 from pg_roles where oid = a.grantee)";
    assert_eq!(count(&db, granted, &[]).await, 0);

    // The reader is set up again and waits for the schema to come back.
    let error = db.query(r, "reader", read, &[]).await.unwrap_err();
    assert!(error.message.contains("does not exist"), "{error:?}");
    db.query(r, "reader", "select 1", &[]).await.unwrap();

    // Run again, the removal finds nothing left and answers all the same.
    db.remove_app(&notes.id).await.unwrap();
    db.remove_app(&notes.id).await.unwrap();

    // The schema's name is free for another app, which owns it afresh.
    let other = app("other", &["notes"], &[]);
    let o = Runner::App(&other);
    db.execute(o, "notes", create, &[]).await.unwrap();
    let rows = db
        .query(o, "notes", "select count(*) from items", &[])
        .await
        .unwrap();
    assert_eq!(rows.rows, [[SqlValue::Int(0)]]);
    // The reader may read it again once it is set up anew.
    db.forget(&reader.id);
    let rows = db.query(r, "reader", read, &[]).await.unwrap();
    assert!(rows.rows.is_empty());

    stack.shutdown().await;
}
