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
        Stack::new(registry).with_ledger(Arc::clone(&self.ledger))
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_service_still_starting_counts_against_a_model() {
        let hardware = FixedHardware(Hardware {
            total_memory_bytes: 64 * GIB,
            available_memory_bytes: 8 * GIB,
            pressure: Pressure::Normal,
        });
        let memory = Memory::new(Profile::High, Arc::new(hardware));
        let dir = tempfile::tempdir().unwrap();
        let mut stack = memory.stack(None);
        // Stays Starting: its readiness ping is taken and never answered,
        // so nothing fails or is logged while the test runs.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                open.push(sock);
            }
        });
        let script = dir.path().join("heavy.sh");
        test_support::write_executable(
            &script,
            b"#!/bin/sh\ntrap 'exit 0' TERM\nwhile :; do sleep 0.05; done\n",
        );
        let mut heavy = ServiceConfig::new("heavy", script);
        heavy.readiness = supervisor::Readiness::RedisPing;
        heavy.port = Some(port);
        heavy.start_timeout = Duration::from_secs(3600);
        heavy.probe_interval = Duration::from_millis(25);
        heavy.probe_timeout = Duration::from_secs(3600);
        heavy.stop_grace = Duration::from_secs(5);
        stack.add_gated("heavy", heavy, 4 * GIB);
        let stack = Arc::new(stack);
        let manifest = isonomic_model_library::Manifest::builtin();
        let gateway = memory.gateway(manifest, dir.path().join("models"), None, false);

        let mut state = stack.get("heavy").unwrap().subscribe();
        let start = tokio::spawn({
            let stack = Arc::clone(&stack);
            async move { stack.ensure_started("heavy").await }
        });
        state
            .wait_for(|s| *s == supervisor::ServiceState::Starting)
            .await
            .unwrap();

        // The service's reservation is in the gateway's ledger: a model
        // that fits what is free is refused for what the service holds.
        let model = gateway.ledger().reserve(
            "chat",
            4 * GIB,
            5 * GIB,
            Duration::from_secs(120),
            Box::new(|| true),
        );
        assert_eq!(model.unwrap_err().available_bytes, 4 * GIB);

        start.abort();
        stack.shutdown().await;
        held.abort();
    }
}
