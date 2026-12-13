// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The apps' database under contention: many apps at once against the fake
//! server that speaks the real protocol, calls abandoned part way, and an
//! opt-in run against a real server.
//!
//!     cargo test -p appdb --test stress
//!     cargo test -p appdb --test stress -- --ignored
//!
//! The real-server test needs the server binaries and a non-root user:
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p appdb --test stress -- --ignored real_

#[allow(dead_code)]
mod support;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use appdb::{role_name, Database, PgDatabase, Runner};
use isonomic_proto::manifest::{Schema, SqlAccess};
use isonomic_proto::{Capabilities, Manifest, SqlValue};
use support::{FakeDatabase, PORT};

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
    /// Run `sql` as `app` in the background; whether it succeeded.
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

    fn most_open(&self) -> usize {
        self.server.seen.most_open.load(Ordering::SeqCst)
    }

    fn open(&self) -> usize {
        self.server.seen.open.load(Ordering::SeqCst)
    }
}

const APPS: usize = 60;
/// Apps whose first statement is slow: fewer than the limit, so the rest
/// always find a place.
const SLOW_APPS: usize = 20;

/// Sixty apps at once, a third of them holding a slow statement, then a
/// second wave of slow and quick statements mixed: every call answers.
async fn sixty_apps_at_once(rig: &Rig) {
    let apps: Vec<Manifest> = (0..APPS).map(|i| app(&format!("busy{i}"))).collect();

    // Every app is set up first, so setting one up needs no place later.
    let mut setup = Vec::new();
    for app in &apps {
        setup.push(rig.spawn(app, "select 0"));
    }
    for done in setup {
        assert!(in_time("an app's first statement", done).await.unwrap());
    }

    // A third of the apps each hold a connection with a slow statement.
    let slow: Vec<_> = apps[..SLOW_APPS]
        .iter()
        .map(|a| rig.spawn(a, "select slow, 1"))
        .collect();
    rig.waiting(SLOW_APPS).await;

    // Meanwhile every app, the slow ones too, runs several quick ones at
    // once, and so does the shell.
    let mut quick = Vec::new();
    for app in &apps {
        for sql in ["select 1", "select 2", "select 3"] {
            quick.push(rig.spawn(app, sql));
        }
    }
    let shell = {
        let db = Arc::clone(&rig.db);
        tokio::spawn(async move {
            db.query(Runner::Shell, "public", "select 1", &[])
                .await
                .is_ok()
        })
    };
    for done in quick {
        assert!(in_time("a quick statement behind slow ones", done)
            .await
            .unwrap());
    }
    assert!(in_time("the shell's statement", shell).await.unwrap());
    assert_eq!(rig.server.seen.waiting.load(Ordering::SeqCst), SLOW_APPS);
    assert_eq!(rig.server.ran("select 3"), APPS);

    rig.server.release();
    for done in slow {
        assert!(in_time("a released slow statement", done).await.unwrap());
    }

    // A second wave, released from the start: every app, slow and quick
    // statements mixed, more than the limit at once.
    let mut wave = Vec::new();
    for app in &apps {
        for sql in ["select slow, 2", "select 4", "select slow, 3", "select 5"] {
            wave.push(rig.spawn(app, sql));
        }
    }
    for done in wave {
        assert!(in_time("the second wave", done).await.unwrap());
    }
    let shell = rig.db.query(Runner::Shell, "public", "select 1", &[]);
    in_time("the shell after the waves", shell).await.unwrap();
    for app in &apps {
        let opened = rig.server.opened(&role_name(&app.id));
        assert!(opened >= 1, "{} never connected", app.id);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixty_apps_at_once_stay_under_the_limit_and_all_answer() {
    let rig = rig();
    sixty_apps_at_once(&rig).await;

    // Once the connections the pools closed are gone on the server too,
    // no more than the limit are open.
    in_time("closed connections to leave the server", async {
        while rig.open() > appdb::MAX_OPEN {
            tokio::task::yield_now().await;
        }
    })
    .await;
    // Never past the limit (see the test below), and well inside the room
    // the server is started with.
    let most = rig.most_open();
    let room = supervisor::postgres::MAX_CONNECTIONS as usize;
    assert!(
        most <= 2 * appdb::MAX_OPEN && most <= room,
        "{most} open at once"
    );
}

/// The pools count a connection until the server has seen it go, so even
/// under churn the server never sees more than the limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixty_apps_at_once_never_reach_the_server_past_the_limit() {
    let rig = rig();
    sixty_apps_at_once(&rig).await;
    // One more while the apps' database is first looked for.
    let most = rig.most_open();
    assert!(most <= appdb::MAX_OPEN + 1, "{most} open at once");
}

/// How often a call is abandoned part way, in the tests below.
const ROUNDS: usize = 25;

/// A call abandoned while its statement is still running on the server
/// must not hand that busy connection to the role's next call: the
/// connection is let go and the server asked to stop the statement.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_abandoned_mid_statement_does_not_hold_up_the_next() {
    let rig = rig();
    let notes = app("notes");
    let n = Runner::App(&notes);
    in_time(
        "a first statement",
        rig.db.query(n, "main", "select 0", &[]),
    )
    .await
    .unwrap();
    let baseline = rig.open();
    let seen = &rig.server.seen;

    for round in 0..ROUNDS {
        let slow = rig.spawn(&notes, "select slow, 1");
        in_time("the slow statement to start", async {
            while seen.started.load(Ordering::SeqCst) != round + 1 {
                tokio::task::yield_now().await;
            }
        })
        .await;
        slow.abort();
        assert!(slow.await.unwrap_err().is_cancelled());

        // The next call answers, whether or not the old statement has
        // stopped yet.
        let next = rig.db.query(n, "main", "select 1", &[]);
        let next = tokio::time::timeout(Duration::from_secs(5), next).await;
        let rows = next.unwrap_or_else(|_| panic!("round {round}: the next call waited"));
        assert_eq!(rows.unwrap().rows, [[SqlValue::Text("ok".into())]]);
    }

    // Every abandoned statement was stopped, and its connection closed.
    in_time("the abandoned statements to stop", async {
        while seen.cancelled.load(Ordering::SeqCst) != ROUNDS || rig.open() > baseline {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(seen.waiting.load(Ordering::SeqCst), 0);

    // No lease was lost: both of the role's turns are free.
    let (a, b) = (
        rig.spawn(&notes, "select slow, a"),
        rig.spawn(&notes, "select slow, b"),
    );
    rig.waiting(2).await;
    rig.server.release();
    assert!(in_time("the role's two turns", a).await.unwrap());
    assert!(in_time("the role's two turns", b).await.unwrap());
    let open = rig.open();
    assert!(
        open <= baseline + 1,
        "{open} connections open, {baseline} before"
    );
}

/// Calls abandoned at every point of their exchange with the server (the
/// lease, the transaction's start, the prepare, the run, the commit) leave
/// the role's pool whole: the next call answers, and both turns stay free.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn calls_abandoned_at_any_point_leave_the_pool_whole() {
    let rig = rig();
    rig.server.release();
    let notes = app("notes");
    let n = Runner::App(&notes);
    in_time(
        "a first statement",
        rig.db.query(n, "main", "select 0", &[]),
    )
    .await
    .unwrap();

    for round in 0..ROUNDS * 4 {
        let sql: &'static str = ["select 1", "insert into items values (1)"][round % 2];
        let call = rig.spawn(&notes, sql);
        // Abandon it after a varying number of turns of the scheduler.
        for _ in 0..round % 13 {
            tokio::task::yield_now().await;
        }
        call.abort();
        let _ = call.await;

        let next = rig.db.query(n, "main", "select 2", &[]);
        let rows = in_time("the call after an abandoned one", next).await;
        let rows = rows.unwrap_or_else(|e| panic!("round {round}: {e:?}"));
        assert_eq!(rows.rows, [[SqlValue::Text("ok".into())]]);
    }

    // Both turns are free: two calls at once both answer.
    let (a, b) = (
        rig.spawn(&notes, "select slow, a"),
        rig.spawn(&notes, "select slow, b"),
    );
    assert!(in_time("the role's first turn", a).await.unwrap());
    assert!(in_time("the role's second turn", b).await.unwrap());
    let opened = rig.server.opened(&role_name(&notes.id));
    assert!(opened <= 2 + ROUNDS * 4, "{opened} connections opened");
    assert!(rig.most_open() <= appdb::MAX_OPEN);
}

fn owner(name: &str, reads: &[String]) -> Manifest {
    Manifest {
        capabilities: Capabilities {
            sql: Some(SqlAccess {
                schemas: reads.to_vec(),
            }),
            ..Default::default()
        },
        schemas: vec![Schema { name: name.into() }],
        ..app(name)
    }
}

const WRITERS: usize = 16;
const INSERTS: i64 = 200;

fn count_of(rows: &isonomic_proto::Rows) -> i64 {
    match rows.rows.first().and_then(|r| r.first()) {
        Some(SqlValue::Int(n)) => *n,
        other => panic!("not a count: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn real_sixteen_apps_write_their_own_tables_at_once() {
    use capsule_core::{CapsulePaths, Profile, Tier};
    use supervisor::{postgres, ChildEnv, Stack};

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
    let db = Arc::new(PgDatabase::new(
        layout.socket_dir.clone(),
        postgres::SOCKET_PORT,
        postgres::SUPERUSER,
        postgres::DATABASE,
    ));

    let names: Vec<String> = (0..WRITERS).map(|i| format!("writer{i}")).collect();
    let writers: Vec<Manifest> = names.iter().map(|n| owner(n, &[])).collect();
    for (writer, name) in writers.iter().zip(&names) {
        let create = "create table items (id int8 primary key, body text)";
        db.execute(Runner::App(writer), name, create, &[])
            .await
            .unwrap();
    }
    let readers: Vec<Manifest> = (0..2)
        .map(|i| owner(&format!("reader{i}"), &names))
        .collect();

    let mut tasks = Vec::new();
    for (writer, name) in writers.iter().cloned().zip(names.iter().cloned()) {
        let db = Arc::clone(&db);
        tasks.push(tokio::spawn(async move {
            let mut each = Vec::new();
            for id in 0..INSERTS {
                let (db, writer, name) = (Arc::clone(&db), writer.clone(), name.clone());
                each.push(tokio::spawn(async move {
                    let w = Runner::App(&writer);
                    let insert = "insert into items (id, body) values ($1, $2)";
                    let params = [SqlValue::Int(id), SqlValue::Text(format!("item {id}"))];
                    assert_eq!(db.execute(w, &name, insert, &params).await.unwrap(), 1);
                    if id % 10 == 0 {
                        let count = "select count(*) from items";
                        let seen = count_of(&db.query(w, &name, count, &[]).await.unwrap());
                        assert!((1..=INSERTS).contains(&seen), "{name}: {seen}");
                    }
                }));
            }
            for one in each {
                one.await.unwrap();
            }
        }));
    }
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut reading = Vec::new();
    for reader in readers {
        let (db, names, done) = (Arc::clone(&db), names.clone(), Arc::clone(&done));
        reading.push(tokio::spawn(async move {
            let r = Runner::App(&reader);
            let mut last = vec![0; names.len()];
            let mut reads = 0;
            while !done.load(Ordering::SeqCst) || reads == 0 {
                for (i, name) in names.iter().enumerate() {
                    let sql = format!("select count(*) from {}.items", appdb::quote(name));
                    let own = reader.schemas[0].name.clone();
                    let seen = count_of(&db.query(r, &own, &sql, &[]).await.unwrap());
                    assert!(seen >= last[i] && seen <= INSERTS, "{name}: {seen}");
                    last[i] = seen;
                    reads += 1;
                }
            }
            reads
        }));
    }
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(120), task)
            .await
            .expect("the writers finish")
            .unwrap();
    }
    done.store(true, Ordering::SeqCst);
    for reader in reading {
        let reads = tokio::time::timeout(Duration::from_secs(60), reader)
            .await
            .expect("the readers finish")
            .unwrap();
        assert!(reads > 0);
    }

    for (writer, name) in writers.iter().zip(&names) {
        let count = "select count(*) from items";
        let rows = db.query(Runner::App(writer), name, count, &[]).await;
        assert_eq!(count_of(&rows.unwrap()), INSERTS, "{name}");
    }
    let all = db
        .query(
            Runner::Shell,
            "public",
            "select count(*) from pg_stat_activity where datname = 'apps'",
            &[],
        )
        .await
        .unwrap();
    let open = count_of(&all);
    assert!(open as usize <= appdb::MAX_OPEN + 1, "{open} connections");

    stack.shutdown().await;
}
