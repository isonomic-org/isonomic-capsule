// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the engine asks of a sandbox that runs one command, and what it
//! gets back. A backend enforces the [`Policy`]; the engine only checks
//! what the backend says it guarantees before it offers commands at all.

use std::future::Future;
use std::io;
use std::pin::Pin;

use crate::{Command, Policy};

/// A future a trait object can return.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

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
    Spawn(#[from] io::Error),
}

impl From<sandbox_process::SandboxError> for SandboxError {
    fn from(e: sandbox_process::SandboxError) -> Self {
        match e {
            sandbox_process::SandboxError::Policy(m) => SandboxError::Policy(m),
            sandbox_process::SandboxError::Unavailable(m) => SandboxError::Unavailable(m),
            sandbox_process::SandboxError::Spawn(e) => SandboxError::Spawn(e),
        }
    }
}

/// Runs commands under a policy.
pub trait Sandbox: Send + Sync {
    /// The backend's name, for logs.
    fn name(&self) -> &'static str;

    /// Start `command` under `policy`, with stdin closed and stdout and
    /// stderr piped. The command and everything it starts form one group
    /// that ends when the [`Running`] handle is dropped or its deadline
    /// passes.
    fn spawn(&self, command: &Command, policy: &Policy) -> Result<Box<dyn Running>, SandboxError>;

    /// Whether a command is kept from signalling processes outside its
    /// sandbox, the engine among them. Not part of the policy, so a backend
    /// that cannot confine signals still spawns; callers that need the
    /// guarantee check this first. No, unless the backend says otherwise.
    fn confines_signals(&self) -> bool {
        false
    }

    /// Whether a command is kept in the group its end kills, so nothing it
    /// starts outlives it. Like [`Sandbox::confines_signals`], for callers
    /// to check first. No, unless the backend says otherwise.
    fn holds_the_group(&self) -> bool {
        false
    }

    /// What this backend holds and lacks on this machine, for the engine's
    /// log. Its name, unless the backend says more.
    fn summary(&self) -> String {
        self.name().to_string()
    }
}

/// A command that runs. Dropping it ends the command and its whole group.
pub trait Running: Send {
    /// Read stdout and stderr, keeping at most `cap` bytes of each, until
    /// the command ends or `deadline` completes. Either way the command's
    /// whole group is ended: when the command ends, so nothing it left
    /// running holds the pipes open; at the deadline, with the command.
    fn output_until<'a>(
        self: Box<Self>,
        cap: usize,
        deadline: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, io::Result<Output>>;
}

/// How a command ended, when it ended by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// It exited with this code.
    Code(i32),
    /// A signal ended it.
    Signal(i32),
}

/// What a command printed and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// `None` when it was ended at the deadline.
    pub status: Option<Exit>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// More was printed than the cap; the rest was read and dropped.
    pub truncated: bool,
    /// The deadline passed and the group was ended.
    pub timed_out: bool,
}

impl Exit {
    /// The exit of a finished process.
    pub fn of(status: std::process::ExitStatus) -> Option<Exit> {
        if let Some(code) = status.code() {
            return Some(Exit::Code(code));
        }
        #[cfg(unix)]
        if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
            return Some(Exit::Signal(signal));
        }
        None
    }
}
