// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Local agent sandboxes (design: `docs/sandbox.md`). An agent's command
//! runs under one [`Policy`]: the paths it may read, the paths it may
//! write, network on or off, its whole environment and its resource
//! limits. Each OS has a backend behind the [`Sandbox`] trait:
//!
//! - Linux: Landlock for files (and TCP, and from ABI 6 signals), seccomp
//!   for sockets, shared memory and queues, and the calls a command never
//!   needs, and user, PID, network and IPC namespaces where the kernel
//!   lets an unprivileged process have them. Signals are confined by the
//!   PID namespace or by Landlock ABI 6; with neither they are not, and
//!   [`Sandbox::confines_signals`] says so.
//! - Mac: a Seatbelt profile generated from the policy. It cannot keep a
//!   command in its process group, and [`Sandbox::holds_the_group`] says so.
//! - Windows: not yet ([`windows`]); every spawn is refused.
//!
//! A backend that cannot enforce the file and network rules refuses to
//! spawn. Nothing ever runs unsandboxed because a feature was missing.

mod child;
mod policy;

#[cfg(target_os = "linux")]
pub mod linux;
// The profile is plain text, so it is built and tested on every OS; only
// the spawn needs a Mac.
pub mod macos;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
pub mod windows;

pub use capsule_core::ChildEnv;
pub use child::{Output, Sandboxed};
pub use policy::{system_reads, system_writes, Command, Limits, Network, Policy, Resolved};

/// Why a command did not start.
#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    /// The policy or command is not one any backend accepts.
    #[error("sandbox policy: {0}")]
    Policy(String),
    /// This machine cannot enforce the policy, so nothing runs.
    #[error("sandbox unavailable: {0}")]
    Unavailable(String),
    #[error("sandbox spawn: {0}")]
    Spawn(#[from] std::io::Error),
}

/// Runs commands under a policy.
pub trait Sandbox: Send + Sync {
    /// The backend's name, for logs.
    fn name(&self) -> &'static str;

    /// Start `command` under `policy`, with stdin closed and stdout and
    /// stderr piped. The command and everything it starts form one group
    /// that [`Sandboxed::kill`] ends.
    fn spawn(&self, command: &Command, policy: &Policy) -> Result<Sandboxed, SandboxError>;

    /// Whether a command is kept from signalling processes outside its
    /// sandbox, the engine among them. Not part of the policy, so a backend
    /// that cannot confine signals still spawns; callers that need the
    /// guarantee check this first. No, unless the backend says otherwise.
    fn confines_signals(&self) -> bool {
        false
    }

    /// Whether a command is kept in the process group that
    /// [`Sandboxed::kill`] ends, so nothing it starts outlives the kill.
    /// Like [`Sandbox::confines_signals`], for callers to check first. No,
    /// unless the backend says otherwise.
    fn holds_the_group(&self) -> bool {
        false
    }

    /// What this backend holds and lacks on this machine, for the engine's
    /// log. Its name, unless the backend says more.
    fn summary(&self) -> String {
        self.name().to_string()
    }
}

/// This OS's backend, or why there is none. Whether it confines signals
/// and holds the command's group depends on the OS and kernel: see
/// [`Sandbox::confines_signals`] and [`Sandbox::holds_the_group`].
pub fn platform() -> Result<Box<dyn Sandbox>, SandboxError> {
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(linux::LinuxSandbox::probe()?))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(macos::MacSandbox::new()))
    }
    // Windows has only the stub that refuses every spawn, so it has no
    // backend to offer: sessions there get no way to run anything.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Err(SandboxError::Unavailable("no sandbox for this OS".into()))
    }
}
