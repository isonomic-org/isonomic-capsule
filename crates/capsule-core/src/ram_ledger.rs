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
//! the next load is put to the gate with what the standing reservations
//! have yet to take, taken off what is free.
//!
//! A load takes its memory while it is still starting, and the system's
//! reading falls as it does. Taking the whole reservation off that reading
//! as well would count the same memory twice, and refuse a second start
//! that fits (embeddings beside chat) halfway through the first one's
//! load. So the ledger keeps the reading it expects once every standing
//! start has loaded, its floor, and holds back only what the reading still
//! has to fall to get there: never more than what is reserved, and all of
//! it where the gate reads no memory. A fall is taken for the loads'. If
//! something else took the memory, the gate's own reading and headroom
//! still stand between the next load and swap.
//!
//! A reservation ends when its load is ready (the system's own reading
//! shows the memory from then on) or has failed. Whoever reserves says how
//! to tell: a `starting` probe, asked each time the ledger is read, that
//! answers false once the start is over. Nothing has to remember to
//! release, so a start that ends on a path nobody thought of does not
//! leave memory promised for ever. As a last bound, a reservation never
//! outlives the time its start is allowed to take, measured on the
//! monotonic clock, so setting the wall clock moves no reservation's end.
//!
//! The probes run outside the ledger's lock, so a probe may itself read
//! the ledger. A probe that is being asked already (by another thread, or
//! by itself through the ledger) counts as still starting.
//!
//! One ledger serves the whole process: the model gateway reserves through
//! it, and as a [`RamGate`] it answers every other gated start with the
//! models' reservations counted.

use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use tokio::sync::watch;

use crate::clock::{Clock, SystemClock};
use crate::ram_gate::{Load, RamDenial, RamGate};

/// Answers whether a reserved load is still starting.
pub type Starting = Box<dyn FnMut() -> bool + Send>;

/// A [`Starting`] probe over a state watch: still starting while the state
/// has not moved since this call, or has moved and stands at `starting`.
/// It is judged by the moves since the reservation was made, not by where
/// the state stood then: a first start is admitted while it is still
/// stopped. Once the state moves anywhere else, or its sender is gone, the
/// start is over.
pub fn while_starting<S>(mut state: watch::Receiver<S>, starting: S) -> Starting
where
    S: PartialEq + Send + Sync + 'static,
{
    state.mark_unchanged();
    Box::new(move || match state.has_changed() {
        Ok(false) => true,
        Ok(true) => *state.borrow_and_update() == starting,
        Err(_) => false,
    })
}

struct Held {
    key: String,
    bytes: u64,
    /// After this, on the monotonic clock, the start cannot still be
    /// running.
    expires: Duration,
    starting: Arc<Mutex<Starting>>,
}

/// Whether the load behind `probe` is still starting. A probe being asked
/// elsewhere right now is taken to say yes.
fn still_starting(probe: &Mutex<Starting>) -> bool {
    match probe.try_lock() {
        Ok(mut starting) => (*starting)(),
        Err(TryLockError::Poisoned(p)) => (*p.into_inner())(),
        Err(TryLockError::WouldBlock) => true,
    }
}

#[derive(Default)]
struct State {
    held: Vec<Held>,
    /// What the system should still be able to give once every standing
    /// start has loaded. Set on each reservation; means nothing while
    /// none stands.
    floor_bytes: u64,
}

impl State {
    fn total(&self, except: Option<&str>) -> u64 {
        self.held
            .iter()
            .filter(|h| Some(h.key.as_str()) != except)
            .fold(0, |sum, h| sum.saturating_add(h.bytes))
    }
}

pub struct RamLedger {
    gate: Arc<dyn RamGate>,
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
}

impl RamLedger {
    pub fn new(gate: Arc<dyn RamGate>) -> Self {
        Self::with_clock(gate, Arc::new(SystemClock))
    }

    pub fn with_clock(gate: Arc<dyn RamGate>, clock: Arc<dyn Clock>) -> Self {
        Self {
            gate,
            clock,
            state: Mutex::new(State::default()),
        }
    }

    /// The reservations still standing, with those whose start is over
    /// dropped. A panic elsewhere must not stop every later load.
    fn standing(&self) -> MutexGuard<'_, State> {
        let probes: Vec<_> = {
            let state = self.lock();
            state.held.iter().map(|h| Arc::clone(&h.starting)).collect()
        };
        let over: Vec<_> = probes.into_iter().filter(|p| !still_starting(p)).collect();
        let mut state = self.lock();
        let now = self.clock.monotonic();
        state
            .held
            .retain(|h| now < h.expires && !over.iter().any(|o| Arc::ptr_eq(o, &h.starting)));
        state
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// What the standing reservations, `except`'s own aside, have yet to
    /// take from the system's reading: what is reserved, less what the
    /// reading has already fallen towards the floor.
    fn to_come(&self, state: &State, except: Option<&str>) -> u64 {
        let reserved = state.total(except);
        if reserved == 0 {
            return 0;
        }
        match self.gate.free_bytes() {
            Some(free) => free.saturating_sub(state.floor_bytes).min(reserved),
            None => reserved,
        }
    }

    /// Bytes promised to loads that are still starting and not yet taken
    /// by them.
    pub fn reserved_bytes(&self) -> u64 {
        let state = self.standing();
        self.to_come(&state, None)
    }

    /// Whether `key`'s load would be admitted now, reserving nothing. Its
    /// own reservation, if it is already starting, is not held against it.
    pub fn check(&self, key: &str, model_bytes: u64, running_bytes: u64) -> Result<(), RamDenial> {
        let state = self.standing();
        self.gate.admit_load(Load {
            model_bytes,
            running_bytes,
            reserved_bytes: self.to_come(&state, Some(key)),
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
        let mut state = self.standing();
        state.held.retain(|h| h.key != key);
        let to_come = self.to_come(&state, None);
        self.gate.admit_load(Load {
            model_bytes,
            running_bytes,
            reserved_bytes: to_come,
        })?;
        // Once this load and the others have theirs, the reading stands
        // this much lower than it does now.
        if let Some(free) = self.gate.free_bytes() {
            state.floor_bytes = free.saturating_sub(to_come.saturating_add(running_bytes));
        }
        state.held.push(Held {
            key: key.to_string(),
            bytes: running_bytes,
            expires: self.clock.monotonic().saturating_add(limit),
            starting: Arc::new(Mutex::new(starting)),
        });
        Ok(())
    }

    /// Drop `key`'s reservation now.
    pub fn release(&self, key: &str) {
        self.standing().held.retain(|h| h.key != key);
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
        let state = self.standing();
        let to_come = self.to_come(&state, None);
        self.gate.admit_load(Load {
            reserved_bytes: load.reserved_bytes.saturating_add(to_come),
            ..load
        })
    }

    fn free_bytes(&self) -> Option<u64> {
        self.gate.free_bytes()
    }
}

#[cfg(test)]
#[path = "ram_ledger_tests.rs"]
mod tests;
