// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Generic service supervision: spawn a binary in its own process group with
//! an allow-listed environment, two-phase readiness probing, crash recovery on
//! the backoff schedule with the circuit breaker, registry bookkeeping, and
//! teardown on drop.
//!
//! Spec: architecture section 4.2. Spawning lives in `spawn.rs`, one launch
//! (spawn, readiness, clean-up) in `launch.rs`, the crash and hang monitors
//! in `monitor.rs`, tests in `service_tests.rs`, `recovery_tests.rs`,
//! `retry_tests.rs`, `overlap_tests.rs`, `cancel_tests.rs` and
//! `pump_tests.rs`: one responsibility per file, every file small.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{watch, Mutex, Notify, Semaphore};
use tokio::time::Instant;

use capsule_core::ServiceState;
use registry::ServiceRegistry;

use crate::endpoint::Endpoint;
use crate::env::ChildEnv;
use crate::launch::first_start;
use crate::logsink::{LogSink, DEFAULT_ROTATE_BYTES};
use crate::probe::Readiness;
use crate::restart_backoff_secs;
use crate::spawn::{alloc_endpoint, kill_group_now, terminate_group};

/// Restart window for the circuit breaker (spec: >5 restarts in 10 minutes).
pub const BREAKER_WINDOW: Duration = Duration::from_secs(600);

/// Deliberate-stop deadline per service before the process group is killed
/// (spec: a 15 second grace, then a forced stop).
pub const DEFAULT_STOP_GRACE: Duration = Duration::from_secs(15);

/// Signal a deliberate stop sends first. Most services take `SIGTERM`;
/// PostgreSQL wants `SIGINT`, which is exactly what `pg_ctl stop -m fast`
/// sends — roll back open transactions and shut down without waiting for
/// clients to disconnect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopSignal {
    Term,
    Int,
}

impl StopSignal {
    #[cfg(unix)]
    pub(crate) fn as_libc(self) -> libc::c_int {
        match self {
            StopSignal::Term => libc::SIGTERM,
            StopSignal::Int => libc::SIGINT,
        }
    }
}

/// A config file rendered from a template before every start. The body's
/// `{port}`, `{host}`, `{data_dir}`, `{socket}` and `{socket_dir}`
/// placeholders are substituted at spawn time, then written to `dest`.
#[derive(Debug, Clone)]
pub struct ConfigFile {
    pub dest: PathBuf,
    pub template: String,
}

/// Configuration for one supervised service. Args and config-file bodies are
/// templated: `{port}`, `{host}`, `{data_dir}`, `{socket}` and `{socket_dir}`
/// are substituted at spawn time. The engine owns ports and paths; nothing
/// hardcodes one.
#[derive(Debug, Clone)]
pub struct ServiceConfig {
    pub name: String,
    pub binary_path: PathBuf,
    pub args: Vec<String>,
    pub data_dir: Option<PathBuf>,
    pub readiness: Readiness,
    /// `None` allocates an ephemeral port.
    pub port: Option<u16>,
    /// When set, the service listens on this Unix socket and no port is
    /// allocated.
    pub socket: Option<PathBuf>,
    /// The child's whole environment. Nothing is inherited from the engine.
    pub env: ChildEnv,
    pub start_timeout: Duration,
    /// Longest wait between readiness probes while starting. Probing ramps
    /// up to it from 50 ms.
    pub probe_interval: Duration,
    pub steady_probe_interval: Duration,
    pub probe_timeout: Duration,
    /// Backoff schedule between restarts (injectable for tests).
    pub backoff: fn(u32) -> Duration,
    /// Directory for the rotating log file; `None` keeps logs in memory only.
    pub logs_dir: Option<PathBuf>,
    pub log_rotate_bytes: u64,
    /// Config files rendered from templates and written before every spawn.
    pub config_files: Vec<ConfigFile>,
    /// Signal sent first on a deliberate stop.
    pub stop_signal: StopSignal,
    /// How long the service gets to exit on its own before it is killed.
    pub stop_grace: Duration,
    /// Where the running pid is noted, so the next engine can stop a service
    /// this one left behind (`orphan`). `None` keeps no record.
    pub pid_file: Option<PathBuf>,
    /// A file the service writes itself whose first line is its pid
    /// (PostgreSQL's `postmaster.pid`). Read when `pid_file` names nothing
    /// alive, so a service is still found after the run directory was
    /// cleaned.
    pub own_pid_file: Option<PathBuf>,
    /// Keep trying after a first start that fails (the child exits or never
    /// answers): the failure is counted and backed off as a crash is, until
    /// the breaker trips. `start` still returns the first failure at once;
    /// a second `start` then waits for the retries and takes their outcome.
    /// Off by default; the stack turns it on for the core tiers. A lazy
    /// service is never retried unasked: its caller, and the RAM gate, decide.
    pub retry_first_start: bool,
    /// How long a run must stay healthy for the next restart to begin the
    /// backoff schedule again. The breaker window by default, so the backoff
    /// forgets a crash when the breaker does.
    pub backoff_reset_after: Duration,
    /// On a loopback port: count an answer as ready only once the child is
    /// seen listening on that port itself (`listener`). Off by default.
    pub port_held_by_child: bool,
}

impl ServiceConfig {
    pub fn new(name: impl Into<String>, binary_path: PathBuf) -> Self {
        Self {
            name: name.into(),
            binary_path,
            args: Vec::new(),
            data_dir: None,
            readiness: Readiness::RedisPing,
            port: None,
            socket: None,
            env: ChildEnv::minimal(),
            start_timeout: Duration::from_secs(60),
            probe_interval: Duration::from_secs(5),
            steady_probe_interval: Duration::from_secs(30),
            probe_timeout: Duration::from_secs(2),
            backoff: default_backoff,
            logs_dir: None,
            log_rotate_bytes: DEFAULT_ROTATE_BYTES,
            config_files: Vec::new(),
            stop_signal: StopSignal::Term,
            stop_grace: DEFAULT_STOP_GRACE,
            pid_file: None,
            own_pid_file: None,
            retry_first_start: false,
            backoff_reset_after: BREAKER_WINDOW,
            port_held_by_child: false,
        }
    }

    /// Attach a config file rendered from `template` to `dest` at boot.
    pub fn with_config_file(mut self, dest: PathBuf, template: impl Into<String>) -> Self {
        self.config_files.push(ConfigFile {
            dest,
            template: template.into(),
        });
        self
    }
}

fn default_backoff(attempt: u32) -> Duration {
    Duration::from_secs(restart_backoff_secs(attempt))
}

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("{0} is degraded (circuit breaker tripped); see last_logs()")]
    Degraded(String),
    #[error("{0} exited during startup; see last_logs()")]
    StartFailed(String),
    #[error("{0} failed to become ready within {1:?}")]
    StartTimeout(String, Duration),
    #[error("{0} was stopped while it was starting")]
    Stopped(String),
    #[error("failed to spawn {0}: {1}")]
    Spawn(String, std::io::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub(crate) struct Shared {
    pub(crate) config: ServiceConfig,
    pub(crate) registry: Option<Arc<ServiceRegistry>>,
    pub(crate) logs: Arc<LogSink>,
    pub(crate) state_tx: watch::Sender<ServiceState>,
    pub(crate) state_rx: watch::Receiver<ServiceState>,
    pub(crate) restarts: std::sync::Mutex<VecDeque<Instant>>,
    pub(crate) restart_total: AtomicU32,
    pub(crate) stopping: AtomicBool,
    pub(crate) generation: AtomicU64,
    /// Woken by every stop and drop, after the generation moved on.
    pub(crate) stopped: Notify,
    pub(crate) pgid: AtomicU32,
    /// Each permit runs the hang probe once, now, without waiting for its
    /// interval.
    pub(crate) probe_now: Semaphore,
    /// The generation a crash monitor was last started for (`NO_MONITOR`
    /// before the first). While it is the current one and the state is
    /// Starting, the monitor is restarting the service.
    pub(crate) monitor_gen: AtomicU64,
    /// The running child's guardian (`guardian`): it stops the child if
    /// the engine dies without doing so itself.
    pub(crate) guardian: std::sync::Mutex<Option<crate::guardian::Guardian>>,
}

/// `Shared::monitor_gen` before any monitor has run.
pub(crate) const NO_MONITOR: u64 = u64::MAX;

impl Shared {
    /// A deliberate stop or a drop came since `generation` was read: whoever
    /// asks must give way and publish nothing.
    pub(crate) fn superseded(&self, generation: u64) -> bool {
        self.generation.load(Ordering::SeqCst) != generation || self.stopping.load(Ordering::SeqCst)
    }

    /// The child in process group `pgid` was reaped: its guardian stands
    /// down, without signalling a group whose number may come back.
    pub(crate) fn stand_down(&self, pgid: u32) {
        let mut guardian = self.guardian.lock().unwrap_or_else(|p| p.into_inner());
        if guardian.as_ref().is_some_and(|g| g.pgid == pgid) {
            *guardian = None;
        }
    }
}

impl Shared {
    /// Callers hold the control lock, so the row is written and synced on
    /// a blocking thread: the runtime thread is never held up by the disk.
    pub(crate) async fn set_state(&self, state: ServiceState) {
        // Registry first, watch second: anyone woken by the watch must never
        // observe a stale registry row (a test caught exactly this race).
        if let Some(registry) = &self.registry {
            let (registry, name) = (Arc::clone(registry), self.config.name.clone());
            let written = tokio::task::spawn_blocking(move || {
                if state == ServiceState::Healthy {
                    registry.record_healthy(&name)
                } else {
                    registry.record_state(&name, state.as_str())
                }
            })
            .await;
            let result = match written {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(lost) => Err(lost.to_string()),
            };
            if let Err(error) = result {
                self.logs.append(&format!("registry write failed: {error}"));
            }
        }
        self.state_tx.send_replace(state);
    }

    pub(crate) fn note_restart(&self) {
        self.restart_total.fetch_add(1, Ordering::SeqCst);
        if let Some(registry) = &self.registry {
            if let Err(error) = registry.record_restart(&self.config.name) {
                self.logs.append(&format!("registry write failed: {error}"));
            }
        }
    }
}

pub(crate) struct ControlState {
    pub(crate) pid: Option<u32>,
    pub(crate) addr: Option<Endpoint>,
}

/// Supervises one service. Dropping the supervisor tears the process group down
/// (parent-death watchdog: nothing survives supervisor exit).
pub struct ServiceSupervisor {
    shared: Arc<Shared>,
    control: Arc<Mutex<ControlState>>,
    /// One `start` at a time. Held through the readiness wait, which the
    /// control lock no longer is, so `stop` never queues behind a start.
    starting: Arc<Mutex<()>>,
}

impl ServiceSupervisor {
    pub fn new(config: ServiceConfig, registry: Option<Arc<ServiceRegistry>>) -> Self {
        let logs = match &config.logs_dir {
            Some(dir) => {
                let path = dir.join(format!("{}.log", config.name));
                match LogSink::with_file(path, config.log_rotate_bytes) {
                    Ok(sink) => Arc::new(sink),
                    Err(_) => Arc::new(LogSink::memory_only()),
                }
            }
            None => Arc::new(LogSink::memory_only()),
        };
        let (state_tx, state_rx) = watch::channel(ServiceState::Stopped);
        Self {
            shared: Arc::new(Shared {
                config,
                registry,
                logs,
                state_tx,
                state_rx,
                restarts: std::sync::Mutex::new(VecDeque::new()),
                restart_total: AtomicU32::new(0),
                stopping: AtomicBool::new(false),
                generation: AtomicU64::new(0),
                stopped: Notify::new(),
                pgid: AtomicU32::new(0),
                probe_now: Semaphore::new(0),
                monitor_gen: AtomicU64::new(NO_MONITOR),
                guardian: std::sync::Mutex::new(None),
            }),
            control: Arc::new(Mutex::new(ControlState {
                pid: None,
                addr: None,
            })),
            starting: Arc::new(Mutex::new(())),
        }
    }

    pub fn name(&self) -> &str {
        &self.shared.config.name
    }

    pub fn state(&self) -> ServiceState {
        *self.shared.state_tx.borrow()
    }

    pub fn subscribe(&self) -> watch::Receiver<ServiceState> {
        self.shared.state_rx.clone()
    }

    pub fn last_logs(&self) -> Vec<String> {
        self.shared.logs.last_lines()
    }

    pub fn restart_total(&self) -> u32 {
        self.shared.restart_total.load(Ordering::SeqCst)
    }

    /// Where the service listens, once it has been started.
    pub async fn endpoint(&self) -> Option<Endpoint> {
        self.control.lock().await.addr.clone()
    }

    pub async fn pid(&self) -> Option<u32> {
        self.control.lock().await.pid
    }

    /// Start the service (idempotent): spawn, probe to readiness, then hand the
    /// child to the monitor for crash recovery. Returns where it listens.
    pub async fn start(&self) -> Result<Endpoint, ServiceError> {
        match self.state() {
            ServiceState::Degraded => {
                return Err(ServiceError::Degraded(self.shared.config.name.clone()))
            }
            ServiceState::Healthy => {
                if let Some(addr) = self.endpoint().await {
                    return Ok(addr);
                }
            }
            _ => {}
        }

        let turn = Arc::clone(&self.starting).lock_owned().await;
        let mut ctl = self.control.lock().await;
        let generation = self.shared.generation.load(Ordering::SeqCst);
        let state = *self.shared.state_tx.borrow();
        match state {
            ServiceState::Degraded => {
                return Err(ServiceError::Degraded(self.shared.config.name.clone()))
            }
            ServiceState::Healthy => {
                if let Some(addr) = ctl.addr.clone() {
                    return Ok(addr);
                }
            }
            ServiceState::Starting
                if self.shared.monitor_gen.load(Ordering::SeqCst) == generation =>
            {
                // The monitor is already restarting it. A second child would
                // fight the first for the same port and data: wait instead.
                if let Some(addr) = ctl.addr.clone() {
                    drop(ctl);
                    drop(turn);
                    return self.await_restart(addr).await;
                }
            }
            _ => {}
        }

        if let Some(data_dir) = &self.shared.config.data_dir {
            tokio::fs::create_dir_all(data_dir).await?;
        }

        let addr = match ctl.addr.clone() {
            Some(addr) => addr,
            None => {
                let addr = alloc_endpoint(&self.shared.config)?;
                ctl.addr = Some(addr.clone());
                if let Some(registry) = &self.shared.registry {
                    let name = &self.shared.config.name;
                    let _ = match &addr {
                        Endpoint::Tcp(tcp) => registry.record_port(name, tcp.port()),
                        Endpoint::Unix(path) => registry.record_socket(name, path),
                    };
                }
                addr
            }
        };

        self.shared.stopping.store(false, Ordering::SeqCst);
        self.shared.set_state(ServiceState::Starting).await;
        // Released before the launch: reaping, spawning and the readiness
        // wait can take minutes, and a stop must not wait behind them.
        drop(ctl);

        // In a task of its own, with the turn: a caller that stops waiting
        // (the engine giving up a start that never settles) cancels nothing
        // half way. The launch runs to its end, the next start waits for
        // it, and a stop ends it like any other.
        let (shared, control) = (Arc::clone(&self.shared), Arc::clone(&self.control));
        let launch = tokio::spawn({
            let addr = addr.clone();
            async move {
                let _turn = turn;
                first_start(&shared, &control, &addr, generation).await
            }
        });
        match launch.await {
            Ok(launched) => launched?,
            Err(lost) => return Err(ServiceError::Io(std::io::Error::other(lost))),
        }
        Ok(addr)
    }

    /// The monitor is restarting the service: its outcome is this start's.
    async fn await_restart(&self, addr: Endpoint) -> Result<Endpoint, ServiceError> {
        let name = self.shared.config.name.clone();
        let mut state = self.subscribe();
        let settled = state.wait_for(|s| *s != ServiceState::Starting).await;
        match settled.map(|s| *s) {
            Ok(ServiceState::Healthy) => Ok(addr),
            Ok(ServiceState::Degraded) => Err(ServiceError::Degraded(name)),
            _ => Err(ServiceError::Stopped(name)),
        }
    }

    /// Deliberate stop: the configured stop signal to the process group, the
    /// configured grace period, then SIGKILL.
    pub async fn stop(&self) {
        stop_with(&self.shared, &self.control).await;
    }

    /// "Report + retry": clear the breaker window and return to Stopped.
    pub async fn reset(&self) {
        stop_with(&self.shared, &self.control).await;
        self.shared
            .restarts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }
}

impl Drop for ServiceSupervisor {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.stopped.notify_waiters();
        let pgid = self.shared.pgid.swap(0, Ordering::SeqCst);
        kill_group_now(pgid);
    }
}

async fn stop_with(shared: &Arc<Shared>, control: &Arc<Mutex<ControlState>>) {
    // Under the control lock, as a start reads the generation and spawns
    // under it: the stop either comes first or sees the child's pid.
    let pid = {
        let mut ctl = control.lock().await;
        shared.stopping.store(true, Ordering::SeqCst);
        shared.generation.fetch_add(1, Ordering::SeqCst);
        shared.stopped.notify_waiters();
        ctl.pid.take()
    };
    if let Some(pid) = pid {
        terminate_group(pid, shared.config.stop_signal, shared.config.stop_grace).await;
    }
    let _ctl = control.lock().await;
    // A start that came while the group was stopping owns the state now.
    if shared.stopping.load(Ordering::SeqCst) {
        shared.pgid.store(0, Ordering::SeqCst);
        crate::orphan::forget(&shared.config);
        shared.set_state(ServiceState::Stopped).await;
    }
}

#[cfg(all(test, unix))]
#[path = "service_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "recovery_tests.rs"]
mod recovery_tests;

#[cfg(all(test, unix))]
#[path = "retry_tests.rs"]
mod retry_tests;

#[cfg(all(test, unix))]
#[path = "overlap_tests.rs"]
mod overlap_tests;

#[cfg(all(test, unix))]
#[path = "cancel_tests.rs"]
mod cancel_tests;

#[cfg(all(test, unix))]
#[path = "pump_tests.rs"]
mod pump_tests;
