// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where each schema lives, against a fake server that speaks the real
//! protocol: the window's statements find their owner from the placement,
//! each write says whose schemas it may have changed, and an app's data is
//! removed in steps that can run again. Hermetic.

#[allow(dead_code)]
mod support;

use appdb::{role_name, Database, PgDatabase, Runner, Written, APPS_DATABASE, SHELL_ROLE};
use isonomic_proto::manifest::Schema;
use isonomic_proto::{Capabilities, Manifest};
use support::{FakeDatabase, PORT};

const ADMIN: &str = "isonomic";
const READ: &str = "select body from items";
const WRITE: &str = "insert into items (body) values ('x')";
/// Text of the question whether a role exists, and of the one asking
/// which schemas a role owns.
const ROLE_EXISTS: &str = "FROM pg_roles WHERE rolname = $1";
const OWNED: &str = "WHERE n.nspowner = (SELECT oid";

fn app(name: &str, schemas: &[&str]) -> Manifest {
    Manifest {
        id: format!("com.isonomic.{name}"),
        name: name.into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities::default(),
        schemas: schemas
            .iter()
            .map(|s| Schema {
                name: s.to_string(),
            })
            .collect(),
    }
}

fn rig(records: &[Manifest]) -> (tempfile::TempDir, FakeDatabase, PgDatabase) {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeDatabase::start(dir.path());
    let db = PgDatabase::new(server.dir(), PORT, ADMIN, "postgres").placed(records);
    (dir, server, db)
}

/// How many times the owner of a schema was asked of the database.
fn lookups(server: &FakeDatabase) -> usize {
    let ran = server.seen.ran.lock().unwrap();
    ran.iter()
        .filter(|(_, sql)| sql.contains("rolsuper"))
        .count()
}

/// The role and database of each run of `sql`.
fn ran_in(server: &FakeDatabase, sql: &str) -> Vec<(String, String)> {
    let ran = server.seen.ran_in.lock().unwrap();
    ran.iter()
        .filter(|(_, _, text)| text == sql)
        .map(|(role, db, _)| (role.clone(), db.clone()))
        .collect()
}

/// Every statement the engine's own role sent, oldest first.
fn admin_ran(server: &FakeDatabase) -> Vec<(String, String)> {
    let ran = server.seen.ran_in.lock().unwrap();
    ran.iter()
        .filter(|(role, _, _)| role == ADMIN)
        .map(|(_, db, sql)| (db.clone(), sql.clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_windows_statements_find_their_owner_from_the_placement() {
    let notes = app("notes", &["notes"]);
    let (_dir, server, db) = rig(std::slice::from_ref(&notes));
    let role = role_name(&notes.id);
    *server.seen.owner.lock().unwrap() = Some(role.clone());

    // Placed from the records but not yet set up: the database is asked.
    db.query(Runner::Shell, "notes", READ, &[]).await.unwrap();
    assert_eq!(lookups(&server), 1);

    // Once the app has been set up, the window's statements in its schema
    // run as its role with no question and no connection of the engine's.
    db.execute(Runner::App(&notes), "notes", WRITE, &[])
        .await
        .unwrap();
    let admin_connections = server.opened(ADMIN);
    for _ in 0..3 {
        db.query(Runner::Shell, "notes", READ, &[]).await.unwrap();
    }
    assert_eq!(lookups(&server), 1);
    assert_eq!(server.opened(ADMIN), admin_connections);
    let apps = APPS_DATABASE.to_string();
    assert_eq!(ran_in(&server, READ), vec![(role.clone(), apps.clone()); 4]);
    assert_eq!(ran_in(&server, WRITE), [(role, apps)]);

    // A schema nobody is placed in is still asked, and runs as the role
    // that owns nothing when no app owns it.
    *server.seen.owner.lock().unwrap() = None;
    db.query(Runner::Shell, "loose", READ, &[]).await.unwrap();
    assert_eq!(lookups(&server), 2);
    let last = ran_in(&server, READ).pop().unwrap();
    assert_eq!(last, (SHELL_ROLE.to_string(), APPS_DATABASE.to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_write_says_whose_schemas_it_may_have_changed() {
    let notes = app("notes", &["notes", "drafts"]);
    let (_dir, _server, db) = rig(&[]);
    let mut written = db.written();
    db.execute(Runner::App(&notes), "notes", WRITE, &[])
        .await
        .unwrap();
    let by_notes = Written::App {
        app: notes.id.clone(),
        schemas: vec!["drafts".to_string(), "notes".to_string()].into(),
    };
    assert_eq!(written.recv().await.unwrap(), by_notes);

    // The window's write in the app's schema, as its role: the same.
    db.execute(Runner::Shell, "notes", WRITE, &[])
        .await
        .unwrap();
    assert_eq!(written.recv().await.unwrap(), by_notes);

    // The window's write anywhere else could have changed anything.
    db.execute(Runner::Shell, "loose", WRITE, &[])
        .await
        .unwrap();
    assert_eq!(written.recv().await.unwrap(), Written::Any);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_apps_data_is_removed_in_steps_that_can_run_again() {
    let notes = app("notes", &["notes"]);
    let (_dir, server, db) = rig(std::slice::from_ref(&notes));
    let role = role_name(&notes.id);
    db.execute(Runner::App(&notes), "notes", WRITE, &[])
        .await
        .unwrap();
    assert_eq!(server.opened(&role), 1);
    let mut written = db.written();

    // The role exists and owns `notes`; the drops fail the first time.
    // (The first text found answers: the schemas' question names
    // `pg_roles` too.)
    *server.seen.rows.lock().unwrap() = vec![
        (OWNED.into(), vec!["notes".into()]),
        (ROLE_EXISTS.into(), vec!["1".into()]),
    ];
    *server.seen.refuse.lock().unwrap() = Some("DROP OWNED".into());
    let before = admin_ran(&server).len();
    assert!(db.remove_app(&notes.id).await.is_err());
    // Still placed: the window's statements there need no question yet.
    let asked = lookups(&server);
    db.query(Runner::Shell, "notes", READ, &[]).await.unwrap();
    assert_eq!(lookups(&server), asked);

    // Run again, it finishes the job.
    *server.seen.refuse.lock().unwrap() = None;
    let failed = admin_ran(&server).len();
    db.remove_app(&notes.id).await.unwrap();
    let r = format!("\"{role}\"");
    let steps: Vec<String> = admin_ran(&server)[failed..]
        .iter()
        .map(|(database, sql)| {
            assert_eq!(database, APPS_DATABASE);
            sql.clone()
        })
        .collect();
    let expected = [
        "SELECT 1 FROM pg_roles WHERE rolname = $1".to_string(),
        format!("ALTER ROLE {r} NOLOGIN"),
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1".into(),
        "SELECT n.nspname::text FROM pg_namespace n\n     WHERE n.nspowner = (SELECT oid FROM pg_roles WHERE rolname = $1)".into(),
        format!(
            "DROP SCHEMA IF EXISTS \"notes\" CASCADE;DROP OWNED BY {r} CASCADE; DROP ROLE IF EXISTS {r};"
        ),
    ];
    assert_eq!(steps, expected);
    // The failed run took the same steps up to the drops.
    assert_eq!(admin_ran(&server)[before..failed].len(), expected.len());
    // Readers of its schemas are told, so their live queries run again.
    let removed = Written::App {
        app: notes.id.clone(),
        schemas: vec!["notes".to_string()].into(),
    };
    assert_eq!(written.recv().await.unwrap(), removed);

    // Its place is gone: the window's statements there are asked again.
    db.query(Runner::Shell, "notes", READ, &[]).await.unwrap();
    assert_eq!(lookups(&server), asked + 1);

    // Once the role is gone, another run finds nothing left to do.
    server.seen.rows.lock().unwrap().clear();
    let done = admin_ran(&server).len();
    db.remove_app(&notes.id).await.unwrap();
    let after: Vec<String> = admin_ran(&server)[done..]
        .iter()
        .map(|(_, sql)| sql.clone())
        .collect();
    assert_eq!(after, ["SELECT 1 FROM pg_roles WHERE rolname = $1"]);

    // Each run let its pooled connections go: the window's read between
    // the runs opened a second, and a later call opens a third.
    db.execute(Runner::App(&notes), "notes", WRITE, &[])
        .await
        .unwrap();
    assert_eq!(server.opened(&role), 3);
}
