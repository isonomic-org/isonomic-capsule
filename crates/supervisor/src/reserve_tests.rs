// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for a lazy start's RAM reservation (`stack.rs`): it is admitted
//! and held through the engine's ledger while the service starts, beside
//! other lazy starts and model loads, and ends when the start settles.
//! Services are shell stand-ins behind a fake protocol server that answers
//! only once a test lets it; the ledger runs on a manual clock over a fixed
//! machine.

use std::path::{Path, PathBuf};
use std::time::Duration;

use capsule_core::{FixedHardware, Hardware, ManualClock, Pressure, Profile, ProfileRamGate};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

use super::*;
use crate::bound::within;
use crate::probe::Readiness;

const GIB: u64 = 1 << 30;
const START: Duration = Duration::from_secs(3600);
/// A ledger over a machine with `free` bytes to give and no headroom, on a
/// clock the test moves.
fn ledger(free: u64) -> (Arc<RamLedger>, Arc<ManualClock>) {
    let hardware = FixedHardware(Hardware {
        total_memory_bytes: 64 * GIB,
        available_memory_bytes: free,
        pressure: Pressure::Normal,
    });
    let gate = ProfileRamGate::new(Profile::High, Arc::new(hardware)).with_headroom(0);
    let clock = Arc::new(ManualClock::at(1_000));
    let ledger = RamLedger::with_clock(Arc::new(gate), clock.clone());
    (Arc::new(ledger), clock)
}

/// Stand-in that stays up until stopped, or exits at once when `fail` is
/// set.
fn stand_in(dir: &Path, name: &str, fail: bool) -> PathBuf {
    let body = if fail {
        "#!/bin/sh\nexit 3\n"
    } else {
        "#!/bin/sh\ntrap 'exit 0' TERM\nwhile :; do sleep 0.05; done\n"
    };
    let path = dir.join(format!("{name}.sh"));
    test_support::write_executable(&path, body.as_bytes());
    path
}

/// A fake server that answers the readiness ping only once `open` is set:
/// until then the service stays Starting.
async fn held_pong() -> (u16, watch::Sender<bool>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (open, gate) = watch::channel(false);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut gate = gate.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 64];
                let _ = sock.read(&mut buf).await;
                if gate.wait_for(|open| *open).await.is_ok() {
                    let _ = sock.write_all(b"+PONG\r\n").await;
                }
            });
        }
    });
    (port, open)
}

/// A gated service of `bytes` whose readiness the returned sender holds.
async fn gated(
    stack: &mut Stack,
    dir: &Path,
    name: &str,
    bytes: u64,
    fail: bool,
) -> watch::Sender<bool> {
    let (config, open) = gated_config(dir, name, fail).await;
    stack.add_gated(name, config, bytes);
    open
}

/// The configuration `gated` adds, for a test that changes it first.
async fn gated_config(dir: &Path, name: &str, fail: bool) -> (ServiceConfig, watch::Sender<bool>) {
    let (port, open) = held_pong().await;
    let mut config = ServiceConfig::new(name, stand_in(dir, name, fail));
    config.readiness = Readiness::RedisPing;
    config.port = Some(port);
    config.start_timeout = START;
    config.probe_interval = Duration::from_millis(25);
    config.steady_probe_interval = Duration::from_secs(3600);
    config.stop_grace = Duration::from_secs(5);
    (config, open)
}

/// Start `name` in a task of its own and wait until it is Starting: its
/// reservation is made by then.
async fn begin(stack: &Arc<Stack>, name: &str) -> tokio::task::JoinHandle<Result<(), LazyError>> {
    let mut state = stack.get(name).unwrap().subscribe();
    let task = tokio::spawn({
        let (stack, name) = (Arc::clone(stack), name.to_string());
        async move { stack.ensure_started(&name).await }
    });
    within("Starting", state.wait_for(|s| *s == ServiceState::Starting))
        .await
        .unwrap();
    task
}

async fn healthy(stack: &Stack, name: &str) {
    let mut state = stack.get(name).unwrap().subscribe();
    within("Healthy", state.wait_for(|s| *s == ServiceState::Healthy))
        .await
        .unwrap();
}

fn refused(outcome: Result<(), LazyError>) -> RamDenial {
    match outcome {
        Err(LazyError::Refused { denial, .. }) => denial,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_gated_services_that_each_fit_alone_do_not_both_start() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _clock) = ledger(8 * GIB);
    let mut stack = Stack::new(None).with_ledger(Arc::clone(&ledger));
    let open_a = gated(&mut stack, dir.path(), "a", 5 * GIB, false).await;
    let _open_b = gated(&mut stack, dir.path(), "b", 5 * GIB, false).await;
    let stack = Arc::new(stack);

    let a = begin(&stack, "a").await;
    assert_eq!(ledger.reserved_bytes(), 5 * GIB, "a holds its memory");
    let denial = refused(stack.ensure_started("b").await);
    assert_eq!(denial.required_bytes, 5 * GIB);
    assert_eq!(denial.available_bytes, 3 * GIB, "8 free less a's 5");
    assert!(
        denial.reason.contains("still starting"),
        "{}",
        denial.reason
    );
    assert_eq!(stack.get("b").unwrap().pid().await, None, "b never ran");

    // Healthy ends a's reservation: the system's own reading has it now.
    open_a.send_replace(true);
    within("a settled", a).await.unwrap().unwrap();
    assert_eq!(ledger.reserved_bytes(), 0);
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gated_start_and_a_model_load_are_counted_against_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _clock) = ledger(8 * GIB);
    let mut stack = Stack::new(None).with_ledger(Arc::clone(&ledger));
    let open = gated(&mut stack, dir.path(), "a", 5 * GIB, false).await;
    let stack = Arc::new(stack);

    // A model still loading keeps the service from starting.
    ledger
        .reserve("chat", 5 * GIB, 5 * GIB, START, Box::new(|| true))
        .unwrap();
    let denial = refused(stack.ensure_started("a").await);
    assert_eq!(denial.available_bytes, 3 * GIB);
    assert_eq!(stack.get("a").unwrap().pid().await, None);
    ledger.release("chat");

    // A service still starting keeps the model from loading.
    let a = begin(&stack, "a").await;
    let denial = ledger
        .reserve("chat", 5 * GIB, 5 * GIB, START, Box::new(|| true))
        .unwrap_err();
    assert_eq!(denial.required_bytes, 5 * GIB);
    assert_eq!(denial.available_bytes, 3 * GIB);

    open.send_replace(true);
    within("a settled", a).await.unwrap().unwrap();
    ledger
        .reserve("chat", 5 * GIB, 5 * GIB, START, Box::new(|| true))
        .expect("the service is up and its reservation over");
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_start_ends_its_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _clock) = ledger(8 * GIB);
    let mut stack = Stack::new(None).with_ledger(Arc::clone(&ledger));
    // Exits before it ever answers.
    let _open = gated(&mut stack, dir.path(), "broken", 5 * GIB, true).await;

    let outcome = stack.ensure_started("broken").await;
    assert!(
        matches!(outcome, Err(LazyError::Failed { .. })),
        "{outcome:?}"
    );
    assert_eq!(stack.get("broken").unwrap().state(), ServiceState::Stopped);
    assert_eq!(ledger.reserved_bytes(), 0);
    ledger.check("next", 5 * GIB, 5 * GIB).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_refused_before_it_begins_ends_its_reservation_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _clock) = ledger(8 * GIB);
    let mut stack = Stack::new(None).with_ledger(Arc::clone(&ledger));
    // Its data folder cannot be made (a file stands where its parent
    // would be), so the start fails before the service is Starting.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"").unwrap();
    let mut config = ServiceConfig::new("blocked", stand_in(dir.path(), "blocked", false));
    config.data_dir = Some(blocker.join("data"));
    config.start_timeout = START;
    stack.add_gated("blocked", config, 5 * GIB);

    let outcome = stack.ensure_started("blocked").await;
    assert!(
        matches!(outcome, Err(LazyError::Failed { .. })),
        "{outcome:?}"
    );
    assert_ne!(
        stack.get("blocked").unwrap().state(),
        ServiceState::Starting
    );
    // The clock has not moved: the reservation ended with the refusal.
    assert_eq!(ledger.reserved_bytes(), 0);
    ledger.check("next", 5 * GIB, 5 * GIB).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reservation_ends_at_the_start_time_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, clock) = ledger(8 * GIB);
    let mut stack = Stack::new(None).with_ledger(Arc::clone(&ledger));
    let _open = gated(&mut stack, dir.path(), "slow", 5 * GIB, false).await;
    let stack = Arc::new(stack);

    let slow = begin(&stack, "slow").await;
    let limit = i64::try_from((START + LIMIT_MARGIN).as_secs()).unwrap();
    clock.advance(limit - 1);
    assert_eq!(ledger.reserved_bytes(), 5 * GIB, "within the limit");
    clock.advance(1);
    assert_eq!(ledger.reserved_bytes(), 0, "past the limit");
    assert_eq!(stack.get("slow").unwrap().state(), ServiceState::Starting);

    within("shutdown", stack.shutdown()).await;
    let outcome = within("slow settled", slow).await.unwrap();
    assert!(outcome.is_err(), "stopped before it answered: {outcome:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_its_caller_gave_up_keeps_its_reservation_until_it_settles() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _clock) = ledger(8 * GIB);
    let mut stack = Stack::new(None).with_ledger(Arc::clone(&ledger));
    let open = gated(&mut stack, dir.path(), "a", 5 * GIB, false).await;
    let _open_b = gated(&mut stack, dir.path(), "b", 5 * GIB, false).await;
    let stack = Arc::new(stack);

    let a = begin(&stack, "a").await;
    a.abort();
    assert!(a.await.unwrap_err().is_cancelled());
    // The start goes on in its own task, and so does its reservation.
    assert_eq!(stack.get("a").unwrap().state(), ServiceState::Starting);
    assert_eq!(ledger.reserved_bytes(), 5 * GIB);
    refused(stack.ensure_started("b").await);

    open.send_replace(true);
    healthy(&stack, "a").await;
    assert_eq!(
        ledger.reserved_bytes(),
        0,
        "settled: the reservation is over"
    );
    stack.ensure_started("a").await.unwrap();
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_given_up_before_its_launch_began_ends_its_reservation_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _clock) = ledger(8 * GIB);
    let mut stack = Stack::new(None).with_ledger(Arc::clone(&ledger));
    let open = gated(&mut stack, dir.path(), "a", 5 * GIB, false).await;
    let stack = Arc::new(stack);
    let svc = Arc::clone(stack.get("a").unwrap());

    // With the control lock held, the start cannot get past it: it is
    // admitted and reserved, and its launch has not begun.
    let control = svc.hold_control().await;
    let task = tokio::spawn({
        let stack = Arc::clone(&stack);
        async move { stack.ensure_started("a").await }
    });
    within("the reservation", async {
        while ledger.reserved_bytes() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    task.abort();
    assert!(within("the caller gone", task)
        .await
        .unwrap_err()
        .is_cancelled());
    drop(control);

    // The clock has not moved: nothing started, and nothing is promised.
    assert_eq!(svc.state(), ServiceState::Stopped);
    assert_eq!(svc.launches_begun(), 0);
    assert_eq!(ledger.reserved_bytes(), 0);
    ledger.check("next", 5 * GIB, 5 * GIB).unwrap();

    // The next start is admitted and launches as usual.
    open.send_replace(true);
    within("a started", stack.ensure_started("a"))
        .await
        .unwrap();
    assert_eq!(svc.launches_begun(), 1);
    within("shutdown", stack.shutdown()).await;
}

/// Wait, giving way to the tasks that bring it about, until the ledger
/// holds `bytes`.
async fn reserved(ledger: &RamLedger, bytes: u64) {
    within("the reservation", async {
        while ledger.reserved_bytes() != bytes {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_caller_given_up_leaves_a_running_launch_its_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _clock) = ledger(8 * GIB);
    let mut stack = Stack::new(None).with_ledger(Arc::clone(&ledger));
    let open = gated(&mut stack, dir.path(), "a", 5 * GIB, false).await;
    let stack = Arc::new(stack);
    let svc = Arc::clone(stack.get("a").unwrap());

    // The first caller leaves once its launch runs.
    let first = begin(&stack, "a").await;
    first.abort();
    assert!(within("the first caller gone", first)
        .await
        .unwrap_err()
        .is_cancelled());
    // Its entry is taken off by hand, so the second caller's own
    // reservation, made under the same name, shows.
    ledger.release("service:a");
    let second = tokio::spawn({
        let stack = Arc::clone(&stack);
        async move { stack.ensure_started("a").await }
    });
    reserved(&ledger, 5 * GIB).await;
    // It waits behind the running launch, and leaves there.
    second.abort();
    assert!(within("the second caller gone", second)
        .await
        .unwrap_err()
        .is_cancelled());

    assert_eq!(svc.state(), ServiceState::Starting);
    assert_eq!(svc.launches_begun(), 1);
    assert_eq!(ledger.reserved_bytes(), 5 * GIB, "the launch still runs");

    open.send_replace(true);
    healthy(&stack, "a").await;
    assert_eq!(ledger.reserved_bytes(), 0, "settled");
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_given_up_while_the_monitor_restarts_leaves_the_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _clock) = ledger(8 * GIB);
    let mut stack = Stack::new(None).with_ledger(Arc::clone(&ledger));
    let (mut config, open) = gated_config(dir.path(), "a", false).await;
    config.backoff = |_| START; // the restart waits until it is stopped
    stack.add_gated("a", config, 5 * GIB);
    let stack = Arc::new(stack);
    let svc = Arc::clone(stack.get("a").unwrap());

    open.send_replace(true);
    within("a started", stack.ensure_started("a"))
        .await
        .unwrap();
    assert_eq!(ledger.reserved_bytes(), 0);
    let mut state = svc.subscribe();
    let pid = svc.pid().await.unwrap();
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    within(
        "the restart",
        state.wait_for(|s| *s == ServiceState::Starting),
    )
    .await
    .unwrap();

    // A caller joins the restart's outcome, and leaves before it.
    let caller = tokio::spawn({
        let stack = Arc::clone(&stack);
        async move { stack.ensure_started("a").await }
    });
    reserved(&ledger, 5 * GIB).await;
    caller.abort();
    assert!(within("the caller gone", caller)
        .await
        .unwrap_err()
        .is_cancelled());

    assert_eq!(svc.state(), ServiceState::Starting);
    assert_eq!(svc.launches_begun(), 1, "only the monitor relaunches");
    assert_eq!(ledger.reserved_bytes(), 5 * GIB, "the restart goes on");

    // A stop ends the restart, and with it the reservation.
    within("shutdown", stack.shutdown()).await;
    assert_eq!(ledger.reserved_bytes(), 0);
}
