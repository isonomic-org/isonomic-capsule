// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where a command runs, and its line in the run log: here, in this
//! engine's sandbox, or on another device, by that device's engine.

use std::sync::Arc;

use harness_core::{Number, SessionId, Value};
use harness_tools::ToolDone;
use sandbox_link::{CommandRun, DeviceId, Outcome, Placement, RunEntry};

use super::AgentCommands;
use crate::remote_runs::{RunRequest, REMOTE_UNREACHABLE};

impl AgentCommands {
    /// Run `program` with `args` for the tool call `call`, where the
    /// session's commands run, describe how it went as the tool's result
    /// and record it in the run log.
    pub async fn run(
        &self,
        session: &SessionId,
        call: &str,
        program: &str,
        args: &[String],
    ) -> ToolDone {
        let placement = match (&self.for_device, &self.place) {
            (None, Some(place)) => place(session),
            _ => Placement::Here,
        };
        let done = match &placement {
            Placement::Here => self.run_here(session, program, args).await,
            Placement::Device(device) => {
                let request = RunRequest {
                    session: session.clone(),
                    call: call.to_string(),
                    program: program.to_string(),
                    args: args.to_vec(),
                };
                self.run_there(device, request).await
            }
        };
        let run = CommandRun {
            at: 0,
            session: session.as_str().to_string(),
            call: call.to_string(),
            program: program.to_string(),
            args: args.len(),
            placement,
            for_device: self.for_device.clone(),
            outcome: outcome(&done),
        };
        self.note(run).await;
        done
    }

    /// Ask the engine of `device` to run it there.
    pub(crate) async fn run_there(&self, device: &DeviceId, request: RunRequest) -> ToolDone {
        let unreachable = |why: &str| {
            let msg = format!(
                "This session's commands run on the device {device}, which could not be \
                 reached: {why}"
            );
            ToolDone::error(REMOTE_UNREACHABLE, &msg)
        };
        let Some(peers) = &self.peers else {
            return unreachable("this engine has no link to it");
        };
        match peers.run(device, request).await {
            Ok(done) => done,
            Err(e) => unreachable(&e),
        }
    }

    /// Write `run` to the run log, stamped now, on a blocking thread.
    async fn note(&self, mut run: CommandRun) {
        let Some(log) = &self.log else { return };
        let log = Arc::clone(log);
        let written = tokio::task::spawn_blocking(move || {
            run.at = log.now();
            log.append(RunEntry::Command(run))
        })
        .await;
        let failed = match written {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        };
        capsule_core::log::line(&format!(
            "warn: a command was not written to the run log: {failed}"
        ));
    }
}

/// How a run ended, for the run log, from the tool's result: its error
/// code, and the exit in its report. Nothing it printed.
fn outcome(done: &ToolDone) -> Outcome {
    let report = done.content.iter().find_map(|block| match block {
        harness_core::Block::Json { value } => Some(value),
        _ => None,
    });
    let field = |name: &str| report.and_then(|r| r.get(name));
    Outcome {
        exit_code: field("exit_code").and_then(int),
        signal: field("signal").and_then(int),
        timed_out: matches!(field("timed_out"), Some(Value::Bool(true))),
        error: done.error.as_ref().map(|e| e.code.clone()),
    }
}

fn int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(Number::Unsigned(n)) => i64::try_from(*n).ok(),
        Value::Number(Number::Signed(n)) => Some(*n),
        _ => None,
    }
}
