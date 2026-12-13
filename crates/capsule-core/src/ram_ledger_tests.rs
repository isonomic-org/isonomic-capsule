// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::clock::ManualClock;
use std::sync::atomic::AtomicU64;

use crate::hardware::{FixedHardware, Hardware, HardwareSource, Profile};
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

/// A machine whose reading a test moves, as a load takes its memory.
struct Moving(AtomicU64);

impl HardwareSource for Moving {
    fn probe(&self) -> Hardware {
        Hardware {
            total_memory_bytes: 64 * GIB,
            available_memory_bytes: self.0.load(Ordering::SeqCst),
            pressure: Pressure::Normal,
        }
    }
}

/// A ledger over a machine whose free memory the test sets.
fn moving(free: u64) -> (RamLedger, Arc<Moving>) {
    let hardware = Arc::new(Moving(AtomicU64::new(free)));
    let gate = ProfileRamGate::new(Profile::High, hardware.clone());
    let clock = Arc::new(ManualClock::at(1_000));
    (RamLedger::with_clock(Arc::new(gate), clock), hardware)
}

impl Moving {
    fn set(&self, free: u64) {
        self.0.store(free, Ordering::SeqCst);
    }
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

#[test]
fn memory_a_starting_load_has_taken_is_not_counted_twice() {
    // Chat: a 4 GiB model, 5 GiB while it runs, on 8 GiB free.
    let (ledger, machine) = moving(8 * GIB);
    let (over, starting) = start();
    ledger
        .reserve("chat", 4 * GIB, 5 * GIB, START, starting)
        .unwrap();
    // Embeddings beside it: half a gibibyte, one with headroom.
    let embed = |ledger: &RamLedger| ledger.check("embed", GIB / 2, GIB);
    assert!(embed(&ledger).is_ok(), "3 GiB are left beside the promise");

    // Halfway through chat's load the reading has fallen by what it took.
    // The whole 5 GiB off the 4 GiB left would refuse a start that fits.
    machine.set(4 * GIB);
    assert_eq!(ledger.reserved_bytes(), GIB, "1 GiB of the 5 is to come");
    assert!(embed(&ledger).is_ok());
    // What is left for others is what it was before the load began.
    let denial = ledger.check("big", 4 * GIB, 5 * GIB).unwrap_err();
    assert_eq!(denial.available_bytes, 3 * GIB);

    // Loaded, and not yet ready: nothing more is to come.
    machine.set(3 * GIB);
    assert_eq!(ledger.reserved_bytes(), 0);
    assert!(embed(&ledger).is_ok());
    let denial = ledger.check("big", 4 * GIB, 5 * GIB).unwrap_err();
    assert_eq!(denial.available_bytes, 3 * GIB);
    over.store(true, Ordering::SeqCst);
    assert!(embed(&ledger).is_ok());
}

#[test]
fn a_second_start_mid_load_reserves_beside_the_first() {
    let (ledger, machine) = moving(16 * GIB);
    let (first_over, first) = start();
    ledger.reserve("a", 4 * GIB, 5 * GIB, START, first).unwrap();
    // Three of a's five are in; b is admitted and reserves three.
    machine.set(13 * GIB);
    ledger
        .reserve("b", 2 * GIB, 3 * GIB, START, forever())
        .unwrap();
    assert_eq!(ledger.reserved_bytes(), 5 * GIB, "two of a's, three of b's");
    // Both load a little more.
    machine.set(10 * GIB);
    assert_eq!(ledger.reserved_bytes(), 2 * GIB);
    // a is ready, having taken its five; b has one still to come.
    first_over.store(true, Ordering::SeqCst);
    machine.set(9 * GIB);
    assert_eq!(ledger.reserved_bytes(), GIB);
}

#[test]
fn memory_given_back_never_raises_what_is_held() {
    let (ledger, machine) = moving(8 * GIB);
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, forever())
        .unwrap();
    // The person closed something: more is free than when a was admitted.
    machine.set(12 * GIB);
    assert_eq!(ledger.reserved_bytes(), 5 * GIB);
    // A reading below the floor holds nothing back, and does not wrap.
    machine.set(GIB);
    assert_eq!(ledger.reserved_bytes(), 0);
}

#[test]
fn a_state_watch_says_starting_until_its_state_moves_on() {
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Phase {
        Stopped,
        Starting,
        Ready,
    }
    // Asked while still stopped: a first start is admitted before it moves.
    let (tx, rx) = watch::channel(Phase::Stopped);
    let mut probe = while_starting(rx, Phase::Starting);
    assert!(probe(), "not moved yet");
    tx.send_replace(Phase::Starting);
    assert!(probe(), "starting");
    assert!(probe(), "still starting");
    tx.send_replace(Phase::Ready);
    assert!(!probe(), "ready ends it");

    // Already starting when asked: the start being joined still counts.
    let (tx, rx) = watch::channel(Phase::Starting);
    let mut probe = while_starting(rx, Phase::Starting);
    assert!(probe());
    tx.send_replace(Phase::Stopped);
    assert!(!probe(), "a failed start ends it");

    // The state's owner is gone.
    let (tx, rx) = watch::channel(Phase::Stopped);
    let mut probe = while_starting(rx, Phase::Starting);
    drop(tx);
    assert!(!probe());
}

#[test]
fn a_limit_under_a_second_still_holds_until_it_has_passed() {
    let (ledger, clock) = ledger(8 * GIB);
    let half_a_second = Duration::from_millis(500);
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, half_a_second, forever())
        .unwrap();
    assert_eq!(ledger.reserved_bytes(), 5 * GIB);
    clock.advance(1);
    assert_eq!(ledger.reserved_bytes(), 0);
}

/// A clock whose wall time a test sets while its monotonic time stands.
struct Stepped(AtomicU64);

impl Clock for Stepped {
    fn now_unix(&self) -> i64 {
        self.0.load(Ordering::SeqCst) as i64
    }

    fn monotonic(&self) -> Duration {
        Duration::from_secs(1_000)
    }
}

#[test]
fn setting_the_wall_clock_forward_drops_no_reservation() {
    let hardware = FixedHardware(Hardware {
        total_memory_bytes: 64 * GIB,
        available_memory_bytes: 8 * GIB,
        pressure: Pressure::Normal,
    });
    let gate = ProfileRamGate::new(Profile::High, Arc::new(hardware));
    let clock = Arc::new(Stepped(AtomicU64::new(1_000)));
    let ledger = RamLedger::with_clock(Arc::new(gate), clock.clone());
    ledger
        .reserve("a", 4 * GIB, 5 * GIB, START, forever())
        .unwrap();
    clock.0.store(1_000 + 86_400, Ordering::SeqCst);
    assert_eq!(ledger.reserved_bytes(), 5 * GIB);
}

/// A probe may read the ledger itself: probes are not asked under its lock.
#[test]
fn a_probe_that_reads_the_ledger_does_not_hold_it_up() {
    let (ledger, _) = ledger(32 * GIB);
    let ledger = Arc::new(ledger);
    let reading = Arc::new(Mutex::new(std::sync::Weak::<RamLedger>::new()));
    let seen = Arc::new(AtomicU64::new(u64::MAX));
    let probe: Starting = Box::new({
        let (reading, seen) = (Arc::clone(&reading), Arc::clone(&seen));
        move || {
            let ledger = reading.lock().unwrap().upgrade();
            if let Some(ledger) = ledger {
                seen.store(ledger.reserved_bytes(), Ordering::SeqCst);
            }
            true
        }
    });
    *reading.lock().unwrap() = Arc::downgrade(&ledger);
    ledger.reserve("a", 4 * GIB, 5 * GIB, START, probe).unwrap();

    // On a thread of its own: a probe that waited on the lock would hold
    // it for ever, and the limit only ends a test that has already failed.
    let (done, answered) = std::sync::mpsc::channel();
    let asking = Arc::clone(&ledger);
    std::thread::spawn(move || {
        let _ = done.send(asking.reserved_bytes());
    });
    let read = answered.recv_timeout(Duration::from_secs(60));
    assert_eq!(read.expect("the ledger was held up"), 5 * GIB);
    assert_eq!(seen.load(Ordering::SeqCst), 5 * GIB);
}
