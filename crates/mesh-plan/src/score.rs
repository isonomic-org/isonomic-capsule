// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Score: the planner's own estimate of serving one call on a host, in
//! seconds, lowest first. An instance already loaded with a free slot comes
//! before every host that is not, whatever the estimate.
//!
//! The estimate adds the round trip from the origin, the wait for a busy
//! instance, the weights' transfer when the host lacks them, the load, the
//! answer of [`REFERENCE_TOKENS`] at the host's measured rate, and a cost
//! per unloaded resident; then weighs it for power, heat and locality.
//! A host's estimate reads only that host, so adding a host never makes
//! the best estimate worse.

use std::cmp::Ordering;

use crate::{Host, Power, Request, Thermal, GIB};

/// The answer length the estimate is made for.
pub const REFERENCE_TOKENS: f64 = 256.0;
/// Tokens per second assumed where nothing was measured.
pub const DEFAULT_DECODE_PER_SEC: f64 = 10.0;
/// Load speed assumed where no load was measured, in bytes per second.
pub const DEFAULT_LOAD_BYTES_PER_SEC: f64 = 1.0 * GIB as f64;
/// Transfer speed assumed where no link was measured, in bytes per second.
pub const DEFAULT_FETCH_BYTES_PER_SEC: f64 = 20.0 * (1 << 20) as f64;
/// The wait charged for an instance whose slots are all taken.
pub const BUSY_WAIT_SECS: f64 = 10.0;
/// The cost charged for each resident a plan unloads.
pub const EVICTION_SECS: f64 = 5.0;
/// Weight for a host on battery (or with power unknown).
pub const BATTERY_WEIGHT: f64 = 1.5;
/// Weight for a host at `fair` heat.
pub const FAIR_WEIGHT: f64 = 1.25;
/// Weight for the origin itself, for small models and latency-critical
/// calls.
pub const LOCAL_WEIGHT: f64 = 0.5;
/// A model this size or smaller is small.
pub const SMALL_MODEL_BYTES: u64 = 4 * GIB;

/// A host's place in the order. Lower is better.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Key {
    /// 0: an instance loaded with a free slot. 1: anything else.
    pub tier: u8,
    /// The weighted estimate, in seconds.
    pub secs: f64,
}

impl Key {
    /// Total order: tier, then estimate.
    pub fn order(&self, other: &Key) -> Ordering {
        self.tier
            .cmp(&other.tier)
            .then_with(|| self.secs.total_cmp(&other.secs))
    }
}

/// A measured figure, or `fallback` when it is missing or not a positive
/// number.
fn positive(value: Option<f64>, fallback: f64) -> f64 {
    match value {
        Some(v) if v.is_finite() && v > 0.0 => v,
        _ => fallback,
    }
}

/// The key of serving `request` on `host`, unloading `unloads` residents
/// if it loads a new instance there.
pub fn score(host: &Host, request: &Request, unloads: usize) -> Key {
    let rate = host.rate(&request.model);
    let rtt = host
        .link
        .map(|l| positive(Some(l.rtt_ms), 0.0) / 1000.0)
        .unwrap_or(0.0);
    let answer =
        REFERENCE_TOKENS / positive(rate.map(|r| r.decode_per_sec), DEFAULT_DECODE_PER_SEC);
    let (tier, setup) = match host.resident(&request.model) {
        Some(resident) if resident.free_slot => (0, 0.0),
        Some(_) => (1, BUSY_WAIT_SECS),
        None => {
            let size = request.size_bytes as f64;
            let transfer = if host.has_weights(&request.model) {
                0.0
            } else {
                size / positive(
                    host.link.map(|l| l.bytes_per_sec),
                    DEFAULT_FETCH_BYTES_PER_SEC,
                )
            };
            let load = positive(rate.map(|r| r.load_secs), size / DEFAULT_LOAD_BYTES_PER_SEC);
            (1, transfer + load + EVICTION_SECS * unloads as f64)
        }
    };
    let mut secs = rtt + setup + answer;
    if host.power != Power::Mains {
        secs *= BATTERY_WEIGHT;
    }
    if host.thermal.effective() == Thermal::Fair {
        secs *= FAIR_WEIGHT;
    }
    if host.origin && (request.latency_critical || request.size_bytes <= SMALL_MODEL_BYTES) {
        secs *= LOCAL_WEIGHT;
    }
    Key { tier, secs }
}
