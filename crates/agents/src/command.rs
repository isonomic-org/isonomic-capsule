// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `run_command`: an agent runs one program in the local sandbox
//! (`docs/sandbox.md`). Offered only when the engine is started with
//! `ISONOMIC_AGENT_SANDBOX=on` and this OS has a sandbox that keeps a
//! command from signalling the engine and from leaving the group its kill
//! ends ([`AgentCommands::contained`]). The tool declares that it executes
//! code, so the harness asks the person before every call.
//!
//! Each session gets its own workspace under the Capsule directory, the
//! only place its commands may write. The network is off; the environment
//! is the engine's fixed minimum with `HOME` and `TMPDIR` in the workspace.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use harness_core::future::BoxFuture;
use harness_core::{Concurrency, Effect, SessionId, ToolKind, ToolSpec, Value};
use harness_tools::{Tool, ToolCtx, ToolDone, ToolOutput};
use sandbox::{ChildEnv, Command, Limits, Network, Policy, Sandbox, SandboxError};

/// The tool's name, as the model calls it.
pub const RUN_COMMAND: &str = "run_command";
/// Longest a command may run before its group is killed.
pub const COMMAND_DEADLINE: Duration = Duration::from_secs(120);
/// Most bytes kept of each of stdout and stderr.
pub const OUTPUT_CAP: usize = 64 * 1024;
/// Most memory one process of a command may hold.
pub const COMMAND_MEMORY: u64 = 4 << 30;
/// Most processes and threads at once. With namespaces they are the
/// command's own; without, the kernel counts everything the person runs,
/// so this sits above a busy desktop's count.
pub const COMMAND_PROCESSES: u64 = 4096;

/// The sandbox and where the sessions' workspaces live.
#[derive(Clone)]
pub struct AgentCommands {
    sandbox: Arc<dyn Sandbox>,
    workspaces: PathBuf,
    deadline: Duration,
    /// Completes when `deadline` has passed since it was made.
    timer: Timer,
    /// Read paths besides the system's.
    reads: Vec<PathBuf>,
}

/// Makes the future that ends a command's run: the engine's waits on the
/// runtime's clock, a test's on whatever it likes.
pub type Timer = Arc<dyn Fn(Duration) -> BoxFuture<'static, ()> + Send + Sync>;

impl std::fmt::Debug for AgentCommands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentCommands")
            .field("sandbox", &self.sandbox.name())
            .field("workspaces", &self.workspaces)
            .finish()
    }
}

impl AgentCommands {
    /// Commands under `sandbox`, with workspaces beneath `workspaces`
    /// (`CapsulePaths::agent_workspaces_dir`). What the engine offers
    /// comes from [`AgentCommands::contained`], which checks the sandbox
    /// first.
    pub fn new(sandbox: Arc<dyn Sandbox>, workspaces: PathBuf) -> Self {
        Self {
            sandbox,
            workspaces,
            deadline: COMMAND_DEADLINE,
            timer: Arc::new(|deadline| Box::pin(tokio::time::sleep(deadline))),
            reads: Vec::new(),
        }
    }

    /// [`AgentCommands::new`], or why this sandbox gets no commands: one
    /// that lets a command signal the engine and the person's other
    /// processes, or leave the group its kill ends, does not hold what an
    /// agent runs.
    pub fn contained(sandbox: Arc<dyn Sandbox>, workspaces: PathBuf) -> Result<Self, SandboxError> {
        let lacks = |what: &str| {
            let name = sandbox.name();
            SandboxError::Unavailable(format!("the {name} sandbox cannot keep a command {what}"))
        };
        if !sandbox.confines_signals() {
            return Err(lacks("from signalling the engine and other processes"));
        }
        if !sandbox.holds_the_group() {
            return Err(lacks("in the process group its kill ends"));
        }
        Ok(Self::new(sandbox, workspaces))
    }

    /// The same, with one more path commands may read and run from.
    pub fn with_read(mut self, path: PathBuf) -> Self {
        self.reads.push(path);
        self
    }

    /// The same, with another deadline.
    pub fn with_deadline(self, deadline: Duration) -> Self {
        Self { deadline, ..self }
    }

    /// The same, with another way to wait out the deadline.
    pub fn with_timer(self, timer: Timer) -> Self {
        Self { timer, ..self }
    }

    /// The session's workspace, made if missing. A session id is the
    /// directory's name, so one that could name another path is refused.
    pub fn workspace(&self, session: &SessionId) -> Result<PathBuf, String> {
        let id = session.as_str();
        let safe = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !safe {
            return Err(format!("session id {id:?} cannot name a workspace"));
        }
        let dir = self.workspaces.join(id);
        std::fs::create_dir_all(dir.join("tmp")).map_err(|e| e.to_string())?;
        Ok(dir)
    }

    /// The policy for a command in `workspace`.
    pub fn policy(&self, workspace: &Path) -> Policy {
        let mut write = sandbox::system_writes();
        write.push(workspace.to_path_buf());
        let mut read = sandbox::system_reads();
        read.extend(self.reads.iter().cloned());
        Policy {
            read,
            write,
            network: Network::Off,
            env: ChildEnv::minimal()
                .with("HOME", workspace.to_string_lossy())
                .with("TMPDIR", workspace.join("tmp").to_string_lossy()),
            limits: Limits {
                cpu_seconds: Some(self.deadline.as_secs().max(1)),
                memory_bytes: Some(COMMAND_MEMORY),
                file_bytes: Some(1 << 30),
                open_files: Some(1024),
                processes: Some(COMMAND_PROCESSES),
            },
        }
    }

    /// Run `program` with `args` in the session's workspace, and describe
    /// how it went as the tool's result.
    pub async fn run(&self, session: &SessionId, program: &str, args: &[String]) -> ToolDone {
        let workspace = match self.workspace(session) {
            Ok(dir) => dir,
            Err(msg) => return ToolDone::error("sandbox.workspace", &msg),
        };
        let policy = self.policy(&workspace);
        let Some(path) = locate(program, policy.env.get("PATH").unwrap_or_default()) else {
            let msg = format!("{program} was not found; name a system program or an absolute path");
            return ToolDone::error("sandbox.program", &msg);
        };
        let mut command = Command::new(path, &workspace);
        command.args = args.iter().map(Into::into).collect();
        let child = match self.sandbox.spawn(&command, &policy) {
            Ok(child) => child,
            Err(e) => return ToolDone::error("sandbox.spawn", &e.to_string()),
        };
        match child
            .output_until(OUTPUT_CAP, (self.timer)(self.deadline))
            .await
        {
            Ok(out) => ToolDone::json(report(&out)),
            Err(e) => ToolDone::error("sandbox.output", &e.to_string()),
        }
    }
}

/// An absolute path as given, or a bare name found on `path`.
fn locate(program: &str, path: &str) -> Option<PathBuf> {
    let given = Path::new(program);
    if given.is_absolute() {
        return Some(given.to_path_buf());
    }
    if program.is_empty() || program.contains('/') {
        return None;
    }
    path.split(':')
        .map(|dir| Path::new(dir).join(program))
        .find(|p| p.is_file())
}

fn report(out: &sandbox::Output) -> Value {
    let text = |b: &[u8]| Value::from(String::from_utf8_lossy(b).into_owned());
    let mut fields = vec![
        ("stdout", text(&out.stdout)),
        ("stderr", text(&out.stderr)),
        ("truncated", Value::from(out.truncated)),
        ("timed_out", Value::from(out.timed_out)),
    ];
    if let Some(status) = out.status {
        if let Some(code) = status.code() {
            fields.push(("exit_code", Value::from(i64::from(code))));
        }
        #[cfg(unix)]
        if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
            fields.push(("signal", Value::from(i64::from(signal))));
        }
    }
    Value::object(fields)
}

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
        let description = format!(
            "Run one program in a sandbox on this device, in a workspace kept for this \
             session. It may read system files and read and write only its workspace; \
             it has no network. The person is asked first. It is stopped after {} \
             seconds. Use `sh` with `-c` for a shell line.",
            self.commands.deadline.as_secs()
        );
        ToolSpec {
            name: RUN_COMMAND.into(),
            description,
            input_schema,
            kind: ToolKind::Engine,
            effects: vec![Effect::ExecutesCode],
            concurrency: Concurrency::Serial,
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
            ToolOutput::Done(self.commands.run(&cx.session, program, &args).await)
        })
    }
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;
