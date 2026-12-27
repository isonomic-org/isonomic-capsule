// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The real `System`: the supervisor's stack, the registry and the hardware
//! profile, presented in wire types.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use capsule_core::{HardwareSource, Profile, ServiceState, Tier};
use isonomic_proto as proto;
use registry::ServiceRegistry;
use supervisor::{ServiceSupervisor, Stack};
use tokio::sync::{broadcast, Notify};

use crate::room::Room;
use crate::System;

pub struct StackSystem {
    stack: Arc<Stack>,
    registry: Option<Arc<ServiceRegistry>>,
    hardware: Arc<dyn HardwareSource>,
    profile: Profile,
    cold_start_ms: OnceLock<u64>,
    changes: broadcast::Sender<proto::ServiceStatus>,
    shutdown: Notify,
    /// Services a `system.retry` is starting again now.
    retrying: Arc<Mutex<HashSet<String>>>,
    /// Where a service that stopped on a full disk waits for room.
    room: OnceLock<Room>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn wire_state(state: ServiceState) -> proto::ServiceState {
    match state {
        ServiceState::Stopped => proto::ServiceState::Stopped,
        ServiceState::Starting => proto::ServiceState::Starting,
        ServiceState::Healthy => proto::ServiceState::Healthy,
        ServiceState::Degraded => proto::ServiceState::Degraded,
    }
}

fn wire_tier(tier: Tier) -> u8 {
    match tier {
        Tier::T0 => 0,
        Tier::T1 => 1,
        Tier::T2 => 2,
        Tier::T3 => 3,
    }
}

impl StackSystem {
    /// Wrap a stack and start watching every service for changes. Must be
    /// called inside a Tokio runtime.
    pub fn new(
        stack: Arc<Stack>,
        registry: Option<Arc<ServiceRegistry>>,
        hardware: Arc<dyn HardwareSource>,
        profile: Profile,
    ) -> Arc<Self> {
        let (changes, _) = broadcast::channel(256);
        let system = Arc::new(Self {
            stack,
            registry,
            hardware,
            profile,
            cold_start_ms: OnceLock::new(),
            changes,
            shutdown: Notify::new(),
            retrying: Arc::default(),
            room: OnceLock::new(),
        });
        for (name, tier, supervisor) in system.stack.services() {
            let weak = Arc::downgrade(&system);
            let mut states = supervisor.subscribe();
            tokio::spawn(async move {
                // The supervisor writes the registry before it signals here,
                // so the row read below is never older than the change.
                while states.changed().await.is_ok() {
                    let Some(system) = weak.upgrade() else { return };
                    let _ = system
                        .changes
                        .send(system.describe(&name, tier, &supervisor));
                    if supervisor.state() == ServiceState::Degraded {
                        system.on_degraded(&name);
                    }
                }
            });
        }
        system
    }

    /// Record how long the core services took to come up.
    pub fn set_cold_start(&self, elapsed: Duration) {
        let _ = self.cold_start_ms.set(elapsed.as_millis() as u64);
    }

    /// Start a service again by itself when its breaker tripped while the
    /// disk under `room` was full, once there is room (Desktop #306). Set
    /// once; without it every degraded service waits for `system.retry`.
    pub fn retry_when_room(&self, room: Room) {
        let _ = self.room.set(room);
    }

    /// A service just went degraded: if the disk is short of room, wait for
    /// it in a task of its own, then start the service again. The wait ends
    /// without a start once the service is no longer degraded (a
    /// `system.retry` came first) or the engine has gone.
    fn on_degraded(self: &Arc<Self>, name: &str) {
        let Some(room) = self.room.get().cloned() else {
            return;
        };
        let Some(then) = room.begin(name) else { return };
        capsule_core::log::line(&format!(
            "{name} stopped while the disk is full; it starts again once there is room"
        ));
        let (weak, name) = (Arc::downgrade(self), name.to_string());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(room.interval()).await;
                let Some(system) = weak.upgrade() else { break };
                match system.stack.get(&name) {
                    Some(s) if s.state() == ServiceState::Degraded => {}
                    _ => break,
                }
                if room.has_room(then) {
                    capsule_core::log::line(&format!("{name}: there is room again, starting it"));
                    // Ended before the start: one that fails at once may
                    // wait again. A try is counted only for a start made.
                    let started = system.start_again(&name, || room.end(&name, true));
                    if !matches!(started, Ok(true)) {
                        room.end(&name, false);
                    }
                    return;
                }
            }
            room.end(&name, false);
        });
    }

    /// Start a degraded service again, in a task of its own: how it ends
    /// shows in its state. True when this call started it; `before` runs
    /// then, just before it starts. False when a start is already under
    /// way.
    fn start_again(&self, service: &str, before: impl FnOnce()) -> Result<bool, proto::WireError> {
        let Some(supervisor) = self.stack.get(service) else {
            return Err(crate::system_calls::unknown_service(service));
        };
        if supervisor.state() != ServiceState::Degraded {
            return Err(proto::WireError::new(
                proto::ErrorCode::NotDegraded,
                format!("{service} is not degraded"),
            ));
        }
        // One already under way is not started twice, which would stop the
        // first part way.
        if !lock(&self.retrying).insert(service.to_string()) {
            return Ok(false);
        }
        before();
        let (stack, retrying) = (Arc::clone(&self.stack), Arc::clone(&self.retrying));
        let name = service.to_string();
        tokio::spawn(async move {
            let _ = stack.retry(&name).await;
            lock(&retrying).remove(&name);
        });
        Ok(true)
    }

    /// Resolves once a client has asked the engine to shut down.
    pub async fn shutdown_requested(&self) {
        self.shutdown.notified().await;
    }

    fn describe(
        &self,
        name: &str,
        tier: Tier,
        supervisor: &ServiceSupervisor,
    ) -> proto::ServiceStatus {
        let last_healthy_unix = self
            .registry
            .as_ref()
            .and_then(|registry| registry.get(name).ok().flatten())
            .and_then(|record| record.last_healthy_unix);
        proto::ServiceStatus {
            name: name.to_string(),
            tier: wire_tier(tier),
            state: wire_state(supervisor.state()),
            restart_count: supervisor.restart_total(),
            last_healthy_unix,
        }
    }
}

impl System for StackSystem {
    fn status(&self) -> proto::SystemStatus {
        // Read each service once, then derive the light from those same
        // readings, so the two can never disagree.
        // A lazy service that has not been started is idle, not down: it is
        // listed once it runs (the SDK's light counts every listed service).
        let members: Vec<_> = self
            .stack
            .services()
            .into_iter()
            .filter(|(_, tier, s)| !supervisor::stack::idle_lazy(*tier, s.state()))
            .collect();
        let states: Vec<ServiceState> = members.iter().map(|(_, _, s)| s.state()).collect();
        let services = members
            .iter()
            .zip(&states)
            .map(|((name, tier, supervisor), state)| proto::ServiceStatus {
                state: wire_state(*state),
                ..self.describe(name, *tier, supervisor)
            })
            .collect();
        proto::SystemStatus {
            aggregate: wire_state(ServiceState::aggregate(states)),
            services,
            cold_start_ms: self.cold_start_ms.get().copied(),
        }
    }

    fn changes(&self) -> broadcast::Receiver<proto::ServiceStatus> {
        self.changes.subscribe()
    }

    fn logs(&self, service: &str, limit: usize) -> Option<Vec<String>> {
        let lines = self.stack.get(service)?.last_logs();
        let skip = lines.len().saturating_sub(limit);
        Some(lines.into_iter().skip(skip).collect())
    }

    fn profile(&self) -> proto::HardwareProfile {
        let hardware = self.hardware.probe();
        proto::HardwareProfile {
            profile: self.profile.as_str().to_string(),
            total_memory_bytes: hardware.total_memory_bytes,
            available_memory_bytes: hardware.available_memory_bytes,
        }
    }

    fn retry(&self, service: &str) -> Result<(), proto::WireError> {
        // Asked for by the person: a service that ran out of tries for room
        // may be started again for room once more. The answer is
        // `retrying`, also for one already under way.
        let reset = || {
            if let Some(room) = self.room.get() {
                room.reset(service);
            }
        };
        self.start_again(service, reset).map(|_| ())
    }

    fn request_shutdown(&self) {
        self.shutdown.notify_one();
    }
}
