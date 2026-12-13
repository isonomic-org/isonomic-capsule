// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What each write says it may have changed, against a real server, when
//! an app writes through rights another app granted it. Not part of the
//! hermetic suite: it needs the server binaries and must not run as root.
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p appdb --test real_written -- --ignored

#[allow(dead_code)]
mod real_support;

use appdb::{role_name, Database, PgDatabase, Runner, Written};
use isonomic_proto::{Manifest, SqlValue};
use real_support::{app, Real};
use test_support::bound::within;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_write_through_granted_rights_counts_the_schema_it_changed() {
    let real = Real::start().await;
    let owner = app("owner", &["a"], &[]);
    let writer = app("writer", &["b"], &["a"]);
    let db = real.database();
    let (o, w) = (Runner::App(&owner), Runner::App(&writer));
    let create = "create table items (id int8 primary key)";
    db.execute(o, "a", create, &[]).await.unwrap();
    db.execute(w, "b", create, &[]).await.unwrap();
    let mut written = db.written();
    let by = |schemas: &[&str]| Written::App {
        app: writer.id.clone(),
        schemas: schemas
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into(),
        readers: Vec::new().into(),
    };

    // In its own schema: its own schemas only.
    db.execute(w, "b", "insert into items values (1)", &[])
        .await
        .unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        by(&["b"])
    );

    // The owner grants it inserts: the grant changes rights, so anything.
    // Its write into the owner's table then counts the owner's schema too,
    // and the owner's own writes count it as a reader.
    let grantee = format!("\"{}\"", role_name(&writer.id));
    let grant = format!("grant insert on items to {grantee}");
    db.execute(o, "a", &grant, &[]).await.unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    db.execute(w, "b", "insert into a.items values (1)", &[])
        .await
        .unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        by(&["a", "b"])
    );
    db.execute(o, "a", "insert into items values (2)", &[])
        .await
        .unwrap();
    let wrote = within("the next write to be told", written.recv())
        .await
        .unwrap();
    assert_eq!(wrote, owner_wrote(&owner, &writer));

    // A right whose changes the database does not count: anything.
    let grant = format!("grant truncate on items to {grantee}");
    db.execute(o, "a", &grant, &[]).await.unwrap();
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    db.execute(w, "b", "insert into items values (5)", &[])
        .await
        .unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    let revoke = format!("revoke truncate on items from {grantee}");
    db.execute(o, "a", &revoke, &[]).await.unwrap();
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();

    // Another app's function that runs with its owner's rights: anything.
    let function = "create function bump() returns void language sql security definer \
                    as 'insert into a.items values (99)'";
    db.execute(o, "a", function, &[]).await.unwrap();
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    db.execute(w, "b", "insert into items values (3)", &[])
        .await
        .unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        by(&["b"]),
        "not granted yet"
    );
    let grant = format!("grant execute on function bump() to {grantee}");
    db.execute(o, "a", &grant, &[]).await.unwrap();
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    db.execute(w, "b", "insert into items values (4)", &[])
        .await
        .unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );

    real.stack.shutdown().await;
}

/// What a write by the owner, in its own schema, says: the writer's
/// schema too, and the writer as a reader, as it lists the owner's schema
/// for reading and holds a right there, so a view of its own may show the
/// change.
fn owner_wrote(owner: &Manifest, writer: &Manifest) -> Written {
    Written::App {
        app: owner.id.clone(),
        schemas: vec!["a".to_string(), "b".to_string()].into(),
        readers: vec![writer.id.clone()].into(),
    }
}

/// The schemas and readers a write reached, or `None` for anything.
fn reach(write: Written) -> Option<(Vec<String>, Vec<String>)> {
    match write {
        Written::App {
            schemas, readers, ..
        } => Some((schemas.to_vec(), readers.to_vec())),
        Written::Any => None,
    }
}

/// Three apps, each with a table: the owner's `a.items`, and `own` in the
/// reader's schema `b` and the other app's `c`. Neither lists another's.
async fn three(real: &Real) -> (PgDatabase, [Manifest; 3]) {
    let apps = [
        app("owner", &["a"], &[]),
        app("reader", &["b"], &[]),
        app("other", &["c"], &[]),
    ];
    let db = real.database();
    let tables = [
        ("a", "items (id int8 primary key)"),
        ("b", "own (id int8)"),
        ("c", "own (id int8)"),
    ];
    for (app, (schema, table)) in apps.iter().zip(tables) {
        let create = format!("create table {table}");
        db.execute(Runner::App(app), schema, &create, &[])
            .await
            .unwrap();
    }
    (db, apps)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_write_counts_every_app_holding_a_right_on_what_it_wrote() {
    let real = Real::start().await;
    let (db, [owner, reader, other]) = three(&real).await;
    let (o, r) = (Runner::App(&owner), Runner::App(&reader));
    let mut written = db.written();
    let mut n = 0;
    let mut insert = || {
        n += 1;
        format!("insert into items values ({n})")
    };
    // The owner changes rights: anything, so every live query runs again.
    let rights = |text: String| {
        let db = &db;
        async move {
            db.execute(o, "a", &text, &[]).await.unwrap();
        }
    };
    let grantee = format!("\"{}\"", role_name(&reader.id));

    // Nothing granted yet: the owner's write is its own schema's alone.
    db.execute(o, "a", &insert(), &[]).await.unwrap();
    let write = within("the next write to be told", written.recv())
        .await
        .unwrap();
    assert!(!write.concerns_scoped(Some(&reader)));
    assert_eq!(reach(write).unwrap(), (vec!["a".into()], vec![]));

    // The owner lets the reader see its table; the reader makes a view.
    rights(format!("grant usage on schema a to {grantee}")).await;
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    rights(format!("grant select on items to {grantee}")).await;
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    let view = "create view seen as select count(*) as n from a.items";
    db.execute(r, "b", view, &[]).await.unwrap();
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    db.execute(o, "a", &insert(), &[]).await.unwrap();
    let write = within("the next write to be told", written.recv())
        .await
        .unwrap();
    assert!(write.concerns_scoped(Some(&reader)));
    assert!(!write.concerns_scoped(Some(&other)));
    let reached = (vec!["a".into(), "b".into()], vec![reader.id.clone()]);
    assert_eq!(reach(write).unwrap(), reached);

    // Without the schema's usage, the reader's view still reads the table,
    // and the reader is still concerned through its right on the table.
    rights(format!("revoke usage on schema a from {grantee}")).await;
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    db.execute(o, "a", &insert(), &[]).await.unwrap();
    assert!(within("the next write to be told", written.recv())
        .await
        .unwrap()
        .concerns_scoped(Some(&reader)));
    let rows = db.query(r, "b", "select n from seen", &[]).await.unwrap();
    assert_eq!(rows.rows, [[SqlValue::Int(3)]]);

    // Through a right on one column alone, and then on a function alone.
    rights(format!("revoke select on items from {grantee}")).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    rights(format!("grant select (id) on items to {grantee}")).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    db.execute(o, "a", &insert(), &[]).await.unwrap();
    assert!(within("the next write to be told", written.recv())
        .await
        .unwrap()
        .concerns_scoped(Some(&reader)));
    rights(format!("revoke select (id) on items from {grantee}")).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    let function = "create function counted() returns int8 language sql \
                    begin atomic select count(*) from a.items; end";
    rights(function.to_string()).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    rights(format!("grant execute on function counted() to {grantee}")).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    db.execute(o, "a", &insert(), &[]).await.unwrap();
    assert!(within("the next write to be told", written.recv())
        .await
        .unwrap()
        .concerns_scoped(Some(&reader)));

    // A right anyone holds, on the schema or on anything in it: anything.
    rights("grant execute on function counted() to public".into()).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    db.execute(o, "a", &insert(), &[]).await.unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    rights("revoke execute on function counted() from public".into()).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    rights("grant usage on schema a to public".into()).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    db.execute(o, "a", &insert(), &[]).await.unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );

    // Every right taken back: the reader is no longer concerned.
    rights(format!("revoke usage on schema a from public, {grantee}")).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    rights(format!(
        "revoke execute on function counted() from {grantee}"
    ))
    .await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    db.execute(o, "a", &insert(), &[]).await.unwrap();
    let write = within("the next write to be told", written.recv())
        .await
        .unwrap();
    assert!(!write.concerns_scoped(Some(&reader)));
    assert_eq!(reach(write).unwrap(), (vec!["a".into()], vec![]));

    real.stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_large_object_or_a_change_of_rights_or_objects_may_change_anything() {
    let real = Real::start().await;
    let (db, [owner, reader, _]) = three(&real).await;
    let o = Runner::App(&owner);
    let mut written = db.written();
    let wrote = |text: &str| {
        let (db, text) = (&db, text.to_string());
        async move {
            db.execute(o, "a", &text, &[]).await.unwrap();
        }
    };

    // A large object belongs to no schema: made, then written.
    wrote("select pg_catalog.lo_from_bytea(0, 'x')").await;
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    let put = "select pg_catalog.lo_put((select max(oid) from pg_catalog.pg_largeobject_metadata), 0, 'y')";
    wrote(put).await;
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );

    // Taking a right back, and dropping what another app's view reads, in
    // the same transaction as nothing else: anything.
    let grantee = format!("\"{}\"", role_name(&reader.id));
    wrote(&format!("grant select on items to {grantee}")).await;
    let _ = within("the next write to be told", written.recv())
        .await
        .unwrap();
    wrote(&format!("revoke select on items from {grantee}")).await;
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    wrote("alter default privileges in schema a grant select on tables to public").await;
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    wrote("drop table items cascade").await;
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );

    real.stack.shutdown().await;
}
