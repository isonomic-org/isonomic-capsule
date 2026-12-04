// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use harness_core::{AppId, Block, CallId, Effect, SessionId, Value};
use harness_tools::{Tool, ToolCtx, ToolDone, ToolOutput};
use sandbox::{Command, Policy, Sandbox, SandboxError, Sandboxed};

use super::{locate, AgentCommands, RunCommand, RUN_COMMAND};

/// A backend that refuses everything, as on an OS without a sandbox.
struct Refusing;

impl Sandbox for Refusing {
    fn name(&self) -> &'static str {
        "refusing"
    }

    fn spawn(&self, _: &Command, _: &Policy) -> Result<Sandboxed, SandboxError> {
        Err(SandboxError::Unavailable("not here".into()))
    }
}

fn ctx(session: &str) -> ToolCtx {
    ToolCtx {
        session: SessionId::new(session),
        app: AppId::new("com.isonomic.test"),
        call: CallId::new("call_1"),
        now: 0,
        child: None,
    }
}

async fn call(tool: &RunCommand, input: Value, session: &str) -> ToolDone {
    match tool.call(&input, &ctx(session)).await {
        ToolOutput::Done(done) => done,
        ToolOutput::Ask(_) => panic!("run_command never asks a question itself"),
    }
}

fn code(done: &ToolDone) -> &str {
    done.error.as_ref().map_or("", |e| e.code.as_str())
}

#[test]
fn the_tool_declares_that_it_runs_code() {
    let dir = tempfile::tempdir().unwrap();
    let tool = RunCommand::new(AgentCommands::new(Arc::new(Refusing), dir.path().into()));
    let spec = tool.spec();
    assert_eq!(spec.name, RUN_COMMAND);
    assert_eq!(spec.effects, [Effect::ExecutesCode]);
    let required = spec.input_schema.get("required").unwrap();
    assert_eq!(required, &Value::Array(vec![Value::from("program")]));
}

#[test]
fn a_session_id_that_could_name_another_path_gets_no_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let commands = AgentCommands::new(Arc::new(Refusing), dir.path().into());
    for bad in ["", "..", "a/b", "ses_1/../../x"] {
        assert!(commands.workspace(&SessionId::new(bad)).is_err(), "{bad}");
    }
    let made = commands.workspace(&SessionId::new("ses_01-a")).unwrap();
    assert_eq!(made, dir.path().join("ses_01-a"));
    assert!(made.join("tmp").is_dir());
}

#[test]
fn programs_are_absolute_or_found_on_the_search_path() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("tool"), b"").unwrap();
    let path = format!("/nowhere:{}", dir.path().display());
    assert_eq!(locate("tool", &path), Some(dir.path().join("tool")));
    assert_eq!(locate("/abs/tool", &path), Some("/abs/tool".into()));
    assert_eq!(locate("./tool", &path), None);
    assert_eq!(locate("missing", &path), None);
    assert_eq!(locate("", &path), None);
}

#[tokio::test]
async fn bad_input_and_a_refusing_sandbox_are_readable_failures() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("bin")).unwrap();
    let tool = RunCommand::new(AgentCommands::new(Arc::new(Refusing), dir.path().into()));
    let none = call(&tool, Value::object([("args", Value::Null)]), "s1").await;
    assert_eq!(code(&none), "tool.input");
    let bad_args = Value::object([("program", Value::from("sh")), ("args", Value::from("x"))]);
    assert_eq!(code(&call(&tool, bad_args, "s1").await), "tool.input");
    let absolute = std::env::current_exe().unwrap();
    let input = Value::object([("program", Value::from(absolute.to_string_lossy().as_ref()))]);
    let refused = call(&tool, input, "s1").await;
    assert_eq!(code(&refused), "sandbox.spawn");
}

/// The tool through the real Linux sandbox: the command writes in its
/// workspace and reads back what it wrote.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_command_runs_in_the_session_workspace() {
    let backend = match sandbox::linux::LinuxSandbox::probe() {
        Ok(backend) => backend,
        Err(e) => return eprintln!("skipped: {e}"),
    };
    let dir = tempfile::tempdir().unwrap();
    let tool = RunCommand::new(AgentCommands::new(Arc::new(backend), dir.path().into()));
    let script = "echo hi > made && cat made && echo $HOME";
    let input = Value::object([
        ("program", Value::from("sh")),
        (
            "args",
            Value::Array(vec![Value::from("-c"), Value::from(script)]),
        ),
    ]);
    let done = call(&tool, input, "ses_run").await;
    let Some(Block::Json { value }) = done.content.first() else {
        panic!("expected a report: {done:?}");
    };
    let workspace = dir.path().join("ses_run");
    let expected = format!("hi\n{}\n", workspace.display());
    assert_eq!(
        value.get("stdout").and_then(Value::as_str),
        Some(expected.as_str())
    );
    assert_eq!(value.get("exit_code"), Some(&Value::from(0i64)));
    assert_eq!(std::fs::read(workspace.join("made")).unwrap(), b"hi\n");
}
