// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Mac backend: a Seatbelt profile generated from the policy, applied
//! by the system's sandbox launcher, which then runs the command. Limits
//! and the process group are set in the child before the launcher runs;
//! both carry across exec, so they bind the command too.
//!
//! The launcher is given the program by the name the command gave, so the
//! command sees that name as its own (`argv[0]`); the profile is built from
//! the canonical paths, and the kernel checks what the name leads to.
//!
//! Seatbelt has no rule for `setsid` or `setpgid`, so a command can leave
//! the group that `kill` ends: [`crate::Sandbox::holds_the_group`] is false here,
//! and the engine offers no commands on a Mac until that is closed.
//!
//! The launcher is used rather than calling the sandbox library in the
//! child: between fork and exec only plain system calls are safe, and the
//! library allocates.

pub mod profile;

pub use profile::{profile, Entry, Profile};

/// The system's sandbox launcher. Part of every Mac since 10.5.
pub const LAUNCHER: &str = "/usr/bin/sandbox-exec";

#[cfg(target_os = "macos")]
mod spawn {
    use std::path::Path;

    use super::{profile, Entry, LAUNCHER};
    use crate::policy::{Command, Policy};
    use crate::unix::Rlimits;
    use crate::{Sandbox, SandboxError, Sandboxed};

    /// The Seatbelt backend.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct MacSandbox;

    impl MacSandbox {
        pub fn new() -> Self {
            Self
        }
    }

    impl Sandbox for MacSandbox {
        fn name(&self) -> &'static str {
            "mac-seatbelt"
        }

        /// The profile lets a command signal its own sandbox only.
        fn confines_signals(&self) -> bool {
            true
        }

        fn spawn(&self, command: &Command, policy: &Policy) -> Result<Sandboxed, SandboxError> {
            let launcher = Path::new(LAUNCHER);
            if !launcher.exists() {
                return Err(SandboxError::Unavailable(format!("{LAUNCHER} is missing")));
            }
            let resolved = policy.resolve(command)?;
            let read: Vec<Entry> = resolved.read.iter().map(|p| Entry::of(p)).collect();
            let write: Vec<Entry> = resolved.write.iter().map(|p| Entry::of(p)).collect();
            let generated = profile(&read, &write, policy.network);
            let args = generated.launcher_args(&command.program, &command.args);
            let limits = Rlimits::new(&policy.limits, 0);
            let confine = move || limits.apply();
            Ok(crate::unix::spawn(
                launcher, None, &args, &resolved, policy, confine,
            )?)
        }
    }
}

#[cfg(target_os = "macos")]
pub use spawn::MacSandbox;
