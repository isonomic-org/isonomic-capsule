// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The two background tasks behind a running service: the crash monitor
//! (restart on the backoff schedule, trip the breaker) and the steady-state
//! probe (a hung service looks alive, so two failed probes kill it).

use std::sync::Arc;

use capsule_core::ServiceState;
use tokio::process::Child;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::endpoint::Endpoint;
use crate::launch::{await_ready, clear_child, set_state_unless_stopped, spawn_tracked, Outcome};
use crate::service::{ControlState, Shared, BREAKER_WINDOW};
use crate::should_trip_breaker;
use crate::spawn::kill_group_now;

/// Owns the child: reaps exits, distinguishes deliberate stops from crashes,
/// restarts on the backoff schedule, trips the breaker into Degraded.
///
/// `child` is the running, healthy child and its pid. `None` means the first
/// start failed and is to be retried: that failure is counted and backed off
/// exactly as a crash is.
pub(crate) async fn run_monitor(
    shared: Arc<Shared>,
    control: Arc<Mutex<ControlState>>,
    mut child: Option<(Child, u32)>,
    generation: u64,
) {
    let mut attempt: u32 = 0;
    let mut healthy_since = child.is_some().then(Instant::now);
    loop {
        if let Some((mut running, pid)) = child.take() {
            let status = running.wait().await;
            // Reaped: its pid and group number may be reused from here on.
            // Forgotten before the backoff, so a stop, a drop or the hang
            // probe that comes during it signals nothing.
            clear_child(&shared, &control, pid).await;
            if shared.superseded(generation) {
                return; // deliberate stop — not a crash
            }
            shared.logs.append(&format!(
                "{} exited unexpectedly ({status:?})",
                shared.config.name
            ));
            // A run that stayed healthy long enough was not part of a crash
            // loop: the next restart starts the backoff schedule over.
            let run = healthy_since.take().map(|since| since.elapsed());
            if run.is_some_and(|run| run >= shared.config.backoff_reset_after) {
                attempt = 0;
            }
        } else if shared.superseded(generation) {
            return;
        }

        let tripped = {
            let mut restarts = shared.restarts.lock().unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            restarts.push_back(now);
            while let Some(front) = restarts.front() {
                if now.duration_since(*front) > BREAKER_WINDOW {
                    restarts.pop_front();
                } else {
                    break;
                }
            }
            should_trip_breaker(restarts.len() as u32)
        };
        if tripped {
            shared
                .logs
                .append("circuit breaker tripped: >5 restarts in 10 min — entering degraded");
            set_state_unless_stopped(&shared, &control, generation, ServiceState::Degraded).await;
            return;
        }

        if !set_state_unless_stopped(&shared, &control, generation, ServiceState::Starting).await {
            return;
        }
        let stopped = !backed_off(&shared, generation, (shared.config.backoff)(attempt)).await;
        attempt = attempt.saturating_add(1);
        // Counted even when a stop ended the backoff, as it always was.
        shared.note_restart();
        if stopped {
            return;
        }

        let addr = {
            let ctl = control.lock().await;
            match ctl.addr.clone() {
                Some(addr) => addr,
                None => return,
            }
        };
        let (mut new_child, pid) = match spawn_tracked(&shared, &control, &addr, generation).await {
            Ok(Some(spawned)) => spawned,
            Ok(None) => return, // stopped since the backoff ended
            Err(error) => {
                shared.logs.append(&format!("respawn failed: {error}"));
                set_state_unless_stopped(&shared, &control, generation, ServiceState::Degraded)
                    .await;
                return;
            }
        };

        match await_ready(&shared, &mut new_child, &addr, generation).await {
            Outcome::Ready => {
                if set_state_unless_stopped(&shared, &control, generation, ServiceState::Healthy)
                    .await
                {
                    healthy_since = Some(Instant::now());
                }
            }
            // The whole group: a service's own children must not outlive it.
            // The leader is not reaped yet, so the group number is still its.
            Outcome::TimedOut => kill_group_now(pid),
            // Already dead, or being stopped: the next wait() reaps it and
            // tells a crash from a stop.
            Outcome::Exited | Outcome::Stopped => {}
        }
        child = Some((new_child, pid));
    }
}

/// Wait out a backoff. False when a stop or a drop came first: it ends the
/// wait at once, so no monitor sleeps on (up to a minute) after its service
/// was stopped.
async fn backed_off(shared: &Shared, generation: u64, wait: std::time::Duration) -> bool {
    let stopped = shared.stopped.notified();
    tokio::pin!(stopped);
    // Listening before the check: a stop between the two is not missed.
    stopped.as_mut().enable();
    if shared.superseded(generation) {
        return false;
    }
    tokio::select! {
        _ = tokio::time::sleep(wait) => !shared.superseded(generation),
        _ = stopped => false,
    }
}

/// Steady-state readiness probing (spec: every 30 s). Two consecutive failures
/// with the process still alive = hung service: kill its group so the
/// monitor's crash path restarts it. A stop or a drop ends the wait for the
/// next probe at once, so nothing of a stopped service lingers.
pub(crate) async fn run_steady_probe(
    shared: Arc<Shared>,
    control: Arc<Mutex<ControlState>>,
    addr: Endpoint,
    generation: u64,
) {
    let mut consecutive_failures: u32 = 0;
    loop {
        let stopped = shared.stopped.notified();
        tokio::pin!(stopped);
        // Listening before the check: a stop between the two is not missed.
        stopped.as_mut().enable();
        if shared.superseded(generation) {
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(shared.config.steady_probe_interval) => {}
            asked = shared.probe_now.acquire() => {
                if let Ok(permit) = asked {
                    permit.forget();
                }
            }
            _ = stopped => return,
        }
        if shared.superseded(generation) {
            return;
        }
        match *shared.state_tx.borrow() {
            ServiceState::Healthy => {}
            ServiceState::Starting => continue,
            ServiceState::Stopped | ServiceState::Degraded => return,
        }
        if shared
            .config
            .readiness
            .check(&addr, shared.config.probe_timeout)
            .await
        {
            consecutive_failures = 0;
        } else {
            consecutive_failures += 1;
            if consecutive_failures >= 2 {
                // Under the control lock, so a stop or a restart that came
                // during the probe is never signalled by mistake.
                let ctl = control.lock().await;
                let healthy = *shared.state_tx.borrow() == ServiceState::Healthy;
                if let (Some(pid), true, false) = (ctl.pid, healthy, shared.superseded(generation))
                {
                    shared
                        .logs
                        .append("readiness failed twice while process alive — killing for restart");
                    // The whole group: its children hold the same resources.
                    kill_group_now(pid);
                }
                drop(ctl);
                consecutive_failures = 0;
            }
        }
    }
}
