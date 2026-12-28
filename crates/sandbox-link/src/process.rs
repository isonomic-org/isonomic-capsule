// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sandbox library's process tier behind the engine's contract: this
//! OS's sandbox (`sandbox_process`) runs each command, and its handle is
//! the [`Running`] command. What it guarantees on this machine is its own
//! answer; the engine checks it before it offers commands at all.

use std::io;

use crate::contract::{BoxFuture, Exit, Output, Running, Sandbox, SandboxError};
use crate::{Command, Policy};

/// This OS's sandbox from the library, as the engine's [`Sandbox`].
pub(crate) struct ProcessTier(Box<dyn sandbox_process::Sandbox>);

impl ProcessTier {
    /// This OS's backend, or why there is none. On Linux it probes the
    /// kernel and forks once: call it on a blocking thread.
    pub(crate) fn platform() -> Result<Self, SandboxError> {
        Ok(Self(sandbox_process::platform()?))
    }
}

impl Sandbox for ProcessTier {
    fn name(&self) -> &'static str {
        self.0.name()
    }

    fn spawn(&self, command: &Command, policy: &Policy) -> Result<Box<dyn Running>, SandboxError> {
        Ok(Box::new(self.0.spawn(command, policy)?))
    }

    fn confines_signals(&self) -> bool {
        self.0.confines_signals()
    }

    fn holds_the_group(&self) -> bool {
        self.0.holds_the_group()
    }

    fn summary(&self) -> String {
        self.0.summary()
    }
}

impl Running for sandbox_process::Sandboxed {
    fn output_until<'a>(
        self: Box<Self>,
        cap: usize,
        deadline: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, io::Result<Output>> {
        Box::pin(async move {
            let out = (*self).output_until(cap, deadline).await?;
            Ok(Output {
                status: out.status.and_then(Exit::of),
                stdout: out.stdout,
                stderr: out.stderr,
                truncated: out.truncated,
                timed_out: out.timed_out,
            })
        })
    }
}
