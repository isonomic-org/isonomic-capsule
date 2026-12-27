// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Shared vocabulary of the Isonomic Capsule engine. No process, socket or
//! database code lives here: only the types every other crate agrees on.

pub mod clock;
pub mod config;
pub mod disk;
pub mod durable;
pub mod env;
pub mod error;
pub mod format;
pub mod hardware;
pub mod log;
pub mod memory;
pub mod paths;
pub mod private;
pub mod ram_gate;
pub mod ram_ledger;
pub mod state;

pub use clock::{Clock, ManualClock, SystemClock};
pub use config::EngineConfig;
pub use disk::{DiskSpace, FixedDisk, SystemDisk};
pub use env::ChildEnv;
pub use error::CoreError;
pub use format::{FormatError, Marker, CAPSULE_FORMAT, DATABASE_MAJOR};
pub use hardware::{whole_gb, FixedHardware, Hardware, HardwareSource, Profile, SystemHardware};
pub use memory::Pressure;
pub use paths::CapsulePaths;
pub use ram_gate::{
    Load, ProfileRamGate, RamDenial, RamGate, DEFAULT_HEADROOM_BYTES, MIN_HEADROOM_BYTES,
};
pub use ram_ledger::{while_starting, RamLedger, Starting};
pub use state::{ServiceState, Tier};
