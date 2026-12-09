// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for a lazy start's caller that leaves before its start answers
//! (`stack.rs`, `Unlaunched`): its reservation ends at once when nothing
//! is starting the service, and stays while a launch is in flight or the
//! service is Starting. Each caller is dropped at a point the test holds:
//! the control lock, a running launch, a held registry write, a restart's
//! backoff. The stand-ins and the ledger are those of `reserve_tests.rs`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Mutex as StdMutex;

use registry::ServiceRegistry;

use super::reserve_tests::{begin, gated, gated_config, healthy, ledger, GIB, START};
use super::*;
use crate::bound::within;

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

/// `ensure_started(name)` in a task of its own.
fn caller(stack: &Arc<Stack>, name: &str) -> tokio::task::JoinHandle<Result<(), LazyError>> {
    let (stack, name) = (Arc::clone(stack), name.to_string());
    tokio::spawn(async move { stack.ensure_started(&name).await })
}

/// Abort `task` and see it gone.
async fn leave(what: &str, task: tokio::task::JoinHandle<Result<(), LazyError>>) {
    task.abort();
    let gone = within(what, task).await;
    assert!(gone.unwrap_err().is_cancelled(), "{what}");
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
    let first = caller(&stack, "a");
    reserved(&ledger, 5 * GIB).await;
    leave("the caller gone", first).await;
    drop(control);

    // The clock has not moved: nothing started, and nothing is promised.
    assert_eq!(svc.state(), ServiceState::Stopped);
    assert!(!svc.launch_in_flight());
    assert_eq!(ledger.reserved_bytes(), 0);
    ledger.check("next", 5 * GIB, 5 * GIB).unwrap();

    // The next start is admitted and launches as usual.
    open.send_replace(true);
    within("a started", stack.ensure_started("a"))
        .await
        .unwrap();
    assert_eq!(ledger.reserved_bytes(), 0);
    within("shutdown", stack.shutdown()).await;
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
    leave("the first caller gone", begin(&stack, "a").await).await;
    // Its entry is taken off by hand, so the second caller's own
    // reservation, made under the same name, shows.
    ledger.release("service:a");
    let second = caller(&stack, "a");
    reserved(&ledger, 5 * GIB).await;
    // It waits behind the running launch, and leaves there.
    leave("the second caller gone", second).await;

    assert_eq!(svc.state(), ServiceState::Starting);
    assert_eq!(ledger.reserved_bytes(), 5 * GIB, "the launch still runs");

    open.send_replace(true);
    healthy(&stack, "a").await;
    assert_eq!(ledger.reserved_bytes(), 0, "settled");
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_caller_given_up_while_the_first_launch_writes_starting_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(ServiceRegistry::in_memory().unwrap());
    let (ledger, _clock) = ledger(8 * GIB);
    let mut stack = Stack::new(Some(registry)).with_ledger(Arc::clone(&ledger));
    let open = gated(&mut stack, dir.path(), "a", 5 * GIB, false).await;
    let stack = Arc::new(stack);
    let svc = Arc::clone(stack.get("a").unwrap());

    // The first state write, the launch's move to Starting, is held.
    let (at_tx, at) = mpsc::channel::<()>();
    let (go, go_rx) = mpsc::channel::<()>();
    let go_rx = StdMutex::new(go_rx);
    let first_write = AtomicBool::new(true);
    *svc.shared.write_hook.lock().unwrap() = Some(Arc::new(move || {
        if first_write.swap(false, Ordering::SeqCst) {
            let _ = at_tx.send(());
            let _ = go_rx.lock().unwrap().recv();
        }
    }));

    let first = caller(&stack, "a");
    within(
        "the held write",
        tokio::task::spawn_blocking(move || at.recv()),
    )
    .await
    .unwrap()
    .unwrap();
    leave("the first caller gone", first).await;
    // The launch is in flight and the state has not moved yet.
    assert_eq!(svc.state(), ServiceState::Stopped);
    assert!(svc.launch_in_flight());

    ledger.release("service:a");
    let second = caller(&stack, "a");
    reserved(&ledger, 5 * GIB).await;
    leave("the second caller gone", second).await;
    assert_eq!(ledger.reserved_bytes(), 5 * GIB, "the launch goes on");

    go.send(()).unwrap();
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
    let joined = caller(&stack, "a");
    reserved(&ledger, 5 * GIB).await;
    leave("the caller gone", joined).await;

    assert_eq!(svc.state(), ServiceState::Starting);
    assert!(!svc.launch_in_flight(), "only the monitor relaunches");
    assert_eq!(ledger.reserved_bytes(), 5 * GIB, "the restart goes on");

    // A stop ends the restart, and with it the reservation.
    within("shutdown", stack.shutdown()).await;
    assert_eq!(ledger.reserved_bytes(), 0);
}
