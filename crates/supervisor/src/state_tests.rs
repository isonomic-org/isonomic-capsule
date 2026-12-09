// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A state change whose caller is dropped while its registry row is being
//! written: the row is written and the state published all the same, and
//! the next change waits for it. The write is held at a fixed point by the
//! test, so nothing here depends on timing.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use capsule_core::ServiceState;
use registry::ServiceRegistry;

use crate::bound::within;
use crate::service::{ServiceConfig, ServiceSupervisor};

/// A hook that tells the test the write is held, then waits for leave.
fn held() -> (
    crate::state::WriteHook,
    mpsc::Receiver<()>,
    mpsc::Sender<()>,
) {
    let (at_tx, at_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let go_rx = Mutex::new(go_rx);
    let hook: crate::state::WriteHook = Arc::new(move || {
        let _ = at_tx.send(());
        let _ = go_rx.lock().unwrap().recv();
    });
    (hook, at_rx, go_tx)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_whose_caller_is_dropped_mid_write_is_still_published_in_order() {
    let registry = Arc::new(ServiceRegistry::in_memory().unwrap());
    let config = ServiceConfig::new("cache", "/nonexistent".into());
    let sup = ServiceSupervisor::new(config, Some(Arc::clone(&registry)));
    let shared = Arc::clone(&sup.shared);
    let (hook, at, go) = held();
    *shared.write_hook.lock().unwrap() = Some(hook);

    let first = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move { shared.set_state(ServiceState::Healthy).await }
    });
    within(
        "the held write",
        tokio::task::spawn_blocking(move || at.recv()),
    )
    .await
    .unwrap()
    .unwrap();
    // The caller goes away while its row is being written.
    first.abort();
    assert!(within("the dropped caller", first)
        .await
        .unwrap_err()
        .is_cancelled());
    assert_eq!(sup.state(), ServiceState::Stopped, "not published yet");

    // A later change waits its turn behind the held one: when its own row
    // is written, the dropped change is already kept and told.
    let (seen, kept) = (sup.subscribe(), Arc::clone(&registry));
    let found = Arc::new(Mutex::new(None));
    *shared.write_hook.lock().unwrap() = Some(Arc::new({
        let found = Arc::clone(&found);
        move || {
            let row = kept.get("cache").unwrap().unwrap().state;
            *found.lock().unwrap() = Some((*seen.borrow(), row));
        }
    }));
    let second = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move { shared.set_state(ServiceState::Degraded).await }
    });
    go.send(()).unwrap();
    within("the later change", second).await.unwrap();
    assert_eq!(
        *found.lock().unwrap(),
        Some((ServiceState::Healthy, "healthy".to_string())),
        "the dropped change was published before the next was written"
    );

    assert_eq!(sup.state(), ServiceState::Degraded, "the later change last");
    let row = registry.get("cache").unwrap().unwrap();
    assert_eq!(row.state, "degraded");
    assert!(row.last_healthy_unix.is_some(), "the dropped change's row");
}
