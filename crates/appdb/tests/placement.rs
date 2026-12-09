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
use test_support::bound::within;

const ADMIN: &str = "isonomic";
const READ: &str = "select body from items";
const WRITE: &str = "insert into items (body) values ('x')";
/// Text of the question whether a role exists, and of the one asking
/// which schemas a role owns.
const ROLE_EXISTS: &str = "FROM pg_roles WHERE rolname = $1";
const OWNED: &str = "WHERE n.nspowner = (SELECT oid";
/// The start of the question what other apps made over its objects.
const DEPENDENTS: &str = "WITH RECURSIVE me AS";
/// The question what a write changed.
const TOUCHED: &str = "pg_stat_xact_user_tables";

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
    let (_dir, server, db) = rig(&[]);
    let mut written = db.written();
    db.execute(Runner::App(&notes), "notes", WRITE, &[])
        .await
        .unwrap();
    let by_notes = Written::App {
        app: notes.id.clone(),
        schemas: vec!["drafts".to_string(), "notes".to_string()].into(),
        readers: Vec::new().into(),
    };
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        by_notes
    );

    // The window's write in the app's schema, as its role: the same.
    db.execute(Runner::Shell, "notes", WRITE, &[])
        .await
        .unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        by_notes
    );

    // A write through rights another app granted counts that app's schema
    // too; one through a right whose changes are not counted, anything.
    *server.seen.rows.lock().unwrap() = vec![(TOUCHED.into(), vec!["s:other".into()])];
    db.execute(Runner::App(&notes), "notes", WRITE, &[])
        .await
        .unwrap();
    let with_other = Written::App {
        app: notes.id.clone(),
        schemas: vec!["drafts".into(), "notes".into(), "other".into()].into(),
        readers: Vec::new().into(),
    };
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        with_other
    );
    *server.seen.rows.lock().unwrap() = vec![(TOUCHED.into(), vec!["any".into()])];
    db.execute(Runner::App(&notes), "notes", WRITE, &[])
        .await
        .unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
    server.seen.rows.lock().unwrap().clear();

    // The window's write anywhere else could have changed anything.
    db.execute(Runner::Shell, "loose", WRITE, &[])
        .await
        .unwrap();
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_counts_each_app_granted_a_right_on_what_it_wrote() {
    let notes = app("notes", &["notes"]);
    let reader = app("reader", &["reader"]);
    let (_dir, server, db) = rig(&[notes.clone(), reader.clone()]);
    let mut written = db.written();
    let write = |usage: Vec<String>| {
        *server.seen.rows.lock().unwrap() = vec![(TOUCHED.into(), usage)];
        let db = &db;
        let notes = &notes;
        async move {
            db.execute(Runner::App(notes), "notes", WRITE, &[])
                .await
                .unwrap()
        }
    };
    let texts = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let reached = |names: &[&str], readers: &[&str]| Written::App {
        app: notes.id.clone(),
        schemas: texts(names).into(),
        readers: texts(readers).into(),
    };
    let schemas = |names: &[&str]| reached(names, &[]);
    let granted = |schema: &str, role: &str| format!("g:{}:{schema}{role}", schema.len());

    // The reader holds a right on the written schema: it is a reader, and
    // its own schemas count.
    write(vec![granted("notes", &role_name(&reader.id))]).await;
    let after = written.recv().await.unwrap();
    assert_eq!(after, reached(&["notes", "reader"], &[&reader.id]));
    assert!(after.concerns_scoped(Some(&reader)));
    // On a schema not written, or taken back: only the writer's own.
    write(vec![granted("elsewhere", &role_name(&reader.id))]).await;
    assert_eq!(written.recv().await.unwrap(), schemas(&["notes"]));
    write(vec![]).await;
    let after = written.recv().await.unwrap();
    assert!(!after.concerns_scoped(Some(&reader)));
    // Everyone, or a role no app is placed with: anything.
    write(vec![granted("notes", "")]).await;
    assert_eq!(written.recv().await.unwrap(), Written::Any);
    write(vec![granted("notes", "stranger")]).await;
    assert_eq!(written.recv().await.unwrap(), Written::Any);
    server.seen.rows.lock().unwrap().clear();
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
    assert!(db.remove_app(&notes.id, false).await.is_err());
    // Still placed: the window's statements there need no question yet.
    let asked = lookups(&server);
    db.query(Runner::Shell, "notes", READ, &[]).await.unwrap();
    assert_eq!(lookups(&server), asked);

    // Run again, it starts over from what is left and completes.
    *server.seen.refuse.lock().unwrap() = None;
    let failed = admin_ran(&server).len();
    db.remove_app(&notes.id, false).await.unwrap();
    let r = format!("\"{role}\"");
    let steps = |from: usize, to: usize| -> Vec<String> {
        admin_ran(&server)[from..to]
            .iter()
            .map(|(database, sql)| {
                assert_eq!(database, APPS_DATABASE);
                // The failed run's rollback may reach the server late.
                match sql.starts_with(DEPENDENTS) {
                    true => "(what depends on its objects)".to_string(),
                    false => sql.clone(),
                }
            })
            .filter(|sql| sql != "ROLLBACK")
            .collect()
    };
    let expected = [
        "SELECT 1 FROM pg_roles WHERE rolname = $1".to_string(),
        "(what depends on its objects)".into(),
        format!("ALTER ROLE {r} NOLOGIN"),
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1".into(),
        "START TRANSACTION".into(),
        "SELECT n.nspname::text FROM pg_namespace n\n     WHERE n.nspowner = (SELECT oid FROM pg_roles WHERE rolname = $1)".into(),
        "(what depends on its objects)".into(),
        format!(
            "DROP SCHEMA IF EXISTS \"notes\" CASCADE;DROP OWNED BY {r} CASCADE; DROP ROLE IF EXISTS {r};"
        ),
        "COMMIT".into(),
    ];
    let end = admin_ran(&server).len();
    assert_eq!(steps(failed, end), expected);
    // The failed run took the same steps up to the drops, and no further,
    // and then let the role log in again.
    let last = expected.len() - 1;
    let mut failed_steps = expected[..last].to_vec();
    failed_steps.push(format!("ALTER ROLE {r} LOGIN"));
    assert_eq!(steps(before, failed), failed_steps);
    // Every live query is told it may have changed: who could read the
    // app's schemas is gone with them.
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );

    // Its place is gone: the window's statements there are asked again.
    db.query(Runner::Shell, "notes", READ, &[]).await.unwrap();
    assert_eq!(lookups(&server), asked + 1);

    // Once the role is gone, another run finds nothing left to do.
    server.seen.rows.lock().unwrap().clear();
    let done = admin_ran(&server).len();
    db.remove_app(&notes.id, false).await.unwrap();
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

#[tokio::test(flavor = "multi_thread")]
async fn what_other_apps_made_over_its_objects_is_never_dropped_unasked() {
    let notes = app("notes", &["notes"]);
    let (_dir, server, db) = rig(std::slice::from_ref(&notes));
    db.execute(Runner::App(&notes), "notes", WRITE, &[])
        .await
        .unwrap();
    let view = "view view reader.recent".to_string();
    let column = "other column mood of table reader.items".to_string();
    let script = |found: Vec<String>| {
        *server.seen.rows.lock().unwrap() = vec![
            (DEPENDENTS.into(), found),
            (OWNED.into(), vec!["notes".into()]),
            (ROLE_EXISTS.into(), vec!["1".into()]),
        ];
    };
    let drops = |server: &FakeDatabase| {
        let ran = server.seen.ran_in.lock().unwrap();
        ran.iter()
            .filter(|(_, _, sql)| sql.contains("DROP ROLE"))
            .count()
    };

    // Unforced, a dependent view refuses, named.
    script(vec![view.clone()]);
    let refused = db.remove_app(&notes.id, false).await.unwrap_err();
    assert!(
        refused.message.contains("view reader.recent"),
        "{refused:?}"
    );
    // Forced, a column of its type still refuses, and only it is named.
    script(vec![column.clone(), view.clone()]);
    let refused = db.remove_app(&notes.id, true).await.unwrap_err();
    assert!(refused
        .message
        .contains("column mood of table reader.items"));
    assert!(!refused.message.contains("recent"), "{refused:?}");
    assert_eq!(drops(&server), 0, "nothing was dropped");

    // Forced, with only views and functions over it: they go along, named.
    let function = "function function reader.score(notes.mood)".to_string();
    script(vec![function, view]);
    let mut written = db.written();
    let removed = db.remove_app(&notes.id, true).await.unwrap();
    assert_eq!(
        removed.dropped,
        ["function reader.score(notes.mood)", "view reader.recent"]
    );
    assert_eq!(removed.schemas, ["notes"]);
    assert_eq!(drops(&server), 1);
    // Other apps' objects went too: any live query may see the change.
    assert_eq!(
        within("the next write to be told", written.recv())
            .await
            .unwrap(),
        Written::Any
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_refused_by_its_second_look_lets_the_app_log_in_again() {
    let notes = app("notes", &["notes"]);
    let (_dir, server, db) = rig(std::slice::from_ref(&notes));
    db.execute(Runner::App(&notes), "notes", WRITE, &[])
        .await
        .unwrap();
    *server.seen.rows.lock().unwrap() = vec![
        (OWNED.into(), vec!["notes".into()]),
        (ROLE_EXISTS.into(), vec!["1".into()]),
    ];
    // Something made over its objects between the two looks.
    let late = vec!["view view reader.late".to_string()];
    *server.seen.rows_in_tx.lock().unwrap() = vec![(DEPENDENTS.into(), late)];
    let before = admin_ran(&server).len();
    let refused = db.remove_app(&notes.id, false).await.unwrap_err();
    assert!(refused.message.contains("view reader.late"), "{refused:?}");
    let sent: Vec<String> = admin_ran(&server)[before..]
        .iter()
        .map(|(_, sql)| sql.clone())
        .collect();
    let r = format!("\"{}\"", role_name(&notes.id));
    let at = |what: &str| sent.iter().position(|sql| *sql == what);
    let (off, on) = (
        at(&format!("ALTER ROLE {r} NOLOGIN")),
        at(&format!("ALTER ROLE {r} LOGIN")),
    );
    assert!(off.unwrap() < on.unwrap(), "{sent:?}");
    assert!(!sent.iter().any(|sql| sql.contains("DROP")), "{sent:?}");
}
