// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for `dependents.rs`: a tier-3 service starts on first use, after
//! what it declares; a core need that is not healthy refuses it before
//! anything is launched; a need that degrades pauses it, whoever started
//! it, and its next caller starts it again. Services are shell stand-ins
//! behind a fake protocol server, as in the stack's other tests; every
//! wait is for the thing itself, under one upper bound.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

use super::*;
use crate::bound::within;
use crate::dependents::{pause_while_degraded, pauses};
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

/// A program that runs until stopped the first time, noting it in `ran`,
/// and exits at once every time after: once it is killed its restarts
/// fail, and its breaker trips.
fn once_then_fails(ran: &Path) -> String {
    format!(
        "#!/bin/sh\nif [ -e {0} ]; then exit 1; fi\n: > {0}\ntrap 'exit 0' TERM\nwhile :; do sleep 0.05; done\n",
        ran.display()
    )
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

    // A name is taken once: a service registered again could come to need
    // what needs it.
    stack
        .add_dependent("cell", config(dir.path(), "cell", false).await, &["core"])
        .unwrap();
    let again = stack.add_dependent("core", config(dir.path(), "core", false).await, &["cell"]);
    assert_eq!(again.err(), Some(LazyError::Registered("core".into())));
    let twice = stack.add_dependent("cell", config(dir.path(), "cell", false).await, &["cell"]);
    assert_eq!(twice.err(), Some(LazyError::Registered("cell".into())));
    assert!(stack.entry("core").unwrap().needs.is_empty());
    assert_eq!(stack.entry("cell").unwrap().needs, ["core"]);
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
async fn a_need_that_cannot_start_refuses_the_dependent_which_is_not_launched() {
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
    stack.add("lazy", Tier::T2, config(dir.path(), "lazy", false).await);
    stack
        .add_dependent("inner", config(dir.path(), "inner", false).await, &["core"])
        .unwrap();
    // The core service is needed only through `inner`, after the lazy one.
    stack
        .add_dependent(
            "cell",
            config(dir.path(), "cell", false).await,
            &["lazy", "inner"],
        )
        .unwrap();

    // The core tiers were never started: a dependent starts no core
    // service, and is refused before the lazy one it declares first is
    // launched.
    let refused = within("the start", stack.ensure_started("cell")).await;
    match refused {
        Err(LazyError::Needs { needs, reason, .. }) => {
            assert_eq!(
                (needs.as_str(), reason.as_str()),
                ("core", "core is stopped")
            );
        }
        other => panic!("{other:?}"),
    }
    for name in ["core", "lazy", "inner", "cell"] {
        assert_eq!(launches(&stack, name), 0, "{name}");
    }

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

#[test]
fn only_a_degraded_need_pauses_and_only_a_service_that_is_up() {
    use ServiceState::{Degraded, Healthy, Starting, Stopped};
    // A need that crashes and is restarted goes Starting, then Healthy;
    // one deliberately stopped goes Stopped. Neither pauses.
    for need in [Healthy, Starting, Stopped] {
        for own in [Stopped, Starting, Healthy, Degraded] {
            assert!(!pauses(own, [Healthy, need]), "{own:?} {need:?}");
        }
    }
    assert!(pauses(Healthy, [Healthy, Degraded]));
    assert!(pauses(Starting, [Degraded]));
    // Nothing to stop.
    assert!(!pauses(Stopped, [Degraded]));
    assert!(!pauses(Degraded, [Degraded]));
    assert!(!pauses(Healthy, []));
}

#[tokio::test(flavor = "multi_thread")]
async fn one_watcher_pauses_every_start_and_ends_with_its_service() {
    let dir = tempfile::tempdir().unwrap();
    let cell = Arc::new(ServiceSupervisor::new(
        config(dir.path(), "cell", false).await,
        None,
    ));
    let (need, needed) = watch::channel(ServiceState::Healthy);
    // Watching from before the first start, as the stack does.
    let watcher = tokio::spawn(pause_while_degraded(
        Arc::downgrade(&cell),
        cell.subscribe(),
        vec![("core".to_string(), needed)],
    ));

    for round in 0..2 {
        cell.start().await.unwrap();
        assert_eq!(cell.state(), ServiceState::Healthy, "round {round}");
        need.send(ServiceState::Degraded).unwrap();
        reaches(&cell, ServiceState::Stopped).await;
        assert_eq!(cell.pid().await, None);
        // The need comes back, for the next round's start.
        need.send(ServiceState::Healthy).unwrap();
    }
    assert!(!watcher.is_finished(), "the watcher outlives a pause");

    // It holds the service by a weak handle: gone with it.
    drop(cell);
    within("the watcher", watcher).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_whose_caller_gave_up_is_watched_all_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = Stack::new(None);
    let ran = dir.path().join("ran");
    let mut lazy = config(dir.path(), "lazy", false).await;
    test_support::write_executable(&lazy.binary_path, once_then_fails(&ran).as_bytes());
    lazy.backoff = |_| Duration::ZERO;
    stack.add("lazy", Tier::T2, lazy);
    stack
        .add_dependent("cell", config(dir.path(), "cell", false).await, &["lazy"])
        .unwrap();
    let stack = Arc::new(stack);

    // The caller is dropped as soon as the service's own start is under
    // way; the start runs on without it.
    let caller = tokio::spawn({
        let stack = Arc::clone(&stack);
        async move { stack.ensure_started("cell").await }
    });
    let cell = Arc::clone(stack.get("cell").unwrap());
    let mut states = cell.subscribe();
    within("the start to begin", async {
        while *states.borrow_and_update() == ServiceState::Stopped {
            states.changed().await.unwrap();
        }
    })
    .await;
    caller.abort();
    let _ = caller.await;
    reaches(&cell, ServiceState::Healthy).await;

    let pid = stack.get("lazy").unwrap().pid().await.unwrap();
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    reaches(stack.get("lazy").unwrap(), ServiceState::Degraded).await;
    reaches(&cell, ServiceState::Stopped).await;
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_degraded_dependent_is_refused_before_its_needs_are_started() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = Stack::new(None);
    stack.add("lazy", Tier::T2, config(dir.path(), "lazy", false).await);
    let ran = dir.path().join("ran");
    let mut cell = config(dir.path(), "cell", false).await;
    test_support::write_executable(&cell.binary_path, once_then_fails(&ran).as_bytes());
    cell.backoff = |_| Duration::ZERO;
    stack.add_dependent("cell", cell, &["lazy"]).unwrap();

    within("the start", stack.ensure_started("cell"))
        .await
        .unwrap();
    // Its own breaker trips, and what it needs is idle again.
    let pid = stack.get("cell").unwrap().pid().await.unwrap();
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    reaches(stack.get("cell").unwrap(), ServiceState::Degraded).await;
    within("the stop", stack.get("lazy").unwrap().stop()).await;

    let refused = within("the start", stack.ensure_started("cell")).await;
    match refused {
        Err(LazyError::Failed { reason, .. }) => {
            assert_eq!(reason, "cell is degraded; retry it first");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(launches(&stack, "lazy"), 1);
    assert_eq!(state(&stack, "lazy"), ServiceState::Stopped);

    // Retried, it starts after what it declares.
    std::fs::remove_file(&ran).unwrap();
    within("the retry", stack.retry("cell")).await.unwrap();
    assert_eq!(launches(&stack, "lazy"), 2);
    assert_eq!(state(&stack, "cell"), ServiceState::Healthy);
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_waited_is_not_told_of_a_start_paused_since() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = Stack::new(None);
    stack.add("lazy", Tier::T2, config(dir.path(), "lazy", false).await);
    stack
        .add_dependent("cell", config(dir.path(), "cell", false).await, &["lazy"])
        .unwrap();
    let entry = stack.entry("cell").unwrap();

    // A caller queues behind a start in flight...
    let turn = entry.lazy.lock.lock().await;
    let mut waiting = Box::pin(stack.ensure_started("cell"));
    tokio::select! {
        biased;
        early = &mut waiting => panic!("{early:?}"),
        () = std::future::ready(()) => {}
    }
    // ...which succeeds and is paused before that caller's turn comes:
    // the attempt's outcome stands, and the service is stopped.
    *entry.lazy.last.lock().unwrap() = Some(Ok(()));
    entry.lazy.attempts.fetch_add(1, Ordering::SeqCst);
    drop(turn);

    // It is not told "started" of a stopped service: it starts it.
    within("the start", waiting).await.unwrap();
    assert_eq!(state(&stack, "cell"), ServiceState::Healthy);
    assert_eq!(launches(&stack, "cell"), 1);
    within("shutdown", stack.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_dependent_is_started_again_by_its_next_caller() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = Stack::new(None);
    let ran = dir.path().join("ran");
    let mut lazy = config(dir.path(), "lazy", false).await;
    test_support::write_executable(&lazy.binary_path, once_then_fails(&ran).as_bytes());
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
