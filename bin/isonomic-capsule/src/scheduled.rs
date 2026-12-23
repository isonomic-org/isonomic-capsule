// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's automations: the service on the registry, its runs made
//! through the agents interface as each automation's app, and its loop.
//! The loop's first look waits until the core services' start has
//! settled, so a run caught up at the start finds them up. It stops
//! before the agents host, so each run writes how it ended.

use std::sync::Arc;

use automations::{AgentRunner, AgentStep, Automations, Limits};
use capsule_core::Clock;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub struct Scheduled {
    service: Automations,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

/// Open the service, and look at the schedules once `settled` is told
/// (or dropped) at the end of the core services' start; `None`, logged,
/// if the registry cannot be read.
pub async fn start(
    store: registry::Store,
    agents: Arc<dyn broker::Agents>,
    apps: Arc<broker::Apps>,
    settled: oneshot::Receiver<()>,
) -> Option<Scheduled> {
    let step = Arc::new(AgentStep::new(agents, apps));
    start_with(store, step, Arc::new(capsule_core::SystemClock), settled).await
}

async fn start_with(
    store: registry::Store,
    runner: Arc<dyn AgentRunner>,
    clock: Arc<dyn Clock>,
    settled: oneshot::Receiver<()>,
) -> Option<Scheduled> {
    let service = match Automations::open(store, clock, runner, Limits::default()).await {
        Ok(service) => service,
        Err(e) => {
            capsule_core::log::line(&format!("automations unavailable: {e}"));
            return None;
        }
    };
    let (stop, stopped) = oneshot::channel::<()>();
    let looking = service.clone();
    let task = tokio::spawn(async move {
        let ready = async {
            let _ = settled.await;
        };
        looking
            .serve_after(ready, async {
                let _ = stopped.await;
            })
            .await
    });
    Some(Scheduled {
        service,
        stop,
        task,
    })
}

impl Scheduled {
    /// Stop the loop, then every run in hand, and wait for them to be
    /// written.
    pub async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
        self.service.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use automations::{AgentOrder, BoxFuture, Ended, MissedRuns, Spec, Status, Trigger};
    use capsule_core::ManualClock;
    use test_support::bound;
    use tokio::sync::watch;

    /// 2026-12-14T09:00:00Z.
    const NINE: i64 = 1_797_238_800;

    /// A run that goes on until it is told to stop, then ends cancelled.
    struct UntilStopped;

    impl AgentRunner for UntilStopped {
        fn run(
            &self,
            order: AgentOrder,
            session: oneshot::Sender<String>,
            mut cancel: watch::Receiver<bool>,
        ) -> BoxFuture<Ended> {
            let _ = session.send(format!("ses_{}", order.run));
            Box::pin(async move {
                while !*cancel.borrow_and_update() {
                    if cancel.changed().await.is_err() {
                        break;
                    }
                }
                Ended {
                    status: Status::Cancelled,
                    reason: Some("stopped".into()),
                    result: None,
                    usage: None,
                }
            })
        }
    }

    fn daily_nine() -> Spec {
        Spec {
            name: "Morning summary".into(),
            trigger: Trigger::Cron {
                expr: "0 9 * * *".into(),
                zone: "UTC".into(),
            },
            missed: MissedRuns::Latest,
            step: automations::AgentRun {
                preset: "chat".into(),
                model: None,
                instructions: "Summarise the news".into(),
                wall_clock_secs: 600,
            },
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runs_wait_for_the_start_and_are_written_before_the_stop_returns() {
        let clock = Arc::new(ManualClock::at(NINE - 100));
        let store = registry::Store::in_memory().unwrap();
        let (started, settled) = oneshot::channel();
        let scheduled = start_with(store, Arc::new(UntilStopped), clock.clone(), settled)
            .await
            .unwrap();
        let service = scheduled.service.clone();
        let a = service.create("com.isonomic.alpha", daily_nine()).await;
        let a = a.unwrap();
        clock.set(NINE);
        let ledger = || service.runs("com.isonomic.alpha", &a.id, 10);
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(
            ledger().await.unwrap().is_empty(),
            "it looked before the start"
        );

        started.send(()).unwrap();
        bound::within("the run to start", async {
            loop {
                let runs = ledger().await.unwrap();
                if runs.first().is_some_and(|r| r.status == Status::Running) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        // What the engine does before it stops the agents host: once this
        // returns, the run has ended and how is written.
        bound::within("the stop", scheduled.stop()).await;
        let runs = ledger().await.unwrap();
        assert_eq!(runs[0].status, Status::Cancelled);
        assert!(runs[0].ended.is_some());
    }
}
