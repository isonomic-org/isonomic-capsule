// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Hosts and requests for the planner's tests.

#![allow(dead_code)]

use mesh_plan::{Availability, Host, Link, Memory, Power, Rate, Request, Resident, Thermal, GIB};

pub const GB: u64 = 1_000_000_000;

/// The engine's present label rule: size, a fifth more, and half a GiB.
pub fn need(size: u64) -> u64 {
    size + size / 5 + GIB / 2
}

pub fn request(model: &str, size: u64) -> Request {
    Request {
        model: model.into(),
        format: "gguf".into(),
        size_bytes: size,
        need_bytes: need(size),
        latency_critical: false,
        session_host: None,
    }
}

/// A ready host on mains that gives the origin every role.
pub fn host(id: &str, memory: Memory, reserve: u64) -> Host {
    Host {
        id: id.into(),
        origin: false,
        availability: Availability::Ready,
        role: true,
        allowed: true,
        formats: vec!["gguf".into()],
        power: Power::Mains,
        serve_on_battery: false,
        thermal: Thermal::Nominal,
        memory,
        reserve_bytes: reserve,
        residents: Vec::new(),
        pins: Vec::new(),
        rates: Vec::new(),
        weights: Vec::new(),
        link: Some(Link {
            rtt_ms: 1.0,
            bytes_per_sec: 100.0 * 1e6,
        }),
    }
}

/// A laptop with 16 GB of unified memory, on battery: the origin.
pub fn laptop() -> Host {
    let total = 16 * GB;
    Host {
        origin: true,
        power: Power::Battery,
        link: None,
        ..host(
            "laptop",
            Memory::Unified {
                total_bytes: total,
                working_set_bytes: total * 3 / 4,
            },
            mesh_plan::default_reserve(total, false),
        )
    }
}

/// A desktop with 64 GB of unified memory, on mains.
pub fn desktop() -> Host {
    let total = 64 * GB;
    host(
        "desktop",
        Memory::Unified {
            total_bytes: total,
            working_set_bytes: total * 3 / 4,
        },
        16 * GIB,
    )
}

/// A dedicated Linux computer with one 24 GB accelerator.
pub fn gpu_box() -> Host {
    host(
        "gpu",
        Memory::Accelerator {
            free_bytes: 24 * GB,
        },
        0,
    )
}

pub fn resident(model: &str, bytes: u64) -> Resident {
    Resident {
        model: model.into(),
        bytes,
        pinned: false,
        busy: false,
        fresh: false,
        idle_secs: 600,
        free_slot: true,
    }
}

pub fn rate(decode: f64) -> Rate {
    Rate {
        decode_per_sec: decode,
        load_secs: 5.0,
    }
}
