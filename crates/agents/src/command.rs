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
//! A workspace is capped ([`WORKSPACE_CAP`]): a command that grows it past
//! the cap is stopped. It is removed when its session is purged.
//!
//! Finding the program, making the workspace, measuring it and spawning
//! touch the file system or fork, so they run on blocking threads.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use harness_core::future::BoxFuture;
use harness_core::{Concurrency, Effect, SessionId, ToolKind, ToolSpec, Value};
use harness_tools::{Tool, ToolCtx, ToolDone, ToolOutput};
use sandbox::{ChildEnv, Command, Limits, Network, Policy, Sandbox, SandboxError, Sandboxed};

use crate::workspace;
pub use crate::workspace::Usage;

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
/// Most a session's workspace may hold. A command that grows it past this
/// is stopped; one that starts in a workspace already past it (the cap
/// was lowered) may shrink it but not grow it.
pub const WORKSPACE_CAP: Usage = Usage {
    bytes: 1 << 30,
    entries: 100_000,
};
/// How often a running command's workspace is measured. Between two
/// checks a command can write at most what the disk takes in this time,
/// and no single file past [`WORKSPACE_CAP`]'s bytes.
pub const WORKSPACE_CHECK: Duration = Duration::from_secs(1);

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
    /// Most a workspace may hold.
    cap: Usage,
    /// Measures a workspace: [`workspace::usage`], or a test's stand-in.
    measure: Measure,
}

/// Measures what a workspace holds, stopping once past the bound.
pub type Measure = Arc<dyn Fn(&Path, &Usage) -> std::io::Result<Usage> + Send + Sync>;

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
            cap: WORKSPACE_CAP,
            measure: Arc::new(workspace::usage),
        }
    }

    /// [`AgentCommands::new`], or why this sandbox gets no commands: one
    /// that lets a command signal the engine and the person's other
    /// processes, or leave the group its kill ends, does not hold what an
    /// agent runs.
    pub fn contained(sandbox: Arc<dyn Sandbox>, workspaces: PathBuf) -> Result<Self, SandboxError> {
        let lacks = |what: &str| {
            let (name, summary) = (sandbox.name(), sandbox.summary());
            SandboxError::Unavailable(format!(
                "the {name} sandbox cannot keep a command {what} ({summary})"
            ))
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

    /// The same, with another way to wait out the deadline and the
    /// interval between two measures of the workspace
    /// ([`WORKSPACE_CHECK`]): the timer is asked for each.
    pub fn with_timer(self, timer: Timer) -> Self {
        Self { timer, ..self }
    }

    /// The same, with another workspace cap.
    pub fn with_cap(self, cap: Usage) -> Self {
        Self { cap, ..self }
    }

    /// The same, with another way to measure a workspace.
    pub fn with_measure(self, measure: Measure) -> Self {
        Self { measure, ..self }
    }

    /// The session's workspace, made if missing. A session id is the
    /// directory's name, so one that could name another path is refused.
    /// It touches the disk: on the runtime, call it on a blocking thread.
    pub fn workspace(&self, session: &SessionId) -> Result<PathBuf, String> {
        workspace::make(&self.workspaces, session)
    }

    /// Remove the workspaces of `sessions`, which were just purged.
    pub async fn remove_workspaces(&self, sessions: Vec<SessionId>) {
        let root = self.workspaces.clone();
        let failed = tokio::task::spawn_blocking(move || workspace::remove(&root, &sessions)).await;
        note_failures(failed);
    }

    /// Remove every workspace whose session is not in `live`: those left
    /// by a purge the engine did not finish. Call it at start, before any
    /// command runs.
    pub async fn prune_workspaces(&self, live: Vec<SessionId>) {
        let root = self.workspaces.clone();
        let live: HashSet<String> = live.iter().map(|s| s.as_str().to_string()).collect();
        let failed = tokio::task::spawn_blocking(move || workspace::prune(&root, &live)).await;
        note_failures(failed);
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
                file_bytes: Some(self.cap.bytes),
                open_files: Some(1024),
                processes: Some(COMMAND_PROCESSES),
            },
        }
    }

    /// Run `program` with `args` in the session's workspace, and describe
    /// how it went as the tool's result.
    pub async fn run(&self, session: &SessionId, program: &str, args: &[String]) -> ToolDone {
        let me = self.clone();
        let (session, program, args) = (session.clone(), program.to_string(), args.to_vec());
        let started = tokio::task::spawn_blocking(move || me.start(&session, &program, &args));
        let (child, workspace, limit) = match started.await {
            Ok(Ok(started)) => started,
            Ok(Err(done)) => return *done,
            Err(e) => return ToolDone::error("sandbox.spawn", &e.to_string()),
        };
        // The command ends at its deadline, or once its workspace holds
        // more than `limit`; `grew` says which.
        let mut grew = None;
        let stop = async {
            tokio::select! {
                biased;
                () = (self.timer)(self.deadline) => {}
                used = self.watch(workspace, limit) => grew = Some(used),
            }
        };
        let out = match child.output_until(OUTPUT_CAP, stop).await {
            Ok(out) => out,
            Err(e) => return ToolDone::error("sandbox.output", &e.to_string()),
        };
        let Some(grew) = grew else {
            return ToolDone::json(report(&out));
        };
        let msg = match grew {
            Ok(used) => format!(
                "The command was stopped: its workspace grew past its cap of {}; it held \
                 {} in {} entries. Remove files from it before running more.",
                describe(&limit),
                size(used.bytes),
                used.entries,
            ),
            Err(e) => format!("The command was stopped: {}", unmeasured(&e)),
        };
        let mut done = ToolDone::error(WORKSPACE_FULL, &msg);
        let mut out = out;
        // Stopped for its size, not its deadline.
        out.timed_out = false;
        done.content.push(harness_core::Block::Json {
            value: report(&out),
        });
        done
    }

    /// On a blocking thread: the workspace, what it may hold, the program
    /// and the spawn.
    fn start(
        &self,
        session: &SessionId,
        program: &str,
        args: &[String],
    ) -> Result<(Sandboxed, PathBuf, Usage), Box<ToolDone>> {
        let fail = |code: &str, msg: &str| Box::new(ToolDone::error(code, msg));
        let workspace = self
            .workspace(session)
            .map_err(|msg| fail("sandbox.workspace", &msg))?;
        // One that cannot be measured counts as full.
        let now = (self.measure)(&workspace, &Usage::UNBOUNDED).map_err(|e| {
            let msg = format!(
                "The command was not started: {}",
                unmeasured(&e.to_string())
            );
            fail(WORKSPACE_FULL, &msg)
        })?;
        // A workspace already past the cap may shrink, never grow.
        let limit = self.cap.max(now);
        let policy = self.policy(&workspace);
        let Some(path) = locate(program, policy.env.get("PATH").unwrap_or_default()) else {
            let msg = format!("{program} was not found; name a system program or an absolute path");
            return Err(fail("sandbox.program", &msg));
        };
        let mut command = Command::new(path, &workspace);
        command.args = args.iter().map(Into::into).collect();
        let child = self
            .sandbox
            .spawn(&command, &policy)
            .map_err(|e| fail("sandbox.spawn", &e.to_string()))?;
        Ok((child, workspace, limit))
    }

    /// Completes with what `workspace` holds once that is past `limit`,
    /// measured every [`WORKSPACE_CHECK`] on a blocking thread, or with why
    /// it could not be measured: a workspace the engine cannot measure
    /// counts as full, so a command cannot hide what it writes.
    async fn watch(&self, workspace: PathBuf, limit: Usage) -> Result<Usage, String> {
        loop {
            (self.timer)(WORKSPACE_CHECK).await;
            let (dir, measure) = (workspace.clone(), Arc::clone(&self.measure));
            let used = tokio::task::spawn_blocking(move || measure(&dir, &limit)).await;
            match used {
                Ok(Ok(used)) if used.exceeds(&limit) => return Ok(used),
                Ok(Ok(_)) => {}
                Ok(Err(e)) => return Err(e.to_string()),
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

/// The error of a command stopped, or not started, for a workspace
/// that is full or cannot be measured.
pub const WORKSPACE_FULL: &str = "sandbox.workspace_full";

fn unmeasured(e: &str) -> String {
    format!(
        "its workspace could not be measured ({e}), and a workspace that cannot be \
         measured counts as full. Make sure the folders in it can be read."
    )
}

fn describe(cap: &Usage) -> String {
    format!("{} or {} entries", size(cap.bytes), cap.entries)
}

fn size(bytes: u64) -> String {
    match bytes >= 1 << 20 {
        true => format!("{} MiB", bytes >> 20),
        false => format!("{} KiB", bytes >> 10),
    }
}

fn note_failures(failed: Result<Vec<String>, tokio::task::JoinError>) {
    let failed = failed.unwrap_or_else(|e| vec![e.to_string()]);
    for e in failed {
        capsule_core::log::line(&format!("warn: a command workspace was not removed: {e}"));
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
             seconds, or once its workspace holds more than {}. Use `sh` with `-c` \
             for a shell line.",
            self.commands.deadline.as_secs(),
            describe(&self.commands.cap),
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
            ToolOutput::Done(self.commands.run(&cx.session, program, &args).await)
        })
    }
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "command_full_tests.rs"]
mod full_tests;
