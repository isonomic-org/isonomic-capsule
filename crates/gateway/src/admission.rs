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
//! The reservation stands while the worker is starting. It ends on the
//! worker's next move to anything else: healthy (the system's own reading
//! shows the memory from then on), stopped or degraded (the start failed).
//! The ledger asks on each read, so no task has to be there to release it.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use capsule_core::{RamDenial, RamLedger};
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
}

impl WorkerGate {
    pub(crate) fn new(ledger: Arc<RamLedger>, model: &str) -> Self {
        Self {
            ledger,
            model: model.to_string(),
            worker: OnceLock::new(),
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

/// Whether the worker is still starting, judged by its moves since the
/// reservation was made, not by where it stood then: a first start is
/// admitted while the worker is still stopped.
fn starting(mut state: watch::Receiver<ServiceState>) -> capsule_core::Starting {
    state.mark_unchanged();
    Box::new(move || match state.has_changed() {
        Ok(false) => true,
        Ok(true) => *state.borrow_and_update() == ServiceState::Starting,
        // The worker is gone.
        Err(_) => false,
    })
}

impl isonomic_inference_core::RamGate for WorkerGate {
    fn admit(&self, bytes: u64) -> Result<(), isonomic_inference_core::RamDenial> {
        let running = crate::fit::running_bytes(bytes);
        let admitted = match self.worker.get() {
            Some(worker) => self.ledger.reserve(
                &self.model,
                bytes,
                running,
                worker.limit,
                starting(worker.state.clone()),
            ),
            // No worker to watch: nothing could end a reservation.
            None => self.ledger.check(&self.model, bytes, running),
        };
        admitted.map_err(|d| isonomic_inference_core::RamDenial {
            required_bytes: d.required_bytes,
            available_bytes: d.available_bytes,
            reason: d.reason,
        })
    }
}
