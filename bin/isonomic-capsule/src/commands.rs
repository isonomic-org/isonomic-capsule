// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Agents' commands, through the sandbox library the engine links.

use std::sync::Arc;

use capsule_core::{CapsulePaths, SystemClock};
use sandbox_link::{RunLog, SandboxError, SandboxSupervisor, Sleep};

use crate::log;

/// Sandboxed agent commands, when `ISONOMIC_AGENT_SANDBOX=on` and the
/// linked sandbox library has a backend for this OS that holds a command:
/// one that lets it signal the engine, or leave the group its end kills,
/// is refused. Without one, sessions are offered no way to run anything.
/// Every run goes in the run log; when the library also hosts long-lived
/// sandboxes, the engine supervises them and stops a session's with it.
/// Finding the backend may ask the kernel and fork, so it runs on a
/// blocking thread.
pub async fn agent_commands(on: bool, paths: &CapsulePaths) -> Option<agents::AgentCommands> {
    if !on {
        return None;
    }
    let (workspaces, run_log) = (paths.agent_workspaces_dir(), paths.agent_run_log());
    let found = tokio::task::spawn_blocking(move || {
        let sandbox_link::Linked {
            sandbox: backend,
            host,
        } = sandbox_link::platform()?;
        let summary = format!("{}: {}", backend.name(), backend.summary());
        let commands = agents::AgentCommands::contained(backend, workspaces)?;
        let clock = Arc::new(SystemClock);
        let log = Arc::new(RunLog::open(run_log, clock.clone()).map_err(SandboxError::Spawn)?);
        let mut commands = commands.with_log(Arc::clone(&log));
        if let Some(host) = host {
            let sleep: Sleep = Arc::new(|wait| Box::pin(tokio::time::sleep(wait)));
            let supervisor = SandboxSupervisor::new(host, log, clock, sleep);
            commands = commands.with_supervisor(supervisor);
        }
        Ok::<_, SandboxError>((summary, commands))
    })
    .await;
    match found {
        Ok(Ok((summary, commands))) => {
            log(format!("agent commands run in the sandbox {summary}"));
            Some(commands)
        }
        Ok(Err(e)) => {
            log(format!("agent commands are off: {e}"));
            None
        }
        Err(e) => {
            log(format!("agent commands are off: {e}"));
            None
        }
    }
}
