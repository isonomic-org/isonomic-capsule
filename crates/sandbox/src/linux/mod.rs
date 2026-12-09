// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Linux backend. In the child, in order:
//!
//! 1. first in line when the kernel runs out of memory;
//! 2. namespaces, when usable: the child enters them and starts the
//!    process that becomes the command, the first of its PID namespace,
//!    then only waits for it (`namespaces::first_process`);
//! 3. a Landlock rule for the command's own `/proc/<pid>` (before the
//!    limits, which may cap open files);
//! 4. resource limits, inside the user namespace, so the process limit
//!    counts the command's own processes;
//! 5. no new privileges and Landlock;
//! 6. the seccomp filter, which also refuses the calls that would undo the
//!    steps before it.
//!
//! The canonical program is what runs and what the policy is checked
//! against; the command still sees the name it was given as its own
//! (`argv[0]`), so a program that acts by the name it is called by does.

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
    /// It forks a short-lived child to try the namespaces: call it on a
    /// blocking thread.
    pub fn probe() -> Result<Self, SandboxError> {
        Self::detected(landlock::abi(), namespaces::usable)
    }

    /// The backend for a kernel that speaks Landlock `abi` and, when
    /// `namespaces` says so, gives commands their own namespaces; asked
    /// only when there is Landlock. [`LinuxSandbox::probe`] asks this
    /// kernel; a test names any kernel it likes, and only a spawn reaches
    /// the real one.
    pub fn detected(abi: u32, namespaces: impl FnOnce() -> bool) -> Result<Self, SandboxError> {
        if abi == 0 {
            return Err(SandboxError::Unavailable(
                "Landlock is not enabled in this kernel".into(),
            ));
        }
        Ok(Self {
            abi,
            namespaces: namespaces(),
        })
    }

    /// What this kernel holds and what it lacks, for the engine's log: the
    /// line says plainly when a protection is missing and what stands in.
    pub fn summary(&self) -> String {
        let scope = landlock::scopes_signals(self.abi);
        let signals = match (self.namespaces, scope) {
            (true, true) => "signals held by the PID namespace and the Landlock scope",
            (true, false) => {
                "signals held by the PID namespace (no Landlock signal scope below ABI 6)"
            }
            (false, true) => "signals held by the Landlock scope (no namespaces)",
            (false, false) => {
                "signals NOT held: no namespaces and no Landlock signal scope below ABI 6"
            }
        };
        let sockets = match (self.namespaces, scope) {
            (_, true) => "abstract sockets held by the Landlock scope and the socket filter",
            (true, false) => "abstract sockets held by the network namespace and the socket filter",
            (false, false) => {
                "abstract sockets held only while the network is off, by the socket filter"
            }
        };
        format!("Landlock ABI {}; {signals}; {sockets}", self.abi)
    }

    /// The Landlock ABI in use.
    pub fn abi(&self) -> u32 {
        self.abi
    }

    /// Whether commands get their own user, PID, network and IPC
    /// namespaces.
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

    fn summary(&self) -> String {
        LinuxSandbox::summary(self)
    }

    /// Yes in a PID namespace, where the command can name only what it
    /// started, and from Landlock ABI 6, which has the signal scope. With
    /// neither, the command can signal any process of the same user.
    fn confines_signals(&self) -> bool {
        self.namespaces || landlock::scopes_signals(self.abi)
    }

    /// The seccomp filter refuses `setsid` and `setpgid`.
    fn holds_the_group(&self) -> bool {
        true
    }

    fn spawn(&self, command: &Command, policy: &Policy) -> Result<Sandboxed, SandboxError> {
        let resolved = policy.resolve(command)?;
        let ruleset = landlock::Ruleset::build(&resolved, policy.network, self.abi)?;
        let filter = seccomp::program(policy.network);
        let plan = self
            .namespaces
            .then(|| namespaces::Plan::new(policy.network));
        // In a PID namespace the process that waits outside it is counted
        // with the command.
        let limits = Rlimits::new(&policy.limits, u64::from(plan.is_some()));
        let ruleset_fd = ruleset.raw();
        let confine = move || {
            die_first();
            if let Some(plan) = &plan {
                plan.enter()?;
                // From here on this is the command's process.
                namespaces::first_process()?;
            }
            landlock::allow_own_proc(ruleset_fd)?;
            limits.apply()?;
            landlock::restrict(ruleset_fd)?;
            seccomp::install(&filter)
        };
        let child = crate::unix::spawn(
            &resolved.program,
            Some(command.program.as_os_str()),
            &command.args,
            &resolved,
            policy,
            confine,
        )?;
        // The child has its own copy; the engine's closes here.
        drop(ruleset);
        Ok(child)
    }
}

/// In the child, before Landlock closes `/proc` to writes: make the
/// command, and everything it starts, what the kernel kills first when
/// memory runs out, ahead of the engine and the person's own programs.
/// The command cannot undo it: it may not write there afterwards. Where
/// `/proc` is missing or read-only there is nothing to set.
fn die_first() {
    let _ = namespaces::write(c"/proc/self/oom_score_adj", b"1000");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_are_confined_by_a_pid_namespace_or_the_signal_scope() {
        let bare = LinuxSandbox {
            abi: 5,
            namespaces: false,
        };
        assert!(!bare.confines_signals());
        let scoped = LinuxSandbox { abi: 6, ..bare };
        assert!(scoped.confines_signals());
        let apart = LinuxSandbox {
            namespaces: true,
            ..bare
        };
        assert!(apart.confines_signals());
        assert!(!apart.without_namespaces().confines_signals());
        assert!(bare.holds_the_group() && scoped.holds_the_group());
    }

    /// Every kernel from the first Landlock ABI to one past the newest
    /// known, with and without namespaces, as the engine would find it:
    /// signals are held below ABI 6 only by the namespaces, and the summary
    /// says what holds them or that nothing does. No real kernel is asked.
    #[test]
    fn each_kernel_level_says_what_holds_a_command() {
        assert!(LinuxSandbox::detected(0, || panic!("not asked")).is_err());
        for abi in 1..=7 {
            for namespaces in [false, true] {
                let sandbox = LinuxSandbox::detected(abi, || namespaces).unwrap();
                let held = sandbox.confines_signals();
                assert_eq!(held, namespaces || abi >= 6, "abi {abi}, {namespaces}");
                let summary = sandbox.summary();
                assert!(summary.starts_with(&format!("Landlock ABI {abi};")));
                assert_eq!(summary.contains("signals NOT held"), !held, "{summary}");
                let scoped = summary.contains("Landlock scope");
                assert_eq!(scoped, abi >= 6, "{summary}");
            }
        }
    }
}
