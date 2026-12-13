// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Long-lived sandboxes: a worker's whole sandbox, not one command. The
//! sandbox library boots, drives and destroys them; the engine says which
//! to start, for whom, and watches them through [`SandboxHost`] (see
//! [`crate::SandboxSupervisor`]).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::contract::{BoxFuture, SandboxError};
use crate::policy::Limits;
use crate::ChildEnv;

/// A sandbox the host started, by the id the host gave it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SandboxId(pub String);

impl std::fmt::Display for SandboxId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What to start. The engine decides all of it; the host only checks it
/// against what it can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxSpec {
    /// Who it is for: a session or a task. One sandbox per owner.
    pub owner: String,
    /// The image to boot, by its digest.
    pub image: String,
    /// The whole environment inside. Nothing of the engine's own.
    pub env: ChildEnv,
    pub limits: Limits,
    /// The owner's workspace, the one folder the sandbox may write, when
    /// it has one.
    pub workspace: Option<PathBuf>,
}

/// Why a sandbox ended without being asked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub reason: String,
}

/// Starts, watches and stops long-lived sandboxes.
pub trait SandboxHost: Send + Sync {
    /// The host's name, for logs.
    fn name(&self) -> &'static str;

    /// Start a sandbox from `spec`, once it is up.
    fn start<'a>(&'a self, spec: &'a SandboxSpec)
        -> BoxFuture<'a, Result<SandboxId, SandboxError>>;

    /// Completes when the sandbox ends, for whatever reason.
    fn wait<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Ended>;

    /// Stop the sandbox and remove it.
    fn stop<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Result<(), SandboxError>>;
}
