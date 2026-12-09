// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for what happens when a start or a run goes wrong: a failed spawn,
//! a start that exits or times out, a hang, a stop during a start, output
//! and the backoff after a healthy run. Included from `service.rs` beside
//! `service_tests.rs`, whose stand-ins they share. Retried first starts are
//! in `retry_tests.rs`, stops that overlap a restart or a newer start in
//! `overlap_tests.rs`, starts whose caller gave up in `cancel_tests.rs`,
//! and the log pump in `pump_tests.rs`.
//!
//! No timer decides anything here. A probe is answered, refused or held by
//! the test's switch and is given an hour to time out; the hang probe runs
//! when the test asks; a wait is for the thing itself to happen. The limits
//! on those waits only end a test that has already failed.

use std::path::Path;
use std::sync::Mutex as StdMutex;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{oneshot, watch};

use super::retry_tests::until;
use super::tests::{test_config, write_script};
use super::*;

/// What the stand-in protocol server does with a probe.
#[derive(Clone, Copy, PartialEq)]
enum Answer {
    /// Answer it: the service is ready.
    Pong,
    /// Close the connection unanswered: not ready yet, or hung.
    Nothing,
    /// Keep the probe waiting until the test decides.
    Hold,
}

/// A stand-in protocol server the test switches: a service that is not
/// ready yet, one that is, one that hangs. Every step of a test follows from
/// a switch, never from how long something took.
pub(super) struct Gate {
    pub(super) port: u16,
    answer: watch::Sender<Answer>,
}

impl Gate {
    async fn answering(answer: Answer) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (answer, _) = watch::channel(answer);
        let switch = answer.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let mut answer = switch.subscribe();
                tokio::spawn(async move {
                    let mut buf = [0u8; 64];
                    let _ = sock.read(&mut buf).await;
                    // Bounded, so a server task outlives no hung test: a
                    // probe held past it goes unanswered.
                    let decided = answer.wait_for(|a| *a != Answer::Hold);
                    let decided = tokio::time::timeout(crate::bound::BOUND, decided).await;
                    if decided.is_ok_and(|d| d.is_ok_and(|a| *a == Answer::Pong)) {
                        let _ = sock.write_all(b"+PONG\r\n").await;
                    }
                });
            }
        });
        Self { port, answer }
    }

    pub(super) async fn closed() -> Self {
        Self::answering(Answer::Nothing).await
    }

    pub(super) async fn opened() -> Self {
        Self::answering(Answer::Pong).await
    }

    /// Probes wait, however long, until the gate is opened or closed.
    pub(super) async fn held() -> Self {
        Self::answering(Answer::Hold).await
    }

    pub(super) fn open(&self) {
        self.answer.send_replace(Answer::Pong);
    }

    /// Stop answering: probes fail from here on.
    pub(super) fn close(&self) {
        self.answer.send_replace(Answer::Nothing);
    }
}

pub(super) fn config(binary: PathBuf, gate: &Gate) -> ServiceConfig {
    let (mut config, _) = test_config(binary, gate.port, false);
    // The gate answers, refuses or holds every probe: none times out.
    config.probe_timeout = Duration::from_secs(3600);
    config
}

/// The service stopped answering: run the hang probe twice, now. Two
/// failures in a row are a hang.
pub(super) fn probe_twice(sup: &ServiceSupervisor) {
    sup.shared.probe_now.add_permits(2);
}

/// The process is gone: exited and reaped.
pub(super) async fn gone(pid: u32) {
    until("the process still runs", async || {
        (unsafe { libc::kill(pid as libc::pid_t, 0) }) != 0
    })
    .await;
}

pub(super) fn guarded(sup: &ServiceSupervisor) -> bool {
    sup.shared.guardian.lock().unwrap().is_some()
}

/// The helper a stand-in service starts in its own process group, seen
/// through a fifo: the helper writes a line to it, then holds it open for as
/// long as it lives. The end of the fifo is the helper's death, exactly.
struct Helper {
    up: oneshot::Receiver<()>,
    gone: oneshot::Receiver<()>,
}

const HELPER_WAIT: Duration = Duration::from_secs(60);

impl Helper {
    /// The helper runs.
    async fn up(&mut self) {
        let up = tokio::time::timeout(HELPER_WAIT, &mut self.up).await;
        up.expect("the helper never ran")
            .expect("the helper said nothing");
    }

    /// Nothing holds the fifo any more: the helper was killed.
    async fn gone(self) {
        let gone = tokio::time::timeout(HELPER_WAIT, self.gone).await;
        gone.expect("the helper still runs")
            .expect("the fifo broke");
    }
}

/// A service whose leader starts a helper in the same process group.
fn service_with_a_helper(dir: &Path) -> (PathBuf, Helper) {
    service_with(dir, "(echo up; exec sleep 3600)")
}

/// A service whose leader starts `helper` in its process group, the helper's
/// output going to the fifo.
fn service_with(dir: &Path, helper: &str) -> (PathBuf, Helper) {
    let fifo = dir.join("held");
    let path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let (up, is_up) = oneshot::channel();
    let (gone, is_gone) = oneshot::channel();
    // A plain thread: a blocked read must never hold a test's runtime open.
    let reader = fifo.clone();
    std::thread::spawn(move || {
        use std::io::Read;
        let Ok(mut pipe) = std::fs::File::open(reader) else {
            return;
        };
        let mut line = [0u8; 3];
        if pipe.read_exact(&mut line).is_ok() {
            let _ = up.send(());
            let _ = pipe.read_to_end(&mut Vec::new());
            let _ = gone.send(());
        }
    });
    let body = format!(
        "#!/bin/sh\n{helper} > {} &\nexec sleep 3600\n",
        fifo.display()
    );
    let bin = write_script(dir, "service-with-helper", &body);
    let helper = Helper {
        up: is_up,
        gone: is_gone,
    };
    (bin, helper)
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
    let (bin, mut helper) = service_with_a_helper(dir.path());
    let gate = Gate::held().await;
    let mut config = config(bin, &gate);
    // No clock decides this: the first probe waits for the gate, and when
    // it fails the start has timed out.
    config.start_timeout = Duration::ZERO;
    let sup = Arc::new(ServiceSupervisor::new(config, None));

    let starting = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.start().await }
    });
    helper.up().await;
    let leader = sup.pid().await.expect("a helper with no leader");
    assert_eq!(sup.state(), ServiceState::Starting);

    gate.close();
    let error = starting.await.unwrap().unwrap_err();
    assert!(matches!(error, ServiceError::StartTimeout(..)), "{error}");
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(sup.pid().await, None);
    gone(leader).await;
    helper.gone().await;
    assert!(!guarded(&sup));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hang_kills_the_whole_group() {
    let dir = tempfile::tempdir().unwrap();
    let (bin, mut helper) = service_with_a_helper(dir.path());
    let gate = Gate::opened().await;
    let mut config = config(bin, &gate);
    config.backoff = |_| Duration::from_secs(3600); // one child at a time
    let sup = ServiceSupervisor::new(config, None);
    sup.start().await.unwrap();
    let leader = sup.pid().await.unwrap();
    helper.up().await;

    gate.close(); // alive, but it no longer answers
    probe_twice(&sup);
    helper.gone().await;
    gone(leader).await;
    sup.stop().await;
}

/// The leader ends at the stop signal at once; a helper that ignores it
/// is killed with the group, without waiting out the grace.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_kills_helpers_the_leader_left_behind() {
    let dir = tempfile::tempdir().unwrap();
    let (bin, mut helper) = service_with(dir.path(), "(trap '' TERM; echo up; exec sleep 3600)");
    let gate = Gate::opened().await;
    let mut config = config(bin, &gate);
    config.stop_grace = Duration::from_secs(3600);
    let sup = ServiceSupervisor::new(config, None);
    sup.start().await.unwrap();
    let leader = sup.pid().await.unwrap();
    helper.up().await;

    sup.stop().await;
    gone(leader).await;
    helper.gone().await;
    assert_eq!(sup.state(), ServiceState::Stopped);
}

/// A service starts in its own data folder, never the engine's working
/// directory.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_starts_in_its_data_folder() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("where");
    let body = format!("#!/bin/sh\npwd -P > {}\nexit 1\n", marker.display());
    let bin = write_script(dir.path(), "where", &body);
    let gate = Gate::closed().await;
    let mut config = config(bin, &gate);
    config.data_dir = Some(dir.path().join("data"));
    let sup = ServiceSupervisor::new(config, None);

    let error = sup.start().await.unwrap_err();
    assert!(matches!(error, ServiceError::StartFailed(_)), "{error}");
    let started_in = std::fs::read_to_string(&marker).unwrap();
    let data = dir.path().join("data").canonicalize().unwrap();
    assert_eq!(Path::new(started_in.trim()), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_does_not_wait_for_a_start_that_is_still_probing() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "slow", "#!/bin/sh\nexec sleep 3600\n");
    // The start's probe is held for good: only the stop can end its wait.
    let gate = Gate::held().await;
    let mut config = config(bin, &gate);
    config.start_timeout = Duration::from_secs(3600);
    let sup = Arc::new(ServiceSupervisor::new(config, None));

    let starting = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.start().await }
    });
    // Reading the pid needs the control lock too: it must be free mid-start.
    until("the start never launched", async || {
        let pid = tokio::time::timeout(Duration::from_secs(10), sup.pid()).await;
        pid.expect("the control lock is held through the start")
            .is_some()
    })
    .await;
    let pid = sup.pid().await.unwrap();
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
    gone(pid).await;
    assert!(!guarded(&sup));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_whose_child_exits_does_not_wait_for_its_probe() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "exits", "#!/bin/sh\nexit 1\n");
    // Held for good: only the exit can end the wait.
    let gate = Gate::held().await;
    let mut config = config(bin, &gate);
    config.start_timeout = Duration::from_secs(3600);
    let sup = ServiceSupervisor::new(config, None);

    let error = tokio::time::timeout(Duration::from_secs(60), sup.start()).await;
    let error = error.expect("the start waited for its probe").unwrap_err();
    assert!(matches!(error, ServiceError::StartFailed(_)), "{error}");
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(sup.pid().await, None);
    assert!(!guarded(&sup));
}

/// Crash the healthy service and wait for its replacement.
async fn crash(sup: &ServiceSupervisor) {
    let pid = sup.pid().await.unwrap();
    let restarts = sup.restart_total();
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    until("no restart observed", async || {
        sup.restart_total() > restarts
            && sup.state() == ServiceState::Healthy
            && sup.pid().await.is_some_and(|new| new != pid)
    })
    .await;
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
