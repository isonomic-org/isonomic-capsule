// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The upper bound on the tests' waits for something that is on its way:
//! a wait that would never end fails its test instead of holding the run.
//! Nothing waits on the bound to decide anything; it only ends a test that
//! has already failed.

use std::future::Future;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Far past anything a passing test waits for, even on a loaded machine.
/// A safety net on the wall clock only: no test reads it to decide.
pub const BOUND: Duration = Duration::from_secs(60);

/// `wait`, or a failure naming `what` once `BOUND` has passed.
pub async fn within<T>(what: &str, wait: impl Future<Output = T>) -> T {
    tokio::time::timeout(BOUND, wait)
        .await
        .unwrap_or_else(|_| panic!("{what} did not happen within {BOUND:?}"))
}

/// Wait for `cond` to hold, giving the other tasks a turn between looks,
/// or fail naming `what` once `BOUND` has passed. For state that changes
/// without an event to wait on.
pub async fn until(what: &str, mut cond: impl FnMut() -> bool) {
    within(what, async {
        while !cond() {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

/// `work`, run on a thread of its own, or a failure naming `what` once
/// `BOUND` has passed. Unlike `spawn_blocking`, whose threads the runtime
/// waits for as it shuts down, a stuck thread here does not hold the test.
pub async fn blocking_within<T: Send + 'static>(
    what: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)));
    });
    match within(what, rx).await {
        Ok(Ok(value)) => value,
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(_) => unreachable!("the thread sends before it ends"),
    }
}

/// The thread's result (its panic carried on), or a failure naming `what`
/// once `BOUND` has passed.
pub fn join_within<T: Send + 'static>(what: &str, thread: JoinHandle<T>) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(thread.join());
    });
    match rx.recv_timeout(BOUND) {
        Ok(Ok(value)) => value,
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(_) => panic!("{what} did not happen within {BOUND:?}"),
    }
}

/// Wait on this thread for `cond` to hold, yielding between looks, or fail
/// naming `what` once `BOUND` has passed. For threads, not tasks.
pub fn spin_until(what: &str, mut cond: impl FnMut() -> bool) {
    let started = Instant::now();
    while !cond() {
        assert!(
            started.elapsed() < BOUND,
            "{what} did not happen within {BOUND:?}"
        );
        std::thread::yield_now();
    }
}
