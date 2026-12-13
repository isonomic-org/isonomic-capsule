// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Commands on another of the person's devices. This engine never drives
//! another device's sandbox: it asks that device's engine to run the
//! command ([`PeerCapsule`]), and that engine runs it in its own sandbox
//! ([`RemoteRuns`]). The person approves the run here, before it is sent;
//! the far engine checks only that this device may use it, and gives each
//! of this device's sessions a workspace of its own, under its own cap. A
//! run served for another device is never sent on to a third.
//!
//! The device network carries a [`RunRequest`] and its result between the
//! two engines; it tells the far engine which device asked, so no request
//! names its own origin.

use std::path::PathBuf;
use std::sync::Arc;

use harness_core::SessionId;
use harness_tools::ToolDone;
use sandbox_link::{BoxFuture, DeviceId, Placement};

use crate::AgentCommands;

/// The error of a run whose device could not be reached.
pub const REMOTE_UNREACHABLE: &str = "sandbox.remote_unreachable";
/// The error of a run the far device would not take.
pub const REMOTE_REFUSED: &str = "sandbox.remote_refused";

/// One command for another device's engine to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    /// The asking engine's session.
    pub session: SessionId,
    /// The tool call it answers.
    pub call: String,
    pub program: String,
    pub args: Vec<String>,
}

/// The engines of the person's other devices, as the device network
/// reaches them.
pub trait PeerCapsule: Send + Sync {
    /// Ask `device`'s engine to run `request`, and give back its result, or
    /// why the device could not be asked.
    fn run<'a>(
        &'a self,
        device: &'a DeviceId,
        request: RunRequest,
    ) -> BoxFuture<'a, Result<ToolDone, String>>;
}

/// Where a session's commands run.
pub type Place = Arc<dyn Fn(&SessionId) -> Placement + Send + Sync>;

/// Whether a device may run commands here: it holds the role for it on
/// this device.
pub type Admit = Arc<dyn Fn(&DeviceId) -> bool + Send + Sync>;

/// This engine's side of the runs other devices ask for.
#[derive(Clone)]
pub struct RemoteRuns {
    commands: AgentCommands,
    root: PathBuf,
    admit: Admit,
}

impl std::fmt::Debug for RemoteRuns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteRuns")
            .field("commands", &self.commands)
            .field("root", &self.root)
            .finish()
    }
}

impl RemoteRuns {
    /// Runs in this engine's sandbox, through `commands` (its sandbox,
    /// limits, cap and run log), for the devices `admit` allows, each with
    /// its sessions' workspaces under `root/<device>`
    /// (`CapsulePaths::agent_remote_workspaces_dir`).
    pub fn new(commands: AgentCommands, root: PathBuf, admit: Admit) -> Self {
        Self {
            commands,
            root,
            admit,
        }
    }

    /// Run what `origin`'s engine asked for, or say why not.
    pub async fn serve(&self, origin: &DeviceId, request: RunRequest) -> ToolDone {
        if !(self.admit)(origin) {
            let msg = format!("The device {origin} may not run commands on this device.");
            return ToolDone::error(REMOTE_REFUSED, &msg);
        }
        let RunRequest {
            session,
            call,
            program,
            args,
        } = request;
        self.for_origin(origin)
            .run(&session, &call, &program, &args)
            .await
    }

    /// Remove the workspaces of `origin`'s `sessions`, which it purged.
    pub async fn forget(&self, origin: &DeviceId, sessions: Vec<SessionId>) {
        self.for_origin(origin).remove_workspaces(sessions).await;
    }

    fn for_origin(&self, origin: &DeviceId) -> AgentCommands {
        let root = self.root.join(origin.as_str());
        self.commands.serving(origin, root)
    }
}

#[cfg(all(test, unix))]
#[path = "remote_runs_tests.rs"]
mod tests;
