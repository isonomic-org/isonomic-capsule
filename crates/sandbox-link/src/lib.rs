// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's side of the agent sandbox (design: `docs/sandbox.md`).
//!
//! The engine decides when something runs and why: which session asks,
//! whether the person approved it, which workspace it gets and how much
//! that may hold, on which device it runs, and what the run log keeps.
//! The sandbox library decides how a command is isolated. This crate is
//! the line between the two:
//!
//! - [`Sandbox`] runs one command under a [`Policy`] and hands back a
//!   [`Running`] command. The policy is what the engine asks for: read
//!   paths, write paths, network on or off, the whole environment and the
//!   resource limits.
//! - [`SandboxHost`] starts, watches and stops long-lived sandboxes, and
//!   [`SandboxSupervisor`] keeps each one running: it restarts a sandbox
//!   that ends on its own, on a backoff, and gives up after too many
//!   restarts in a short time.
//! - [`RunLog`] keeps what ran, where and how it ended, and every change of
//!   a supervised sandbox; it writes each entry before it tells anyone.
//! - [`Placement`] says where a session's commands run: here, or on
//!   another of the person's devices, whose engine runs them in its own
//!   sandbox.
//!
//! The backends live in the sandbox library (`isonomic-cells`), linked as
//! a crate pinned to a commit. The policy and its resolution are the
//! library's own, re-exported here. [`platform`] gives this OS's backend,
//! or why there is none; nothing ever runs outside a sandbox because one is
//! missing.

mod contract;
mod host;
mod link;
mod mesh;
mod process;
mod run_log;
mod supervisor;

#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

pub use contract::{BoxFuture, Exit, Output, Running, Sandbox, SandboxError};
pub use host::{Ended, SandboxHost, SandboxId, SandboxSpec};
pub use link::{platform, Linked, LINKED};
pub use mesh::{DeviceId, Placement};
pub use run_log::{CommandRun, Outcome, RunEntry, RunLog, SandboxChange, RUN_LOG_ROTATE_AT};
pub use sandbox_process::{
    system_reads, system_writes, ChildEnv, Command, Limits, Network, Policy, Resolved,
};
pub use supervisor::{SandboxState, SandboxSupervisor, Sleep, SupervisorError, RESTART_WINDOW};
