// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The apps' database client against a fake server that speaks the real
//! protocol: connections pooled by role, statements kept on them, and
//! writes told from reads. Hermetic: no database is installed or started.

mod support;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use appdb::{role_name, Database, PgDatabase, Runner};
use isonomic_proto::{Capabilities, ErrorCode, Manifest, SqlValue};
use support::{FakeDatabase, PORT};
use tokio::sync::broadcast::error::TryRecvError;

/// Nothing here waits this long unless it is stuck.
const STUCK: Duration = Duration::from_secs(20);

fn app(name: &str) -> Manifest {
    Manifest {
        id: format!("com.isonomic.{name}"),
        name: name.into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities::default(),
        schemas: vec![],
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    server: FakeDatabase,
    db: Arc<PgDatabase>,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeDatabase::start(dir.path());
    let db = PgDatabase::new(server.dir(), PORT, "isonomic", "postgres");
    Rig {
        _dir: dir,
        server,
        db: Arc::new(db),
    }
}

async fn in_time<T>(what: &str, work: impl std::future::Future<Output = T>) -> T {
    match tokio::time::timeout(STUCK, work).await {
        Ok(done) => done,
        Err(_) => panic!("stuck: {what}"),
    }
}

impl Rig {
    /// Run `sql` as `app` in the background.
    fn spawn(&self, app: &Manifest, sql: &'static str) -> tokio::task::JoinHandle<bool> {
        let (db, app) = (Arc::clone(&self.db), app.clone());
        tokio::spawn(async move {
            db.query(Runner::App(&app), "main", sql, &[]).await.is_ok()
        })
    }

    async fn waiting(&self, count: usize) {
        in_time("statements to reach the server", async {
            while self.server.seen.waiting.load(Ordering::SeqCst) != count {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_apps_slow_statement_does_not_hold_up_another_app() {
    let rig = rig();
    let (slow, quick) = (app("slow"), app("quick"));
    let first = rig.spawn(&slow, "select slow, 1");
    rig.waiting(1).await;

    // Another app's statement runs while the slow one is still out.
    let rows = in_time(
        "another app's statement, behind a slow one",
        rig.db.query(Runner::App(&quick), "main", "select 1", &[]),
    )
    .await
    .unwrap();
    assert_eq!(rows.rows, [[SqlValue::Text("ok".into())]]);

    // So does the slow app's own next statement, on its second connection.
    let own = rig.db.query(Runner::App(&slow), "main", "select 2", &[]);
    in_time("the same app's next statement", own).await.unwrap();

    // With both of its connections out, its third waits for one of them.
    let second = rig.spawn(&slow, "select slow, 2");
    rig.waiting(2).await;
    let third = rig.spawn(&slow, "select 3");
    in_time(
        "another app, with one app's connections all out",
        rig.db.query(Runner::App(&quick), "main", "select 1", &[]),
    )
    .await
    .unwrap();
    assert_eq!(rig.server.ran("select 3"), 0, "no third connection");

    rig.server.release();
    for done in [first, second, third] {
        assert!(in_time("the released statements", done).await.unwrap());
    }
    assert_eq!(rig.server.opened(&role_name(&slow.id)), 2);
    assert_eq!(rig.server.opened(&role_name(&quick.id)), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_is_prepared_once_on_a_connection_and_kept() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let sql = "select body from items where id = $1";
    let id = [SqlValue::Text("1".into())];
    for _ in 0..3 {
        rig.db.query(n, "main", sql, &id).await.unwrap();
    }
    assert_eq!(rig.server.ran(sql), 3);
    assert_eq!(rig.server.parsed(sql), 1);

    // The same text in another schema names other tables: prepared again.
    rig.db.query(n, "other", sql, &id).await.unwrap();
    assert_eq!(rig.server.parsed(sql), 2);

    // The count of parameters is checked for a kept statement too.
    let wrong = rig.db.query(n, "main", sql, &[]).await.unwrap_err();
    assert_eq!(wrong.code, ErrorCode::SqlError);
    assert!(wrong.message.contains("takes 1 parameters, 0 were given"));
    assert_eq!(rig.server.ran(sql), 4, "the database was not asked");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_ticks_whichever_method_ran_it_and_a_read_does_not() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let mut written = rig.db.written();

    rig.db.query(n, "main", "select 1", &[]).await.unwrap();
    assert!(matches!(written.try_recv(), Err(TryRecvError::Empty)));

    let insert = "insert into items values (1)";
    assert_eq!(rig.db.execute(n, "main", insert, &[]).await.unwrap(), 1);
    assert!(written.try_recv().is_ok());
    assert!(matches!(written.try_recv(), Err(TryRecvError::Empty)));

    // Through the read method too: the statement decides, not the method.
    rig.db.query(n, "main", insert, &[]).await.unwrap();
    assert!(written.try_recv().is_ok());

    // And a read through the write method does not tick.
    rig.db.execute(n, "main", "select 1", &[]).await.unwrap();
    assert!(matches!(written.try_recv(), Err(TryRecvError::Empty)));

    let batch = [insert, "select 1"].map(|sql| isonomic_proto::sql::Statement {
        sql: sql.into(),
        params: vec![],
    });
    assert_eq!(rig.db.batch(n, "main", &batch).await.unwrap(), [1, 1]);
    assert!(written.try_recv().is_ok());
    assert!(matches!(written.try_recv(), Err(TryRecvError::Empty)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_statement_gone_stale_is_prepared_again_and_run() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let sql = "select stale from items";
    rig.db.query(n, "main", sql, &[]).await.unwrap();
    assert_eq!(rig.server.parsed(sql), 1);

    // The table it reads is altered: the kept statement is refused once.
    rig.server.seen.stale.store(true, Ordering::SeqCst);
    let rows = rig.db.query(n, "main", sql, &[]).await.unwrap();
    assert_eq!(rows.rows.len(), 1);
    assert_eq!(rig.server.parsed(sql), 2, "prepared afresh");
    assert_eq!(rig.server.ran(sql), 3, "refused once, then run again");

    // A statement prepared just now and refused is not run twice.
    rig.server.seen.stale.store(true, Ordering::SeqCst);
    let fresh = "select stale from others";
    let refused = rig.db.query(n, "main", fresh, &[]).await.unwrap_err();
    assert!(refused.message.contains("cached plan"), "{refused:?}");
    assert_eq!(rig.server.ran(fresh), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_for_want_of_a_privilege_is_never_run_again() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let sql = "delete from denied";
    for run in 1..=2 {
        let refused = rig.db.execute(n, "main", sql, &[]).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::SqlError);
        assert!(refused.message.contains("permission denied"));
        assert_eq!(rig.server.ran(sql), run);
    }
    // The refused transaction was rolled back; the connection is usable.
    rig.db.query(n, "main", "select 1", &[]).await.unwrap();
    assert_eq!(rig.server.opened(&role_name(&notes.id)), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_the_server_dropped_is_replaced() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    rig.db.query(n, "main", "select 1", &[]).await.unwrap();
    let lost = rig.db.query(n, "main", "select die", &[]).await;
    assert_eq!(lost.unwrap_err().code, ErrorCode::Internal);
    rig.db.query(n, "main", "select 1", &[]).await.unwrap();
    assert_eq!(rig.server.opened(&role_name(&notes.id)), 2);
}
