// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A restart storm: a stand-in service that dies at once (or soon, or never
//! answers), first starts retried, no backoff, and several tasks starting,
//! stopping and resetting it at once for many rounds. Afterwards the
//! supervisor must have settled, every child it ran must be gone, and none
//! may be left a zombie.
//!
//! Each stand-in writes its pid to a file as it starts, so the test knows
//! every child there was. The readiness probe goes to a Unix socket in the
//! test's own folder that nobody listens on.
//!
//! These run real child processes against real timers, so they are not
//! part of the default suite:
//!
//!     cargo test -p supervisor --test restart_storm -- --ignored
//!
//! The zombie check reads `/proc`, so it runs on Linux only. Elsewhere the
//! test still checks that no child it ran is left (a zombie still answers
//! signal 0, so an unreaped child fails that check too), but it does not
//! look for zombies among this process's other children.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use supervisor::{Readiness, ServiceConfig, ServiceState, ServiceSupervisor};

const TASKS: u64 = 6;

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    test_support::write_executable(&path, body.as_bytes());
    path
}

fn config(dir: &Path, after_pid: &str) -> ServiceConfig {
    let pids = dir.join("pids");
    let body = format!("#!/bin/sh\necho $$ >> {}\n{after_pid}\n", pids.display());
    let mut config = ServiceConfig::new("storm", write_script(dir, "stand-in", &body));
    config.readiness = Readiness::RedisPing;
    config.socket = Some(dir.join("storm.sock"));
    config.start_timeout = Duration::from_millis(400);
    config.probe_interval = Duration::from_millis(10);
    config.steady_probe_interval = Duration::from_secs(3600);
    config.probe_timeout = Duration::from_millis(100);
    config.backoff = |_| Duration::ZERO;
    config.stop_grace = Duration::from_millis(200);
    config.retry_first_start = true;
    config
}

fn pids(dir: &Path) -> Vec<u32> {
    let text = std::fs::read_to_string(dir.join("pids")).unwrap_or_default();
    text.lines().filter_map(|l| l.trim().parse().ok()).collect()
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// This process's children that have exited and not been reaped.
#[cfg(target_os = "linux")]
fn zombies() -> Vec<u32> {
    let me = std::process::id().to_string();
    std::fs::read_dir("/proc")
        .expect("/proc is there on Linux")
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                return false;
            };
            // `pid (name) state ppid ...`: the name may hold spaces.
            let rest = stat.rsplit_once(')').map_or("", |(_, r)| r);
            let mut fields = rest.split_whitespace();
            fields.next() == Some("Z") && fields.next() == Some(me.as_str())
        })
        .collect()
}

/// Wait for `done`, polling: the limit only ends a test that has failed.
async fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    done()
}

fn settled(state: ServiceState) -> bool {
    matches!(state, ServiceState::Stopped | ServiceState::Degraded)
}

async fn storm(after_pid: &str, rounds: u64) {
    let dir = tempfile::tempdir().unwrap();
    let sup = std::sync::Arc::new(ServiceSupervisor::new(config(dir.path(), after_pid), None));
    let started = Instant::now();
    let tasks: Vec<_> = (0..TASKS)
        .map(|task| {
            let sup = std::sync::Arc::clone(&sup);
            tokio::spawn(async move {
                let mut state = task.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
                for round in 0..rounds {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    let op = async {
                        match state % 5 {
                            0 | 1 => drop(sup.start().await),
                            2 | 3 => sup.stop().await,
                            _ => sup.reset().await,
                        }
                    };
                    let what = format!("task {task} round {round} op {}", state % 5);
                    let done = tokio::time::timeout(Duration::from_secs(20), op).await;
                    assert!(done.is_ok(), "{what} hung");
                    for _ in 0..state % 3 {
                        tokio::task::yield_now().await;
                    }
                }
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    let ran = pids(dir.path());
    assert!(!ran.is_empty(), "the stand-in never ran");

    // Left alone, the supervisor settles: retries end at the breaker, a
    // stop ends everything.
    let calm = within(Duration::from_secs(20), || settled(sup.state())).await;
    assert!(calm, "still {:?} after the storm", sup.state());
    sup.stop().await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(sup.pid().await, None);

    let gone = within(Duration::from_secs(10), || ran.iter().all(|p| !alive(*p))).await;
    let left: Vec<_> = ran.iter().filter(|p| alive(**p)).collect();
    assert!(
        gone,
        "children still there (or zombies) after a stop: {left:?}"
    );
    #[cfg(target_os = "linux")]
    {
        let reaped = within(Duration::from_secs(10), || zombies().is_empty()).await;
        assert!(reaped, "zombies left: {:?}", zombies());
    }
    drop(sup);
    println!(
        "{} children over {TASKS} x {rounds} operations in {:?}",
        ran.len(),
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real children and timers; run by hand, see the module docs"]
async fn a_service_that_dies_at_once_settles_and_leaves_nothing() {
    storm("exit 1", 100).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real children and timers; run by hand, see the module docs"]
async fn a_service_that_dies_soon_settles_and_leaves_nothing() {
    storm("exec /bin/sleep 0.05", 25).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real children and timers; run by hand, see the module docs"]
async fn a_service_that_never_answers_settles_and_leaves_nothing() {
    storm("exec /bin/sleep 3600", 12).await;
}
