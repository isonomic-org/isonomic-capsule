// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for `dependents.rs`: a tier-3 service starts on first use, after
//! what it declares; a need that cannot be healthy refuses it and launches
//! nothing; a need that degrades pauses it, and its next caller starts it
//! again. Services are shell stand-ins behind a fake protocol server.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

use super::*;
use crate::bound::within;
use crate::dependents::pause_when_degraded;
use crate::probe::Readiness;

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

async fn pong_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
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
    port
}

async fn config(dir: &Path, name: &str, fail: bool) -> ServiceConfig {
    let mut config = ServiceConfig::new(name, stand_in(dir, name, fail));
    config.readiness = Readiness::RedisPing;
    config.port = Some(pong_port().await);
    config.start_timeout = Duration::from_secs(10);
    config.probe_interval = Duration::from_millis(25);
    config.steady_probe_interval = Duration::from_secs(3600);
    config.stop_grace = Duration::from_secs(5);
    config
}

/// A service whose start can only fail: its program exits at once and
/// nothing ever answers its probe.
async fn broken(dir: &Path, name: &str) -> (ServiceConfig, std::net::TcpListener) {
    let mut config = config(dir, name, true).await;
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    config.port = Some(silent.local_addr().unwrap().port());
    config.start_timeout = Duration::from_secs(2);
    (config, silent)
}

/// How many times the supervisor launched a service, from its own log.
fn launches(stack: &Stack, name: &str) -> usize {
    let logs = stack.get(name).unwrap().last_logs();
    logs.iter().filter(|l| l.starts_with("spawned ")).count()
}

fn state(stack: &Stack, name: &str) -> ServiceState {
    stack.get(name).unwrap().state()
}

/// Wait for `service` to reach `wanted`, on its own state changes.
async fn reaches(service: &ServiceSupervisor, wanted: ServiceState) {
    let mut states = service.subscribe();
    within("the state", async {
        while *states.borrow_and_update() != wanted {
            states.changed().await.unwrap();
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dependent_names_only_services_registered_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = Stack::new(None);
    stack.add("core", Tier::T1, config(dir.path(), "core", false).await);
    let unknown = stack.add_dependent(
        "cell",
        config(dir.path(), "cell", false).await,
        &["core", "later"],
    );
    assert_eq!(unknown.err(), Some(LazyError::Unknown("later".into())));
    assert!(stack.get("cell").is_none(), "nothing was registered");
    // Itself is not registered yet either.
    let own = stack.add_dependent("cell", config(dir.path(), "cell", false).await, &["cell"]);
    assert_eq!(own.err(), Some(LazyError::Unknown("cell".into())));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dependent_starts_on_first_use_after_what_it_declares() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = Stack::new(None);
    stack.add("core", Tier::T1, config(dir.path(), "core", false).await);
    stack.add("lazy", Tier::T2, config(dir.path(), "lazy", false).await);
    stack
        .add_dependent("inner", config(dir.path(), "inner", false).await, &["lazy"])
        .unwrap();
    stack
        .add_dependent(
            "cell",
            config(dir.path(), "cell", false).await,
            &["core", "inner"],
        )
        .unwrap();
    let stack = Arc::new(stack);

    within("the core tiers", stack.start_tier_0_1())
        .await
        .unwrap();
    for name in ["lazy", "inner", "cell"] {
        assert_eq!(launches(&stack, name), 0, "{name} is not started at boot");
        let tier = if name == "lazy" { Tier::T2 } else { Tier::T3 };
        assert!(idle_lazy(tier, state(&stack, name)), "{name} is idle");
    }

    // Every caller shares the one start, of the service and of its needs.
    let callers: Vec<_> = (0..4)
        .map(|_| {
            let stack = Arc::clone(&stack);
            tokio::spawn(async move { stack.ensure_started("cell").await })
        })
        .collect();
    for caller in callers {
        within("a caller", caller).await.unwrap().unwrap();
    }
    for name in ["lazy", "inner", "cell"] {
        assert_eq!(state(&stack, name), ServiceState::Healthy, "{name}");
        assert_eq!(launches(&stack, name), 1, "{name}");
    }
    assert_eq!(stack.aggregate_state(), ServiceState::Healthy);
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_need_that_cannot_start_refuses_the_dependent_and_launches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = Stack::new(None);
    let (lazy, _silent) = broken(dir.path(), "lazy").await;
    stack.add("lazy", Tier::T2, lazy);
    stack
        .add_dependent("cell", config(dir.path(), "cell", false).await, &["lazy"])
        .unwrap();

    let refused = within("the start", stack.ensure_started("cell")).await;
    match refused {
        Err(LazyError::Needs {
            name,
            needs,
            reason,
        }) => {
            assert_eq!((name.as_str(), needs.as_str()), ("cell", "lazy"));
            assert!(reason.contains("lazy did not start"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(launches(&stack, "cell"), 0);
    assert_eq!(state(&stack, "cell"), ServiceState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_need_that_is_not_running_refuses_the_dependent() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = Stack::new(None);
    stack.add("core", Tier::T1, config(dir.path(), "core", false).await);
    stack
        .add_dependent("cell", config(dir.path(), "cell", false).await, &["core"])
        .unwrap();

    // The core tiers were never started: a dependent starts no core service.
    let refused = within("the start", stack.ensure_started("cell")).await;
    let reason = match refused {
        Err(LazyError::Needs { reason, .. }) => reason,
        other => panic!("{other:?}"),
    };
    assert_eq!(reason, "core is stopped");
    assert_eq!(launches(&stack, "core"), 0);
    assert_eq!(launches(&stack, "cell"), 0);

    // Once it is healthy, the same call starts the dependent.
    within("the core tiers", stack.start_tier_0_1())
        .await
        .unwrap();
    within("the start", stack.ensure_started("cell"))
        .await
        .unwrap();
    assert_eq!(launches(&stack, "cell"), 1);
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_need_that_degrades_pauses_the_dependent() {
    let dir = tempfile::tempdir().unwrap();
    let cell = Arc::new(ServiceSupervisor::new(
        config(dir.path(), "cell", false).await,
        None,
    ));
    cell.start().await.unwrap();
    let (need, needed) = watch::channel(ServiceState::Healthy);
    let watched = Arc::new(AtomicU64::new(1));
    let watcher = tokio::spawn(pause_when_degraded(
        Arc::clone(&cell),
        "core".into(),
        needed,
        Arc::clone(&watched),
        1,
    ));

    // A crash the need comes back from pauses nothing.
    need.send(ServiceState::Starting).unwrap();
    need.send(ServiceState::Healthy).unwrap();
    tokio::task::yield_now().await;
    assert_eq!(cell.state(), ServiceState::Healthy);
    assert!(!watcher.is_finished());

    need.send(ServiceState::Degraded).unwrap();
    within("the watcher", watcher).await.unwrap();
    assert_eq!(cell.state(), ServiceState::Stopped);
    assert_eq!(cell.pid().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watcher_ends_with_its_start_and_stops_nothing_later() {
    let dir = tempfile::tempdir().unwrap();
    let cell = Arc::new(ServiceSupervisor::new(
        config(dir.path(), "cell", false).await,
        None,
    ));
    cell.start().await.unwrap();
    let (need, needed) = watch::channel(ServiceState::Healthy);
    let watched = Arc::new(AtomicU64::new(1));
    let first = tokio::spawn(pause_when_degraded(
        Arc::clone(&cell),
        "core".into(),
        needed.clone(),
        Arc::clone(&watched),
        1,
    ));

    // The service is stopped and started again: the first start's watcher
    // ends, whether it saw the stop or only the later start.
    cell.stop().await;
    cell.start().await.unwrap();
    watched.store(2, Ordering::SeqCst);
    need.send(ServiceState::Starting).unwrap();
    within("the first watcher", first).await.unwrap();
    assert_eq!(cell.state(), ServiceState::Healthy);
    cell.stop().await;

    // A watcher whose service has stopped ends without a change to wait for.
    let late = pause_when_degraded(Arc::clone(&cell), "core".into(), needed, watched, 2);
    within("a watcher of a stopped service", late).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_dependent_is_started_again_by_its_next_caller() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = Stack::new(None);
    // A lazy need whose restarts fail at once: once it is killed, its
    // breaker trips.
    let ran = dir.path().join("ran");
    let body = format!(
        "#!/bin/sh\nif [ -e {0} ]; then exit 1; fi\n: > {0}\ntrap 'exit 0' TERM\nwhile :; do sleep 0.05; done\n",
        ran.display()
    );
    let mut lazy = config(dir.path(), "lazy", false).await;
    test_support::write_executable(&lazy.binary_path, body.as_bytes());
    lazy.backoff = |_| Duration::ZERO;
    stack.add("lazy", Tier::T2, lazy);
    stack
        .add_dependent("inner", config(dir.path(), "inner", false).await, &["lazy"])
        .unwrap();
    stack
        .add_dependent("cell", config(dir.path(), "cell", false).await, &["inner"])
        .unwrap();

    within("the start", stack.ensure_started("cell"))
        .await
        .unwrap();
    let pid = stack.get("lazy").unwrap().pid().await.unwrap();
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    reaches(stack.get("lazy").unwrap(), ServiceState::Degraded).await;

    // Both are paused: the one that declares it and the one above that.
    reaches(stack.get("inner").unwrap(), ServiceState::Stopped).await;
    reaches(stack.get("cell").unwrap(), ServiceState::Stopped).await;
    assert!(idle_lazy(Tier::T3, state(&stack, "cell")));

    // While the need is degraded the next caller is refused.
    let refused = within("the start", stack.ensure_started("cell")).await;
    assert!(
        matches!(refused, Err(LazyError::Needs { .. })),
        "{refused:?}"
    );
    assert_eq!(launches(&stack, "cell"), 1);

    // The need is retried and comes back; the next caller starts both.
    std::fs::remove_file(&ran).unwrap();
    within("the retry", stack.retry("lazy")).await.unwrap();
    within("the start", stack.ensure_started("cell"))
        .await
        .unwrap();
    assert_eq!(launches(&stack, "inner"), 2);
    assert_eq!(launches(&stack, "cell"), 2);
    assert_eq!(state(&stack, "cell"), ServiceState::Healthy);
    within("shutdown", stack.shutdown()).await;
}
