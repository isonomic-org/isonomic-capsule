// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Removing an app's data, against a real server. Not part of the hermetic
//! suite: it needs the server binaries and must not run as root.
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p appdb --test real_removal -- --ignored

mod real_support;

use appdb::{role_name, Database, PgDatabase, Runner};
use isonomic_proto::SqlValue;
use real_support::{app, Real};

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
    let real = Real::start().await;
    let notes = app("notes", &["notes", "drafts"], &[]);
    let reader = app("reader", &["reader"], &["notes"]);
    let db = real.database().placed([&notes, &reader]);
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

    db.remove_app(&notes.id, false).await.unwrap();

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
    db.remove_app(&notes.id, false).await.unwrap();
    db.remove_app(&notes.id, false).await.unwrap();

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

    real.stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn what_other_apps_made_over_an_apps_objects_is_never_dropped_unasked() {
    let real = Real::start().await;
    let notes = app("notes", &["notes"], &[]);
    let reader = app("reader", &["reader"], &["notes"]);
    let db = real.database();
    let (n, r) = (Runner::App(&notes), Runner::App(&reader));
    for sql in [
        "create type mood as enum ('calm', 'busy')",
        "create table items (id int8 primary key, body text)",
        "insert into items values (1, 'first')",
    ] {
        db.execute(n, "notes", sql, &[]).await.unwrap();
    }
    // The reader makes a view over the app's table, and a table of its own
    // with a column of the app's type, holding a row.
    for sql in [
        "create view recent as select body from notes.items",
        "create table moods (id int8, mood notes.mood)",
        "insert into moods values (1, 'calm')",
        "create table own (id int8)",
        "insert into own values (7)",
    ] {
        db.execute(r, "reader", sql, &[]).await.unwrap();
    }

    // Unforced: refused, naming both, and nothing is gone.
    let refused = db.remove_app(&notes.id, false).await.unwrap_err();
    assert!(
        refused.message.contains("view reader.recent"),
        "{refused:?}"
    );
    assert!(refused.message.contains("moods"), "{refused:?}");
    // Forced: the column still refuses, and only it is named.
    let refused = db.remove_app(&notes.id, true).await.unwrap_err();
    assert!(
        refused
            .message
            .contains("column mood of table reader.moods"),
        "{refused:?}"
    );
    assert!(!refused.message.contains("recent"), "{refused:?}");
    let rows = db.query(r, "reader", "select body from recent", &[]).await;
    assert_eq!(rows.unwrap().rows, [[SqlValue::Text("first".into())]]);
    let rows = db
        .query(n, "notes", "select count(*) from items", &[])
        .await;
    assert_eq!(rows.unwrap().rows, [[SqlValue::Int(1)]]);
    // A refused removal leaves the app able to log in and work.
    db.execute(n, "notes", "insert into items values (2, 'second')", &[])
        .await
        .unwrap();

    // With the column gone, forced, the view goes along and is named; the
    // reader's own data stays.
    db.execute(r, "reader", "drop table moods", &[])
        .await
        .unwrap();
    let removed = db.remove_app(&notes.id, true).await.unwrap();
    assert_eq!(removed.dropped, ["view reader.recent"]);
    assert_eq!(removed.schemas, ["notes"]);
    let gone = db.query(r, "reader", "select body from recent", &[]).await;
    assert!(gone.unwrap_err().message.contains("does not exist"));
    let rows = db.query(r, "reader", "select id from own", &[]).await;
    assert_eq!(rows.unwrap().rows, [[SqlValue::Int(7)]]);

    real.stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn what_an_app_owns_in_another_apps_schema_is_guarded_too() {
    let real = Real::start().await;
    let host = app("host", &["host"], &[]);
    let notes = app("notes", &["notes"], &[]);
    let db = real.database();
    let (h, n) = (Runner::App(&host), Runner::App(&notes));
    db.execute(n, "notes", "create table mine (id int8)", &[])
        .await
        .unwrap();
    // The host lends its schema; the app makes a table there and lets the
    // host build on it.
    let (host_role, notes_role) = (role_name(&host.id), role_name(&notes.id));
    let lend = format!("grant usage, create on schema host to \"{notes_role}\"");
    db.execute(h, "host", &lend, &[]).await.unwrap();
    for sql in [
        "create table host.lent (id int8 primary key)".to_string(),
        "insert into host.lent values (1)".to_string(),
        format!("grant select, references on host.lent to \"{host_role}\""),
    ] {
        db.execute(n, "notes", &sql, &[]).await.unwrap();
    }
    for sql in [
        "create view over_lent as select id from lent",
        "create table refs (id int8 references lent (id))",
        "insert into refs values (1)",
    ] {
        db.execute(h, "host", sql, &[]).await.unwrap();
    }

    // Unforced: both are named, and nothing is gone.
    let refused = db.remove_app(&notes.id, false).await.unwrap_err();
    assert!(
        refused.message.contains("view host.over_lent"),
        "{refused:?}"
    );
    assert!(refused.message.contains("refs"), "{refused:?}");
    // Forced: the foreign key still refuses.
    let refused = db.remove_app(&notes.id, true).await.unwrap_err();
    assert!(refused.message.contains("refs"), "{refused:?}");
    assert!(!refused.message.contains("over_lent"), "{refused:?}");
    let rows = db
        .query(h, "host", "select count(*) from over_lent", &[])
        .await;
    assert_eq!(rows.unwrap().rows, [[SqlValue::Int(1)]]);

    // Without the foreign key, forced: the view goes, named; the host's
    // own table and its row stay.
    let drop = "alter table refs drop constraint refs_id_fkey";
    db.execute(h, "host", drop, &[]).await.unwrap();
    let removed = db.remove_app(&notes.id, true).await.unwrap();
    assert_eq!(removed.dropped, ["view host.over_lent"]);
    let rows = db.query(h, "host", "select count(*) from refs", &[]).await;
    assert_eq!(rows.unwrap().rows, [[SqlValue::Int(1)]]);
    let gone = db.query(h, "host", "select count(*) from lent", &[]).await;
    assert!(gone.unwrap_err().message.contains("does not exist"));

    real.stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_role_kept_from_logging_in_logs_in_again_at_its_next_setup() {
    let real = Real::start().await;
    let notes = app("notes", &["notes"], &[]);
    let db = real.database();
    let n = Runner::App(&notes);
    db.execute(n, "notes", "create table items (id int8)", &[])
        .await
        .unwrap();
    // As a removal that stopped part way leaves it: no logging in.
    let admin = real.superuser().await;
    let role = role_name(&notes.id);
    admin
        .batch_execute(&format!("ALTER ROLE \"{role}\" NOLOGIN"))
        .await
        .unwrap();
    let login = "select rolcanlogin from pg_roles where rolname = $1";
    let can = |row: tokio_postgres::Row| row.get::<_, bool>(0);
    assert!(!can(admin.query_one(login, &[&role]).await.unwrap()));

    // Its next statement after its setup is forgotten sets it up again,
    // and it logs in.
    db.forget(&notes.id);
    let rows = db
        .query(n, "notes", "select count(*) from items", &[])
        .await;
    assert_eq!(rows.unwrap().rows, [[SqlValue::Int(0)]]);
    assert!(can(admin.query_one(login, &[&role]).await.unwrap()));
    // A connection opened afresh (another engine run, say) logs in.
    let fresh = real.database();
    let rows = fresh
        .query(n, "notes", "select count(*) from items", &[])
        .await;
    assert_eq!(rows.unwrap().rows, [[SqlValue::Int(0)]]);

    real.stack.shutdown().await;
}
