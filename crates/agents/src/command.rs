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
//!
//! The engine decides when and why a command runs; the sandbox library
//! decides how it is held (`sandbox_link::Sandbox`). A session's commands
//! may be placed on another of the person's devices
//! ([`AgentCommands::with_place`]): this engine then asks that device's
//! engine, which runs them in its own sandbox ([`crate::RemoteRuns`]).
//! Every run, wherever it ran, goes in the run log
//! ([`AgentCommands::with_log`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use harness_core::future::BoxFuture;
use harness_core::{Number, SessionId, Value};
use harness_tools::ToolDone;
use sandbox_link::{
    ChildEnv, Command, CommandRun, DeviceId, Exit, Limits, Network, Outcome, Placement, Policy,
    RunEntry, RunLog, Running, Sandbox, SandboxError, SandboxSupervisor,
};

pub use crate::command_tool::RunCommand;
use crate::remote_runs::{PeerCapsule, Place, RunRequest, REMOTE_UNREACHABLE};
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
    /// Where each session's commands run; here, unless this says otherwise.
    place: Option<Place>,
    /// The engines of the person's other devices, for runs placed there.
    peers: Option<Arc<dyn PeerCapsule>>,
    /// Where every run is recorded.
    log: Option<Arc<RunLog>>,
    /// The device these commands run for, when another device's engine
    /// asked for them. Such runs are never placed anywhere else.
    for_device: Option<DeviceId>,
    /// The sessions' long-lived sandboxes, when the sandbox library hosts
    /// them: each is stopped with its session.
    supervisor: Option<SandboxSupervisor>,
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
            place: None,
            peers: None,
            log: None,
            for_device: None,
            supervisor: None,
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

    /// The same, with each session's commands run where `place` says, and
    /// `peers` to reach the devices it names.
    pub fn with_place(self, place: Place, peers: Arc<dyn PeerCapsule>) -> Self {
        Self {
            place: Some(place),
            peers: Some(peers),
            ..self
        }
    }

    /// The same, recording every run in `log`.
    pub fn with_log(self, log: Arc<RunLog>) -> Self {
        Self {
            log: Some(log),
            ..self
        }
    }

    /// The same, with the sessions' long-lived sandboxes kept by
    /// `supervisor`, whose owners are session ids.
    pub fn with_supervisor(self, supervisor: SandboxSupervisor) -> Self {
        Self {
            supervisor: Some(supervisor),
            ..self
        }
    }

    /// The supervisor of the sessions' long-lived sandboxes, if any.
    pub fn supervisor(&self) -> Option<&SandboxSupervisor> {
        self.supervisor.as_ref()
    }

    /// These commands, for runs `origin`'s engine asks for: with their
    /// workspaces under `root`, run here and never sent on.
    pub(crate) fn serving(&self, origin: &DeviceId, root: PathBuf) -> Self {
        Self {
            workspaces: root,
            place: None,
            peers: None,
            supervisor: None,
            for_device: Some(origin.clone()),
            ..self.clone()
        }
    }

    /// Whether some session's commands may run on another device.
    pub(crate) fn places_elsewhere(&self) -> bool {
        self.for_device.is_none() && self.place.is_some()
    }

    /// The deadline and the cap, for the tool's description.
    pub(crate) fn bounds(&self) -> (Duration, Usage) {
        (self.deadline, self.cap)
    }

    /// The session's workspace, made if missing. A session id is the
    /// directory's name, so one that could name another path is refused.
    /// It touches the disk: on the runtime, call it on a blocking thread.
    pub fn workspace(&self, session: &SessionId) -> Result<PathBuf, String> {
        workspace::make(&self.workspaces, session)
    }

    /// Stop the sandboxes of `sessions`, which were just purged, and
    /// remove their workspaces.
    pub async fn remove_workspaces(&self, sessions: Vec<SessionId>) {
        if let Some(supervisor) = &self.supervisor {
            for session in &sessions {
                supervisor.stop(session.as_str()).await;
            }
        }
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
        let mut write = sandbox_link::system_writes();
        write.push(workspace.to_path_buf());
        let mut read = sandbox_link::system_reads();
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

    /// Run it in this engine's sandbox.
    async fn run_here(&self, session: &SessionId, program: &str, args: &[String]) -> ToolDone {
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
        let out = match child.output_until(OUTPUT_CAP, Box::pin(stop)).await {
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
    ) -> Result<(Box<dyn Running>, PathBuf, Usage), Box<ToolDone>> {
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

pub(crate) fn describe(cap: &Usage) -> String {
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

fn report(out: &sandbox_link::Output) -> Value {
    let text = |b: &[u8]| Value::from(String::from_utf8_lossy(b).into_owned());
    let mut fields = vec![
        ("stdout", text(&out.stdout)),
        ("stderr", text(&out.stderr)),
        ("truncated", Value::from(out.truncated)),
        ("timed_out", Value::from(out.timed_out)),
    ];
    match out.status {
        Some(Exit::Code(code)) => fields.push(("exit_code", Value::from(i64::from(code)))),
        Some(Exit::Signal(signal)) => fields.push(("signal", Value::from(i64::from(signal)))),
        None => {}
    }
    Value::object(fields)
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

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "command_full_tests.rs"]
mod full_tests;
