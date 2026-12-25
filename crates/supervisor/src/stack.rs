// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Startup stack (architecture spec, section 4.2): tier 0 first, tier 1 in
//! parallel once tier 0 is healthy. Records cold-start time, aggregates state
//! for the status light, and stops everything in reverse dependency order.
//! Tier 2 starts on first use; tier 3 does too, once the services it
//! declares are healthy (`dependents.rs`).
//!
//! Service definitions live next to the service (`postgres.rs`); binaries and
//! data directories are plain inputs from the engine.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use capsule_core::{while_starting, RamDenial, RamGate, RamLedger, ServiceState, Tier};
use registry::ServiceRegistry;

use crate::service::{ServiceConfig, ServiceError, ServiceSupervisor};

/// Why a lazy service could not be started. Shared by every caller that
/// waited on the same attempt.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LazyError {
    #[error("no service named {0}")]
    Unknown(String),
    #[error("{0} is not on the lazy tier")]
    NotLazy(String),
    #[error("{name} did not start: {reason}")]
    Failed { name: String, reason: String },
    /// The RAM ledger refused it; nothing was started.
    #[error("{name} was not started: {denial}")]
    Refused { name: String, denial: RamDenial },
    /// A service it declares is not healthy; it was not started.
    #[error("{name} was not started, as it needs {needs}: {reason}")]
    Needs {
        name: String,
        needs: String,
        reason: String,
    },
    /// A tier-3 service takes a name of its own.
    #[error("a service named {0} is registered already")]
    Registered(String),
}

/// One lazy service's start, shared: callers queue on the lock, and a caller
/// that waited through someone else's attempt takes that attempt's outcome.
#[derive(Default)]
struct LazyStart {
    lock: tokio::sync::Mutex<()>,
    attempts: AtomicU64,
    last: StdMutex<Option<Result<(), LazyError>>>,
}

/// Past a lazy start's own time limit, how long its reservation may stand:
/// a last bound, should a start end without its state ever moving.
const LIMIT_MARGIN: Duration = Duration::from_secs(30);

/// One service's placement in the stack.
pub struct StackService {
    pub tier: Tier,
    pub supervisor: Arc<ServiceSupervisor>,
    /// Bytes the RAM ledger must admit, and holds for it while it starts,
    /// before each start. Only tier-2 services carry one.
    pub memory_bytes: Option<u64>,
    /// The services a tier-3 service declares, each healthy before it
    /// starts. Empty on every other tier.
    pub needs: Vec<String>,
    /// How long a start may take, from the service's configuration.
    start_timeout: Duration,
    lazy: Arc<LazyStart>,
    /// Set once a tier-3 service has its watcher (`dependents.rs`).
    pub(crate) watching: Arc<AtomicBool>,
}

/// The service stack.
pub struct Stack {
    services: BTreeMap<String, StackService>,
    order: Vec<String>,
    registry: Option<Arc<ServiceRegistry>>,
    ledger: Option<Arc<RamLedger>>,
}

impl Stack {
    pub fn new(registry: Option<Arc<ServiceRegistry>>) -> Self {
        Self {
            services: BTreeMap::new(),
            order: Vec::new(),
            registry,
            ledger: None,
        }
    }

    /// The RAM ledger that admits a service added with `add_gated` and
    /// holds its memory while it starts. The engine passes its one ledger,
    /// the one the model gateway reserves through, so a lazy start and a
    /// model load are counted against each other.
    pub fn with_ledger(mut self, ledger: Arc<RamLedger>) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// A ledger of this stack's own over `gate`, for a stack that shares
    /// none: its lazy starts are still counted against each other.
    pub fn with_gate(self, gate: Arc<dyn RamGate>) -> Self {
        self.with_ledger(Arc::new(RamLedger::new(gate)))
    }

    /// Register a service at a tier. Insertion order within a tier is the
    /// startup order; reverse of overall insertion is the shutdown order.
    pub fn add(
        &mut self,
        name: impl Into<String>,
        tier: Tier,
        config: ServiceConfig,
    ) -> Arc<ServiceSupervisor> {
        self.insert(name.into(), tier, config, None, Vec::new())
    }

    /// Register a lazy service that the RAM ledger must admit, at
    /// `memory_bytes`, before every start, and that holds that much in the
    /// ledger while it starts.
    pub fn add_gated(
        &mut self,
        name: impl Into<String>,
        config: ServiceConfig,
        memory_bytes: u64,
    ) -> Arc<ServiceSupervisor> {
        self.insert(
            name.into(),
            Tier::T2,
            config,
            Some(memory_bytes),
            Vec::new(),
        )
    }

    pub(crate) fn insert(
        &mut self,
        name: String,
        tier: Tier,
        config: ServiceConfig,
        memory_bytes: Option<u64>,
        needs: Vec<String>,
    ) -> Arc<ServiceSupervisor> {
        // A core service that fails its first start is retried on the
        // backoff schedule, under the breaker. A lazy service is not: its
        // next caller asks again, and the RAM ledger is consulted first.
        let mut config = config;
        config.retry_first_start |= matches!(tier, Tier::T0 | Tier::T1);
        let start_timeout = config.start_timeout;
        let supervisor = Arc::new(ServiceSupervisor::new(config, self.registry.clone()));
        self.services.insert(
            name.clone(),
            StackService {
                tier,
                supervisor: Arc::clone(&supervisor),
                memory_bytes,
                needs,
                start_timeout,
                lazy: Arc::default(),
                watching: Arc::default(),
            },
        );
        self.order.push(name);
        supervisor
    }

    pub fn get(&self, name: &str) -> Option<&Arc<ServiceSupervisor>> {
        self.services.get(name).map(|s| &s.supervisor)
    }

    pub(crate) fn entry(&self, name: &str) -> Option<&StackService> {
        self.services.get(name)
    }

    /// Every service with its tier, in registration order.
    pub fn services(&self) -> Vec<(String, Tier, Arc<ServiceSupervisor>)> {
        self.order
            .iter()
            .filter_map(|name| {
                self.services
                    .get(name)
                    .map(|svc| (name.clone(), svc.tier, Arc::clone(&svc.supervisor)))
            })
            .collect()
    }

    /// Every service's current state, by name, in registration order.
    pub fn states(&self) -> Vec<(String, ServiceState)> {
        self.order
            .iter()
            .filter_map(|name| {
                self.services
                    .get(name)
                    .map(|svc| (name.clone(), svc.supervisor.state()))
            })
            .collect()
    }

    fn tier_members(&self, tier: Tier) -> Vec<Arc<ServiceSupervisor>> {
        self.order
            .iter()
            .filter_map(|name| self.services.get(name))
            .filter(|s| s.tier == tier)
            .map(|s| Arc::clone(&s.supervisor))
            .collect()
    }

    /// Start tier 0, wait for it healthy, then start tier 1 in parallel and
    /// wait for all of it. Returns the cold-start elapsed time. Tier 2 is lazy
    /// and not started here. A first start that fails and is being retried
    /// is waited for: the answer is the retries' outcome, so a service that
    /// came up on its second try counts as started, in the time it took.
    pub async fn start_tier_0_1(&self) -> Result<Duration, ServiceError> {
        let started = Instant::now();
        // Tier 0: sequential. The in-process parts need no supervision, so this
        // is usually empty.
        for svc in self.tier_members(Tier::T0) {
            start_core(&svc).await?;
        }
        // Tier 1: parallel, and all of it part of this one wait. When the
        // caller gives the start up, none of it goes on to start anything.
        let tier_1 = self.tier_members(Tier::T1);
        in_order(tier_1.iter().map(|svc| start_core(svc)).collect()).await?;
        Ok(started.elapsed())
    }

    /// Start a tier-2 or tier-3 service on first use and wait for it to be
    /// healthy. A tier-3 service starts only once every service it declares
    /// is healthy (`dependents.rs`); one that cannot be refuses the start.
    /// Concurrent callers share one start; a failure is reported to every
    /// caller that waited on it, and the next call tries again. A gated
    /// service is admitted by the RAM ledger before each start, which then
    /// holds its memory until the start settles: healthy, failed, or out of
    /// time. A caller that stops waiting ends no start; it ends its
    /// reservation only when nothing is starting the service (no launch in
    /// flight, not Starting), as then nothing would. A refusal starts
    /// nothing.
    pub async fn ensure_started(&self, name: &str) -> Result<(), LazyError> {
        let entry = self
            .services
            .get(name)
            .ok_or_else(|| LazyError::Unknown(name.to_string()))?;
        if !matches!(entry.tier, Tier::T2 | Tier::T3) {
            return Err(LazyError::NotLazy(name.to_string()));
        }
        let lazy = &entry.lazy;
        let seen = lazy.attempts.load(Ordering::SeqCst);
        let _turn = lazy.lock.lock().await;
        if entry.supervisor.state() == ServiceState::Healthy {
            return Ok(());
        }
        if lazy.attempts.load(Ordering::SeqCst) != seen {
            // An attempt finished while this caller waited: share its
            // outcome, but not a tier-3 start a pause has undone since.
            let last = lazy.last.lock().expect("lazy outcome").clone();
            if let Some(outcome) = last.filter(|o| o.is_err() || entry.needs.is_empty()) {
                return outcome;
            }
        }
        // What it declares first, watched from before its start: boxed, as
        // one of those may be a tier-3 service with needs of its own.
        self.watch_needs(entry);
        let needed = Box::pin(self.ensure_needs(name, entry)).await;
        let outcome = match needed.and_then(|()| self.reserve(name, entry)) {
            Err(refused) => Err(refused),
            Ok(()) => {
                let unlaunched = Unlaunched::new(self.ledger.as_deref(), name, entry);
                let started = entry.supervisor.start().await;
                unlaunched.disarm();
                self.settle(name, entry);
                started.map(|_| ()).map_err(|error| LazyError::Failed {
                    name: name.to_string(),
                    reason: error.to_string(),
                })
            }
        };
        *lazy.last.lock().expect("lazy outcome") = Some(outcome.clone());
        lazy.attempts.fetch_add(1, Ordering::SeqCst);
        outcome
    }

    /// Holds back every start of the lazy or tier-3 service `name` until
    /// the guard is dropped, as one start holds back another. A backup
    /// takes it while it reads the service's files. None for a service
    /// that is not lazy.
    pub async fn hold_starts(&self, name: &str) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let entry = self.services.get(name)?;
        if !matches!(entry.tier, Tier::T2 | Tier::T3) {
            return None;
        }
        Some(entry.lazy.lock.lock().await)
    }

    /// Start a service again after its breaker tripped (`system.retry`):
    /// clear its restart window, then start it as its tier does, a lazy
    /// one through the RAM ledger and a tier-3 one after what it declares.
    /// The outcome shows in its state.
    pub async fn retry(&self, name: &str) -> Result<(), LazyError> {
        let entry = self
            .services
            .get(name)
            .ok_or_else(|| LazyError::Unknown(name.to_string()))?;
        entry.supervisor.reset().await;
        if matches!(entry.tier, Tier::T2 | Tier::T3) {
            return self.ensure_started(name).await;
        }
        let started = entry.supervisor.start().await;
        started.map(|_| ()).map_err(|error| LazyError::Failed {
            name: name.to_string(),
            reason: error.to_string(),
        })
    }

    /// Admit a gated service's start through the RAM ledger and reserve
    /// its memory, as one step. The reservation is tied to the service's
    /// state, not to this caller: it stands while the start runs, in its own
    /// task even once every caller has gone, and ends when the state moves
    /// on from Starting, or at the start's time limit. A caller gone while
    /// nothing is starting the service takes it with it (`Unlaunched`). A
    /// gated service without a ledger is refused to start rather than
    /// started unchecked.
    fn reserve(&self, name: &str, entry: &StackService) -> Result<(), LazyError> {
        let Some(bytes) = entry.memory_bytes else {
            return Ok(());
        };
        let Some(ledger) = &self.ledger else {
            return Err(LazyError::Failed {
                name: name.to_string(),
                reason: "it needs the RAM ledger and none is configured".to_string(),
            });
        };
        let limit = entry.start_timeout + LIMIT_MARGIN;
        let starting = while_starting(entry.supervisor.subscribe(), ServiceState::Starting);
        ledger
            .reserve(&ledger_key(name), bytes, bytes, limit, starting)
            .map_err(|denial| LazyError::Refused {
                name: name.to_string(),
                denial,
            })
    }

    /// A start that answered without moving its state (it was refused at
    /// once) has nothing to end its reservation: drop it. One still
    /// starting, a first start being retried, keeps it.
    fn settle(&self, name: &str, entry: &StackService) {
        if let (Some(ledger), Some(_)) = (&self.ledger, entry.memory_bytes) {
            if entry.supervisor.state() != ServiceState::Starting {
                ledger.release(&ledger_key(name));
            }
        }
    }

    /// Aggregate status light: Degraded if any
    /// service is degraded, else Healthy only if every service is healthy, else
    /// Starting if any is starting, else Stopped.
    pub fn aggregate_state(&self) -> ServiceState {
        let states: Vec<ServiceState> = self
            .services
            .values()
            .map(|s| s.supervisor.state())
            .collect();
        if states.contains(&ServiceState::Degraded) {
            ServiceState::Degraded
        } else if !states.is_empty() && states.iter().all(|s| *s == ServiceState::Healthy) {
            ServiceState::Healthy
        } else if states.contains(&ServiceState::Starting) {
            ServiceState::Starting
        } else {
            ServiceState::Stopped
        }
    }

    /// Graceful shutdown in reverse dependency order — app processes (tier 3)
    /// first, then lazy tier 2, then tier 1, then tier 0; reverse insertion
    /// order within a tier. Each service gets its configured stop signal
    /// (SIGINT for Postgres, the `pg_ctl stop -m fast` equivalent) and its
    /// stop grace before the process group is killed. This is what Quit
    /// runs. A `start_tier_0_1` still running is settled or given up by the
    /// caller first: one that went on would start what was stopped here.
    pub async fn shutdown(&self) {
        for tier in [Tier::T3, Tier::T2, Tier::T1, Tier::T0] {
            let mut members = self.tier_members(tier);
            members.reverse();
            for svc in members {
                svc.stop().await;
            }
        }
    }
}

/// A service's key in the RAM ledger, apart from the models' keys there.
fn ledger_key(name: &str) -> String {
    format!("service:{name}")
}

/// Start a core service. When its first start fails and the supervisor
/// retries it (`ServiceConfig::retry_first_start`), wait for the retries:
/// a second `start` joins them and answers Healthy or Degraded.
async fn start_core(svc: &ServiceSupervisor) -> Result<(), ServiceError> {
    match svc.start().await {
        Ok(_) => Ok(()),
        Err(ServiceError::StartFailed(_) | ServiceError::StartTimeout(..))
            if svc.state() != ServiceState::Stopped =>
        {
            svc.start().await.map(|_| ())
        }
        Err(error) => Err(error),
    }
}

/// Run the starts side by side and answer as waiting for each in turn
/// would: the first failure in order, as soon as every start before it has
/// succeeded.
async fn in_order<F>(starts: Vec<F>) -> Result<(), ServiceError>
where
    F: Future<Output = Result<(), ServiceError>>,
{
    let mut starts: Vec<_> = starts.into_iter().map(|s| Box::pin(s)).collect();
    let mut answers: Vec<Option<Result<(), ServiceError>>> = starts.iter().map(|_| None).collect();
    std::future::poll_fn(move |cx| {
        for (start, answer) in starts.iter_mut().zip(answers.iter_mut()) {
            if answer.is_none() {
                if let Poll::Ready(result) = start.as_mut().poll(cx) {
                    *answer = Some(result);
                }
            }
        }
        for answer in answers.iter_mut() {
            match answer {
                None => return Poll::Pending,
                Some(Ok(())) => {}
                Some(Err(_)) => return Poll::Ready(answer.take().unwrap_or(Ok(()))),
            }
        }
        Poll::Ready(Ok(()))
    })
    .await
}

/// A gated start's reservation while its caller waits for its start to
/// answer. A caller dropped before its launch began (waiting for its turn,
/// for the control lock, or while the data folder is made) started
/// nothing, and nothing would end the reservation but its time limit: the
/// state never moved, so the probe goes on answering "still starting".
/// Dropped then, this releases it, but only when no start is taking memory
/// it may stand for: no launch is in flight (one whose caller left earlier
/// may still be writing its move to Starting) and the service is not
/// Starting (a launch settling, or the monitor restarting it). Otherwise
/// the reservation stays, and the probe ends it as that start settles.
/// The start's time limit covers the brief window after a failed launch
/// has published Stopped but before its task has ended.
struct Unlaunched<'a> {
    held: Option<(&'a RamLedger, String)>,
    supervisor: &'a ServiceSupervisor,
}

impl<'a> Unlaunched<'a> {
    fn new(ledger: Option<&'a RamLedger>, name: &str, entry: &'a StackService) -> Self {
        let held = match (ledger, entry.memory_bytes) {
            (Some(ledger), Some(_)) => Some((ledger, ledger_key(name))),
            _ => None,
        };
        Self {
            held,
            supervisor: &entry.supervisor,
        }
    }

    /// The start answered: `settle` decides from here.
    fn disarm(mut self) {
        self.held = None;
    }
}

impl Drop for Unlaunched<'_> {
    fn drop(&mut self) {
        if let Some((ledger, key)) = self.held.take() {
            let busy = self.supervisor.launch_in_flight()
                || self.supervisor.state() == ServiceState::Starting;
            if !busy {
                ledger.release(&key);
            }
        }
    }
}

/// A tier-2 or tier-3 service that is not running is idle, not down. The
/// broker leaves it out of `system.status` (and so out of the window's
/// light) until it is first started, and again while it is paused.
/// `Stack::aggregate_state` keeps its ported behaviour.
pub fn idle_lazy(tier: Tier, state: ServiceState) -> bool {
    matches!(tier, Tier::T2 | Tier::T3) && state == ServiceState::Stopped
}

#[cfg(all(test, unix))]
#[path = "stack_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "reserve_tests.rs"]
mod reserve_tests;

#[cfg(all(test, unix))]
#[path = "unlaunched_tests.rs"]
mod unlaunched_tests;

#[cfg(all(test, unix))]
#[path = "dependents_tests.rs"]
mod dependents_tests;
