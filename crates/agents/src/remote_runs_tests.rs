// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Runs placed on another device, end to end between two engines' command
//! parts in one process: the link between them is a stand-in for the
//! device network, and each engine's sandbox is a stand-in that notes the
//! commands it is asked for and runs nothing.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use capsule_core::ManualClock;
use harness_core::{Block, SessionId, Value};
use harness_tools::{Tool, ToolDone};
use sandbox_link::{
    BoxFuture, Command, DeviceId, Exit, Output, Placement, Policy, RunEntry, RunLog, Running,
    Sandbox, SandboxError,
};

use super::*;

/// Notes where each command would run and ends it at once, exit 0.
#[derive(Default)]
struct Noting {
    cwds: Mutex<Vec<PathBuf>>,
}

impl Sandbox for Noting {
    fn name(&self) -> &'static str {
        "noting"
    }

    fn spawn(&self, command: &Command, _: &Policy) -> Result<Box<dyn Running>, SandboxError> {
        self.cwds.lock().unwrap().push(command.cwd.clone());
        Ok(Box::new(Done))
    }
}

struct Done;

impl Running for Done {
    fn output_until<'a>(
        self: Box<Self>,
        _: usize,
        _: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, std::io::Result<Output>> {
        Box::pin(std::future::ready(Ok(Output {
            status: Some(Exit::Code(0)),
            stdout: b"secret output".to_vec(),
            stderr: Vec::new(),
            truncated: false,
            timed_out: false,
        })))
    }
}

/// The device network, as far as one far engine: it tells the far side
/// which device asked.
struct Link {
    origin: DeviceId,
    far: Option<RemoteRuns>,
    asked: Mutex<Vec<DeviceId>>,
}

impl PeerCapsule for Link {
    fn run<'a>(
        &'a self,
        device: &'a DeviceId,
        request: RunRequest,
    ) -> BoxFuture<'a, Result<ToolDone, String>> {
        self.asked.lock().unwrap().push(device.clone());
        Box::pin(async move {
            match &self.far {
                Some(far) => Ok(far.serve(&self.origin, request).await),
                None => Err("no path to it".into()),
            }
        })
    }
}

fn device(id: &str) -> DeviceId {
    DeviceId::new(id).unwrap()
}

fn log(dir: &std::path::Path, name: &str) -> Arc<RunLog> {
    let path = dir.join(name);
    Arc::new(RunLog::open(path, Arc::new(ManualClock::at(42))).unwrap())
}

fn commands(sandbox: &Arc<Noting>, root: PathBuf, log: &Arc<RunLog>) -> AgentCommands {
    AgentCommands::new(Arc::clone(sandbox) as _, root).with_log(Arc::clone(log))
}

struct Two {
    dir: tempfile::TempDir,
    here: Arc<Noting>,
    far: Arc<Noting>,
    here_log: Arc<RunLog>,
    far_log: Arc<RunLog>,
    link: Arc<Link>,
    origin: AgentCommands,
}

/// An engine whose sessions run on the device `far`, and the far engine,
/// which admits a device when `admit` says so.
fn two(admit: bool, reachable: bool) -> Two {
    let dir = tempfile::tempdir().unwrap();
    let (here, far) = (Arc::new(Noting::default()), Arc::new(Noting::default()));
    let (here_log, far_log) = (log(dir.path(), "here.jsonl"), log(dir.path(), "far.jsonl"));
    let far_commands = commands(&far, dir.path().join("far/workspaces"), &far_log);
    let admitted: Admit = Arc::new(move |d: &DeviceId| admit && d.as_str() == "laptop");
    let served = RemoteRuns::new(far_commands, dir.path().join("far/remote"), admitted);
    let link = Arc::new(Link {
        origin: device("laptop"),
        far: reachable.then_some(served),
        asked: Mutex::new(Vec::new()),
    });
    let place: Place = Arc::new(|_: &SessionId| Placement::Device(device("far")));
    let origin = commands(&here, dir.path().join("here/workspaces"), &here_log)
        .with_place(place, Arc::clone(&link) as _);
    Two {
        dir,
        here,
        far,
        here_log,
        far_log,
        link,
        origin,
    }
}

fn exit_code(done: &ToolDone) -> Option<&Value> {
    match done.content.first() {
        Some(Block::Json { value }) => value.get("exit_code"),
        _ => None,
    }
}

fn command_runs(log: &RunLog) -> Vec<sandbox_link::CommandRun> {
    log.entries()
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            RunEntry::Command(run) => Some(run),
            RunEntry::Sandbox(_) => None,
        })
        .collect()
}

#[tokio::test]
async fn a_run_placed_on_another_device_is_run_by_its_engine() {
    let two = two(true, true);
    let session = SessionId::new("ses_1");
    let args = vec!["-c".to_string(), "true".to_string()];
    let done = two.origin.run(&session, "call_1", "/bin/sh", &args).await;
    assert_eq!(exit_code(&done), Some(&Value::from(0i64)), "{done:?}");
    // Nothing ran here; the far engine ran it in a workspace of its own
    // for this device's session.
    assert!(two.here.cwds.lock().unwrap().is_empty());
    let cwd = two.dir.path().join("far/remote/laptop/ses_1");
    assert_eq!(*two.far.cwds.lock().unwrap(), std::slice::from_ref(&cwd));
    assert!(cwd.join("tmp").is_dir());
    assert_eq!(*two.link.asked.lock().unwrap(), [device("far")]);
    // Each engine logs its side, without the output.
    let [asked] = &command_runs(&two.here_log)[..] else {
        panic!("one run here");
    };
    assert_eq!(asked.placement, Placement::Device(device("far")));
    assert_eq!(
        (asked.at, asked.args, asked.for_device.clone()),
        (42, 2, None)
    );
    assert_eq!(asked.outcome.exit_code, Some(0));
    let [ran] = &command_runs(&two.far_log)[..] else {
        panic!("one run there");
    };
    assert_eq!(ran.placement, Placement::Here);
    assert_eq!(ran.for_device, Some(device("laptop")));
    assert_eq!(
        (ran.session.as_str(), ran.call.as_str()),
        ("ses_1", "call_1")
    );
    let text = std::fs::read_to_string(two.here_log.path()).unwrap();
    assert!(
        !text.contains("secret output") && !text.contains("true"),
        "{text}"
    );
}

#[tokio::test]
async fn a_device_without_the_role_is_refused() {
    let two = two(false, true);
    let done = two
        .origin
        .run(&SessionId::new("ses_1"), "call_1", "sh", &[])
        .await;
    assert_eq!(done.error.as_ref().unwrap().code, REMOTE_REFUSED);
    assert!(two.far.cwds.lock().unwrap().is_empty());
    assert!(two.here.cwds.lock().unwrap().is_empty());
    let [asked] = &command_runs(&two.here_log)[..] else {
        panic!("one run here");
    };
    assert_eq!(asked.outcome.error.as_deref(), Some(REMOTE_REFUSED));
}

#[tokio::test]
async fn a_device_out_of_reach_is_a_readable_failure() {
    let two = two(true, false);
    let done = two
        .origin
        .run(&SessionId::new("ses_1"), "call_1", "sh", &[])
        .await;
    let error = done.error.as_ref().unwrap();
    assert_eq!(error.code, REMOTE_UNREACHABLE);
    assert!(error.message.contains("no path to it"), "{}", error.message);
    assert!(two.here.cwds.lock().unwrap().is_empty());
    // An engine with a place but no way to a device says so too.
    let dir = tempfile::tempdir().unwrap();
    let lone = AgentCommands::new(Arc::new(Noting::default()), dir.path().into());
    let done = lone.run_there(&device("far"), request("ses_1")).await;
    assert_eq!(done.error.as_ref().unwrap().code, REMOTE_UNREACHABLE);
}

fn request(session: &str) -> RunRequest {
    RunRequest {
        session: SessionId::new(session),
        call: "call_1".into(),
        program: "/bin/sh".into(),
        args: Vec::new(),
    }
}

#[tokio::test]
async fn a_run_served_for_another_device_is_never_sent_on() {
    let dir = tempfile::tempdir().unwrap();
    let far = Arc::new(Noting::default());
    let onward = Arc::new(Link {
        origin: device("far"),
        far: None,
        asked: Mutex::new(Vec::new()),
    });
    let place: Place = Arc::new(|_: &SessionId| Placement::Device(device("third")));
    let far_commands = AgentCommands::new(Arc::clone(&far) as _, dir.path().join("w"))
        .with_place(place, Arc::clone(&onward) as _);
    let served = RemoteRuns::new(far_commands, dir.path().join("r"), Arc::new(|_| true));
    let done = served.serve(&device("laptop"), request("ses_1")).await;
    assert_eq!(exit_code(&done), Some(&Value::from(0i64)), "{done:?}");
    assert!(onward.asked.lock().unwrap().is_empty());
    assert_eq!(far.cwds.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_far_session_s_workspace_goes_when_its_device_forgets_it() {
    let dir = tempfile::tempdir().unwrap();
    let far = Arc::new(Noting::default());
    let far_commands = AgentCommands::new(Arc::clone(&far) as _, dir.path().join("w"));
    let served = RemoteRuns::new(far_commands, dir.path().join("r"), Arc::new(|_| true));
    served.serve(&device("laptop"), request("ses_1")).await;
    served.serve(&device("laptop"), request("ses_2")).await;
    let root = dir.path().join("r/laptop");
    assert!(root.join("ses_1").is_dir() && root.join("ses_2").is_dir());
    served
        .forget(&device("laptop"), vec![SessionId::new("ses_1")])
        .await;
    assert!(!root.join("ses_1").exists());
    assert!(root.join("ses_2").is_dir());
}

#[test]
fn the_tool_says_where_its_commands_may_run() {
    let two = two(true, true);
    let placed = crate::RunCommand::new(two.origin.clone())
        .spec()
        .description;
    assert!(
        placed.contains("another of the person's devices"),
        "{placed}"
    );
    let dir = tempfile::tempdir().unwrap();
    let here = AgentCommands::new(Arc::new(Noting::default()), dir.path().into());
    let local = crate::RunCommand::new(here).spec().description;
    assert!(
        local.contains("in a sandbox on this device, in a workspace"),
        "{local}"
    );
}

/// A purged session's long-lived sandbox is stopped before its workspace
/// goes.
#[tokio::test]
async fn a_purged_session_s_sandbox_is_stopped() {
    use sandbox_link::testkit::ScriptedHost;
    use sandbox_link::{ChildEnv, Limits, SandboxSpec, SandboxState, SandboxSupervisor};
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(ScriptedHost::default());
    let log = log(dir.path(), "runs.jsonl");
    let clock = Arc::new(ManualClock::at(1));
    let sleep: sandbox_link::Sleep = Arc::new(|_| Box::pin(std::future::ready(())));
    let supervisor = SandboxSupervisor::new(host.clone(), log, clock, sleep);
    let commands = AgentCommands::new(Arc::new(Noting::default()), dir.path().join("w"))
        .with_supervisor(supervisor.clone());
    let workspace = commands.workspace(&SessionId::new("ses_1")).unwrap();
    let mut changes = supervisor.subscribe();
    let spec = SandboxSpec {
        owner: "ses_1".into(),
        image: "sha256:00".into(),
        env: ChildEnv::minimal(),
        limits: Limits::default(),
        workspace: Some(workspace.clone()),
    };
    supervisor.start(spec).unwrap();
    while !matches!(
        changes.recv().await.unwrap().state,
        SandboxState::Running { .. }
    ) {}
    commands
        .remove_workspaces(vec![SessionId::new("ses_1")])
        .await;
    assert_eq!(host.stopped().len(), 1);
    assert_eq!(supervisor.state("ses_1"), Some(SandboxState::Stopped));
    assert!(!workspace.exists());
}

/// A purge does not wait for a sandbox still being started, and leaves
/// its workspace until that start is through and what it made is stopped.
#[tokio::test]
async fn a_purge_during_a_start_removes_the_workspace_once_the_start_is_through() {
    use sandbox_link::testkit::ScriptedHost;
    use sandbox_link::{ChildEnv, Limits, SandboxSpec, SandboxState, SandboxSupervisor};
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(ScriptedHost::default());
    host.hold_starts();
    let log = log(dir.path(), "runs.jsonl");
    let clock = Arc::new(ManualClock::at(1));
    let sleep: sandbox_link::Sleep = Arc::new(|_| Box::pin(std::future::ready(())));
    let supervisor = SandboxSupervisor::new(host.clone(), log, clock, sleep);
    supervisor.set_start_deadline(Arc::new(|_| Box::pin(std::future::pending())));
    let commands = AgentCommands::new(Arc::new(Noting::default()), dir.path().join("w"))
        .with_supervisor(supervisor.clone());
    let (held, idle) = (SessionId::new("ses_1"), SessionId::new("ses_2"));
    let workspace = commands.workspace(&held).unwrap();
    let other = commands.workspace(&idle).unwrap();
    let mut changes = supervisor.subscribe();
    let spec = SandboxSpec {
        owner: "ses_1".into(),
        image: "sha256:00".into(),
        env: ChildEnv::minimal(),
        limits: Limits::default(),
        workspace: Some(workspace.clone()),
    };
    supervisor.start(spec).unwrap();
    let starting = changes.recv().await.unwrap().state;
    assert_eq!(starting, SandboxState::Starting { attempt: 0 });
    commands.remove_workspaces(vec![held, idle]).await;
    assert!(workspace.exists(), "removed while it may be mounted");
    assert!(!other.exists());
    host.release_starts();
    // A bound for a stuck test only; the removal is on a blocking thread.
    let gone = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while workspace.exists() {
            tokio::task::yield_now().await;
        }
    });
    gone.await.expect("the workspace is removed");
    assert_eq!(host.stopped().len(), 1);
    assert!(host.live().is_empty());
}
