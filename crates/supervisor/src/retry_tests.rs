// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for a first start that fails and is retried: the caller hears of
//! the failure at once, a start meanwhile joins the retry and launches
//! nothing, the breaker ends it, and the stack waits for its core services
//! through their retries. Included from `service.rs`; the stand-ins are
//! those of `service_tests.rs` and `recovery_tests.rs`. A service that is
//! not ready yet has its probe held, and answered when the test opens the
//! gate: nothing waits for a probe to be tried again.

use std::path::Path;

use super::recovery_tests::{config, guarded, Gate};
use super::tests::{wait_for_state, write_script};
use super::*;
use crate::stack::Stack;
use capsule_core::Tier;

/// Fails its first run, then runs for good.
fn fails_once(dir: &Path) -> PathBuf {
    let body = format!(
        "#!/bin/sh\nif [ ! -e {0}/ran ]; then : > {0}/ran; exit 1; fi\nexec sleep 3600\n",
        dir.display()
    );
    write_script(dir, "fails-once", &body)
}

/// How many children the supervisor launched, from its own log.
pub(super) fn launches(sup: &ServiceSupervisor) -> usize {
    let logs = sup.last_logs();
    logs.iter().filter(|l| l.starts_with("spawned ")).count()
}

/// Wait for something that is on its way, giving way to the tasks that
/// bring it about. No timer: the limit only ends a test that has already
/// failed.
pub(super) async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let limit = std::time::Instant::now() + Duration::from_secs(60);
    while !done().await {
        assert!(std::time::Instant::now() < limit, "{what}");
        tokio::task::yield_now().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_first_start_is_retried_when_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::held().await;
    let mut config = config(fails_once(dir.path()), &gate);
    config.retry_first_start = true;
    let sup = ServiceSupervisor::new(config, None);

    // The caller still hears of the first failure at once.
    let error = sup.start().await.unwrap_err();
    assert!(matches!(error, ServiceError::StartFailed(_)), "{error}");
    assert_ne!(sup.state(), ServiceState::Stopped);

    gate.open();
    wait_for_state(&sup, ServiceState::Healthy, Duration::from_secs(20)).await;
    assert!(sup.restart_total() >= 1);
    assert!(sup.pid().await.is_some());
    assert!(guarded(&sup));
    // A start once it is healthy launches nothing either.
    let before = launches(&sup);
    sup.start().await.unwrap();
    assert_eq!(launches(&sup), before);
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_during_a_restart_joins_it_and_launches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::held().await;
    let mut config = config(fails_once(dir.path()), &gate);
    config.retry_first_start = true;
    // The retry stays unanswered for as long as the test holds the gate:
    // it must not time out and be replaced meanwhile.
    config.start_timeout = Duration::from_secs(3600);
    let sup = Arc::new(ServiceSupervisor::new(config, None));
    sup.start().await.unwrap_err();

    // The monitor's retry runs, and cannot become ready yet.
    until("the monitor never retried", async || {
        sup.pid().await.is_some()
    })
    .await;
    let retry = sup.pid().await;
    assert_eq!(sup.state(), ServiceState::Starting);
    assert_eq!(launches(&sup), 2);

    // A start that joins the restart watches the state for its outcome, so
    // one more watcher is the join itself. A start that launched its own
    // child, or went on alone, would never become one.
    let watchers = sup.shared.state_tx.receiver_count();
    let joined = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.start().await }
    });
    until("the start did not join the restart", async || {
        assert!(!joined.is_finished(), "the start did not wait");
        sup.shared.state_tx.receiver_count() > watchers
    })
    .await;
    assert_eq!(sup.state(), ServiceState::Starting);
    assert!(
        !joined.is_finished(),
        "the start answered before the restart"
    );
    assert_eq!(launches(&sup), 2, "the start launched a second child");

    gate.open();
    let addr = tokio::time::timeout(Duration::from_secs(20), joined).await;
    assert_eq!(addr.unwrap().unwrap().unwrap().port(), Some(gate.port));
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(sup.pid().await, retry, "the monitor's child was replaced");
    assert_eq!(launches(&sup), 2);
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn first_starts_that_keep_failing_trip_the_breaker() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "exits", "#!/bin/sh\nexit 1\n");
    let gate = Gate::closed().await;
    let mut config = config(bin, &gate);
    config.retry_first_start = true;
    let sup = ServiceSupervisor::new(config, None);

    sup.start().await.unwrap_err();
    wait_for_state(&sup, ServiceState::Degraded, Duration::from_secs(30)).await;
    assert_eq!(sup.pid().await, None);
    assert!(!guarded(&sup));
    let error = sup.start().await.unwrap_err();
    assert!(matches!(error, ServiceError::Degraded(_)), "{error}");
}

#[test]
fn the_stack_retries_core_services_only() {
    let retried = |tier| {
        let mut stack = Stack::new(None);
        let config = ServiceConfig::new("svc", PathBuf::from("/bin/svc"));
        stack
            .add("svc", tier, config)
            .shared
            .config
            .retry_first_start
    };
    assert!(retried(Tier::T0));
    assert!(retried(Tier::T1));
    assert!(!retried(Tier::T2), "a lazy service waits to be asked again");
    assert!(!retried(Tier::T3));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_stack_waits_for_a_core_service_that_starts_on_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::held().await;
    let mut config = config(fails_once(dir.path()), &gate);
    config.start_timeout = Duration::from_secs(3600);
    let mut stack = Stack::new(None);
    let core = stack.add("core", Tier::T1, config);
    let stack = Arc::new(stack);

    let cold_start = tokio::spawn({
        let stack = Arc::clone(&stack);
        async move { stack.start_tier_0_1().await }
    });
    // The first start has failed and the retry runs, unanswered so far.
    until("the core service was never retried", async || {
        launches(&core) == 2
    })
    .await;
    assert!(
        !cold_start.is_finished(),
        "the first failure was the answer"
    );

    gate.open();
    let started = tokio::time::timeout(Duration::from_secs(20), cold_start).await;
    started
        .expect("the stack did not see the retry succeed")
        .unwrap()
        .expect("a retry that succeeded is a cold start");
    assert_eq!(core.state(), ServiceState::Healthy);
    assert_eq!(launches(&core), 2);
    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_stack_reports_a_core_service_whose_retries_all_fail() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "exits", "#!/bin/sh\nexit 1\n");
    let gate = Gate::closed().await;
    let mut stack = Stack::new(None);
    let core = stack.add("core", Tier::T1, config(bin, &gate));

    let error = tokio::time::timeout(Duration::from_secs(30), stack.start_tier_0_1()).await;
    let error = error.expect("the breaker never tripped").unwrap_err();
    assert!(matches!(error, ServiceError::Degraded(_)), "{error}");
    assert_eq!(core.state(), ServiceState::Degraded);
}
