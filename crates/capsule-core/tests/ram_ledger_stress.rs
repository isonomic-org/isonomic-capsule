// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The RAM reservation ledger under many loads at once, on an injected
//! machine and an injected clock.
//!
//! The ledger's rule: a load is admitted only if what it needs fits in what
//! the system can give now, less what the standing reservations have yet to
//! take. So the memory committed to loads (taken, or still to be taken by
//! loads that are starting) never exceeds what the machine had to give.
//! Each test counts that commitment itself, in one atomic counter that only
//! ever lags the truth: a load is added after the ledger admits it and taken
//! off before its memory is given back or its reservation ends. A counter
//! above the machine's memory is therefore a real over-admission.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use capsule_core::ram_gate::MIN_HEADROOM_BYTES;
use capsule_core::{
    FixedHardware, Hardware, HardwareSource, ManualClock, Pressure, Profile, ProfileRamGate,
    RamLedger, Starting,
};

const GIB: u64 = 1 << 30;
const START: Duration = Duration::from_secs(120);
const THREADS: u64 = 32;
const ROUNDS: u64 = 2_000;

/// A machine whose free memory the test moves.
struct Moving {
    total: u64,
    free: AtomicU64,
    critical: AtomicBool,
}

impl Moving {
    fn new(total: u64, free: u64) -> Arc<Self> {
        Arc::new(Self {
            total,
            free: AtomicU64::new(free),
            critical: AtomicBool::new(false),
        })
    }
}

impl HardwareSource for Moving {
    fn probe(&self) -> Hardware {
        let critical = self.critical.load(Ordering::SeqCst);
        Hardware {
            total_memory_bytes: self.total,
            available_memory_bytes: self.free.load(Ordering::SeqCst),
            pressure: if critical {
                Pressure::Critical
            } else {
                Pressure::Normal
            },
        }
    }
}

/// A small xorshift, so every run makes the same choices per thread.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// A probe the thread that reserved ends by setting the flag.
fn probe() -> (Arc<AtomicBool>, Starting) {
    let over = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&over);
    (over, Box::new(move || !seen.load(Ordering::SeqCst)))
}

/// A ledger with no headroom on a machine the test moves, so a load needs
/// exactly its running estimate and the arithmetic is the test's own.
fn ledger(machine: &Arc<Moving>) -> (RamLedger, Arc<ManualClock>) {
    let gate = ProfileRamGate::new(Profile::High, machine.clone()).with_headroom(0);
    let clock = Arc::new(ManualClock::at(1_000));
    (RamLedger::with_clock(Arc::new(gate), clock.clone()), clock)
}

struct Tally {
    committed: AtomicU64,
    peak: AtomicU64,
    admitted: AtomicUsize,
    refused: AtomicUsize,
}

impl Tally {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            committed: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            admitted: AtomicUsize::new(0),
            refused: AtomicUsize::new(0),
        })
    }

    fn commit(&self, bytes: u64, limit: u64, what: &str) {
        let now = self.committed.fetch_add(bytes, Ordering::SeqCst) + bytes;
        self.peak.fetch_max(now, Ordering::SeqCst);
        self.admitted.fetch_add(1, Ordering::SeqCst);
        assert!(
            now <= limit,
            "{what}: {now} bytes committed on a machine with {limit} to give"
        );
    }

    fn uncommit(&self, bytes: u64) {
        self.committed.fetch_sub(bytes, Ordering::SeqCst);
    }
}

/// Loads that never take memory: each start fails (its probe flips) or is
/// released, while the machine's reading stays put. Whatever stands at once
/// must fit in what is free.
#[test]
fn many_starts_at_once_never_hold_more_than_is_free() {
    let free = 16 * GIB;
    let machine = Moving::new(64 * GIB, free);
    let (ledger, _) = ledger(&machine);
    let ledger = Arc::new(ledger);
    let tally = Tally::new();
    let threads: Vec<_> = (0..THREADS)
        .map(|t| {
            let (ledger, tally) = (Arc::clone(&ledger), Arc::clone(&tally));
            std::thread::spawn(move || {
                let mut rng = Rng::new(t + 1);
                for round in 0..ROUNDS {
                    let running = (1 + rng.next() % 3) * GIB;
                    let key = format!("t{t}-{round}");
                    let (over, starting) = probe();
                    match ledger.reserve(&key, running / 2, running, START, starting) {
                        Ok(()) => {
                            tally.commit(running, free, &key);
                            for _ in 0..rng.next() % 4 {
                                std::thread::yield_now();
                            }
                            // The start is over: off the count first, then
                            // off the ledger, so the count never runs ahead.
                            tally.uncommit(running);
                            if rng.next().is_multiple_of(2) {
                                over.store(true, Ordering::SeqCst);
                            } else {
                                ledger.release(&key);
                            }
                        }
                        Err(denial) => {
                            tally.refused.fetch_add(1, Ordering::SeqCst);
                            assert_eq!(denial.required_bytes, running, "{denial}");
                            assert!(denial.available_bytes < running, "{denial}");
                            assert!(denial.available_bytes <= free, "{denial}");
                        }
                    }
                }
            })
        })
        .collect();
    for thread in threads {
        test_support::bound::join_within("a ledger thread to finish", thread);
    }
    assert_eq!(ledger.reserved_bytes(), 0, "every start is over");
    assert!(tally.admitted.load(Ordering::SeqCst) > 0);
    assert!(
        tally.refused.load(Ordering::SeqCst) > 0,
        "the machine was full"
    );
    // Nothing is left standing: the whole machine is there to be had.
    ledger
        .reserve("last", free / 2, free, START, Box::new(|| true))
        .unwrap();
}

/// Loads that take their memory as they start, step by step, become ready,
/// run a while and unload, so the machine's reading moves under the ledger
/// all the time. Memory taken plus memory still to come never exceeds what
/// the machine had.
#[test]
fn loads_taking_their_memory_as_they_start_never_overcommit() {
    let base = 16 * GIB;
    let machine = Moving::new(64 * GIB, base);
    let (ledger, _) = ledger(&machine);
    let ledger = Arc::new(ledger);
    let tally = Tally::new();
    let threads: Vec<_> = (0..THREADS)
        .map(|t| {
            let (ledger, tally) = (Arc::clone(&ledger), Arc::clone(&tally));
            let machine = Arc::clone(&machine);
            std::thread::spawn(move || {
                let mut rng = Rng::new(100 + t);
                for round in 0..ROUNDS {
                    let running = (1 + rng.next() % 3) * GIB;
                    let key = format!("t{t}-{round}");
                    let (over, starting) = probe();
                    let Ok(()) = ledger.reserve(&key, running / 2, running, START, starting) else {
                        tally.refused.fetch_add(1, Ordering::SeqCst);
                        continue;
                    };
                    tally.commit(running, base, &key);
                    // The load takes its memory in steps while it starts.
                    for _ in 0..4 {
                        machine.free.fetch_sub(running / 4, Ordering::SeqCst);
                        std::thread::yield_now();
                    }
                    // Ready: its memory shows in the reading from now on.
                    if rng.next().is_multiple_of(2) {
                        over.store(true, Ordering::SeqCst);
                    } else {
                        ledger.release(&key);
                    }
                    for _ in 0..rng.next() % 4 {
                        std::thread::yield_now();
                    }
                    // Unloaded: off the count first, then back to the machine.
                    tally.uncommit(running);
                    machine.free.fetch_add(running, Ordering::SeqCst);
                }
            })
        })
        .collect();
    for thread in threads {
        test_support::bound::join_within("a ledger thread to finish", thread);
    }
    assert_eq!(machine.free.load(Ordering::SeqCst), base);
    assert_eq!(ledger.reserved_bytes(), 0, "every start is over");
    assert!(tally.admitted.load(Ordering::SeqCst) > 0);
    assert!(
        tally.refused.load(Ordering::SeqCst) > 0,
        "the machine was full"
    );
    assert!(tally.peak.load(Ordering::SeqCst) <= base);
}

/// Starts whose probes never answer are dropped once the time a start is
/// allowed has passed, however many there were.
#[test]
fn reservations_nobody_ends_lapse_at_their_limit() {
    let machine = Moving::new(64 * GIB, 64 * GIB);
    let (ledger, clock) = ledger(&machine);
    let ledger = Arc::new(ledger);
    let threads: Vec<_> = (0..THREADS)
        .map(|t| {
            let ledger = Arc::clone(&ledger);
            std::thread::spawn(move || {
                let key = format!("stuck-{t}");
                ledger
                    .reserve(&key, GIB / 2, GIB, START, Box::new(|| true))
                    .unwrap();
            })
        })
        .collect();
    for thread in threads {
        test_support::bound::join_within("a ledger thread to finish", thread);
    }
    assert_eq!(ledger.reserved_bytes(), THREADS * GIB);
    let denial = ledger
        .reserve("big", 16 * GIB, 40 * GIB, START, Box::new(|| true))
        .unwrap_err();
    assert_eq!(denial.available_bytes, 32 * GIB, "{denial}");
    clock.advance(START.as_secs() as i64 - 1);
    assert_eq!(ledger.reserved_bytes(), THREADS * GIB, "not yet");
    clock.advance(1);
    assert_eq!(ledger.reserved_bytes(), 0);
    ledger
        .reserve("big", 16 * GIB, 40 * GIB, START, Box::new(|| true))
        .unwrap();
}

/// An 8 GiB machine with little free: refusals carry the numbers the gate
/// worked from, and the words say which limit was hit.
#[test]
fn a_small_busy_machine_refuses_with_sensible_numbers() {
    let total = 8 * GIB;
    let free = 3 * GIB / 2;
    let machine = Moving::new(total, free);
    assert_eq!(Profile::detect(machine.as_ref()), Profile::Low);
    let gate = ProfileRamGate::with_hardware(machine.clone());
    assert_eq!(gate.profile(), Profile::Low);
    let clock = Arc::new(ManualClock::at(1_000));
    let ledger = RamLedger::with_clock(Arc::new(gate), clock);

    // 1 GiB plus the least headroom is exactly what is free: it fits.
    ledger
        .reserve("small", GIB, GIB, START, Box::new(|| true))
        .unwrap();
    assert_eq!(ledger.reserved_bytes(), GIB, "its running estimate");

    // A second one would fit an idle machine, but the first has yet to
    // take its memory.
    let busy = ledger
        .reserve("second", GIB, GIB, START, Box::new(|| true))
        .unwrap_err();
    assert_eq!(busy.required_bytes, GIB + MIN_HEADROOM_BYTES);
    assert_eq!(busy.available_bytes, free - GIB);
    assert!(busy.reason.contains("still starting"), "{busy}");
    assert!(busy.to_string().contains(&busy.required_bytes.to_string()));

    // Over the profile's ceiling: refused for the machine, not the moment.
    let big = ledger
        .reserve("big", 5 * GIB, 6 * GIB, START, Box::new(|| true))
        .unwrap_err();
    assert_eq!(big.required_bytes, 5 * GIB + 5 * GIB / 2);
    assert_eq!(big.available_bytes, free - GIB);
    assert!(big.reason.contains("too large for this computer"), "{big}");
    assert!(big.reason.contains("low"), "{big}");

    // Everything ended, and the reading fell further meanwhile.
    ledger.release("small");
    assert_eq!(ledger.reserved_bytes(), 0);
    machine.free.store(200 << 20, Ordering::SeqCst);
    let short = ledger
        .reserve("small", GIB, GIB, START, Box::new(|| true))
        .unwrap_err();
    assert_eq!(short.required_bytes, GIB + MIN_HEADROOM_BYTES);
    assert_eq!(short.available_bytes, 200 << 20);
    assert!(short.reason.contains("Not enough free memory"), "{short}");
    assert!(short.required_bytes > short.available_bytes);

    // The system's own word wins, whatever is free.
    machine.free.store(free, Ordering::SeqCst);
    machine.critical.store(true, Ordering::SeqCst);
    let pressed = ledger
        .reserve("small", GIB / 4, GIB / 4, START, Box::new(|| true))
        .unwrap_err();
    assert_eq!(pressed.available_bytes, free);
    assert!(pressed.reason.contains("short of memory"), "{pressed}");
    assert_eq!(ledger.reserved_bytes(), 0, "a refusal reserves nothing");
}

/// Two starts that reserve through the ledger at once, as gated lazy
/// services do: either fits, both do not, so exactly one is admitted and
/// its memory stays held while it starts.
#[test]
fn two_reserving_starts_through_the_ledger_do_not_both_pass() {
    let hardware = FixedHardware(Hardware {
        total_memory_bytes: 64 * GIB,
        available_memory_bytes: 8 * GIB,
        pressure: Pressure::Normal,
    });
    let gate = ProfileRamGate::new(Profile::High, Arc::new(hardware));
    let ledger = Arc::new(RamLedger::with_clock(
        Arc::new(gate),
        Arc::new(ManualClock::at(1_000)),
    ));
    // 4 GiB plus 2 GiB headroom each: either fits in 8 GiB, both do not.
    let both: Vec<_> = (0..2)
        .map(|i| {
            let ledger = Arc::clone(&ledger);
            std::thread::spawn(move || {
                ledger
                    .reserve(
                        &format!("service:{i}"),
                        4 * GIB,
                        4 * GIB,
                        START,
                        Box::new(|| true),
                    )
                    .is_ok()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|t| test_support::bound::join_within("a ledger thread to finish", t))
        .collect();
    assert_eq!(
        both.iter().filter(|ok| **ok).count(),
        1,
        "exactly one start is admitted: {both:?}"
    );
    assert_eq!(ledger.reserved_bytes(), 4 * GIB, "and its memory is held");
}
