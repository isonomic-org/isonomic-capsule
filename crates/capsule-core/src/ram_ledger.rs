// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The RAM reservation ledger: memory promised to loads that are still
//! starting.
//!
//! The gate (`ram_gate`) reads what the system can give a new process now.
//! A model that has been admitted but has not loaded yet does not show in
//! that reading, so two cold starts at once would both pass, and together
//! push a small machine into swap. The ledger closes that gap. Admitting a
//! load and reserving its running estimate are one step under one lock;
//! the next load is put to the gate with every reservation still held
//! taken off what is free.
//!
//! A reservation ends when its load is ready (the system's own reading
//! shows the memory from then on) or has failed. Whoever reserves says how
//! to tell: a `starting` probe, asked each time the ledger is read, that
//! answers false once the start is over. Nothing has to remember to
//! release, so a start that ends on a path nobody thought of does not
//! leave memory promised for ever. As a last bound, a reservation never
//! outlives the time its start is allowed to take.
//!
//! One ledger serves the whole process: the model gateway reserves through
//! it, and as a [`RamGate`] it answers every other gated start with the
//! models' reservations counted.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::clock::{Clock, SystemClock};
use crate::ram_gate::{Load, RamDenial, RamGate};

/// Answers whether a reserved load is still starting.
pub type Starting = Box<dyn FnMut() -> bool + Send>;

struct Held {
    key: String,
    bytes: u64,
    /// After this the start cannot still be running.
    expires_unix: i64,
    starting: Starting,
}

pub struct RamLedger {
    gate: Arc<dyn RamGate>,
    clock: Arc<dyn Clock>,
    held: Mutex<Vec<Held>>,
}

impl RamLedger {
    pub fn new(gate: Arc<dyn RamGate>) -> Self {
        Self::with_clock(gate, Arc::new(SystemClock))
    }

    pub fn with_clock(gate: Arc<dyn RamGate>, clock: Arc<dyn Clock>) -> Self {
        Self {
            gate,
            clock,
            held: Mutex::new(Vec::new()),
        }
    }

    /// The reservations still standing, with those whose start is over
    /// dropped. A panic elsewhere must not stop every later load.
    fn standing(&self) -> MutexGuard<'_, Vec<Held>> {
        let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        let now = self.clock.now_unix();
        held.retain_mut(|h| now < h.expires_unix && (h.starting)());
        held
    }

    fn total(held: &[Held], except: Option<&str>) -> u64 {
        held.iter()
            .filter(|h| Some(h.key.as_str()) != except)
            .fold(0, |sum, h| sum.saturating_add(h.bytes))
    }

    /// Bytes promised to loads that are still starting.
    pub fn reserved_bytes(&self) -> u64 {
        Self::total(&self.standing(), None)
    }

    /// Whether `key`'s load would be admitted now, reserving nothing. Its
    /// own reservation, if it is already starting, is not held against it.
    pub fn check(&self, key: &str, model_bytes: u64, running_bytes: u64) -> Result<(), RamDenial> {
        let held = self.standing();
        self.gate.admit_load(Load {
            model_bytes,
            running_bytes,
            reserved_bytes: Self::total(&held, Some(key)),
        })
    }

    /// Admit `key`'s load and reserve `running_bytes` for it, as one step:
    /// no other load is admitted in between. The reservation stands while
    /// `starting` answers true, and for `limit` at most. A reservation
    /// `key` already had is replaced, or dropped if this load is refused.
    pub fn reserve(
        &self,
        key: &str,
        model_bytes: u64,
        running_bytes: u64,
        limit: Duration,
        starting: Starting,
    ) -> Result<(), RamDenial> {
        let mut held = self.standing();
        held.retain(|h| h.key != key);
        self.gate.admit_load(Load {
            model_bytes,
            running_bytes,
            reserved_bytes: Self::total(&held, None),
        })?;
        let limit = i64::try_from(limit.as_secs()).unwrap_or(i64::MAX);
        held.push(Held {
            key: key.to_string(),
            bytes: running_bytes,
            expires_unix: self.clock.now_unix().saturating_add(limit),
            starting,
        });
        Ok(())
    }

    /// Drop `key`'s reservation now.
    pub fn release(&self, key: &str) {
        self.standing().retain(|h| h.key != key);
    }
}

/// The ledger as a gate, for starts that reserve nothing themselves: they
/// are admitted against what is free less every reservation.
impl RamGate for RamLedger {
    fn admit(&self, model_bytes: u64) -> Result<(), RamDenial> {
        self.admit_load(Load {
            model_bytes,
            ..Load::default()
        })
    }

    fn admit_load(&self, load: Load) -> Result<(), RamDenial> {
        let held = self.standing();
        self.gate.admit_load(Load {
            reserved_bytes: load
                .reserved_bytes
                .saturating_add(Self::total(&held, None)),
            ..load
        })
    }
}

#[cfg(test)]
#[path = "ram_ledger_tests.rs"]
mod tests;
