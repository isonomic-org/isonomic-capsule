// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use capsule_core::{FixedHardware, Profile, ProfileRamGate, RamLedger};
use isonomic_inference_core::RamGate;
use isonomic_llama::{LlamaConfig, LlamaSupervisor};

use super::WorkerGate;

const MIB: u64 = 1 << 20;

/// A gate for `model` over a ledger with 64 GiB free, watching a worker
/// that is never started.
fn gate(model: &str) -> (Arc<RamLedger>, WorkerGate, LlamaSupervisor) {
    let hardware = Arc::new(FixedHardware::with_total(64 << 30));
    let ledger = Arc::new(RamLedger::new(Arc::new(ProfileRamGate::new(
        Profile::High,
        hardware,
    ))));
    let gate = WorkerGate::new(Arc::clone(&ledger), model);
    let config = LlamaConfig::new("/nonexistent/server".into(), "/nonexistent/model".into());
    let supervisor = LlamaSupervisor::new(
        config,
        Arc::new(isonomic_inference_core::FixedGate::unlimited()),
    );
    gate.watch(&supervisor);
    (ledger, gate, supervisor)
}

#[test]
fn a_start_that_ends_before_its_worker_moves_gives_its_memory_back() {
    let (ledger, gate, _worker) = gate("chat");
    // Admitted, then dropped before the worker ever leaves "stopped": a
    // start nobody waits for any more, or one whose launch failed.
    let held = gate.reserve(16 * MIB).unwrap();
    assert!(ledger.reserved_bytes() > 0);
    drop(held);
    assert_eq!(ledger.reserved_bytes(), 0, "kept until the time limit");
}

#[test]
fn an_older_reservation_given_back_late_leaves_the_newer_one() {
    let (ledger, gate, _worker) = gate("chat");
    let first = gate.reserve(16 * MIB).unwrap();
    let second = gate.reserve(16 * MIB).unwrap();
    let standing = ledger.reserved_bytes();
    assert!(standing > 0);
    drop(first);
    assert_eq!(ledger.reserved_bytes(), standing);
    drop(second);
    assert_eq!(ledger.reserved_bytes(), 0);
}

#[test]
fn asking_whether_a_load_fits_reserves_nothing() {
    let (ledger, gate, _worker) = gate("chat");
    gate.admit(16 * MIB).unwrap();
    assert_eq!(ledger.reserved_bytes(), 0);
}
