// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's memory gate and its one reservation ledger, and the two
//! things built on them: the service stack and the model gateway.
//!
//! Both are made here so that they cannot be made apart: memory promised
//! to a model that is still starting counts against every other gated
//! start, services included, only while both ask the same ledger.

use std::path::PathBuf;
use std::sync::Arc;

use capsule_core::{HardwareSource, Profile, ProfileRamGate, RamLedger};
use registry::ServiceRegistry;
use supervisor::Stack;

pub struct Memory {
    gate: Arc<ProfileRamGate>,
    ledger: Arc<RamLedger>,
}

impl Memory {
    /// The gate sees the chosen profile, override included, and reads
    /// free memory at each gated start.
    pub fn new(profile: Profile, hardware: Arc<dyn HardwareSource>) -> Self {
        let gate = Arc::new(ProfileRamGate::new(profile, hardware));
        let ledger = Arc::new(RamLedger::new(gate.clone()));
        Self { gate, ledger }
    }

    /// An empty service stack whose gated starts go through the ledger.
    pub fn stack(&self, registry: Option<Arc<ServiceRegistry>>) -> Stack {
        Stack::new(registry).with_gate(self.ledger.clone())
    }

    /// The model gateway, reserving through the same ledger.
    pub fn gateway(
        &self,
        manifest: isonomic_model_library::Manifest,
        models_dir: PathBuf,
        server: Option<PathBuf>,
        slow: bool,
    ) -> gateway::Gateway {
        gateway::Gateway::new(manifest, models_dir, server, self.gate.clone(), slow)
            .with_ledger(Arc::clone(&self.ledger))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use capsule_core::{FixedHardware, Hardware, Pressure};
    use supervisor::{LazyError, ServiceConfig};

    use super::*;

    const GIB: u64 = 1 << 30;

    #[tokio::test]
    async fn a_model_still_starting_counts_against_a_gated_service() {
        let hardware = FixedHardware(Hardware {
            total_memory_bytes: 64 * GIB,
            available_memory_bytes: 8 * GIB,
            pressure: Pressure::Normal,
        });
        let memory = Memory::new(Profile::High, Arc::new(hardware));
        let dir = tempfile::tempdir().unwrap();
        let mut stack = memory.stack(None);
        // Never launched: the test ends before anything is admitted.
        let heavy = ServiceConfig::new("heavy", dir.path().join("heavy"));
        stack.add_gated("heavy", heavy, 4 * GIB);
        let manifest = isonomic_model_library::Manifest::builtin();
        let gateway = memory.gateway(manifest, dir.path().join("models"), None, false);

        // The gateway admits a model and reserves its running estimate,
        // as it does at the moment a worker is launched.
        let reserved = gateway.ledger().reserve(
            "chat",
            4 * GIB,
            5 * GIB,
            Duration::from_secs(120),
            Box::new(|| true),
        );
        reserved.unwrap();

        // The service fits what is free (6 of 8 GiB with headroom), and
        // is refused for what the model was promised.
        match stack.ensure_started("heavy").await {
            Err(LazyError::Refused { name, denial }) => {
                assert_eq!(name, "heavy");
                assert_eq!(denial.available_bytes, 3 * GIB);
                assert!(
                    denial.reason.contains("still starting"),
                    "{}",
                    denial.reason
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert_eq!(stack.get("heavy").unwrap().pid().await, None);

        // The gateway's own next model meets the same promise.
        let second = gateway.ledger().check("embed", 4 * GIB, 5 * GIB);
        assert_eq!(second.unwrap_err().available_bytes, 3 * GIB);
    }
}
