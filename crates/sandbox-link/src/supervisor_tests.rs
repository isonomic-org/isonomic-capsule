// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Hermetic: the host is scripted, the clock is moved by hand and every
//! backoff completes at once, noting how long it was asked to wait. Each
//! test waits only for the supervisor's next change.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use capsule_core::ManualClock;
use tokio::sync::broadcast;

use super::*;
use crate::testkit::ScriptedHost;
use crate::{ChildEnv, Limits, RunEntry, RunLog, SandboxChange};

struct Rig {
    host: Arc<ScriptedHost>,
    clock: Arc<ManualClock>,
    log: Arc<RunLog>,
    waits: Arc<Mutex<Vec<Duration>>>,
    supervisor: SandboxSupervisor,
    _dir: tempfile::TempDir,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(ScriptedHost::default());
    let clock = Arc::new(ManualClock::at(1_000));
    let log = RunLog::open(dir.path().join("runs.jsonl"), clock.clone()).unwrap();
    let log = Arc::new(log);
    let waits = Arc::new(Mutex::new(Vec::new()));
    let asked = Arc::clone(&waits);
    let sleep: Sleep = Arc::new(move |wait| {
        asked.lock().unwrap().push(wait);
        Box::pin(std::future::ready(()))
    });
    let supervisor = SandboxSupervisor::new(host.clone(), log.clone(), clock.clone(), sleep);
    // No start reaches its limit unless a test says so.
    supervisor.set_start_deadline(Arc::new(|_| Box::pin(std::future::pending())));
    Rig {
        host,
        clock,
        log,
        waits,
        supervisor,
        _dir: dir,
    }
}

fn spec(owner: &str) -> SandboxSpec {
    SandboxSpec {
        owner: owner.into(),
        image: "sha256:00".into(),
        env: ChildEnv::minimal(),
        limits: Limits::default(),
        workspace: None,
    }
}

async fn next(rx: &mut broadcast::Receiver<SandboxChange>) -> SandboxState {
    rx.recv().await.unwrap().state
}

fn running(id: &str) -> SandboxState {
    SandboxState::Running {
        id: SandboxId(id.into()),
    }
}

fn restarting(after_secs: u64, reason: &str) -> SandboxState {
    SandboxState::Restarting {
        after_secs,
        reason: reason.into(),
    }
}

#[tokio::test]
async fn a_sandbox_that_ends_is_started_again_after_the_backoff() {
    let rig = rig();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    assert_eq!(next(&mut rx).await, running("sbx-1"));
    rig.host.end(&SandboxId("sbx-1".into()), "it crashed");
    assert_eq!(next(&mut rx).await, restarting(1, "it crashed"));
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 1 });
    assert_eq!(next(&mut rx).await, running("sbx-2"));
    assert_eq!(*rig.waits.lock().unwrap(), [Duration::from_secs(1)]);
    assert_eq!(rig.host.live(), [SandboxId("sbx-2".into())]);
    assert_eq!(rig.host.started().len(), 2);
    assert_eq!(rig.host.started()[1], spec("task_1"));
}

#[tokio::test]
async fn too_many_failures_leave_it_degraded() {
    let rig = rig();
    rig.host.refuse_next(100);
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    let mut after = Vec::new();
    let reason = loop {
        match next(&mut rx).await {
            SandboxState::Restarting { after_secs, .. } => after.push(after_secs),
            SandboxState::Degraded { reason } => break reason,
            SandboxState::Starting { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    };
    // Five restarts on the doubling backoff; the sixth failure inside the
    // window trips the breaker.
    assert_eq!(after, [1, 2, 4, 8, 16]);
    assert!(reason.contains("would not boot"), "{reason}");
    assert_eq!(rig.host.started().len(), 6);
    assert_eq!(
        rig.supervisor.state("task_1"),
        Some(SandboxState::Degraded { reason })
    );
    // Degraded is not kept: the engine may start it again.
    rig.host.refuse_next(0);
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    assert_eq!(next(&mut rx).await, running("sbx-7"));
}

#[tokio::test]
async fn failures_outside_the_window_do_not_trip_the_breaker() {
    let rig = rig();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    for i in 1..=8 {
        let id = format!("sbx-{i}");
        assert!(matches!(next(&mut rx).await, SandboxState::Starting { .. }));
        assert_eq!(next(&mut rx).await, running(&id));
        // Each failure comes after the window of the one before.
        rig.clock.advance(RESTART_WINDOW.as_secs() as i64 / 2 + 1);
        rig.host.end(&SandboxId(id), "it crashed");
        // Each ran past a healthy run, so the backoff starts over.
        assert_eq!(next(&mut rx).await, restarting(1, "it crashed"));
    }
}

#[tokio::test]
async fn a_healthy_run_starts_the_backoff_over() {
    let rig = rig();
    rig.host.refuse_next(2);
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    let mut seen = Vec::new();
    loop {
        let state = next(&mut rx).await;
        let up = matches!(state, SandboxState::Running { .. });
        seen.push(state);
        if up {
            break;
        }
    }
    assert!(seen.contains(&restarting(
        2,
        "sandbox unavailable: the image would not boot"
    )));
    rig.clock.advance(HEALTHY_RUN.as_secs() as i64);
    rig.host.end(&SandboxId("sbx-3".into()), "it crashed");
    assert_eq!(next(&mut rx).await, restarting(1, "it crashed"));
}

#[tokio::test]
async fn stop_stops_the_sandbox_through_the_host() {
    let rig = rig();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    assert_eq!(next(&mut rx).await, running("sbx-1"));
    // One sandbox per owner.
    assert_eq!(
        rig.supervisor.start(spec("task_1")),
        Err(SupervisorError::Already("task_1".into()))
    );
    assert!(rig.supervisor.stop("task_1").await);
    assert_eq!(next(&mut rx).await, SandboxState::Stopped);
    assert_eq!(rig.host.stopped(), [SandboxId("sbx-1".into())]);
    assert!(rig.host.live().is_empty());
    assert_eq!(rig.supervisor.state("task_1"), Some(SandboxState::Stopped));
    assert!(!rig.supervisor.stop("task_1").await);
    assert!(!rig.supervisor.stop("nobody").await);
}

/// Yield until `cond` holds; fail if it has not within a minute (a bound
/// for a stuck test, never waited out by one that passes).
async fn until(what: &str, cond: impl Fn() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(60), async {
        while !cond() {
            tokio::task::yield_now().await;
        }
    });
    waited
        .await
        .unwrap_or_else(|_| panic!("{what} did not happen"));
}

/// A stop during a start does not wait for it. The start is seen through
/// on its own, and the sandbox it made is stopped, never left running
/// unwatched.
#[tokio::test]
async fn a_stop_during_a_start_stops_what_the_start_made() {
    let rig = rig();
    rig.host.hold_starts();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    // The start hangs: the stop returns all the same.
    assert!(rig.supervisor.stop("task_1").await);
    assert_eq!(next(&mut rx).await, SandboxState::Stopped);
    assert!(rig.host.stopped().is_empty());
    // Until that start is through, the owner is not started again.
    assert_eq!(
        rig.supervisor.start(spec("task_1")),
        Err(SupervisorError::Already("task_1".into()))
    );
    rig.host.release_starts();
    let made = [SandboxId("sbx-1".into())];
    until("what the start made to be stopped", || {
        rig.host.stopped() == made
    })
    .await;
    assert!(rig.host.live().is_empty());
    rig.supervisor.settled("task_1").await;
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    assert_eq!(next(&mut rx).await, running("sbx-2"));
}

#[tokio::test]
async fn a_stop_during_a_start_that_fails_leaves_nothing_and_it_can_start_again() {
    let rig = rig();
    rig.host.hold_starts();
    rig.host.refuse_next(1);
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    assert!(rig.supervisor.stop("task_1").await);
    assert_eq!(next(&mut rx).await, SandboxState::Stopped);
    rig.host.release_starts();
    rig.supervisor.settled("task_1").await;
    assert_eq!(rig.host.started().len(), 1);
    assert!(rig.host.stopped().is_empty());
    assert!(rig.host.live().is_empty());
    assert_eq!(rig.supervisor.state("task_1"), Some(SandboxState::Stopped));
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    assert_eq!(next(&mut rx).await, running("sbx-2"));
}

#[tokio::test]
async fn a_start_that_takes_too_long_leaves_it_degraded() {
    let rig = rig();
    let (fire, fired) = tokio::sync::watch::channel(false);
    let clock = rig.clock.clone();
    rig.supervisor.set_start_deadline(Arc::new(move |limit| {
        let (mut fired, clock) = (fired.clone(), clock.clone());
        Box::pin(async move {
            let _ = fired.wait_for(|f| *f).await;
            clock.advance(limit.as_secs() as i64);
        })
    }));
    rig.host.hold_starts();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    fire.send(true).unwrap();
    let late = format!("it did not start within {} s", START_LIMIT.as_secs());
    assert_eq!(next(&mut rx).await, SandboxState::Degraded { reason: late });
    // The host is not asked again while that start hangs.
    assert_eq!(rig.host.started().len(), 0);
    assert_eq!(
        rig.supervisor.start(spec("task_1")),
        Err(SupervisorError::Already("task_1".into()))
    );
    // Once it is through, what it made is stopped, and the engine may
    // start the owner again.
    rig.host.release_starts();
    let made = [SandboxId("sbx-1".into())];
    until("what the start made to be stopped", || {
        rig.host.stopped() == made
    })
    .await;
    assert!(rig.host.live().is_empty());
    rig.supervisor
        .set_start_deadline(Arc::new(|_| Box::pin(std::future::pending())));
    rig.supervisor.settled("task_1").await;
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    assert_eq!(next(&mut rx).await, running("sbx-2"));
}

#[tokio::test]
async fn a_change_the_run_log_cannot_keep_is_not_noted() {
    let rig = rig();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    assert_eq!(next(&mut rx).await, running("sbx-1"));
    // The run log's folder is gone: nothing more can be written.
    std::fs::remove_dir_all(rig._dir.path()).unwrap();
    rig.host.end(&SandboxId("sbx-1".into()), "it crashed");
    until("the restart", || rig.host.started().len() == 2).await;
    assert_eq!(rig.supervisor.state("task_1"), Some(running("sbx-1")));
    assert!(rx.try_recv().is_err(), "an unkept change was told");
}

#[tokio::test]
async fn stop_all_stops_every_owner() {
    let rig = rig();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("a")).unwrap();
    rig.supervisor.start(spec("b")).unwrap();
    let mut up = 0;
    while up < 2 {
        if matches!(next(&mut rx).await, SandboxState::Running { .. }) {
            up += 1;
        }
    }
    rig.supervisor.stop_all().await;
    assert!(rig.host.live().is_empty());
    assert_eq!(rig.host.stopped().len(), 2);
    assert_eq!(rig.supervisor.state("a"), Some(SandboxState::Stopped));
    assert_eq!(rig.supervisor.state("b"), Some(SandboxState::Stopped));
}

/// A deadline the test ends by sending `true`.
fn deadline() -> (tokio::sync::watch::Sender<bool>, Sleep) {
    let (fire, fired) = tokio::sync::watch::channel(false);
    let wait: Sleep = Arc::new(move |_| {
        let mut fired = fired.clone();
        Box::pin(async move {
            let _ = fired.wait_for(|f| *f).await;
        })
    });
    (fire, wait)
}

#[tokio::test]
async fn stop_all_waits_for_a_start_still_being_seen_through() {
    let rig = rig();
    rig.host.hold_starts();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    let supervisor = rig.supervisor.clone();
    let all = tokio::spawn(async move { supervisor.stop_all().await });
    assert_eq!(next(&mut rx).await, SandboxState::Stopped);
    assert!(!all.is_finished());
    rig.host.release_starts();
    all.await.unwrap();
    // What the start made is stopped by then, not left to the host.
    assert_eq!(rig.host.stopped(), [SandboxId("sbx-1".into())]);
    assert!(rig.host.live().is_empty());
}

#[tokio::test]
async fn stop_all_leaves_a_start_that_never_ends_at_its_limit() {
    let rig = rig();
    rig.host.hold_starts();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    assert_eq!(next(&mut rx).await, SandboxState::Starting { attempt: 0 });
    let (fire, wait) = deadline();
    assert!(rig.supervisor.stop("task_1").await);
    rig.supervisor.set_start_deadline(wait);
    fire.send(true).unwrap();
    rig.supervisor.stop_all().await;
    assert!(rig.supervisor.is_starting("task_1"));
}

#[tokio::test]
async fn every_change_is_in_the_run_log_before_it_is_told() {
    let rig = rig();
    let mut rx = rig.supervisor.subscribe();
    rig.supervisor.start(spec("task_1")).unwrap();
    for _ in 0..2 {
        let change = rx.recv().await.unwrap();
        // The supervisor may have gone on and logged the next change too.
        let logged = rig.log.entries().unwrap();
        assert!(
            logged.contains(&RunEntry::Sandbox(change.clone())),
            "{logged:?}"
        );
        assert_eq!(change.at, 1_000);
        assert_eq!(change.owner, "task_1");
    }
    let line = serde_json::to_value(&rig.log.entries().unwrap()[1]).unwrap();
    assert_eq!(
        line,
        serde_json::json!({
            "kind": "sandbox", "at": 1000, "owner": "task_1",
            "state": "running", "id": "sbx-1",
        })
    );
}
