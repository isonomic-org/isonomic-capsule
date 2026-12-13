// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the service tests share: a scripted agent runner that can hold a
//! run open until the test lets it go, a clock that only the test moves,
//! and the service on an in-memory registry.

#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use automations::{
    AgentOrder, AgentRun, AgentRunner, Automation, Automations, BoxFuture, Ended, Limits,
    MissedRuns, Run, Spec, Status, Trigger,
};
use capsule_core::{Clock, ManualClock};
use registry::Store;
use test_support::bound;
use tokio::sync::{oneshot, watch};

pub const APP: &str = "com.isonomic.alpha";
pub const OTHER_APP: &str = "com.isonomic.beta";

/// 2026-12-14T00:00:00Z, a Monday.
pub const T0: i64 = 1_797_206_400;
/// 2026-12-14T09:00:00Z.
pub const NINE: i64 = 1_797_238_800;
pub const HOUR: i64 = 3600;
pub const DAY: i64 = 24 * HOUR;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Default)]
struct State {
    orders: Mutex<Vec<AgentOrder>>,
    script: Mutex<VecDeque<Ended>>,
    hold: AtomicBool,
    /// The runs held open, by number: what lets each go.
    gates: Mutex<HashMap<i64, oneshot::Sender<()>>>,
}

/// An agent runner that does what the test says.
///
/// Each run records its order, names its session `ses_<run>` at once, and
/// ends with the next scripted outcome (succeeded, with a result, when
/// nothing is scripted). While holding is on, a run waits until the test
/// releases it. A run that is told to stop ends cancelled.
#[derive(Default)]
pub struct Fake {
    state: Arc<State>,
}

pub fn succeeded(result: &str) -> Ended {
    Ended {
        status: Status::Succeeded,
        reason: None,
        result: Some(result.into()),
        usage: Some((12, 34)),
    }
}

pub fn session_of(n: i64) -> String {
    format!("ses_{n}")
}

async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow_and_update() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

fn cancelled_end() -> Ended {
    Ended {
        status: Status::Cancelled,
        reason: Some("stopped".into()),
        result: None,
        usage: None,
    }
}

impl Fake {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Hold the runs that start from now on, or not.
    pub fn hold(&self, on: bool) {
        self.state.hold.store(on, Ordering::SeqCst);
    }

    /// The outcome of the next run that starts.
    pub fn script(&self, ended: Ended) {
        lock(&self.state.script).push_back(ended);
    }

    /// Every order handed over so far, oldest first.
    pub fn orders(&self) -> Vec<AgentOrder> {
        lock(&self.state.orders).clone()
    }

    pub fn is_held(&self, n: i64) -> bool {
        lock(&self.state.gates).contains_key(&n)
    }

    /// The runs held now, lowest first.
    pub fn held(&self) -> Vec<i64> {
        let mut held: Vec<i64> = lock(&self.state.gates).keys().copied().collect();
        held.sort_unstable();
        held
    }

    /// Wait until run `n` is held.
    pub async fn wait_held(&self, n: i64) {
        bound::until(&format!("run {n} to be held"), || self.is_held(n)).await;
    }

    /// Wait until `count` runs are held; them.
    pub async fn wait_held_count(&self, count: usize) -> Vec<i64> {
        bound::until(&format!("{count} runs to be held"), || {
            self.held().len() == count
        })
        .await;
        self.held()
    }

    /// Let run `n` end.
    pub fn release(&self, n: i64) {
        let gate = lock(&self.state.gates).remove(&n);
        gate.unwrap_or_else(|| panic!("run {n} is not held"))
            .send(())
            .unwrap();
    }
}

impl AgentRunner for Fake {
    fn run(
        &self,
        order: AgentOrder,
        session: oneshot::Sender<String>,
        mut cancel: watch::Receiver<bool>,
    ) -> BoxFuture<Ended> {
        let state = Arc::clone(&self.state);
        let n = order.run;
        lock(&state.orders).push(order);
        let _ = session.send(session_of(n));
        let gate = state.hold.load(Ordering::SeqCst).then(|| {
            let (open, opened) = oneshot::channel();
            lock(&state.gates).insert(n, open);
            opened
        });
        let scripted = lock(&state.script).pop_front();
        let outcome = scripted.unwrap_or_else(|| succeeded(&format!("done {n}")));
        Box::pin(async move {
            match gate {
                Some(gate) => tokio::select! {
                    _ = cancelled(&mut cancel) => {
                        lock(&state.gates).remove(&n);
                        return cancelled_end();
                    }
                    _ = gate => {}
                },
                None if *cancel.borrow() => return cancelled_end(),
                None => {}
            }
            outcome
        })
    }
}

/// The service, its clock and its runner.
pub struct Harness {
    pub clock: Arc<ManualClock>,
    pub fake: Arc<Fake>,
    pub store: Store,
    pub svc: Automations,
}

pub async fn open(
    store: Store,
    clock: &Arc<ManualClock>,
    fake: &Arc<Fake>,
    limits: Limits,
) -> Automations {
    let clock: Arc<dyn Clock> = clock.clone();
    let runner: Arc<dyn AgentRunner> = fake.clone();
    bound::within(
        "the service to open",
        Automations::open(store, clock, runner, limits),
    )
    .await
    .unwrap()
}

pub async fn harness_with(now: i64, limits: Limits) -> Harness {
    let clock = Arc::new(ManualClock::at(now));
    let fake = Fake::new();
    let store = Store::in_memory().unwrap();
    let svc = open(store.clone(), &clock, &fake, limits).await;
    Harness {
        clock,
        fake,
        store,
        svc,
    }
}

pub async fn harness(now: i64) -> Harness {
    harness_with(now, Limits::default()).await
}

pub fn cron(expr: &str, zone: &str) -> Trigger {
    Trigger::Cron {
        expr: expr.into(),
        zone: zone.into(),
    }
}

/// Every day at 09:00 UTC.
pub fn daily_nine() -> Trigger {
    cron("0 9 * * *", "UTC")
}

pub fn hourly() -> Trigger {
    cron("0 * * * *", "UTC")
}

pub fn spec(trigger: Trigger) -> Spec {
    Spec {
        name: "Morning summary".into(),
        trigger,
        missed: MissedRuns::Latest,
        step: AgentRun {
            preset: "chat".into(),
            model: None,
            instructions: "Summarise the news".into(),
            wall_clock_secs: 600,
        },
    }
}

impl Harness {
    pub async fn create(&self, trigger: Trigger) -> Automation {
        self.create_spec(spec(trigger)).await
    }

    pub async fn create_spec(&self, spec: Spec) -> Automation {
        self.svc.create(APP, spec).await.unwrap()
    }

    /// Set the clock and look at the schedules.
    pub async fn tick_at(&self, now: i64) -> Option<i64> {
        self.clock.set(now);
        self.svc.tick().await.unwrap()
    }

    /// Wait for every run started so far to end.
    pub async fn settle(&self) {
        settle(&self.svc).await;
    }

    /// The automation's ledger, oldest first.
    pub async fn ledger(&self, id: &str) -> Vec<Run> {
        let mut runs = self.svc.runs(APP, id, 200).await.unwrap();
        runs.reverse();
        runs
    }

    pub async fn run(&self, n: i64) -> Run {
        self.svc.run(APP, n).await.unwrap()
    }

    /// Every row of the ledger, of every automation.
    pub async fn rows_in_store(&self) -> i64 {
        self.store
            .read(|c| c.query_row("SELECT count(*) FROM automation_runs", [], |r| r.get(0)))
            .await
            .unwrap()
    }
}

pub async fn settle(svc: &Automations) {
    bound::within("the runs to settle", svc.settled()).await;
}

/// The statuses of a ledger, oldest first.
pub fn statuses(runs: &[Run]) -> Vec<Status> {
    runs.iter().map(|r| r.status).collect()
}
