// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What each write says it may have changed, against a real server, when
//! an app writes through rights another app granted it. Not part of the
//! hermetic suite: it needs the server binaries and must not run as root.
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p appdb --test real_written -- --ignored

#[allow(dead_code)]
mod real_support;

use appdb::{role_name, Database, Runner, Written};
use real_support::{app, Real};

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
    };

    // In its own schema: its own schemas only.
    db.execute(w, "b", "insert into items values (1)", &[])
        .await
        .unwrap();
    assert_eq!(written.recv().await.unwrap(), by(&["b"]));

    // The owner grants it inserts: its write into the owner's table counts
    // the owner's schema too.
    let grantee = format!("\"{}\"", role_name(&writer.id));
    let grant = format!("grant insert on items to {grantee}");
    db.execute(o, "a", &grant, &[]).await.unwrap();
    assert_eq!(written.recv().await.unwrap().clone(), owner_wrote(&owner));
    db.execute(w, "b", "insert into a.items values (1)", &[])
        .await
        .unwrap();
    assert_eq!(written.recv().await.unwrap(), by(&["a", "b"]));

    // A right whose changes the database does not count: anything.
    let grant = format!("grant truncate on items to {grantee}");
    db.execute(o, "a", &grant, &[]).await.unwrap();
    let _ = written.recv().await.unwrap();
    db.execute(w, "b", "insert into items values (2)", &[])
        .await
        .unwrap();
    assert_eq!(written.recv().await.unwrap(), Written::Any);
    let revoke = format!("revoke truncate on items from {grantee}");
    db.execute(o, "a", &revoke, &[]).await.unwrap();
    let _ = written.recv().await.unwrap();

    // Another app's function that runs with its owner's rights: anything.
    let function = "create function bump() returns void language sql security definer \
                    as 'insert into a.items values (99)'";
    db.execute(o, "a", function, &[]).await.unwrap();
    let _ = written.recv().await.unwrap();
    db.execute(w, "b", "insert into items values (3)", &[])
        .await
        .unwrap();
    assert_eq!(written.recv().await.unwrap(), by(&["b"]), "not granted yet");
    let grant = format!("grant execute on function bump() to {grantee}");
    db.execute(o, "a", &grant, &[]).await.unwrap();
    let _ = written.recv().await.unwrap();
    db.execute(w, "b", "insert into items values (4)", &[])
        .await
        .unwrap();
    assert_eq!(written.recv().await.unwrap(), Written::Any);

    real.stack.shutdown().await;
}

/// What a write by the owner, in its own schema, says: the writer's
/// schema too, as the writer lists the owner's for reading and a view of
/// its own may show the change.
fn owner_wrote(owner: &isonomic_proto::Manifest) -> Written {
    Written::App {
        app: owner.id.clone(),
        schemas: vec!["a".to_string(), "b".to_string()].into(),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn a_write_counts_the_schemas_of_an_app_granted_usage_at_run_time() {
    let real = Real::start().await;
    let owner = app("owner", &["a"], &[]);
    let reader = app("reader", &["b"], &[]);
    let other = app("other", &["c"], &[]);
    let db = real.database();
    let (o, r) = (Runner::App(&owner), Runner::App(&reader));
    db.execute(o, "a", "create table items (id int8 primary key)", &[])
        .await
        .unwrap();
    db.execute(r, "b", "create table own (id int8)", &[])
        .await
        .unwrap();
    db.execute(Runner::App(&other), "c", "create table own (id int8)", &[])
        .await
        .unwrap();
    let mut written = db.written();
    let insert = |n: i64| format!("insert into items values ({n})");
    let schemas = |write: Written| match write {
        Written::App { schemas, .. } => Some(schemas.to_vec()),
        Written::Any => None,
    };

    // Nothing granted yet: the owner's write is its own schema's alone.
    db.execute(o, "a", &insert(1), &[]).await.unwrap();
    let write = written.recv().await.unwrap();
    assert!(!write.concerns_scoped(Some(&reader)));
    assert_eq!(schemas(write).unwrap(), ["a"]);

    // The owner lets the reader see its table; the reader makes a view.
    let grantee = format!("\"{}\"", role_name(&reader.id));
    let grant = format!("grant usage on schema a to {grantee}; grant select on items to {grantee}");
    db.batch(o, "a", &statements(&grant)).await.unwrap();
    let _ = written.recv().await.unwrap();
    let view = "create view seen as select count(*) as n from a.items";
    db.execute(r, "b", view, &[]).await.unwrap();
    let _ = written.recv().await.unwrap();
    db.execute(o, "a", &insert(2), &[]).await.unwrap();
    let write = written.recv().await.unwrap();
    assert!(write.concerns_scoped(Some(&reader)));
    assert!(!write.concerns_scoped(Some(&other)));
    assert_eq!(schemas(write).unwrap(), ["a", "b"]);

    // Everyone may read it: anything.
    db.execute(o, "a", "grant usage on schema a to public", &[])
        .await
        .unwrap();
    let _ = written.recv().await.unwrap();
    db.execute(o, "a", &insert(3), &[]).await.unwrap();
    assert_eq!(written.recv().await.unwrap(), Written::Any);

    // Taken back from both: the reader is no longer concerned.
    let revoke = format!("revoke usage on schema a from public, {grantee}");
    db.execute(o, "a", &revoke, &[]).await.unwrap();
    let _ = written.recv().await.unwrap();
    db.execute(o, "a", &insert(4), &[]).await.unwrap();
    let write = written.recv().await.unwrap();
    assert!(!write.concerns_scoped(Some(&reader)));
    assert_eq!(schemas(write).unwrap(), ["a"]);

    real.stack.shutdown().await;
}

fn statements(text: &str) -> Vec<isonomic_proto::sql::Statement> {
    text.split("; ")
        .map(|sql| isonomic_proto::sql::Statement {
            sql: sql.to_string(),
            params: vec![],
        })
        .collect()
}
