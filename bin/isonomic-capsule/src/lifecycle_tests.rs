// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The way down with steps that never finish. The clock is the runtime's
//! paused one: it moves only when every task is waiting, so no test waits
//! for real time.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;

use super::{leave, Limits, Running, Step};

/// A step that notes it ran.
fn noting(steps: &Arc<Mutex<Vec<&'static str>>>, name: &'static str) -> Step {
    let steps = Arc::clone(steps);
    Box::pin(async move { steps.lock().unwrap().push(name) })
}

/// A step that never finishes.
fn stuck() -> Step {
    Box::pin(std::future::pending())
}

struct Engine {
    running: Running<&'static str>,
    socket: std::path::PathBuf,
    /// Set when the accept loop was told to stop.
    closed: Arc<AtomicBool>,
    _dir: tempfile::TempDir,
}

/// An engine whose accept loop ends when told to, with a socket file.
fn engine(agents: Step, models: Step, start: Step, services: Step) -> Engine {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("engine.sock");
    std::fs::write(&socket, b"").unwrap();
    let (closing, closed_rx) = oneshot::channel();
    let closed = Arc::new(AtomicBool::new(false));
    let told = Arc::clone(&closed);
    let server = tokio::spawn(async move {
        let _ = closed_rx.await;
        told.store(true, Ordering::SeqCst);
        "the lock"
    });
    let running = Running {
        closing,
        server,
        agents,
        models,
        starting: tokio::spawn(start),
        services,
        sockets: vec![socket.clone()],
        limits: Limits::default(),
    };
    Engine {
        running,
        socket,
        closed,
        _dir: dir,
    }
}

#[tokio::test(start_paused = true)]
async fn the_steps_run_in_order_and_the_socket_file_goes_last() {
    let steps = Arc::new(Mutex::new(Vec::new()));
    let engine = engine(
        noting(&steps, "agents"),
        noting(&steps, "models"),
        Box::pin(async {}),
        noting(&steps, "services"),
    );
    let began = tokio::time::Instant::now();
    engine.running.shut_down().await;

    assert!(engine.closed.load(Ordering::SeqCst));
    assert_eq!(*steps.lock().unwrap(), ["agents", "models", "services"]);
    assert!(!engine.socket.exists());
    assert_eq!(began.elapsed(), Duration::ZERO, "nothing waited");
}

#[tokio::test(start_paused = true)]
async fn a_stuck_agents_host_or_model_worker_does_not_keep_the_services_running() {
    let steps = Arc::new(Mutex::new(Vec::new()));
    let engine = engine(
        stuck(),
        stuck(),
        noting(&steps, "start"),
        noting(&steps, "services"),
    );
    let limits = engine.running.limits;
    let began = tokio::time::Instant::now();
    engine.running.shut_down().await;

    assert_eq!(*steps.lock().unwrap(), ["start", "services"]);
    assert!(!engine.socket.exists(), "the socket file was left behind");
    assert_eq!(began.elapsed(), limits.agents + limits.models);
    let log = crate::test_log::logged().join("\n");
    for line in [
        "shutdown: the agents host did not finish in 10 s; going on without it",
        "shutdown: the model workers did not finish in 30 s; going on without it",
    ] {
        assert!(log.contains(line), "no {line:?} in: {log}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_start_that_never_settles_is_given_up_and_the_services_are_stopped() {
    let steps = Arc::new(Mutex::new(Vec::new()));
    // Dropped when the start is given up, not before.
    let (held, given_up) = oneshot::channel::<()>();
    let start: Step = Box::pin(async move {
        let _held = held;
        std::future::pending::<()>().await;
    });
    let engine = engine(
        noting(&steps, "agents"),
        noting(&steps, "models"),
        start,
        Box::pin({
            let steps = Arc::clone(&steps);
            async move {
                // The start is gone by the time the services are stopped.
                assert!(given_up.await.is_err());
                steps.lock().unwrap().push("services");
            }
        }),
    );
    let limits = engine.running.limits;
    let began = tokio::time::Instant::now();
    engine.running.shut_down().await;

    assert_eq!(*steps.lock().unwrap(), ["agents", "models", "services"]);
    assert!(!engine.socket.exists(), "the socket file was left behind");
    assert_eq!(began.elapsed(), limits.start);
}

#[tokio::test(start_paused = true)]
async fn a_stuck_service_stop_still_removes_the_socket_file() {
    let steps = Arc::new(Mutex::new(Vec::new()));
    let engine = engine(
        noting(&steps, "agents"),
        noting(&steps, "models"),
        noting(&steps, "start"),
        stuck(),
    );
    let limits = engine.running.limits;
    let began = tokio::time::Instant::now();
    engine.running.shut_down().await;

    assert!(!engine.socket.exists(), "the socket file was left behind");
    assert_eq!(began.elapsed(), limits.services);
}

/// A blocking call that never returned does not keep the process: the
/// runtime is left with the call still parked. No time is given, so the
/// test waits for none.
#[test]
fn a_blocking_call_that_never_returns_does_not_keep_the_engine_from_exiting() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .build()
        .unwrap();
    let (began, has_begun) = std::sync::mpsc::channel::<()>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    runtime.spawn_blocking(move || {
        began.send(()).unwrap();
        let _ = released.recv();
    });
    has_begun
        .recv_timeout(test_support::bound::BOUND)
        .expect("the blocking call to begin");

    leave(runtime, Duration::ZERO);
    drop(release);
}
