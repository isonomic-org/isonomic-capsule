// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's automations: the service on the registry, its runs made
//! through the agents interface as each automation's app, and its loop.
//! It stops before the agents host, so each run writes how it ended.

use std::sync::Arc;

use automations::{AgentStep, Automations, Limits};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub struct Scheduled {
    service: Automations,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

/// Open the service and start looking at the schedules; `None`, logged,
/// if the registry cannot be read.
pub async fn start(
    store: registry::Store,
    agents: Arc<dyn broker::Agents>,
    apps: Arc<broker::Apps>,
) -> Option<Scheduled> {
    let step = Arc::new(AgentStep::new(agents, apps));
    let clock = Arc::new(capsule_core::SystemClock);
    let service = match Automations::open(store, clock, step, Limits::default()).await {
        Ok(service) => service,
        Err(e) => {
            capsule_core::log::line(&format!("automations unavailable: {e}"));
            return None;
        }
    };
    let (stop, stopped) = oneshot::channel::<()>();
    let looking = service.clone();
    let task = tokio::spawn(async move {
        looking
            .serve(async {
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
