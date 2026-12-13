// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which role the window's statements run as, against a fake server that
//! speaks the real protocol: the role of the app that owns the schema, else
//! the role that owns nothing; never the engine's own. Hermetic.

#[allow(dead_code)]
mod support;

use appdb::{role_name, Database, PgDatabase, Runner, SHELL_ROLE};
use support::{FakeDatabase, PORT};

const ADMIN: &str = "isonomic";

fn rig() -> (tempfile::TempDir, FakeDatabase, PgDatabase) {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeDatabase::start(dir.path());
    let db = PgDatabase::new(server.dir(), PORT, ADMIN, "postgres");
    (dir, server, db)
}

/// The roles that ran `sql`.
fn ran_as(server: &FakeDatabase, sql: &str) -> Vec<String> {
    let ran = server.seen.ran.lock().unwrap();
    ran.iter()
        .filter(|(_, s)| s == sql)
        .map(|(role, _)| role.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_windows_statements_never_run_as_the_engines_role() {
    let (_dir, server, db) = rig();

    // No app owns the schema: the role that owns nothing runs it.
    let read = "select body from items";
    db.query(Runner::Shell, "public", read, &[]).await.unwrap();
    let write = "insert into items (body) values ('x')";
    db.execute(Runner::Shell, "public", write, &[])
        .await
        .unwrap();
    assert_eq!(ran_as(&server, read), [SHELL_ROLE]);
    assert_eq!(ran_as(&server, write), [SHELL_ROLE]);

    // An app owns it: that app's role runs it, with no more than its rights.
    let notes = role_name("com.isonomic.notes");
    *server.seen.owner.lock().unwrap() = Some(notes.clone());
    db.query(Runner::Shell, "notes", read, &[]).await.unwrap();
    let batch = [isonomic_proto::sql::Statement {
        sql: write.into(),
        params: vec![],
    }];
    db.batch(Runner::Shell, "notes", &batch).await.unwrap();
    assert_eq!(ran_as(&server, read), [SHELL_ROLE, notes.as_str()]);
    assert_eq!(ran_as(&server, write), [SHELL_ROLE, notes.as_str()]);

    // A role that is not an app's (the engine's own, say) is never taken.
    *server.seen.owner.lock().unwrap() = Some(ADMIN.into());
    db.query(Runner::Shell, "postgres", read, &[])
        .await
        .unwrap();
    assert_eq!(ran_as(&server, read).last().unwrap(), SHELL_ROLE);

    // The engine's role ran only its own setup and lookups.
    let ran = server.seen.ran.lock().unwrap();
    assert!(
        ran.iter()
            .filter(|(role, _)| role == ADMIN)
            .all(|(_, sql)| sql.contains("pg_")),
        "{ran:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_engines_own_connections_search_the_system_catalog_alone() {
    let (_dir, server, db) = rig();
    db.query(Runner::Shell, "public", "select 1", &[])
        .await
        .unwrap();
    let options = server.seen.options.lock().unwrap();
    assert_eq!(options[ADMIN], "-c search_path=pg_catalog");
    // Every other role has its statements and idle transactions cut short.
    let limits = "-c statement_timeout=60s -c idle_in_transaction_session_timeout=60s";
    assert_eq!(options[SHELL_ROLE], limits);
}
