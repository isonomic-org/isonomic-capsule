// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One launch of a service, shared by the first start and the crash
//! monitor: spawn unless a stop came first, probe to readiness with no lock
//! held, and clean up after a child that never became ready.
//!
//! The control lock is only ever held for a moment here. A deliberate stop
//! (Quit) therefore never waits behind a slow start: it takes the pid, stops
//! the group, and the readiness wait gives way the moment the stop comes,
//! whatever its probe is waiting for.
//!
//! A first start runs in a task of its own (`spawn_launch`), so
//! a caller that stops waiting leaves nothing half done: the launch goes on
//! to its end, and a stop ends it like any other.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use capsule_core::ServiceState;
use tokio::process::Child;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::Instant;

use crate::endpoint::Endpoint;
use crate::listener::answer_is_the_childs;
use crate::monitor::{run_monitor, run_steady_probe};
use crate::service::{ControlState, ServiceError, Shared};
use crate::spawn::{kill_group_now, spawn_child};
use crate::starting_probe_delay;

/// How a readiness wait ended.
pub(crate) enum Outcome {
    Ready,
    /// The child exited before it answered. It may not be reaped yet.
    Exited,
    /// The start timeout passed with the child still running.
    TimedOut,
    /// A deliberate stop (or a drop) came while waiting.
    Stopped,
}

/// Spawn the service and note its pid, unless it was stopped since
/// `generation` was read. The check and the bookkeeping share the control
/// lock with `stop`, so a stop either prevents the spawn or sees the pid.
pub(crate) async fn spawn_tracked(
    shared: &Arc<Shared>,
    control: &Mutex<ControlState>,
    addr: &Endpoint,
    generation: u64,
) -> std::io::Result<Option<(Child, u32)>> {
    let mut ctl = control.lock().await;
    if shared.superseded(generation) {
        return Ok(None);
    }
    let (child, pid) = spawn_child(shared, addr)?;
    ctl.pid = Some(pid);
    shared.pgid.store(pid, Ordering::SeqCst);
    Ok(Some((child, pid)))
}

/// Probe until the service answers, exits, times out or is stopped. Holds no
/// lock. The child's exit and a stop each end the wait at once, a probe in
/// flight included: neither waits for an answer that may never come. The
/// start timeout is looked at between probes, as it always was.
pub(crate) async fn await_ready(
    shared: &Shared,
    child: &mut Child,
    addr: &Endpoint,
    generation: u64,
) -> Outcome {
    let config = &shared.config;
    let stopped = shared.stopped.notified();
    tokio::pin!(stopped);
    // Listening before the check: a stop between the two is not missed.
    stopped.as_mut().enable();
    if shared.superseded(generation) {
        return Outcome::Stopped;
    }
    let deadline = Instant::now() + config.start_timeout;
    let pid = child.id().unwrap_or(0);
    let probing = async {
        let mut attempt = 0;
        let mut noted = false;
        loop {
            if config.readiness.check(addr, config.probe_timeout).await {
                if answer_is_the_childs(config.port_held_by_child, addr, pid) {
                    return Outcome::Ready;
                }
                if !std::mem::replace(&mut noted, true) {
                    shared.logs.append(&format!(
                        "{addr} answers, but not from {} (pid {pid}): still waiting",
                        config.name
                    ));
                }
            }
            if Instant::now() >= deadline {
                return Outcome::TimedOut;
            }
            tokio::time::sleep(starting_probe_delay(attempt, config.probe_interval)).await;
            attempt += 1;
        }
    };
    let outcome = tokio::select! {
        biased;
        _ = &mut stopped => Outcome::Stopped,
        _ = child.wait() => Outcome::Exited,
        outcome = probing => outcome,
    };
    if shared.superseded(generation) {
        return Outcome::Stopped;
    }
    outcome
}

/// Publish `state` unless the service was stopped since `generation` was
/// read. A stop publishes Stopped itself, and must have the last word.
pub(crate) async fn set_state_unless_stopped(
    shared: &Shared,
    control: &Mutex<ControlState>,
    generation: u64,
    state: ServiceState,
) -> bool {
    let _ctl = control.lock().await;
    if shared.superseded(generation) {
        return false;
    }
    shared.set_state(state).await;
    true
}

/// The child with this pid was reaped: its guardian stands down and its pid
/// is forgotten, unless a newer child already took its place.
pub(crate) async fn clear_child(shared: &Shared, control: &Mutex<ControlState>, pid: u32) {
    shared.stand_down(pid);
    let mut ctl = control.lock().await;
    if ctl.pid == Some(pid) {
        ctl.pid = None;
    }
    let _ = shared
        .pgid
        .compare_exchange(pid, 0, Ordering::SeqCst, Ordering::SeqCst);
}

/// Counts a launch from just before its task is spawned until the task
/// ends, however it ends: done, panicked or aborted.
struct InFlight(Arc<Shared>);

impl InFlight {
    fn begin(shared: &Arc<Shared>) -> Self {
        shared.in_flight.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(shared))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A first start's launch, in a task of its own, with the turn, from the
/// move to Starting on: a caller that stops waiting (the engine giving up
/// a start that never settles) cancels nothing half way, not even between
/// Starting being told and the launch beginning. The launch runs to its
/// end, the next start waits for it, and a stop ends it like any other.
/// It is counted in flight from before the spawn until the task ends, so
/// from the outside it is in flight or Starting, or both, until it settles.
pub(crate) fn spawn_launch(
    shared: &Arc<Shared>,
    control: &Arc<Mutex<ControlState>>,
    turn: OwnedMutexGuard<()>,
    ctl: OwnedMutexGuard<ControlState>,
    addr: &Endpoint,
    generation: u64,
) -> tokio::task::JoinHandle<Result<(), ServiceError>> {
    let in_flight = InFlight::begin(shared);
    let (shared, control, addr) = (Arc::clone(shared), Arc::clone(control), addr.clone());
    tokio::spawn(async move {
        let _in_flight = in_flight;
        let _turn = turn;
        shared.set_state(ServiceState::Starting).await;
        // Released before the launch: reaping, spawning and the readiness
        // wait can take minutes, and a stop must not wait behind them.
        drop(ctl);
        first_start(&shared, &control, &addr, generation).await
    })
}

/// The first start: spawn, probe to readiness, then hand the child to the
/// monitor. A start that fails leaves nothing behind: the child is reaped
/// (its whole group killed on a timeout), its guardian stood down and the
/// state reset. With `retry_first_start`, the failure is then treated as a
/// crash: the monitor retries on the backoff schedule, under the breaker.
pub(crate) async fn first_start(
    shared: &Arc<Shared>,
    control: &Arc<Mutex<ControlState>>,
    addr: &Endpoint,
    generation: u64,
) -> Result<(), ServiceError> {
    let name = || shared.config.name.clone();
    if let Some(old) = crate::orphan::reap(&shared.config).await {
        shared.logs.append(&format!(
            "stopped {} left running by an earlier engine (pid {old})",
            shared.config.name
        ));
    }

    let (mut child, pid) = match spawn_tracked(shared, control, addr, generation).await {
        Ok(Some(spawned)) => spawned,
        Ok(None) => return Err(ServiceError::Stopped(name())),
        Err(error) => {
            shared.logs.append(&format!("spawn failed: {error}"));
            set_state_unless_stopped(shared, control, generation, ServiceState::Stopped).await;
            return Err(ServiceError::Spawn(name(), error));
        }
    };

    let failure = match await_ready(shared, &mut child, addr, generation).await {
        Outcome::Ready => {
            // Publishing Healthy and naming the monitor share one lock with
            // `stop`, so a stop never finds a healthy service unwatched.
            let ctl = control.lock().await;
            if !shared.superseded(generation) {
                shared.set_state(ServiceState::Healthy).await;
                supervise(shared, control, Some((child, pid)), addr, generation);
                return Ok(());
            }
            drop(ctl);
            ServiceError::Stopped(name())
        }
        Outcome::Stopped => ServiceError::Stopped(name()),
        Outcome::Exited => ServiceError::StartFailed(name()),
        Outcome::TimedOut => {
            // The whole group: a service's own children must not outlive it.
            kill_group_now(pid);
            ServiceError::StartTimeout(name(), shared.config.start_timeout)
        }
    };
    // A stopped child is being signalled by `stop`, which waits for this
    // reaping to see it gone.
    let _ = child.wait().await;
    clear_child(shared, control, pid).await;
    if matches!(failure, ServiceError::Stopped(_)) {
        return Err(failure);
    }
    crate::orphan::forget(&shared.config);

    let ctl = control.lock().await;
    if !shared.superseded(generation) {
        if shared.config.retry_first_start {
            shared.logs.append(&format!("{failure}; retrying"));
            supervise(shared, control, None, addr, generation);
        } else {
            shared.set_state(ServiceState::Stopped).await;
        }
    }
    drop(ctl);
    Err(failure)
}

/// Hand the service to its two background tasks. `child` is `None` when the
/// first start failed and the monitor is to retry it.
fn supervise(
    shared: &Arc<Shared>,
    control: &Arc<Mutex<ControlState>>,
    child: Option<(Child, u32)>,
    addr: &Endpoint,
    generation: u64,
) {
    shared.monitor_gen.store(generation, Ordering::SeqCst);
    tokio::spawn(run_monitor(
        Arc::clone(shared),
        Arc::clone(control),
        child,
        generation,
    ));
    tokio::spawn(run_steady_probe(
        Arc::clone(shared),
        Arc::clone(control),
        addr.clone(),
        generation,
    ));
}
