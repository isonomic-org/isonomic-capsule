// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `run_command` tool, over [`AgentCommands`].

use harness_core::future::BoxFuture;
use harness_core::{Concurrency, Effect, ToolKind, ToolSpec, Value};
use harness_tools::{Tool, ToolCtx, ToolDone, ToolOutput};

use crate::command::{describe, AgentCommands, RUN_COMMAND};

/// The tool over [`AgentCommands`].
#[derive(Debug)]
pub struct RunCommand {
    commands: AgentCommands,
}

impl RunCommand {
    pub fn new(commands: AgentCommands) -> Self {
        Self { commands }
    }
}

fn typed(kind: &str) -> Value {
    Value::object([("type", Value::from(kind))])
}

impl Tool for RunCommand {
    fn spec(&self) -> ToolSpec {
        let args = Value::object([("type", Value::from("array")), ("items", typed("string"))]);
        let input_schema = Value::object([
            ("type", Value::from("object")),
            (
                "properties",
                Value::object([("program", typed("string")), ("args", args)]),
            ),
            ("required", Value::Array(vec![Value::from("program")])),
        ]);
        let (deadline, cap) = self.commands.bounds();
        let device = match self.commands.places_elsewhere() {
            false => "on this device",
            true => "on this device or on another of the person's devices",
        };
        let description = format!(
            "Run one program in a sandbox {device}, in a workspace kept for this \
             session. It may read system files and read and write only its workspace; \
             it has no network. The person is asked first. It is stopped after {} \
             seconds, or once its workspace holds more than {}. Use `sh` with `-c` \
             for a shell line.",
            deadline.as_secs(),
            describe(&cap),
        );
        ToolSpec {
            name: RUN_COMMAND.into(),
            description,
            input_schema,
            kind: ToolKind::Engine,
            effects: vec![Effect::ExecutesCode],
            concurrency: Concurrency::Serial,
            scope: None,
        }
    }

    fn call<'a>(&'a self, input: &'a Value, cx: &'a ToolCtx) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let Some(program) = input.get("program").and_then(Value::as_str) else {
                let msg = format!("{RUN_COMMAND} needs `program`.");
                return ToolOutput::Done(ToolDone::error("tool.input", &msg));
            };
            let args = match input.get("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    let strings: Option<Vec<String>> = items
                        .iter()
                        .map(|v| v.as_str().map(str::to_owned))
                        .collect();
                    match strings {
                        Some(s) => s,
                        None => {
                            let msg = "`args` must be a list of strings.";
                            return ToolOutput::Done(ToolDone::error("tool.input", msg));
                        }
                    }
                }
                Some(_) => {
                    let msg = "`args` must be a list of strings.";
                    return ToolOutput::Done(ToolDone::error("tool.input", msg));
                }
            };
            ToolOutput::Done(
                self.commands
                    .run(&cx.session, cx.call.as_str(), program, &args)
                    .await,
            )
        })
    }
}
