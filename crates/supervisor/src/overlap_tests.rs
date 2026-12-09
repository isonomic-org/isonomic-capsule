// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for a stop that overlaps the monitor's work or a newer start: a
//! stop during the backoff, a stop during the re-probe, and a stop still
//! waiting for its child when the next start is already up. Included from
//! `service.rs`; the stand-ins are those of the other test files. The hang
//! probe runs when the test asks, never on its interval.

use super::recovery_tests::{config, gone, guarded, probe_twice, Gate};
use super::retry_tests::{launches, until};
use super::tests::{wait_for_state, write_script};
use super::*;

const SOON: Duration = Duration::from_secs(10);

/// Only the supervisor holds its shared state: every task of its ended.
pub(super) async fn monitor_gone(sup: &ServiceSupervisor) {
    until("a task of the service went on after the stop", async || {
        Arc::strong_count(&sup.shared) == 1
    })
    .await;
}

fn kill(pid: u32) {
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
}

/// The healthy service hangs, the hang probe kills it, and the monitor's
/// replacement runs: unanswered, so the monitor is still probing it.
async fn replaced_after_a_hang(sup: &ServiceSupervisor, gate: &Gate) -> u32 {
    let first = sup.pid().await.unwrap();
    gate.close();
    probe_twice(sup);
    until("the hung service was not replaced", async || {
        sup.pid().await.is_some_and(|pid| pid != first)
    })
    .await;
    assert_eq!(sup.state(), ServiceState::Starting);
    sup.pid().await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_child_is_forgotten_and_a_stop_ends_the_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "fake-service", "#!/bin/sh\nexec sleep 3600\n");
    let gate = Gate::opened().await;
    let mut config = config(bin, &gate);
    config.backoff = |_| Duration::from_secs(3600); // only a stop ends it
    let sup = ServiceSupervisor::new(config, None);
    sup.start().await.unwrap();
    let crashed = sup.pid().await.unwrap();

    kill(crashed);
    wait_for_state(&sup, ServiceState::Starting, SOON).await;
    // Reaped, so its numbers may be reused: nothing may signal them now.
    assert_eq!(sup.pid().await, None);
    assert_eq!(sup.shared.pgid.load(Ordering::SeqCst), 0);
    assert!(!guarded(&sup));

    tokio::time::timeout(SOON, sup.stop())
        .await
        .expect("the stop waited for the backoff");
    assert_eq!(sup.state(), ServiceState::Stopped);
    monitor_gone(&sup).await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(launches(&sup), 1, "the monitor restarted it after the stop");
    // The restart the stop cut short is still counted, as it always was.
    assert_eq!(sup.restart_total(), 1);

    // The next start is a fresh one.
    sup.start().await.unwrap();
    assert_eq!(launches(&sup), 2);
    assert_ne!(sup.pid().await, Some(crashed));
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_during_the_monitors_re_probe_ends_the_restart() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "fake-service", "#!/bin/sh\nexec sleep 3600\n");
    let gate = Gate::opened().await;
    let mut config = config(bin, &gate);
    config.start_timeout = Duration::from_secs(3600);
    let sup = ServiceSupervisor::new(config, None);
    sup.start().await.unwrap();
    let replacement = replaced_after_a_hang(&sup, &gate).await;

    tokio::time::timeout(SOON, sup.stop())
        .await
        .expect("the stop waited for the re-probe");
    assert_eq!(sup.state(), ServiceState::Stopped);
    gone(replacement).await;
    monitor_gone(&sup).await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(sup.pid().await, None);
    assert_eq!(sup.shared.pgid.load(Ordering::SeqCst), 0);
    assert!(!guarded(&sup));
    assert_eq!(launches(&sup), 2, "the monitor restarted it after the stop");
    assert_eq!(sup.restart_total(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_overlaps_a_newer_start_leaves_that_start_alone() {
    let dir = tempfile::tempdir().unwrap();
    // Ignores the stop signal, so a stop waits for it until the test ends it.
    // Each child notes `ready.<pid>` once it ignores the signal: a stop sent
    // before then would end it at once.
    let ready = |pid: u32| dir.path().join(format!("ready.{pid}"));
    let body = format!(
        "#!/bin/sh\ntrap '' TERM\n: > '{}/ready.'$$\nexec sleep 3600\n",
        dir.path().display()
    );
    let bin = write_script(dir.path(), "ignores-term", &body);
    let gate = Gate::opened().await;
    let mut config = config(bin, &gate);
    config.start_timeout = Duration::from_secs(3600);
    config.stop_grace = Duration::from_secs(3600);
    let pid_note = dir.path().join("run").join("cache.pid");
    config.pid_file = Some(pid_note.clone());
    let sup = Arc::new(ServiceSupervisor::new(config, None));
    sup.start().await.unwrap();
    let old = replaced_after_a_hang(&sup, &gate).await;
    until("the old child never ignored the stop signal", async || {
        ready(old).exists()
    })
    .await;

    // The stop takes the old child's pid and waits for it to exit.
    let stopping = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.stop().await }
    });
    until("the stop never began", async || sup.pid().await.is_none()).await;

    // A newer start comes meanwhile and is up before the stop is over.
    gate.open();
    sup.start().await.unwrap();
    let new = sup.pid().await.unwrap();
    assert_ne!(new, old);
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert!(!stopping.is_finished(), "the old child still runs");

    kill(old);
    tokio::time::timeout(SOON, stopping)
        .await
        .expect("the stop did not see its child exit")
        .unwrap();
    // The stop published nothing and forgot nothing: all of it is the
    // newer start's.
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(sup.pid().await, Some(new));
    assert_eq!(sup.shared.pgid.load(Ordering::SeqCst), new);
    assert!(guarded(&sup));
    let noted = std::fs::read_to_string(&pid_note).unwrap();
    assert_eq!(noted.trim(), new.to_string());
    assert_eq!(unsafe { libc::kill(new as libc::pid_t, 0) }, 0);

    kill(new); // it ignores the stop signal
    gone(new).await;
}
