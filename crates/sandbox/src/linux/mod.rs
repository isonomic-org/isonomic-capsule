// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Linux backend. In the child, in order: resource limits, namespaces
//! (when usable), no new privileges and Landlock, then the seccomp filter,
//! which also refuses the calls that would undo the steps before it.

pub mod landlock;
pub mod namespaces;
pub mod seccomp;

use crate::policy::{Command, Policy};
use crate::unix::Rlimits;
use crate::{Sandbox, SandboxError, Sandboxed};

/// What this kernel offers, found once when the engine starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinuxSandbox {
    abi: u32,
    namespaces: bool,
}

impl LinuxSandbox {
    /// Probe the kernel. Without Landlock there is no file policy, so there
    /// is no sandbox.
    pub fn probe() -> Result<Self, SandboxError> {
        let abi = landlock::abi();
        if abi == 0 {
            return Err(SandboxError::Unavailable(
                "Landlock is not enabled in this kernel".into(),
            ));
        }
        Ok(Self {
            abi,
            namespaces: namespaces::usable(),
        })
    }

    /// The Landlock ABI in use.
    pub fn abi(&self) -> u32 {
        self.abi
    }

    /// Whether commands get their own user, network and IPC namespaces.
    pub fn namespaces(&self) -> bool {
        self.namespaces
    }

    /// The same backend without namespaces, as on a kernel that forbids
    /// them. For tests of that path.
    pub fn without_namespaces(self) -> Self {
        Self {
            namespaces: false,
            ..self
        }
    }
}

impl Sandbox for LinuxSandbox {
    fn name(&self) -> &'static str {
        "linux-landlock-seccomp"
    }

    fn spawn(&self, command: &Command, policy: &Policy) -> Result<Sandboxed, SandboxError> {
        let resolved = policy.resolve(command)?;
        let ruleset = landlock::Ruleset::build(&resolved, policy.network, self.abi)?;
        let filter = seccomp::program(policy.network);
        let limits = Rlimits::new(&policy.limits);
        let plan = self
            .namespaces
            .then(|| namespaces::Plan::new(policy.network));
        let ruleset_fd = ruleset.raw();
        let confine = move || {
            limits.apply()?;
            if let Some(plan) = &plan {
                plan.enter()?;
            }
            landlock::restrict(ruleset_fd)?;
            seccomp::install(&filter)
        };
        let child =
            crate::unix::spawn(&resolved.program, &command.args, &resolved, policy, confine)?;
        // The child has its own copy; the engine's closes here.
        drop(ruleset);
        Ok(child)
    }
}
