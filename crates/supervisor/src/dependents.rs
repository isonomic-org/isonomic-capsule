// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tier 3 (architecture spec, section 4.2): a service that declares the
//! services it needs, and starts once they are healthy.
//!
//! It starts on first use, as a lazy service does (`Stack::ensure_started`),
//! after each service it declares, in the order declared. A lazy or tier-3
//! one is started first, through its own RAM gate and its own needs. A core
//! one still starting is waited for; one that is stopped or degraded
//! refuses the start, since only the engine's own start and `system.retry`
//! start a core service. A refused start launches nothing.
//!
//! While it runs, a service it needs, directly or through another tier-3
//! service, whose breaker trips (Degraded) pauses it: it is stopped as a
//! deliberate stop does, and counts as idle from then on. It is never
//! started again unasked: its next caller starts it, once what it declares
//! is healthy again. A needed service that crashes and comes back within
//! its breaker's window pauses nothing.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use capsule_core::{ServiceState, Tier};
use tokio::sync::watch;

use crate::service::{ServiceConfig, ServiceSupervisor};
use crate::stack::{LazyError, Stack, StackService};

impl Stack {
    /// Register a tier-3 service that needs the services named, each
    /// registered already, so no service can come to need itself. It is
    /// started by `ensure_started`, never at boot.
    pub fn add_dependent(
        &mut self,
        name: impl Into<String>,
        config: ServiceConfig,
        needs: &[&str],
    ) -> Result<Arc<ServiceSupervisor>, LazyError> {
        if let Some(unknown) = needs.iter().find(|need| self.get(need).is_none()) {
            return Err(LazyError::Unknown(unknown.to_string()));
        }
        let needs = needs.iter().map(|need| need.to_string()).collect();
        Ok(self.insert(name.into(), Tier::T3, config, None, needs))
    }

    /// Every service `entry` declares is healthy, each lazy one started
    /// first; else why not. Nothing to do for a service that declares none.
    pub(crate) async fn ensure_needs(
        &self,
        name: &str,
        entry: &StackService,
    ) -> Result<(), LazyError> {
        for need in &entry.needs {
            let refused = |reason: String| LazyError::Needs {
                name: name.to_string(),
                needs: need.clone(),
                reason,
            };
            let Some(needed) = self.entry(need) else {
                return Err(refused(format!("no service named {need}")));
            };
            match needed.tier {
                Tier::T2 | Tier::T3 => self
                    .ensure_started(need)
                    .await
                    .map_err(|error| refused(error.to_string()))?,
                Tier::T0 | Tier::T1 => {
                    let state = settled(&needed.supervisor).await;
                    if state != ServiceState::Healthy {
                        return Err(refused(format!("{need} is {}", state.as_str())));
                    }
                }
            }
        }
        Ok(())
    }

    /// Watch what a tier-3 service that has just started needs, so that it
    /// is paused when one of them degrades. Watchers of an earlier start
    /// end as they next wake.
    pub(crate) fn watch_needs(&self, entry: &StackService) {
        let needs = self.all_needs(entry);
        if needs.is_empty() {
            return;
        }
        let mine = entry.watched.fetch_add(1, Ordering::SeqCst) + 1;
        for need in needs {
            let Some(needed) = self.entry(&need) else {
                continue;
            };
            tokio::spawn(pause_when_degraded(
                Arc::clone(&entry.supervisor),
                need,
                needed.supervisor.subscribe(),
                Arc::clone(&entry.watched),
                mine,
            ));
        }
    }

    /// What `entry` needs, directly and through the tier-3 services among
    /// them, each once. Needs name only services registered earlier, so
    /// this ends.
    fn all_needs(&self, entry: &StackService) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut next: Vec<&String> = entry.needs.iter().collect();
        while let Some(need) = next.pop() {
            if found.contains(need) {
                continue;
            }
            found.push(need.clone());
            if let Some(needed) = self.entry(need) {
                next.extend(needed.needs.iter());
            }
        }
        found
    }
}

/// A service's state once it is no longer Starting.
async fn settled(service: &ServiceSupervisor) -> ServiceState {
    let mut states = service.subscribe();
    loop {
        let state = *states.borrow_and_update();
        if state != ServiceState::Starting {
            return state;
        }
        if states.changed().await.is_err() {
            return service.state();
        }
    }
}

/// Stop `dependent` when the service it needs degrades. Ends when
/// `dependent` has stopped or degraded itself, or has been started again
/// (`watched` has moved on from `mine`): that start has watchers of its
/// own.
pub(crate) async fn pause_when_degraded(
    dependent: Arc<ServiceSupervisor>,
    need: String,
    mut needed: watch::Receiver<ServiceState>,
    watched: Arc<AtomicU64>,
    mine: u64,
) {
    let mut own = dependent.subscribe();
    loop {
        let state = *own.borrow_and_update();
        let over = matches!(state, ServiceState::Stopped | ServiceState::Degraded);
        if over || watched.load(Ordering::SeqCst) != mine {
            return;
        }
        if *needed.borrow_and_update() == ServiceState::Degraded {
            let name = dependent.name();
            capsule_core::log::line(&format!(
                "supervisor: {name} is paused, as {need}, which it needs, is degraded"
            ));
            dependent.stop().await;
            return;
        }
        tokio::select! {
            changed = needed.changed() => if changed.is_err() { return },
            changed = own.changed() => if changed.is_err() { return },
        }
    }
}
