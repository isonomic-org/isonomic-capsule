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
        tokio::spawn(async move { db.query(Runner::App(&app), "main", sql, &[]).await.is_ok() })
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

fn statements<const N: usize>(sql: [&str; N]) -> [isonomic_proto::sql::Statement; N] {
    sql.map(|sql| isonomic_proto::sql::Statement {
        sql: sql.into(),
        params: vec![],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_with_a_stale_statement_is_run_again_whole_and_once() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let mut written = rig.db.written();
    let (insert, select) = ("insert into items values (1)", "select stale from items");
    let batch = statements([insert, select]);
    assert_eq!(rig.db.batch(n, "main", &batch).await.unwrap(), [1, 1]);
    assert!(written.try_recv().is_ok());

    // Its second statement, kept from the first run, is refused as stale
    // after the write before it ran: the try is rolled back, both are
    // prepared again and the batch runs from its start.
    rig.server.seen.stale.store(true, Ordering::SeqCst);
    assert_eq!(rig.db.batch(n, "main", &batch).await.unwrap(), [1, 1]);
    assert_eq!(rig.server.ran(insert), 3, "once, then twice for the rerun");
    assert_eq!(rig.server.ran(select), 3, "once, refused, run again");
    assert_eq!(
        (rig.server.parsed(insert), rig.server.parsed(select)),
        (2, 2)
    );
    // One batch, one tick: the try that was rolled back wrote nothing.
    assert!(written.try_recv().is_ok());
    assert!(matches!(written.try_recv(), Err(TryRecvError::Empty)));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_in_a_statement_prepared_just_now_reruns_nothing() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let kept = "insert into items values (1)";
    rig.db.execute(n, "main", kept, &[]).await.unwrap();

    // A syntax error after a kept statement in the same batch: the kept
    // one is not stale, and the batch is not run a second time.
    let batch = statements([kept, "select syntax error"]);
    let refused = rig.db.batch(n, "main", &batch).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::SqlError);
    assert!(refused.message.contains("syntax error"), "{refused:?}");
    assert_eq!(rig.server.ran(kept), 2, "once before, once in the batch");
    assert_eq!(rig.server.parsed(kept), 1, "still kept");

    // The same for a table that is not there, on its own and in a batch.
    rig.server.seen.gone.store(true, Ordering::SeqCst);
    let missing = "select gone from nowhere";
    let refused = rig.db.query(n, "main", missing, &[]).await.unwrap_err();
    assert!(refused.message.contains("does not exist"), "{refused:?}");
    let batch = statements([kept, missing]);
    rig.db.batch(n, "main", &batch).await.unwrap_err();
    assert_eq!(rig.server.ran(kept), 3);
    assert_eq!(rig.server.parsed(kept), 1);
    assert_eq!(rig.server.ran(missing), 0, "never prepared, never run");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_statement_whose_table_went_is_tried_afresh_once() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let sql = "select gone from items";
    rig.db.query(n, "main", sql, &[]).await.unwrap();

    // The table is dropped. The kept statement is refused; prepared
    // afresh it is refused again, and that is the answer.
    rig.server.seen.gone.store(true, Ordering::SeqCst);
    for refusals in 1..=2 {
        let refused = rig.db.query(n, "main", sql, &[]).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::SqlError);
        assert!(refused.message.contains("does not exist"), "{refused:?}");
        // Only the first refusal met a kept statement, and ran it.
        assert_eq!(rig.server.ran(sql), 2, "after {refusals} refusals");
    }
    rig.db.query(n, "main", "select 1", &[]).await.unwrap();
    assert_eq!(rig.server.opened(&role_name(&notes.id)), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_discards_its_prepared_statements_keeps_working() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let mut written = rig.db.written();
    let sql = "select body from items";
    rig.db.query(n, "main", sql, &[]).await.unwrap();

    // The statement that discards them is itself answered, and is told
    // from a write, though it ran with the question whether it wrote.
    rig.db
        .execute(n, "main", "deallocate all", &[])
        .await
        .unwrap();
    assert!(matches!(written.try_recv(), Err(TryRecvError::Empty)));

    // What the connection kept is gone on the server: prepared again.
    assert_eq!(
        rig.db.query(n, "main", sql, &[]).await.unwrap().rows.len(),
        1
    );
    assert_eq!(rig.server.parsed(sql), 2);
    assert_eq!(rig.server.ran(sql), 2, "the stale one never reached a run");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_keeps_sixty_four_statements_and_then_starts_over() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let sql = |i: usize| format!("select {i} from items");
    for i in 0..64 {
        rig.db.query(n, "main", &sql(i), &[]).await.unwrap();
    }
    // All sixty-four are kept: none is prepared a second time.
    for i in [0, 31, 63] {
        rig.db.query(n, "main", &sql(i), &[]).await.unwrap();
        assert_eq!(rig.server.parsed(&sql(i)), 1);
    }
    // The sixty-fifth makes the connection forget the rest and is kept.
    rig.db.query(n, "main", &sql(64), &[]).await.unwrap();
    for i in [64, 0] {
        rig.db.query(n, "main", &sql(i), &[]).await.unwrap();
    }
    assert_eq!(rig.server.parsed(&sql(64)), 1);
    assert_eq!(rig.server.parsed(&sql(0)), 2, "forgotten, prepared again");
    assert_eq!(rig.server.parsed(&sql(31)), 1, "not asked for since");
    assert_eq!(rig.server.opened(&role_name(&notes.id)), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn many_apps_never_hold_more_connections_than_the_limit() {
    let rig = rig();
    // More apps than there are places, each with a connection it keeps.
    let apps: Vec<Manifest> = (0..appdb::MAX_OPEN + 8)
        .map(|i| app(&format!("app{i}")))
        .collect();
    for app in &apps {
        let done = rig.db.query(Runner::App(app), "main", "select 1", &[]);
        in_time("an app's statement", done).await.unwrap();
    }
    let most = rig.server.seen.most_open.load(Ordering::SeqCst);
    // One more while the apps' database is first looked for.
    assert!(most <= appdb::MAX_OPEN + 1, "{most} open at once");
    // The apps reach their share of it: the engine's own places are kept.
    let share = appdb::MAX_OPEN - appdb::RESERVED;
    assert!(most >= share, "the apps' limit was reached: {most}");

    // The first app's connection was closed to make room; it gets another.
    let first = &apps[0];
    let again = rig.db.query(Runner::App(first), "main", "select 1", &[]);
    in_time("the first app again", again).await.unwrap();
    assert_eq!(rig.server.opened(&role_name(&first.id)), 2);

    // The server is started with room to spare beyond the engine's own.
    assert!(appdb::MAX_OPEN * 2 <= supervisor::postgres::MAX_CONNECTIONS as usize);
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
    let lost = lost.unwrap_err();
    assert_eq!(lost.code, ErrorCode::Internal);
    assert_eq!(lost.message, "the database is not available");
    rig.db.query(n, "main", "select 1", &[]).await.unwrap();
    assert_eq!(rig.server.opened(&role_name(&notes.id)), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_that_would_end_its_transaction_is_refused_before_it_runs() {
    use isonomic_proto::sql::Statement;
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let one = |sql: &str| Statement {
        sql: sql.into(),
        params: vec![],
    };
    let batch = [
        one("insert into items values (1)"),
        one("-- done\n commit"),
        one("insert into items values (2)"),
    ];
    let refused = rig.db.batch(n, "main", &batch).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::SqlError);
    assert!(refused.message.contains("transaction"), "{refused:?}");
    // Not one statement of it reached the server.
    assert_eq!(rig.server.ran("insert into items values (1)"), 0);
    assert_eq!(rig.server.parsed("insert into items values (1)"), 0);
    let alone = rig.db.execute(n, "main", "ROLLBACK", &[]).await;
    assert_eq!(alone.unwrap_err().code, ErrorCode::SqlError);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_stopped_by_a_time_limit_is_told_so_plainly() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let stopped = rig.db.query(n, "main", "select overtime", &[]).await;
    let stopped = stopped.unwrap_err();
    assert_eq!(stopped.code, ErrorCode::SqlError);
    assert_eq!(stopped.message, appdb::STATEMENT_STOPPED);

    // A cancel from elsewhere keeps the database's own words.
    let other = rig.db.query(n, "main", "select cancelled", &[]).await;
    let other = other.unwrap_err();
    assert_eq!(other.code, ErrorCode::SqlError);
    assert!(other.message.contains("user request"), "{other:?}");

    // The role's next call answers.
    let rows = rig.db.query(n, "main", "select 1", &[]).await.unwrap();
    assert_eq!(rows.rows, [[SqlValue::Text("ok".into())]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_timeout_database_error_is_told_so_plainly() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    let ended = rig.db.query(n, "main", "select idle_ended", &[]).await;
    let ended = ended.unwrap_err();
    assert_eq!(ended.code, ErrorCode::SqlError);
    assert_eq!(ended.message, appdb::IDLE_ENDED);
    let rows = rig.db.query(n, "main", "select 1", &[]).await.unwrap();
    assert_eq!(rows.rows, [[SqlValue::Text("ok".into())]]);
}
