// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Admission of a model worker's start: the memory gate and the
//! reservation, as one step.
//!
//! The inference supervisor asks its gate immediately before it launches a
//! worker, on a first start and on every restart, holding that worker's
//! own lock. Each worker gets a [`WorkerGate`] that answers through the
//! engine's reservation ledger: the load is checked against what is free
//! less what other workers still starting were promised, and the running
//! estimate is reserved for it in the same step. Two cold starts at once
//! can then no longer both pass on memory only one of them can have.
//!
//! The reservation stands while the worker is starting. The supervisor
//! holds it, as a [`Reservation`], until the worker is healthy (the
//! system's own reading shows the memory from then on) or its start has
//! ended in any way, a start nobody waits for any more included; it is
//! given back then. As a last bound it also ends on the worker's next move
//! to anything but starting, which the ledger asks on each read.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use capsule_core::{RamDenial, RamLedger};
use isonomic_inference_core::Reservation;
use isonomic_llama::{LlamaSupervisor, ServiceState};
use isonomic_proto::{MemoryRefusal, WireError};
use tokio::sync::watch;

/// Past a start's own time limit, how long its reservation may stand: a
/// last bound, should a start end without its state ever moving.
const LIMIT_MARGIN: Duration = Duration::from_secs(30);

/// The gate's refusal, as the wire says it.
pub(crate) fn refusal(denial: RamDenial) -> WireError {
    WireError::memory(MemoryRefusal {
        required_bytes: denial.required_bytes,
        available_bytes: denial.available_bytes,
        reason: denial.reason,
    })
}

struct Watched {
    state: watch::Receiver<ServiceState>,
    limit: Duration,
}

/// One worker's gate, as the inference supervisor asks for it.
pub(crate) struct WorkerGate {
    ledger: Arc<RamLedger>,
    model: String,
    worker: OnceLock<Watched>,
    /// Counts reservations made, so one given back late never ends the
    /// reservation of a start after it.
    made: Arc<AtomicU64>,
}

impl WorkerGate {
    pub(crate) fn new(ledger: Arc<RamLedger>, model: &str) -> Self {
        Self {
            ledger,
            model: model.to_string(),
            worker: OnceLock::new(),
            made: Arc::default(),
        }
    }

    /// The worker this gate admits, once it is made: its state says when a
    /// reservation is over. Set before the worker's first start.
    pub(crate) fn watch(&self, supervisor: &LlamaSupervisor) {
        let _ = self.worker.set(Watched {
            state: supervisor.subscribe(),
            limit: supervisor.spec().start_timeout + LIMIT_MARGIN,
        });
    }
}

fn denial(d: RamDenial) -> isonomic_inference_core::RamDenial {
    isonomic_inference_core::RamDenial {
        required_bytes: d.required_bytes,
        available_bytes: d.available_bytes,
        reason: d.reason,
    }
}

impl isonomic_inference_core::RamGate for WorkerGate {
    /// Whether the load fits now; nothing is reserved.
    fn admit(&self, bytes: u64) -> Result<(), isonomic_inference_core::RamDenial> {
        let running = crate::fit::running_bytes(bytes);
        self.ledger
            .check(&self.model, bytes, running)
            .map_err(denial)
    }

    fn reserve(&self, bytes: u64) -> Result<Reservation, isonomic_inference_core::RamDenial> {
        let Some(worker) = self.worker.get() else {
            // No worker to watch: nothing could end a reservation.
            return self.admit(bytes).map(|()| Reservation::none());
        };
        let running = crate::fit::running_bytes(bytes);
        let starting = capsule_core::while_starting(worker.state.clone(), ServiceState::Starting);
        let this = self.made.fetch_add(1, Ordering::SeqCst) + 1;
        self.ledger
            .reserve(&self.model, bytes, running, worker.limit, starting)
            .map_err(denial)?;
        let (ledger, model, made) = (
            Arc::clone(&self.ledger),
            self.model.clone(),
            Arc::clone(&self.made),
        );
        Ok(Reservation::on_release(move || {
            if made.load(Ordering::SeqCst) == this {
                ledger.release(&model);
            }
        }))
    }
}

#[cfg(test)]
#[path = "admission_tests.rs"]
mod tests;
