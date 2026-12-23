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
//! A start that takes longer than [`START_LIMIT`] leaves the owner's
//! sandbox `degraded` at once (a host that hangs is not asked again and
//! again), and a stop asked for during a start does not wait for it: the
//! start is still seen through, on its own, and what it made is stopped
//! at once. Until it is through, the owner is not started again, and
//! whoever clears up after the owner waits for [`SandboxSupervisor::settled`].
//! Shutting down waits for such starts too, at most [`STOP_LIMIT`].
//!
//! Every change of state is written to the run log first, then noted and
//! told to subscribers. Time comes from the injected clock and every wait
//! from the injected [`Sleep`]s, so no test waits for real time.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capsule_core::Clock;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, oneshot, watch};

use crate::contract::BoxFuture;
use crate::host::{SandboxHost, SandboxId, SandboxSpec};
use crate::run_log::{RunEntry, RunLog, SandboxChange};

/// The window the breaker counts failures in.
pub const RESTART_WINDOW: Duration = Duration::from_secs(600);
/// How long a sandbox must run for its end to start the backoff over.
pub const HEALTHY_RUN: Duration = Duration::from_secs(60);
/// The longest a start may take before it counts as failed.
pub const START_LIMIT: Duration = Duration::from_secs(120);

/// The longest [`SandboxSupervisor::stop_all`] waits for starts still
/// being seen through.
pub const STOP_LIMIT: Duration = Duration::from_secs(10);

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
    /// It is kept, or an earlier start of it is still being seen through:
    /// [`SandboxSupervisor::settled`] tells when that one is.
    #[error("a sandbox for {0} is already supervised, or still being started")]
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
    /// Waits out [`START_LIMIT`] and [`STOP_LIMIT`].
    deadline: Mutex<Sleep>,
    owners: Mutex<HashMap<String, Kept>>,
    /// The starts still being seen through, by owner.
    starting: Starts,
    next: AtomicU64,
    states: Mutex<HashMap<String, SandboxState>>,
    events: broadcast::Sender<SandboxChange>,
}

/// How many starts are being seen through, by owner; none is not listed.
type Starts = Arc<watch::Sender<HashMap<String, usize>>>;

/// An owner's supervision: how to stop it, and whether the task that
/// keeps it has ended. It stays listed until a stop has seen it end, so a
/// start meanwhile is refused.
struct Kept {
    generation: u64,
    stop: watch::Sender<bool>,
    ended: watch::Receiver<bool>,
}

/// Whether the task behind `ended` is over (it said so, or is gone).
fn over(ended: &watch::Receiver<bool>) -> bool {
    *ended.borrow() || ended.has_changed().is_err()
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
                deadline: Mutex::new(Arc::new(|wait| Box::pin(tokio::time::sleep(wait)))),
                owners: Mutex::new(HashMap::new()),
                starting: Arc::new(watch::channel(HashMap::new()).0),
                next: AtomicU64::new(0),
                states: Mutex::new(HashMap::new()),
                events,
            }),
        }
    }

    /// Wait out [`START_LIMIT`] and [`STOP_LIMIT`] with `deadline` instead of the runtime's
    /// timer, from the next one on.
    pub fn set_start_deadline(&self, deadline: Sleep) {
        *lock(&self.inner.deadline) = deadline;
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
    /// still kept is refused, and so is one with an earlier start still
    /// being seen through ([`SandboxSupervisor::settled`]); any other left
    /// degraded or stopped is started again.
    pub fn start(&self, spec: SandboxSpec) -> Result<(), SupervisorError> {
        let mut owners = lock(&self.inner.owners);
        let kept = owners.get(&spec.owner).is_some_and(|k| !over(&k.ended));
        if kept || self.is_starting(&spec.owner) {
            return Err(SupervisorError::Already(spec.owner));
        }
        let (stop, stopped) = watch::channel(false);
        let (end, ended) = watch::channel(false);
        let owner = spec.owner.clone();
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            keep(inner, spec, stopped).await;
            let _ = end.send(true);
        });
        let generation = self.inner.next.fetch_add(1, Ordering::SeqCst);
        let kept = Kept {
            generation,
            stop,
            ended,
        };
        owners.insert(owner, kept);
        Ok(())
    }

    /// Whether a start for `owner` is still being seen through: the host
    /// may yet make a sandbox for it, or be stopping the one it made.
    pub fn is_starting(&self, owner: &str) -> bool {
        self.inner.starting.borrow().contains_key(owner)
    }

    /// Wait until no start for `owner` is being seen through, however long
    /// the host takes. After a [`SandboxSupervisor::stop`], nothing of the
    /// owner's is left with the host then.
    pub async fn settled(&self, owner: &str) {
        let mut starting = self.inner.starting.subscribe();
        let _ = starting.wait_for(|s| !s.contains_key(owner)).await;
    }

    /// Stop `owner`'s sandbox and wait until it is stopped. False when
    /// nothing was kept for it. A start under way is not waited for: it is
    /// seen through on its own ([`SandboxSupervisor::settled`]).
    pub async fn stop(&self, owner: &str) -> bool {
        let (generation, mut ended) = {
            let owners = lock(&self.inner.owners);
            let Some(kept) = owners.get(owner) else {
                return false;
            };
            let _ = kept.stop.send(true);
            (kept.generation, kept.ended.clone())
        };
        let _ = ended.wait_for(|over| *over).await;
        let mut owners = lock(&self.inner.owners);
        if owners
            .get(owner)
            .is_some_and(|k| k.generation == generation)
        {
            owners.remove(owner);
        }
        true
    }

    /// Stop every sandbox, as the engine shuts down, and wait for the
    /// starts still being seen through, at most [`STOP_LIMIT`]. A host that
    /// takes longer is logged as a warning and left.
    pub async fn stop_all(&self) {
        let owners: Vec<String> = lock(&self.inner.owners).keys().cloned().collect();
        for owner in owners {
            self.stop(&owner).await;
        }
        let limit = (lock(&self.inner.deadline).clone())(STOP_LIMIT);
        let mut starting = self.inner.starting.subscribe();
        tokio::select! {
            biased;
            _ = starting.wait_for(HashMap::is_empty) => {}
            () = limit => capsule_core::log::line(&format!(
                "warn: a sandbox was still being started {} s after the engine asked to stop",
                STOP_LIMIT.as_secs()
            )),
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
        let started = match inner.start(&spec, &mut stop).await {
            Started::Stopped => return inner.record(owner, SandboxState::Stopped).await,
            Started::TooLong(reason) => {
                return inner.record(owner, SandboxState::Degraded { reason }).await
            }
            Started::Failed(reason) => Err(reason),
            Started::Up(id) => Ok(id),
        };
        if let (true, Ok(id)) = (stop_asked(&stop), &started) {
            inner.stop_quietly(owner, id).await;
            return inner.record(owner, SandboxState::Stopped).await;
        }
        let reason = match started {
            Err(e) => e,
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

/// What one start came to.
enum Started {
    Up(SandboxId),
    Failed(String),
    /// It took longer than [`START_LIMIT`].
    TooLong(String),
    /// The engine asked to stop meanwhile.
    Stopped,
}

/// One start being seen through, counted for its owner until it is.
struct InFlight {
    starting: Starts,
    owner: String,
}

impl InFlight {
    fn new(starting: &Starts, owner: &str) -> Self {
        starting.send_modify(|s| *s.entry(owner.to_string()).or_default() += 1);
        Self {
            starting: Arc::clone(starting),
            owner: owner.to_string(),
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.starting.send_modify(|starting| {
            if let Some(n) = starting.get_mut(&self.owner) {
                *n -= 1;
                if *n == 0 {
                    starting.remove(&self.owner);
                }
            }
        });
    }
}

impl Inner {
    /// Start a sandbox from `spec`, as far as the engine waits for it. A
    /// start is seen through, never dropped half-way, so a sandbox it made
    /// is never left running unwatched: one nobody waits for any more is
    /// stopped at once.
    async fn start(&self, spec: &SandboxSpec, stop: &mut watch::Receiver<bool>) -> Started {
        let owner = spec.owner.clone();
        let (host, spec) = (Arc::clone(&self.host), spec.clone());
        let (answer, mut answered) = oneshot::channel::<Result<SandboxId, String>>();
        let in_flight = InFlight::new(&self.starting, &owner);
        tokio::spawn(async move {
            let _in_flight = in_flight;
            let started = host.start(&spec).await.map_err(|e| e.to_string());
            if let Err(Ok(id)) = answer.send(started) {
                if let Err(e) = host.stop(&id).await {
                    capsule_core::log::line(&format!(
                        "warn: the sandbox {id} of {} did not stop: {e}",
                        spec.owner
                    ));
                }
            }
        });
        let deadline = (lock(&self.deadline).clone())(START_LIMIT);
        let waited = tokio::select! {
            biased;
            () = stopped(stop) => Started::Stopped,
            started = &mut answered => match started {
                Ok(Ok(id)) => Started::Up(id),
                Ok(Err(e)) => Started::Failed(e),
                Err(_) => Started::Failed("the start ended".into()),
            },
            () = deadline => {
                Started::TooLong(format!("it did not start within {} s", START_LIMIT.as_secs()))
            }
        };
        if !matches!(waited, Started::Up(_)) {
            // Nobody takes what the start gives from here on; given
            // already, it is stopped here.
            answered.close();
            if let Ok(Ok(id)) = answered.try_recv() {
                self.stop_quietly(&owner, &id).await;
            }
        }
        waited
    }

    /// Stop `id` through the host; a failure is logged as a warning.
    async fn stop_quietly(&self, owner: &str, id: &SandboxId) {
        if let Err(e) = self.host.stop(id).await {
            capsule_core::log::line(&format!(
                "warn: the sandbox {id} of {owner} did not stop: {e}"
            ));
        }
    }

    /// Write `owner`'s new state to the run log, then note it for
    /// [`SandboxSupervisor::state`] and tell the subscribers. A change the
    /// log could not keep is logged as a warning, and neither noted nor
    /// told.
    async fn record(&self, owner: &str, state: SandboxState) {
        let change = SandboxChange {
            at: self.log.now(),
            owner: owner.to_string(),
            state,
        };
        let (log, entry) = (Arc::clone(&self.log), RunEntry::Sandbox(change.clone()));
        let written = tokio::task::spawn_blocking(move || log.append(entry)).await;
        match written {
            Ok(Ok(())) => {
                lock(&self.states).insert(owner.to_string(), change.state.clone());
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
