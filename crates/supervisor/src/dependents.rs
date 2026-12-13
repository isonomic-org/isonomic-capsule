// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tier 3 (architecture spec, section 4.2): a service that declares the
//! services it needs, and starts once they are healthy.
//!
//! It starts on first use, as a lazy service does (`Stack::ensure_started`).
//! First every core service it needs, directly or through another tier-3
//! service, must be healthy: one still starting is waited for, and one that
//! is stopped or degraded refuses the start before anything is launched,
//! since only the engine's own start and `system.retry` start a core
//! service. A service that is itself degraded refuses as early. Then each
//! lazy or tier-3 service it declares is started, in the order declared,
//! through its own RAM gate and its own needs, and the core services are
//! looked at once more, as those starts take time. When one of the lazy
//! ones cannot start, or a core one is no longer healthy, the start is
//! refused and the service itself is not launched; a lazy service started
//! for it before that stays up, as it would after any other use.
//!
//! From its first use on, one watcher per tier-3 service follows what it
//! needs, directly or through another tier-3 service. A needed service
//! whose breaker trips (Degraded) pauses it: it is stopped as a deliberate
//! stop does, whoever started it and whether or not that caller still
//! waits, and counts as idle from then on. It is never started again
//! unasked: its next caller starts it, once what it declares is healthy
//! again. A needed service that crashes and comes back within its
//! breaker's window pauses nothing.

use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::task::Poll;

use capsule_core::{ServiceState, Tier};
use tokio::sync::watch;

use crate::service::{ServiceConfig, ServiceSupervisor};
use crate::stack::{LazyError, Stack, StackService};

impl Stack {
    /// Register a tier-3 service under a name of its own that needs the
    /// services named, each registered already: so no service can come to
    /// need itself. It is started by `ensure_started`, never at boot. A
    /// service something needs is not to be registered again with `add`:
    /// the watcher follows the one registered first.
    pub fn add_dependent(
        &mut self,
        name: impl Into<String>,
        config: ServiceConfig,
        needs: &[&str],
    ) -> Result<Arc<ServiceSupervisor>, LazyError> {
        let name = name.into();
        if self.get(&name).is_some() {
            return Err(LazyError::Registered(name));
        }
        if let Some(unknown) = needs.iter().find(|need| self.get(need).is_none()) {
            return Err(LazyError::Unknown(unknown.to_string()));
        }
        let needs = needs.iter().map(|need| need.to_string()).collect();
        Ok(self.insert(name, Tier::T3, config, None, needs))
    }

    /// Every service `entry` declares is healthy, each lazy one started
    /// first; else why not. Nothing to do for a service that declares none.
    pub(crate) async fn ensure_needs(
        &self,
        name: &str,
        entry: &StackService,
    ) -> Result<(), LazyError> {
        if entry.needs.is_empty() {
            return Ok(());
        }
        // Before anything is launched: the service's own breaker, and every
        // core service its start depends on.
        if entry.supervisor.state() == ServiceState::Degraded {
            return Err(LazyError::Failed {
                name: name.to_string(),
                reason: format!("{name} is degraded; retry it first"),
            });
        }
        self.core_needs(name, entry).await?;
        for need in &entry.needs {
            let lazy = self
                .entry(need)
                .is_some_and(|needed| matches!(needed.tier, Tier::T2 | Tier::T3));
            if lazy {
                self.ensure_started(need)
                    .await
                    .map_err(|error| refused(name, need, error.to_string()))?;
            }
        }
        // Those starts took time: the core services once more.
        self.core_needs(name, entry).await
    }

    /// Every core service `entry` needs, directly or through another
    /// tier-3 service, is healthy, one still starting waited for; else
    /// which is not.
    async fn core_needs(&self, name: &str, entry: &StackService) -> Result<(), LazyError> {
        for need in self.all_needs(entry) {
            let Some(needed) = self.entry(&need) else {
                return Err(refused(name, &need, format!("no service named {need}")));
            };
            if matches!(needed.tier, Tier::T0 | Tier::T1) {
                let state = settled(&needed.supervisor).await;
                if state != ServiceState::Healthy {
                    let reason = format!("{need} is {}", state.as_str());
                    return Err(refused(name, &need, reason));
                }
            }
        }
        Ok(())
    }

    /// Start the watcher of a tier-3 service, once: it follows what the
    /// service needs for as long as the service is registered.
    pub(crate) fn watch_needs(&self, entry: &StackService) {
        let needs: Vec<_> = self
            .all_needs(entry)
            .into_iter()
            .filter_map(|need| {
                let states = self.entry(&need)?.supervisor.subscribe();
                Some((need, states))
            })
            .collect();
        if needs.is_empty() || entry.watching.swap(true, Ordering::SeqCst) {
            return;
        }
        let dependent = Arc::downgrade(&entry.supervisor);
        tokio::spawn(pause_while_degraded(
            dependent,
            entry.supervisor.subscribe(),
            needs,
        ));
    }

    /// What `entry` needs, directly and through the tier-3 services among
    /// them, each once, in the order declared. Needs name only services
    /// registered earlier, so this ends.
    fn all_needs(&self, entry: &StackService) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut next: Vec<&String> = entry.needs.iter().rev().collect();
        while let Some(need) = next.pop() {
            if found.contains(need) {
                continue;
            }
            found.push(need.clone());
            if let Some(needed) = self.entry(need) {
                next.extend(needed.needs.iter().rev());
            }
        }
        found
    }
}

fn refused(name: &str, need: &str, reason: String) -> LazyError {
    LazyError::Needs {
        name: name.to_string(),
        needs: need.to_string(),
        reason,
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

/// Whether a service in state `own` is to be stopped, given the states of
/// what it needs: when one of them is degraded and it is starting or
/// running itself.
pub(crate) fn pauses(own: ServiceState, needs: impl IntoIterator<Item = ServiceState>) -> bool {
    let up = matches!(own, ServiceState::Starting | ServiceState::Healthy);
    up && needs.into_iter().any(|s| s == ServiceState::Degraded)
}

/// The watcher of one tier-3 service: stop it whenever a service it needs
/// is degraded while it is starting or running. It holds the service by a
/// weak handle only, and ends when the service, or a service it needs, is
/// no longer there.
pub(crate) async fn pause_while_degraded(
    dependent: Weak<ServiceSupervisor>,
    mut own: watch::Receiver<ServiceState>,
    mut needs: Vec<(String, watch::Receiver<ServiceState>)>,
) {
    loop {
        let state = *own.borrow_and_update();
        let seen: Vec<ServiceState> = needs
            .iter_mut()
            .map(|(_, states)| *states.borrow_and_update())
            .collect();
        if pauses(state, seen.iter().copied()) {
            let Some(service) = dependent.upgrade() else {
                return;
            };
            let degraded = needs.iter().zip(&seen);
            let need = degraded
                .filter(|(_, state)| **state == ServiceState::Degraded)
                .map(|((name, _), _)| name.as_str())
                .next()
                .unwrap_or_default();
            capsule_core::log::line(&format!(
                "supervisor: {} is paused, as {need}, which it needs, is degraded",
                service.name()
            ));
            service.stop().await;
        }
        if !any_changed(&mut own, &mut needs).await {
            return;
        }
    }
}

/// Wait for the next change of any of the states; false once one of the
/// services is gone.
async fn any_changed(
    own: &mut watch::Receiver<ServiceState>,
    needs: &mut [(String, watch::Receiver<ServiceState>)],
) -> bool {
    let mut waits = vec![Box::pin(own.changed())];
    waits.extend(
        needs
            .iter_mut()
            .map(|(_, states)| Box::pin(states.changed())),
    );
    std::future::poll_fn(|cx| {
        for wait in waits.iter_mut() {
            if let Poll::Ready(changed) = wait.as_mut().poll(cx) {
                return Poll::Ready(changed.is_ok());
            }
        }
        Poll::Pending
    })
    .await
}
