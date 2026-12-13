// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Keeps long-lived sandboxes running. The supervisor starts one sandbox
//! per owner through the [`SandboxHost`], and when it ends without being
//! asked to, starts it again after the engine's restart backoff (1 s,
//! doubling, at most 60 s; `supervisor::restart_backoff_secs`). A sandbox
//! that ran [`HEALTHY_RUN`] before it ended starts the backoff over. More
//! than five failures inside [`RESTART_WINDOW`] trips the breaker
//! (`supervisor::should_trip_breaker`): the owner's sandbox is left
//! `degraded` and not started again until the engine asks.
//!
//! Every change of state is written to the run log first, then told to
//! subscribers. Time comes from the injected clock and every wait from the
//! injected [`Sleep`], so no test waits for real time.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capsule_core::Clock;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::contract::BoxFuture;
use crate::host::{SandboxHost, SandboxId, SandboxSpec};
use crate::run_log::{RunEntry, RunLog, SandboxChange};

/// The window the breaker counts failures in.
pub const RESTART_WINDOW: Duration = Duration::from_secs(600);
/// How long a sandbox must run for its end to start the backoff over.
pub const HEALTHY_RUN: Duration = Duration::from_secs(60);

/// Makes the future that waits out a restart's backoff.
pub type Sleep = Arc<dyn Fn(Duration) -> BoxFuture<'static, ()> + Send + Sync>;

/// Where an owner's sandbox stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SandboxState {
    /// Being started; `attempt` is 0 for the first start, then counts the
    /// restarts since the backoff last started over.
    Starting {
        attempt: u32,
    },
    Running {
        id: SandboxId,
    },
    /// It ended, or did not start, and starts again after the backoff.
    Restarting {
        after_secs: u64,
        reason: String,
    },
    /// It failed too often; it is not started again until the engine asks.
    Degraded {
        reason: String,
    },
    /// The engine stopped it.
    Stopped,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SupervisorError {
    #[error("a sandbox for {0} is already supervised")]
    Already(String),
}

/// Starts and restarts sandboxes, one per owner.
#[derive(Clone)]
pub struct SandboxSupervisor {
    inner: Arc<Inner>,
}

struct Inner {
    host: Arc<dyn SandboxHost>,
    log: Arc<RunLog>,
    clock: Arc<dyn Clock>,
    sleep: Sleep,
    owners: Mutex<HashMap<String, Kept>>,
    states: Mutex<HashMap<String, SandboxState>>,
    events: broadcast::Sender<SandboxChange>,
}

/// An owner's supervision: how to stop it, and the task that keeps it.
struct Kept {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl std::fmt::Debug for SandboxSupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SandboxSupervisor")
            .field("host", &self.inner.host.name())
            .finish()
    }
}

impl SandboxSupervisor {
    /// Supervise sandboxes on `host`, recording each change in `log`.
    /// `clock` times the breaker's window; `sleep` waits out backoffs.
    pub fn new(
        host: Arc<dyn SandboxHost>,
        log: Arc<RunLog>,
        clock: Arc<dyn Clock>,
        sleep: Sleep,
    ) -> Self {
        let (events, _) = broadcast::channel(64);
        Self {
            inner: Arc::new(Inner {
                host,
                log,
                clock,
                sleep,
                owners: Mutex::new(HashMap::new()),
                states: Mutex::new(HashMap::new()),
                events,
            }),
        }
    }

    /// Changes from now on, each once it is in the run log.
    pub fn subscribe(&self) -> broadcast::Receiver<SandboxChange> {
        self.inner.events.subscribe()
    }

    /// Where `owner`'s sandbox stands, if it was ever supervised.
    pub fn state(&self, owner: &str) -> Option<SandboxState> {
        lock(&self.inner.states).get(owner).cloned()
    }

    /// Start keeping a sandbox for `spec.owner`. An owner whose sandbox is
    /// still kept is refused; one left degraded or stopped is started
    /// again.
    pub fn start(&self, spec: SandboxSpec) -> Result<(), SupervisorError> {
        let mut owners = lock(&self.inner.owners);
        if let Some(kept) = owners.get(&spec.owner) {
            if !kept.task.is_finished() {
                return Err(SupervisorError::Already(spec.owner));
            }
        }
        let (stop, stopped) = watch::channel(false);
        let owner = spec.owner.clone();
        let task = tokio::spawn(keep(Arc::clone(&self.inner), spec, stopped));
        owners.insert(owner, Kept { stop, task });
        Ok(())
    }

    /// Stop `owner`'s sandbox and wait until it is stopped. False when
    /// nothing was kept for it.
    pub async fn stop(&self, owner: &str) -> bool {
        let Some(kept) = lock(&self.inner.owners).remove(owner) else {
            return false;
        };
        let _ = kept.stop.send(true);
        let _ = kept.task.await;
        true
    }

    /// Stop every sandbox, as the engine shuts down.
    pub async fn stop_all(&self) {
        let owners: Vec<String> = lock(&self.inner.owners).keys().cloned().collect();
        for owner in owners {
            self.stop(&owner).await;
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the engine asked to stop.
fn stop_asked(rx: &watch::Receiver<bool>) -> bool {
    *rx.borrow()
}

/// Completes once the engine asks to stop, or the supervisor is gone.
async fn stopped(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

/// The life of one owner's sandbox: start, watch, restart, until stopped
/// or degraded.
async fn keep(inner: Arc<Inner>, spec: SandboxSpec, mut stop: watch::Receiver<bool>) {
    let owner = spec.owner.as_str();
    let mut attempt = 0u32;
    let mut failures: VecDeque<Duration> = VecDeque::new();
    loop {
        inner
            .record(owner, SandboxState::Starting { attempt })
            .await;
        if stop_asked(&stop) {
            return inner.record(owner, SandboxState::Stopped).await;
        }
        // A start is seen through, never dropped half-way, so a sandbox it
        // made is never left running unwatched: one the engine stopped
        // meanwhile is stopped at once.
        let started = inner.host.start(&spec).await;
        if let (true, Ok(id)) = (stop_asked(&stop), &started) {
            inner.stop_quietly(owner, id).await;
            return inner.record(owner, SandboxState::Stopped).await;
        }
        let reason = match started {
            Err(e) => e.to_string(),
            Ok(id) => {
                // Read before it is told to be running, so a run is never
                // timed from later than it was seen to start.
                let since = inner.clock.monotonic();
                inner
                    .record(owner, SandboxState::Running { id: id.clone() })
                    .await;
                let ended = tokio::select! {
                    biased;
                    () = stopped(&mut stop) => None,
                    ended = inner.host.wait(&id) => Some(ended),
                };
                let Some(ended) = ended else {
                    inner.stop_quietly(owner, &id).await;
                    return inner.record(owner, SandboxState::Stopped).await;
                };
                if inner.clock.monotonic().saturating_sub(since) >= HEALTHY_RUN {
                    attempt = 0;
                }
                ended.reason
            }
        };
        let now = inner.clock.monotonic();
        failures.push_back(now);
        while failures
            .front()
            .is_some_and(|at| now.saturating_sub(*at) > RESTART_WINDOW)
        {
            failures.pop_front();
        }
        if supervisor::should_trip_breaker(failures.len() as u32) {
            return inner.record(owner, SandboxState::Degraded { reason }).await;
        }
        let after_secs = supervisor::restart_backoff_secs(attempt);
        attempt = attempt.saturating_add(1);
        let restarting = SandboxState::Restarting { after_secs, reason };
        inner.record(owner, restarting).await;
        tokio::select! {
            biased;
            () = stopped(&mut stop) => return inner.record(owner, SandboxState::Stopped).await,
            () = (inner.sleep)(Duration::from_secs(after_secs)) => {}
        }
    }
}

impl Inner {
    /// Stop `id` through the host; a failure is logged as a warning.
    async fn stop_quietly(&self, owner: &str, id: &SandboxId) {
        if let Err(e) = self.host.stop(id).await {
            capsule_core::log::line(&format!(
                "warn: the sandbox {id} of {owner} did not stop: {e}"
            ));
        }
    }

    /// Note `owner`'s new state, write it to the run log, then tell the
    /// subscribers. A change the log could not keep is noted and logged as
    /// a warning, and told to no one.
    async fn record(&self, owner: &str, state: SandboxState) {
        lock(&self.states).insert(owner.to_string(), state.clone());
        let change = SandboxChange {
            at: self.log.now(),
            owner: owner.to_string(),
            state,
        };
        let (log, entry) = (Arc::clone(&self.log), RunEntry::Sandbox(change.clone()));
        let written = tokio::task::spawn_blocking(move || log.append(entry)).await;
        match written {
            Ok(Ok(())) => {
                let _ = self.events.send(change);
            }
            Ok(Err(e)) => warn_unlogged(owner, &e.to_string()),
            Err(e) => warn_unlogged(owner, &e.to_string()),
        }
    }
}

fn warn_unlogged(owner: &str, e: &str) {
    capsule_core::log::line(&format!(
        "warn: a change of the sandbox of {owner} was not written to the run log: {e}"
    ));
}

#[cfg(test)]
#[path = "supervisor_tests.rs"]
mod tests;
