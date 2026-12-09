// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What running live queries again costs, on a real server: N apps, each
//! with M live queries over its own table, and each but the first listing
//! the previous app's schema for reading. Writes come at a steady rate,
//! round the apps in turn; after each, the live queries it concerns run
//! again at once, as the broker runs them, either every one of them or only
//! those `Written::concerns_scoped` names. Prints a table of wall time and
//! queries run per write. A measurement, not a check: it asserts only that
//! every query ran.
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test --release -p appdb \
//!         --test real_rerun_cost -- --ignored --nocapture

#[allow(dead_code)]
mod real_support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use appdb::{Database, PgDatabase, Runner, Written};
use isonomic_proto::Manifest;
use real_support::{app, Real};
use tokio::task::JoinSet;

/// The cases: apps, and live queries per app.
const CASES: [(usize, usize); 4] = [(5, 10), (5, 50), (20, 10), (20, 50)];
/// Writes per run, and the time between them.
const WRITES: usize = 40;
const EVERY: Duration = Duration::from_millis(50);

fn schema(n: usize) -> String {
    format!("s{n}")
}

/// The apps, each set up with its table, in order so that each one's read
/// of the previous app's schema can be granted.
async fn apps(db: &PgDatabase, count: usize) -> Vec<Arc<Manifest>> {
    let mut apps = Vec::new();
    for n in 0..count {
        let reads = match n {
            0 => vec![],
            _ => vec![schema(n - 1)],
        };
        let reads: Vec<&str> = reads.iter().map(String::as_str).collect();
        let manifest = Arc::new(app(&format!("bench{n}"), &[&schema(n)], &reads));
        let create = "create table items (id int8)";
        db.execute(Runner::App(&manifest), &schema(n), create, &[])
            .await
            .unwrap();
        apps.push(manifest);
    }
    apps
}

/// What one run measured.
struct Measured {
    wall: Duration,
    worst: Duration,
    queries: usize,
}

/// `WRITES` writes, one every `EVERY`; each write's reruns start as soon
/// as it has committed and run alongside the next writes.
async fn run(
    db: &Arc<PgDatabase>,
    apps: &[Arc<Manifest>],
    per_app: usize,
    scoped: bool,
) -> Measured {
    let mut written = db.written();
    let mut tick = tokio::time::interval(EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut writes = JoinSet::new();
    let start = Instant::now();
    for w in 0..WRITES {
        tick.tick().await;
        let writer = &apps[w % apps.len()];
        let insert = format!("insert into items values ({w})");
        db.execute(Runner::App(writer), &schema(w % apps.len()), &insert, &[])
            .await
            .unwrap();
        let write: Written = written.recv().await.unwrap();
        let mut reruns = JoinSet::new();
        for (n, reader) in apps.iter().enumerate() {
            if scoped && !write.concerns_scoped(Some(reader)) {
                continue;
            }
            for k in 0..per_app {
                let (db, reader) = (Arc::clone(db), Arc::clone(reader));
                let sql = format!("select count(*) from items where id % {per_app} = {k}");
                reruns.spawn(async move {
                    db.query(Runner::App(&reader), &schema(n), &sql, &[])
                        .await
                        .unwrap();
                });
            }
        }
        let began = Instant::now();
        writes.spawn(async move {
            let queries = reruns.len();
            while let Some(done) = reruns.join_next().await {
                done.unwrap();
            }
            (began.elapsed(), queries)
        });
    }
    let (mut worst, mut queries) = (Duration::ZERO, 0);
    while let Some(done) = writes.join_next().await {
        let (took, ran) = done.unwrap();
        worst = worst.max(took);
        queries += ran;
    }
    Measured {
        wall: start.elapsed(),
        worst,
        queries,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement: needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn the_cost_of_running_live_queries_again() {
    let real = Real::start().await;
    let db = Arc::new(real.database());
    let most = CASES.iter().map(|(apps, _)| *apps).max().unwrap();
    let all = apps(&db, most).await;
    println!("{WRITES} writes, one every {} ms", EVERY.as_millis());
    println!("apps  queries/app  reruns  wall ms  worst write ms  queries/write");
    for (count, per_app) in CASES {
        for scoped in [false, true] {
            let measured = run(&db, &all[..count], per_app, scoped).await;
            let mode = if scoped { "scoped" } else { "every" };
            println!(
                "{count:>4}  {per_app:>11}  {mode:>6}  {:>7}  {:>14}  {:>13.1}",
                measured.wall.as_millis(),
                measured.worst.as_millis(),
                measured.queries as f64 / WRITES as f64,
            );
            if !scoped {
                assert_eq!(measured.queries, WRITES * count * per_app);
            }
        }
    }
    real.stack.shutdown().await;
}
