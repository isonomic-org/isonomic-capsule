// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A workspace the engine cannot measure counts as full: a command that
//! closes its folders to hide what it writes is stopped all the same. The
//! command runs as a plain process through a stand-in sandbox, so what is
//! tested is the engine's measure, not the isolation.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use harness_core::{AppId, Block, CallId, SessionId, Value};
use harness_tools::{Tool, ToolCtx, ToolDone, ToolOutput};
use sandbox_link::{Command, Policy, Running, Sandbox, SandboxError};

use super::tests::STAND_IN;
use super::{AgentCommands, RunCommand, Timer, Usage, WORKSPACE_CHECK, WORKSPACE_FULL};

/// Measures after which the deadline comes: a command the engine fails to
/// stop ends as timed out, so a test fails rather than hangs.
const CHECKS_BEFORE_DEADLINE: usize = 10_000;

/// A backend that refuses everything; the measure comes first.
struct Refusing;

impl Sandbox for Refusing {
    fn name(&self) -> &'static str {
        "refusing"
    }

    fn spawn(&self, _: &Command, _: &Policy) -> Result<Box<dyn Running>, SandboxError> {
        Err(SandboxError::Unavailable("not here".into()))
    }
}

async fn call(commands: AgentCommands, session: &str, program: &Path) -> ToolDone {
    let ctx = ToolCtx {
        session: SessionId::new(session),
        app: AppId::new("com.isonomic.test"),
        call: CallId::new("call_1"),
        now: 0,
        child: None,
        result_cap: None,
        turn: None,
        asker: None,
    };
    let args = ["--exact", "command::tests::stand_in", "--nocapture"];
    let input = Value::object([
        ("program", Value::from(program.to_string_lossy().as_ref())),
        (
            "args",
            Value::Array(args.iter().map(|a| Value::from(*a)).collect()),
        ),
    ]);
    match RunCommand::new(commands).call(&input, &ctx).await {
        ToolOutput::Done(done) => done,
        ToolOutput::Ask(_) => panic!("run_command never asks a question itself"),
    }
}

fn message(done: &ToolDone) -> (&str, &str) {
    let error = done.error.as_ref().expect("an error");
    (error.code.as_str(), error.message.as_str())
}

/// A timer whose measures wait, yielding, until `ready` first holds, and
/// whose deadline comes after [`CHECKS_BEFORE_DEADLINE`] measures. No
/// real time passes.
fn gated(ready: impl Fn() -> bool + Send + Sync + 'static) -> Timer {
    let latched = Arc::new(AtomicBool::new(false));
    let checks = Arc::new(AtomicUsize::new(0));
    let done = Arc::new(tokio::sync::Notify::new());
    let ready = Arc::new(ready);
    Arc::new(move |wait| {
        if wait != WORKSPACE_CHECK {
            let done = Arc::clone(&done);
            return Box::pin(async move { done.notified().await });
        }
        if checks.fetch_add(1, Ordering::SeqCst) == CHECKS_BEFORE_DEADLINE {
            done.notify_one();
        }
        let (latched, ready) = (Arc::clone(&latched), Arc::clone(&ready));
        Box::pin(async move {
            while !latched.load(Ordering::SeqCst) {
                match ready() {
                    true => latched.store(true, Ordering::SeqCst),
                    false => tokio::task::yield_now().await,
                }
            }
        })
    })
}

fn commands(dir: &Path, timer: Timer) -> (AgentCommands, PathBuf) {
    let backend = sandbox_link::testkit::PlainProcess;
    let exe = std::env::current_exe().unwrap();
    let cap = Usage {
        bytes: 16 << 10,
        entries: 1000,
    };
    let commands = AgentCommands::new(Arc::new(backend), dir.into())
        .with_read(exe.parent().unwrap().to_path_buf())
        .with_cap(cap)
        .with_timer(timer);
    (commands, exe)
}

/// The command makes a folder, fills it past the cap and closes it to
/// itself and its owner; the workspace is measured only once it has.
#[tokio::test]
async fn a_command_that_fills_a_folder_it_closed_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ses_shut/ready");
    let (commands, exe) = commands(dir.path(), gated(move || ready.exists()));
    let workspace = commands.workspace(&SessionId::new("ses_shut")).unwrap();
    std::fs::write(workspace.join(STAND_IN), b"shut").unwrap();
    let done = call(commands, "ses_shut", &exe).await;
    let (code, text) = message(&done);
    assert_eq!(code, WORKSPACE_FULL, "{done:?}");
    assert!(text.contains("grew past its cap of 16 KiB"), "{text}");
}

/// The command fills its workspace and closes the workspace itself. It is
/// stopped, and the session's next command finds its workspace open.
#[tokio::test]
async fn a_command_that_closes_its_workspace_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ses_close");
    let closed = root.clone();
    let (commands, exe) = commands(
        dir.path(),
        gated(move || std::fs::read_dir(&closed).is_err()),
    );
    let workspace = commands.workspace(&SessionId::new("ses_close")).unwrap();
    std::fs::write(workspace.join(STAND_IN), b"close").unwrap();
    let done = call(commands.clone(), "ses_close", &exe).await;
    let (code, text) = message(&done);
    assert_eq!(code, WORKSPACE_FULL, "{done:?}");
    assert!(text.contains("grew past its cap of 16 KiB"), "{text}");
    // As the error asks: remove files, then run the next command.
    for i in 0..4 {
        std::fs::remove_file(root.join(format!("fill{i}"))).unwrap();
    }
    std::fs::write(root.join(STAND_IN), b"").unwrap();
    let done = call(commands, "ses_close", &exe).await;
    let Some(Block::Json { value }) = done.content.first() else {
        panic!("expected a report: {done:?}");
    };
    assert_eq!(
        value.get("exit_code"),
        Some(&Value::from(0i64)),
        "{value:?}"
    );
    assert_eq!(std::fs::read(root.join("made")).unwrap(), b"hi\n");
}

/// A measure that fails for any reason counts as a full workspace: before
/// the command starts, the command is not started.
#[tokio::test]
async fn a_failed_measure_before_the_start_counts_as_full() {
    let dir = tempfile::tempdir().unwrap();
    let commands =
        AgentCommands::new(Arc::new(Refusing), dir.path().into()).with_measure(Arc::new(|_, _| {
            Err(std::io::ErrorKind::PermissionDenied.into())
        }));
    let done = call(commands, "ses_bad", Path::new("/bin/true")).await;
    let (code, text) = message(&done);
    assert_eq!(code, WORKSPACE_FULL, "{done:?}");
    assert!(text.contains("was not started"), "{text}");
    assert!(text.contains("could not be measured"), "{text}");
}

/// While it runs, the command is stopped.
#[tokio::test]
async fn a_failed_measure_while_running_stops_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let measured = Arc::new(AtomicUsize::new(0));
    let (commands, exe) = commands(dir.path(), gated(|| true));
    let commands = commands.with_measure(Arc::new(move |_, _| {
        match measured.fetch_add(1, Ordering::SeqCst) {
            // The measure before the start.
            0 => Ok(Usage {
                bytes: 0,
                entries: 0,
            }),
            _ => Err(std::io::Error::other("the disk went away")),
        }
    }));
    let workspace = commands.workspace(&SessionId::new("ses_err")).unwrap();
    std::fs::write(workspace.join(STAND_IN), b"hold").unwrap();
    let done = call(commands, "ses_err", &exe).await;
    let (code, text) = message(&done);
    assert_eq!(code, WORKSPACE_FULL, "{done:?}");
    assert!(text.contains("the disk went away"), "{text}");
    assert!(text.contains("counts as full"), "{text}");
}
