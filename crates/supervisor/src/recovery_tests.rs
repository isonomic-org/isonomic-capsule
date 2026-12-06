// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for what happens when a start or a run goes wrong: a failed spawn,
//! a start that exits or times out, a hang, a stop during a start, output
//! that is not UTF-8, and the backoff after a healthy run. Included from
//! `service.rs` beside `service_tests.rs`, whose stand-ins they share.

use std::path::Path;
use std::sync::Mutex as StdMutex;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

use super::tests::{test_config, wait_for_state, wait_until_gone, write_script};
use super::*;
use crate::spawn::spawn_log_pump;
use crate::stack::Stack;
use capsule_core::Tier;

/// A protocol server that holds its port from the start but answers nothing
/// until it is opened, and nothing again once it is closed: a service that
/// is not ready yet, or one that hangs.
struct Gate {
    port: u16,
    open: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Gate {
    async fn closed() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (open, opened) = oneshot::channel();
        let task = tokio::spawn(async move {
            if opened.await.is_err() {
                return;
            }
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 64];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock.write_all(b"+PONG\r\n").await;
                });
            }
        });
        Self {
            port,
            open: Some(open),
            task,
        }
    }

    async fn opened() -> Self {
        let mut gate = Self::closed().await;
        gate.open();
        gate
    }

    fn open(&mut self) {
        let _ = self.open.take().map(|open| open.send(()));
    }

    /// Stop answering: the listener closes, so probes are refused.
    async fn close(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

fn config(binary: PathBuf, gate: &Gate) -> ServiceConfig {
    let (mut config, _) = test_config(binary, gate.port, false);
    config.probe_timeout = Duration::from_millis(100);
    config
}

fn guarded(sup: &ServiceSupervisor) -> bool {
    sup.shared.guardian.lock().unwrap().is_some()
}

/// A service whose leader starts a helper in the same process group. The
/// helper appends to `beat.<leader pid>` for as long as it lives. Run once
/// with `warm` first: a brand-new script's first run can be held for
/// seconds, which must not eat a start timeout.
fn service_with_a_helper(dir: &Path) -> PathBuf {
    let body = format!(
        "#!/bin/sh\n[ \"$1\" = warm ] && exit 0\n\
         (while :; do echo beat >> {0}/beat.$$; sleep 0.02; done) &\n\
         while :; do sleep 0.05; done\n",
        dir.display()
    );
    let bin = write_script(dir, "service-with-helper", &body);
    let warmed = std::process::Command::new(&bin).arg("warm").status();
    assert!(warmed.unwrap().success());
    bin
}

fn beats(dir: &Path, leader: u32) -> u64 {
    std::fs::metadata(dir.join(format!("beat.{leader}")))
        .map(|m| m.len())
        .unwrap_or(0)
}

/// The helper beats, then stops for good.
async fn helper_ran_and_was_killed(dir: &Path, leader: u32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last = beats(dir, leader);
    let mut quiet = 0;
    while quiet < 10 {
        assert!(Instant::now() < deadline, "the helper still runs");
        tokio::time::sleep(Duration::from_millis(50)).await;
        let now = beats(dir, leader);
        quiet = if now == last { quiet + 1 } else { 0 };
        last = now;
    }
    assert!(last > 0, "the helper never ran");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_spawn_returns_to_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::closed().await;
    let (config, registry) = test_config(dir.path().join("no-such-binary"), gate.port, true);
    let registry = registry.unwrap();
    let sup = ServiceSupervisor::new(config, Some(Arc::clone(&registry)));

    let error = sup.start().await.unwrap_err();
    assert!(matches!(error, ServiceError::Spawn(..)), "{error}");
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(registry.get("cache").unwrap().unwrap().state, "stopped");
    assert_eq!(sup.pid().await, None);
    assert!(!guarded(&sup));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_exits_stands_its_guardian_down_and_is_not_retried_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "exits", "#!/bin/sh\nexit 1\n");
    let gate = Gate::closed().await;
    let sup = ServiceSupervisor::new(config(bin, &gate), None);

    let error = sup.start().await.unwrap_err();
    assert!(matches!(error, ServiceError::StartFailed(_)), "{error}");
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(sup.pid().await, None);
    assert!(!guarded(&sup), "the guardian outlived its child");
    assert_eq!(sup.restart_total(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_timeout_kills_the_whole_group_and_stands_the_guardian_down() {
    let dir = tempfile::tempdir().unwrap();
    let bin = service_with_a_helper(dir.path());
    let gate = Gate::closed().await;
    let mut config = config(bin, &gate);
    config.start_timeout = Duration::from_secs(1);
    let sup = Arc::new(ServiceSupervisor::new(config, None));

    let starting = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.start().await }
    });
    let leader = loop {
        if let Some(pid) = sup.pid().await {
            break pid;
        }
        assert!(!starting.is_finished(), "no child was seen");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let error = starting.await.unwrap().unwrap_err();
    assert!(matches!(error, ServiceError::StartTimeout(..)), "{error}");
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert!(wait_until_gone(leader, Duration::from_secs(5)).await);
    helper_ran_and_was_killed(dir.path(), leader).await;
    assert!(!guarded(&sup));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hang_kills_the_whole_group() {
    let dir = tempfile::tempdir().unwrap();
    let bin = service_with_a_helper(dir.path());
    let gate = Gate::opened().await;
    let mut config = config(bin, &gate);
    config.steady_probe_interval = Duration::from_millis(50);
    config.backoff = |_| Duration::from_secs(3600); // one child at a time
    let sup = ServiceSupervisor::new(config, None);
    sup.start().await.unwrap();
    let leader = sup.pid().await.unwrap();

    gate.close().await; // alive, but it no longer answers
    assert!(
        wait_until_gone(leader, Duration::from_secs(10)).await,
        "the hung service was not killed"
    );
    helper_ran_and_was_killed(dir.path(), leader).await;
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_does_not_wait_for_a_start_that_is_still_probing() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "slow", "#!/bin/sh\nexec sleep 3600\n");
    let gate = Gate::closed().await;
    let mut config = config(bin, &gate);
    config.start_timeout = Duration::from_secs(3600);
    let sup = Arc::new(ServiceSupervisor::new(config, None));

    let starting = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.start().await }
    });
    // Reading the pid needs the control lock too: it must be free mid-start.
    let pid = loop {
        let pid = tokio::time::timeout(Duration::from_secs(10), sup.pid()).await;
        if let Some(pid) = pid.expect("the control lock is held through the start") {
            break pid;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert_eq!(sup.state(), ServiceState::Starting);

    tokio::time::timeout(Duration::from_secs(10), sup.stop())
        .await
        .expect("stop waited behind the start");
    let error = tokio::time::timeout(Duration::from_secs(10), starting)
        .await
        .expect("the start went on after the stop")
        .unwrap()
        .unwrap_err();
    assert!(matches!(error, ServiceError::Stopped(_)), "{error}");
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert!(wait_until_gone(pid, Duration::from_secs(5)).await);
    assert!(!guarded(&sup));
}

/// Fails its first run, then runs for good.
fn fails_once(dir: &Path) -> PathBuf {
    let body = format!(
        "#!/bin/sh\nif [ ! -e {0}/ran ]; then : > {0}/ran; exit 1; fi\nexec sleep 3600\n",
        dir.display()
    );
    write_script(dir, "fails-once", &body)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_first_start_is_retried_when_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let mut gate = Gate::closed().await;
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
    // A start meanwhile joins the retry; it never launches a second child.
    let launches = |sup: &ServiceSupervisor| {
        let logs = sup.last_logs();
        logs.iter().filter(|l| l.starts_with("spawned ")).count()
    };
    let before = launches(&sup);
    sup.start().await.unwrap();
    assert_eq!(launches(&sup), before);
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_during_a_restart_waits_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut gate = Gate::closed().await;
    let mut config = config(fails_once(dir.path()), &gate);
    config.retry_first_start = true;
    let sup = Arc::new(ServiceSupervisor::new(config, None));
    sup.start().await.unwrap_err();

    let joined = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.start().await }
    });
    tokio::task::yield_now().await;
    gate.open();
    let addr = tokio::time::timeout(Duration::from_secs(20), joined).await;
    assert_eq!(addr.unwrap().unwrap().unwrap().port(), Some(gate.port));
    assert_eq!(sup.state(), ServiceState::Healthy);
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

/// Crash the healthy service and wait for its replacement.
async fn crash(sup: &ServiceSupervisor) {
    let pid = sup.pid().await.unwrap();
    let restarts = sup.restart_total();
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let replaced = sup.restart_total() > restarts
            && sup.state() == ServiceState::Healthy
            && sup.pid().await.is_some_and(|new| new != pid);
        if replaced {
            return;
        }
        assert!(Instant::now() < deadline, "no restart observed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

static KEPT: StdMutex<Vec<u32>> = StdMutex::new(Vec::new());
static RESET: StdMutex<Vec<u32>> = StdMutex::new(Vec::new());

async fn backoff_steps(
    seen: &'static StdMutex<Vec<u32>>,
    backoff: fn(u32) -> Duration,
    reset_after: Option<Duration>,
) -> Vec<u32> {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "fake-service", "#!/bin/sh\nexec sleep 3600\n");
    let gate = Gate::opened().await;
    let mut config = config(bin, &gate);
    config.backoff = backoff;
    if let Some(reset_after) = reset_after {
        config.backoff_reset_after = reset_after;
    }
    let sup = ServiceSupervisor::new(config, None);
    sup.start().await.unwrap();
    crash(&sup).await;
    crash(&sup).await;
    sup.stop().await;
    let steps = seen.lock().unwrap().clone();
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn the_backoff_climbs_while_runs_are_short() {
    let backoff = |attempt| {
        KEPT.lock().unwrap().push(attempt);
        Duration::ZERO
    };
    // The default: a run shorter than the breaker window resets nothing.
    assert_eq!(backoff_steps(&KEPT, backoff, None).await, [0, 1]);
    let config = ServiceConfig::new("svc", PathBuf::from("/bin/svc"));
    assert_eq!(config.backoff_reset_after, BREAKER_WINDOW);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_backoff_starts_over_after_a_healthy_run() {
    let backoff = |attempt| {
        RESET.lock().unwrap().push(attempt);
        Duration::ZERO
    };
    // Every run counts as long enough here.
    let steps = backoff_steps(&RESET, backoff, Some(Duration::ZERO)).await;
    assert_eq!(steps, [0, 0]);
}

async fn pumped(output: &[u8]) -> Vec<String> {
    let logs = Arc::new(LogSink::memory_only());
    let reader = std::io::Cursor::new([output, b"the end\n"].concat());
    spawn_log_pump(Arc::clone(&logs), reader, "stdout");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !logs.last_lines().iter().any(|l| l.ends_with("the end")) {
        assert!(Instant::now() < deadline, "the pump stopped early");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    logs.last_lines()
}

#[tokio::test]
async fn output_that_is_not_utf8_does_not_stop_the_log_pump() {
    let lines = pumped(b"first\n\xff\xfe broken \xc3\nwindows\r\nlast").await;
    assert_eq!(
        lines,
        [
            "[stdout] first",
            "[stdout] \u{fffd}\u{fffd} broken \u{fffd}",
            "[stdout] windows",
            "[stdout] lastthe end",
        ]
    );
}

/// The whole path: a service that writes bytes that are not text keeps its
/// output pipe, so what it writes afterwards still arrives.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_writing_binary_output_keeps_being_logged() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!(
        "#!/bin/sh\nprintf '\\377\\376\\n'\nwhile [ ! -e {0}/go ]; do sleep 0.02; done\n\
         echo still-here\nexec sleep 3600\n",
        dir.path().display()
    );
    let bin = write_script(dir.path(), "binary-output", &body);
    let gate = Gate::opened().await;
    let sup = ServiceSupervisor::new(config(bin, &gate), None);
    sup.start().await.unwrap();

    let seen =
        |sup: &ServiceSupervisor, what: &str| sup.last_logs().iter().any(|l| l.contains(what));
    let deadline = Instant::now() + Duration::from_secs(90);
    while !seen(&sup, "\u{fffd}\u{fffd}") {
        assert!(Instant::now() < deadline, "{:?}", sup.last_logs());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    std::fs::write(dir.path().join("go"), b"").unwrap();
    while !seen(&sup, "still-here") {
        assert!(Instant::now() < deadline, "{:?}", sup.last_logs());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(sup.restart_total(), 0);
    sup.stop().await;
}
