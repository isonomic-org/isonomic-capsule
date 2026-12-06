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
    let bad_args = Value::object([("program", Value::from("tool")), ("args", Value::from("x"))]);
    assert_eq!(code(&call(&tool, bad_args, "s1").await), "tool.input");
    let absolute = std::env::current_exe().unwrap();
    let input = Value::object([("program", Value::from(absolute.to_string_lossy().as_ref()))]);
    let refused = call(&tool, input, "s1").await;
    assert_eq!(code(&refused), "sandbox.spawn");
}

/// A backend that would spawn, with what it says it confines.
struct Claims {
    signals: bool,
    group: bool,
}

impl Sandbox for Claims {
    fn name(&self) -> &'static str {
        "claims"
    }

    fn spawn(&self, _: &Command, _: &Policy) -> Result<Sandboxed, SandboxError> {
        Err(SandboxError::Unavailable("never spawned here".into()))
    }

    fn confines_signals(&self) -> bool {
        self.signals
    }

    fn holds_the_group(&self) -> bool {
        self.group
    }
}

#[test]
fn only_a_sandbox_that_holds_a_command_gets_commands() {
    let dir = tempfile::tempdir().unwrap();
    let offer = |signals, group| {
        let backend = Arc::new(Claims { signals, group });
        AgentCommands::contained(backend, dir.path().into()).map_err(|e| e.to_string())
    };
    assert!(offer(true, true).is_ok());
    let loose = offer(false, true).unwrap_err();
    assert!(loose.contains("signalling the engine"), "{loose}");
    let leaves = offer(true, false).unwrap_err();
    assert!(leaves.contains("process group"), "{leaves}");
    // A backend that says nothing confines nothing.
    let silent = AgentCommands::contained(Arc::new(Refusing), dir.path().into());
    assert!(matches!(silent, Err(SandboxError::Unavailable(_))));
}

/// The deadline is the injected timer's: a command that would never end
/// is stopped the moment the timer completes, with no real wait.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_injected_timer_ends_a_command() {
    let backend = sandbox::linux::LinuxSandbox::probe()
        .expect("this test needs a kernel with Landlock; without it the engine runs no command");
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let commands = AgentCommands::new(Arc::new(backend), dir.path().into())
        .with_read(exe.parent().unwrap().to_path_buf())
        .with_timer(Arc::new(move |deadline| {
            seen.lock().unwrap().push(deadline);
            Box::pin(std::future::ready(()))
        }));
    let workspace = commands.workspace(&SessionId::new("ses_late")).unwrap();
    std::fs::write(workspace.join(STAND_IN), b"hold").unwrap();
    let tool = RunCommand::new(commands);
    let args = ["--exact", "command::tests::stand_in", "--nocapture"];
    let input = Value::object([
        ("program", Value::from(exe.to_string_lossy().as_ref())),
        (
            "args",
            Value::Array(args.iter().map(|a| Value::from(*a)).collect()),
        ),
    ]);
    let done = call(&tool, input, "ses_late").await;
    let Some(Block::Json { value }) = done.content.first() else {
        panic!("expected a report: {done:?}");
    };
    assert_eq!(
        value.get("timed_out"),
        Some(&Value::from(true)),
        "{value:?}"
    );
    assert_eq!(*asked.lock().unwrap(), [super::COMMAND_DEADLINE]);
}

#[test]
fn a_command_s_memory_and_process_count_are_limited() {
    let dir = tempfile::tempdir().unwrap();
    let commands = AgentCommands::new(Arc::new(Refusing), dir.path().into());
    let limits = commands.policy(dir.path()).limits;
    assert_eq!(limits.memory_bytes, Some(super::COMMAND_MEMORY));
    assert_eq!(limits.processes, Some(super::COMMAND_PROCESSES));
    assert_eq!(limits.cpu_seconds, Some(120));
}

/// What the stand-in command does, kept in its working directory.
const STAND_IN: &str = "stand-in";

/// Not a test: the command of the tests around it. This test binary,
/// started again in a workspace that holds [`STAND_IN`], writes a file
/// there, reads it back and prints it with its `HOME`; told to hold, it
/// waits to be killed instead. Anywhere else it does nothing.
#[test]
fn stand_in() {
    let Ok(told) = std::fs::read(STAND_IN) else {
        return;
    };
    if told == b"hold" {
        loop {
            std::thread::park();
        }
    }
    std::fs::write("made", b"hi\n").unwrap();
    let made = std::fs::read_to_string("made").unwrap();
    let home = std::env::var("HOME").unwrap();
    println!("STAND-IN {} {home}", made.trim());
}

/// The tool through the real Linux sandbox: the command writes in its
/// workspace and reads back what it wrote. The command is this test
/// binary, so no installed program is needed, and its deadline never
/// comes, so no timer runs. A kernel without Landlock fails the test: it
/// never passes by doing nothing.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_command_runs_in_the_session_workspace() {
    let backend = sandbox::linux::LinuxSandbox::probe()
        .expect("this test needs a kernel with Landlock; without it the engine runs no command");
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let commands = AgentCommands::new(Arc::new(backend), dir.path().into())
        .with_read(exe.parent().unwrap().to_path_buf())
        .with_timer(Arc::new(|_| Box::pin(std::future::pending())));
    let workspace = commands.workspace(&SessionId::new("ses_run")).unwrap();
    std::fs::write(workspace.join(STAND_IN), b"").unwrap();
    let tool = RunCommand::new(commands);
    let args = ["--exact", "command::tests::stand_in", "--nocapture"];
    let input = Value::object([
        ("program", Value::from(exe.to_string_lossy().as_ref())),
        (
            "args",
            Value::Array(args.iter().map(|a| Value::from(*a)).collect()),
        ),
    ]);
    let done = call(&tool, input, "ses_run").await;
    let Some(Block::Json { value }) = done.content.first() else {
        panic!("expected a report: {done:?}");
    };
    let stdout = value.get("stdout").and_then(Value::as_str).unwrap();
    let expected = format!("STAND-IN hi {}", workspace.display());
    assert!(stdout.lines().any(|l| l.ends_with(&expected)), "{value:?}");
    assert_eq!(value.get("exit_code"), Some(&Value::from(0i64)));
    assert_eq!(std::fs::read(workspace.join("made")).unwrap(), b"hi\n");
}
