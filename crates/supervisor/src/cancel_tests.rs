// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for a core start whose caller gave it up, which is what Quit does
//! to a start that never settles: given up while tier 0 waits to be ready,
//! shut down while tier 1 is still starting, and asked for again after it
//! was given up. Included from `service.rs`; the stand-ins are those of
//! the other test files. Every probe is held by the test, so nothing here
//! becomes ready, or times out, on its own.

use super::overlap_tests::monitor_gone;
use super::recovery_tests::{config, gone, guarded, Gate};
use super::retry_tests::{launches, until};
use super::tests::write_script;
use super::*;
use crate::stack::Stack;
use capsule_core::Tier;

const SOON: Duration = Duration::from_secs(60);

/// A service that runs and never answers until the test opens its gate.
async fn unanswered(dir: &std::path::Path) -> (ServiceConfig, Gate) {
    let bin = write_script(dir, "fake-service", "#!/bin/sh\nexec sleep 3600\n");
    let gate = Gate::held().await;
    let mut config = config(bin, &gate);
    config.start_timeout = Duration::from_secs(3600);
    (config, gate)
}

async fn launched(sup: &ServiceSupervisor) -> u32 {
    until("the service was never launched", async || {
        sup.pid().await.is_some()
    })
    .await;
    assert_eq!(sup.state(), ServiceState::Starting);
    sup.pid().await.unwrap()
}

/// Stopped, with nothing left of it: no process, no pid, no guardian, no
/// task.
async fn nothing_left(sup: &ServiceSupervisor, pid: u32) {
    assert_eq!(sup.state(), ServiceState::Stopped);
    gone(pid).await;
    monitor_gone(sup).await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(sup.pid().await, None);
    assert_eq!(sup.shared.pgid.load(Ordering::SeqCst), 0);
    assert!(!guarded(sup));
}

fn core_start(stack: &Arc<Stack>) -> tokio::task::JoinHandle<Result<Duration, ServiceError>> {
    let stack = Arc::clone(stack);
    tokio::spawn(async move { stack.start_tier_0_1().await })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_start_given_up_in_tier_0s_readiness_wait_starts_no_tier_1() {
    let dir = tempfile::tempdir().unwrap();
    let (zero_config, _zero_gate) = unanswered(dir.path()).await;
    let (one_config, _one_gate) = unanswered(dir.path()).await;
    let mut stack = Stack::new(None);
    let zero = stack.add("zero", Tier::T0, zero_config);
    let one = stack.add("one", Tier::T1, one_config);
    let stack = Arc::new(stack);

    let start = core_start(&stack);
    let pid = launched(&zero).await;
    assert_eq!(launches(&one), 0, "tier 1 did not wait for tier 0");

    // Quit gives the start up, and waits until it is given up.
    start.abort();
    assert!(start.await.unwrap_err().is_cancelled());
    // Nothing was cut off half way: the launch is whole, and still waiting.
    assert_eq!(zero.state(), ServiceState::Starting);
    assert_eq!(zero.pid().await, Some(pid));
    assert!(guarded(&zero));

    tokio::time::timeout(SOON, stack.shutdown())
        .await
        .expect("the shutdown waited for the start that was given up");
    nothing_left(&zero, pid).await;
    assert_eq!(launches(&zero), 1);
    // Tier 1 was never started, by the start or after it.
    assert_eq!(launches(&one), 0);
    assert_eq!(one.state(), ServiceState::Stopped);
    assert_eq!(one.pid().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shutdown_while_tier_1_is_still_starting_stops_all_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let (first_config, _first_gate) = unanswered(dir.path()).await;
    let (second_config, _second_gate) = unanswered(dir.path()).await;
    let mut stack = Stack::new(None);
    let first = stack.add("first", Tier::T1, first_config);
    let second = stack.add("second", Tier::T1, second_config);
    let stack = Arc::new(stack);

    // Both are started side by side, and neither answers.
    let start = core_start(&stack);
    let pids = [launched(&first).await, launched(&second).await];
    assert!(!start.is_finished());

    tokio::time::timeout(SOON, stack.shutdown())
        .await
        .expect("the shutdown waited behind the starts");
    // The start was not given up: it hears of the stop, and starts nothing
    // again.
    let error = tokio::time::timeout(SOON, start).await;
    let error = error
        .expect("the start went on after the shutdown")
        .unwrap()
        .unwrap_err();
    assert!(matches!(error, ServiceError::Stopped(_)), "{error}");
    for (sup, pid) in [&first, &second].into_iter().zip(pids) {
        nothing_left(sup, pid).await;
        assert_eq!(launches(sup), 1, "{} was started again", sup.name());
        assert_eq!(sup.restart_total(), 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tier_1_starts_given_up_run_into_the_shutdown_and_are_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let (first_config, _first_gate) = unanswered(dir.path()).await;
    let (second_config, _second_gate) = unanswered(dir.path()).await;
    let mut stack = Stack::new(None);
    let first = stack.add("first", Tier::T1, first_config);
    let second = stack.add("second", Tier::T1, second_config);
    let stack = Arc::new(stack);

    let start = core_start(&stack);
    let pids = [launched(&first).await, launched(&second).await];
    start.abort();
    assert!(start.await.unwrap_err().is_cancelled());

    // Both launches are still under way when the shutdown comes.
    assert_eq!(first.state(), ServiceState::Starting);
    assert_eq!(second.state(), ServiceState::Starting);
    tokio::time::timeout(SOON, stack.shutdown())
        .await
        .expect("the shutdown waited behind the starts that were given up");
    for (sup, pid) in [&first, &second].into_iter().zip(pids) {
        nothing_left(sup, pid).await;
        assert_eq!(launches(sup), 1, "{} was started again", sup.name());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_after_one_that_was_given_up_takes_the_same_launch() {
    let dir = tempfile::tempdir().unwrap();
    let (config, gate) = unanswered(dir.path()).await;
    let sup = Arc::new(ServiceSupervisor::new(config, None));

    let given_up = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.start().await }
    });
    let pid = launched(&sup).await;
    given_up.abort();
    assert!(given_up.await.unwrap_err().is_cancelled());

    // The next start waits for the launch under way; it launches nothing.
    let again = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.start().await }
    });
    gate.open();
    let addr = tokio::time::timeout(SOON, again).await;
    let addr = addr.expect("the start never answered").unwrap().unwrap();
    assert_eq!(addr.port(), Some(gate.port));
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(sup.pid().await, Some(pid), "a second child was launched");
    assert_eq!(launches(&sup), 1);
    sup.stop().await;
    nothing_left(&sup, pid).await;
}
