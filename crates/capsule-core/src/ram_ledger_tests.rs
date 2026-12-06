// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::clock::ManualClock;
use crate::hardware::{FixedHardware, Hardware, Profile};
use crate::memory::Pressure;
use crate::ram_gate::ProfileRamGate;

const GIB: u64 = 1 << 30;
const START: Duration = Duration::from_secs(120);

/// A ledger over a machine with `free` bytes to give, and its clock.
fn ledger(free: u64) -> (RamLedger, Arc<ManualClock>) {
    let hardware = FixedHardware(Hardware {
        total_memory_bytes: 64 * GIB,
        available_memory_bytes: free,
        pressure: Pressure::Normal,
    });
    let gate = ProfileRamGate::new(Profile::High, Arc::new(hardware));
    let clock = Arc::new(ManualClock::at(1_000));
    let ledger = RamLedger::with_clock(Arc::new(gate), clock.clone());
    (ledger, clock)
}

/// A start a test ends: `starting` answers true until the flag is set.
fn start() -> (Arc<AtomicBool>, Starting) {
    let over = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&over);
    (over, Box::new(move || !seen.load(Ordering::SeqCst)))
}

fn forever() -> Starting {
    Box::new(|| true)
}

#[test]
fn two_cold_starts_at_once_do_not_both_pass() {
    // 8 GiB free. Each model needs 4 GiB plus 2 GiB headroom: either fits,
    // and without a ledger both would be admitted.
    let (ledger, _) = ledger(8 * GIB);
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, forever())
        .unwrap();
    assert_eq!(ledger.reserved_bytes(), 5 * GIB);

    let denial = ledger
        .reserve("b", 4 * GIB, 5 * GIB, START, forever())
        .unwrap_err();
    assert_eq!(denial.required_bytes, 6 * GIB);
    assert_eq!(denial.available_bytes, 3 * GIB, "free less the reservation");
    assert!(
        denial.reason.contains("still starting"),
        "{}",
        denial.reason
    );
    assert_eq!(
        ledger.reserved_bytes(),
        5 * GIB,
        "a refusal reserves nothing"
    );
}

#[test]
fn a_reservation_ends_when_its_start_is_over() {
    let (ledger, _) = ledger(8 * GIB);
    let (over, starting) = start();
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, starting)
        .unwrap();
    assert!(ledger.check("b", 4 * GIB, 5 * GIB).is_err());

    // Ready or failed: the system's own reading stands alone again.
    over.store(true, Ordering::SeqCst);
    assert_eq!(ledger.reserved_bytes(), 0);
    assert!(ledger.check("b", 4 * GIB, 5 * GIB).is_ok());
}

#[test]
fn a_load_is_held_to_its_running_estimate() {
    // A 1 GiB model: 1.5 GiB with headroom, but 1.7 GiB while it runs.
    let (ledger, _) = ledger(GIB + 600 * (1 << 20));
    let running = GIB + 700 * (1 << 20);
    let denial = ledger.check("a", GIB, running).unwrap_err();
    assert_eq!(denial.required_bytes, running);
    // With no estimate, the model and its headroom decide, as before.
    assert!(ledger.check("a", GIB, 0).is_ok());
}

#[test]
fn a_load_is_not_refused_for_its_own_reservation() {
    let (ledger, _) = ledger(8 * GIB);
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, forever())
        .unwrap();
    // A second request for the model that is starting, and its restart.
    assert!(ledger.check("a", 4 * GIB, 5 * GIB).is_ok());
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, forever())
        .unwrap();
    assert_eq!(ledger.reserved_bytes(), 5 * GIB, "replaced, not added");
}

#[test]
fn a_refused_restart_gives_up_what_it_held() {
    let (ledger, _) = ledger(8 * GIB);
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, forever())
        .unwrap();
    assert!(ledger
        .reserve("a", 40 * GIB, 48 * GIB, START, forever())
        .is_err());
    assert_eq!(ledger.reserved_bytes(), 0);
}

#[test]
fn a_reservation_never_outlives_its_start_limit() {
    let (ledger, clock) = ledger(8 * GIB);
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, forever())
        .unwrap();
    clock.advance(119);
    assert_eq!(ledger.reserved_bytes(), 5 * GIB);
    clock.advance(1);
    assert_eq!(ledger.reserved_bytes(), 0);
}

#[test]
fn release_drops_one_reservation_and_keeps_the_rest() {
    let (ledger, _) = ledger(32 * GIB);
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, forever())
        .unwrap();
    ledger
        .reserve("b", 2 * GIB, 3 * GIB, START, forever())
        .unwrap();
    ledger.release("a");
    assert_eq!(ledger.reserved_bytes(), 3 * GIB);
}

#[test]
fn as_a_gate_it_counts_the_reservations() {
    let (ledger, _) = ledger(8 * GIB);
    assert!(ledger.admit(4 * GIB).is_ok());
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, forever())
        .unwrap();
    let denial = ledger.admit(4 * GIB).unwrap_err();
    assert_eq!(denial.available_bytes, 3 * GIB);
    // A caller's own reservations add to the ledger's.
    let load = Load {
        model_bytes: GIB,
        running_bytes: 0,
        reserved_bytes: 2 * GIB,
    };
    assert_eq!(ledger.admit_load(load).unwrap_err().available_bytes, GIB);
}

#[test]
fn concurrent_reservations_never_overcommit() {
    // Room for exactly three of sixteen starts racing from as many threads.
    let (ledger, _) = ledger(20 * GIB);
    let ledger = Arc::new(ledger);
    let admitted: usize = std::thread::scope(|scope| {
        let starts: Vec<_> = (0..16)
            .map(|i| {
                let ledger = Arc::clone(&ledger);
                scope.spawn(move || {
                    ledger
                        .reserve(&format!("m{i}"), 4 * GIB, 5 * GIB, START, forever())
                        .is_ok()
                })
            })
            .collect();
        starts
            .into_iter()
            .map(|s| usize::from(s.join().unwrap()))
            .sum()
    });
    // 20 free: 6 needed with 0, 5 and 10 reserved; refused with 15.
    assert_eq!(admitted, 3);
    assert_eq!(ledger.reserved_bytes(), 15 * GIB);
}

#[test]
fn a_gate_that_knows_no_reservations_still_answers_for_the_model() {
    struct Small;
    impl RamGate for Small {
        fn admit(&self, model_bytes: u64) -> Result<(), RamDenial> {
            if model_bytes <= GIB {
                return Ok(());
            }
            Err(RamDenial {
                required_bytes: model_bytes,
                available_bytes: GIB,
                reason: "too large".into(),
            })
        }
    }
    let ledger = RamLedger::new(Arc::new(Small));
    assert!(ledger.reserve("a", GIB, 2 * GIB, START, forever()).is_ok());
    assert!(ledger
        .reserve("b", 2 * GIB, 3 * GIB, START, forever())
        .is_err());
}
