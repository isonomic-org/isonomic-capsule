# Agent sandboxes: the engine's side

Agents run commands on the person's devices, in a sandbox. The work is split in two:

- **The engine decides when and why.** It owns the sessions, the person's approvals and the grants, each session's workspace and its cap, where a session's commands run, the supervisor that starts and restarts long-lived sandboxes, and the run log.
- **The sandbox library decides how.** It owns the backends: what an OS offers to hold a command (on Linux: Landlock, seccomp and namespaces; on a Mac: a Seatbelt profile; on Windows: nothing yet), and the long-lived sandboxes it boots, drives and destroys. It lives in `isonomic-cells` (Isonomic Sandbox) and is linked into every build as Rust crates pinned to a commit, not run as a separate service (see Linking the library).

The line between the two is `crates/sandbox-link`. The tool is `agents::RunCommand` (`run_command`), over `agents::AgentCommands`.

## The contract

```rust
pub trait Sandbox: Send + Sync {
    fn name(&self) -> &'static str;
    fn spawn(&self, command: &Command, policy: &Policy) -> Result<Box<dyn Running>, SandboxError>;
    fn confines_signals(&self) -> bool { false }
    fn holds_the_group(&self) -> bool { false }
    fn summary(&self) -> String { self.name().to_string() }
}

pub trait Running: Send {
    fn output_until<'a>(self: Box<Self>, cap: usize, deadline: BoxFuture<'a, ()>)
        -> BoxFuture<'a, io::Result<Output>>;
}
```

The `Policy` is what the engine asks for:

- `read`: paths the command may read and execute;
- `write`: paths it may read, write, create in and delete from;
- `network`: `Off` or `On`;
- `env`: the whole environment, a `ChildEnv` (rule 2);
- `limits`: CPU seconds, memory per process, file size, open files, and processes and threads at once.

`Command` is an absolute program, its arguments, and a working directory that must sit inside a write path. `Policy::resolve` makes every path absolute and canonical, so a symlink cannot widen the policy and every backend sees the same paths.

`confines_signals` and `holds_the_group` are not part of the policy. They say what the backend guarantees on this machine:

- `confines_signals`: the command cannot signal a process outside its sandbox, the engine among them.
- `holds_the_group`: the command cannot leave the group its end kills, so nothing it starts outlives it.

`Running::output_until` keeps at most `cap` bytes of stdout and of stderr, until the command ends or the deadline completes; either way the command's whole group is ended. Dropping the handle ends it too. `Output` gives the exit code or the signal (`Exit`), whether output was cut (`truncated`), and whether the deadline came (`timed_out`).

**Fail closed.** A backend that cannot enforce the file and network rules refuses to spawn (`SandboxError::Unavailable`). Without a backend the engine offers no way to run anything. Nothing ever runs unsandboxed because a backend is missing.

## Linking the library

- Every build links the library's process tier, the crate `sandbox-process`, as a git dependency pinned to a commit in the workspace `Cargo.toml`. Move the pin by hand, after reading what changed in the library.
- `Command`, `Policy`, `Limits`, `Network`, `Resolved`, `ChildEnv`, `system_reads` and `system_writes` are the library's own, re-exported by `sandbox-link`, so the engine and the library check one policy. The library's errors become the contract's `SandboxError`.
- `sandbox_link::platform()` gives this OS's backend for one-off commands, and the host for long-lived sandboxes when there is one, or why there is none. `sandbox_link::LINKED` is true. The backend is the library's process tier, whose handle is the contract's `Running`, so the engine's deadline (a future that also completes when the workspace passes its cap) ends the command with its output kept.
- Where it is offered: Linux with Landlock ABI 3 (kernel 6.2) and either unprivileged user and PID namespaces or Landlock ABI 6 (kernel 6.12). A Mac's backend cannot keep a command in its group, and Windows has none, so `AgentCommands::contained` refuses them and the engine log says why.
- No host for long-lived sandboxes is offered yet: that is the library's VM tier, which needs a kernel and root filesystem images the engine does not ship.

## Long-lived sandboxes and their supervisor

A worker runs in a sandbox of its own for as long as its task or session lasts. The library boots and destroys it; the engine says which to start, for whom, and keeps it running (issue #131).

```rust
pub trait SandboxHost: Send + Sync {
    fn name(&self) -> &'static str;
    fn start<'a>(&'a self, spec: &'a SandboxSpec) -> BoxFuture<'a, Result<SandboxId, SandboxError>>;
    fn wait<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Ended>;
    fn stop<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Result<(), SandboxError>>;
}
```

A `SandboxSpec` names its owner (a session or a task), the image by its digest, the whole environment, the limits, and the owner's workspace when it has one. The engine decides all of it; the host only checks it against what it can do.

`SandboxSupervisor` keeps one sandbox per owner:

- **Start, watch, restart.** It starts the sandbox and waits for it to end. One that ends without being asked to, or does not start, is started again after the engine's restart backoff: 1 s, doubling, at most 60 s (`supervisor::restart_backoff_secs`, the same schedule as the engine's services).
- **The backoff starts over** after a sandbox ran for a minute (`HEALTHY_RUN`) before it ended.
- **The breaker.** More than five failures inside ten minutes (`RESTART_WINDOW`, `supervisor::should_trip_breaker`) leaves the owner's sandbox `degraded`. It is not started again until the engine asks.
- **Stop.** `stop(owner)` stops the sandbox through the host and waits until it is stopped; `stop_all` stops every one, and waits up to ten seconds for starts still under way. A start is always seen through: a sandbox that comes up after the engine asked to stop is stopped at once, never left running unwatched. `stop` does not wait for such a start; `settled(owner)` does. A purged session's sandbox is stopped before its workspace is removed (`AgentCommands::remove_workspaces`); while a start for it is still under way the purge goes on, and the workspace is removed once that start is through, or at the engine's next start.
- **States:** `starting` (with the attempt), `running` (with the host's id), `restarting` (with the backoff and the reason), `degraded` (with the reason), `stopped`.
- **Persist, then publish** (rule 3). Each change is written to the run log first, then told to subscribers (`subscribe`). A change the log could not keep is logged as a warning and told to no one.
- **Hermetic.** Time comes from the injected clock and each backoff from an injected `Sleep`, so no test waits for real time.

When the library hosts long-lived sandboxes, the engine makes the supervisor at start and hands it to the agents host with the commands. Today no build has a host, so nothing is supervised yet.

## The run log

`<capsule>/agents/runs.jsonl` (`CapsulePaths::agent_run_log`, `sandbox_link::RunLog`): one JSON line per command an agent ran, and one per change of a supervised sandbox.

- **A command's line:** when it ended, the session, the tool call, the program as the agent named it, how many arguments it was given, where it ran (`{"on": "here"}` or `{"on": "device", "device": "<id>"}`), the device it was run for when another device asked, and how it ended (`exit_code` or `signal`, `timed_out`, and the error code when it failed or was stopped).
- **It keeps no output.** What a command printed belongs to its session. Its arguments are counted, not kept.
- **Persist, then publish.** Each line is written and synced before any subscriber hears of it; one that could not be written is told to no one.
- **The person's own:** mode 0600. Past 1 MiB (`RUN_LOG_ROTATE_AT`) the file moves to `runs.jsonl.1`, replacing the one before. A line cut short by a crash is passed over when the log is read.

## Commands on another device

The person's devices can lend each other their sandboxes. A run on another device is never driven from here: this engine asks that device's engine, which runs the command in its own sandbox.

- **Where a session's commands run** is a `Placement`: `Here`, or `Device(id)`. `AgentCommands::with_place` takes the rule and the link to the other devices' engines (`agents::PeerCapsule`). Without a rule, everything runs here.
- **The approval stays here.** The person approves the call before anything is sent; the other device does not ask again.
- **The other engine checks the asking device.** `agents::RemoteRuns::serve` runs a request only for a device it admits (it holds the role for it on that device); any other gets `sandbox.remote_refused`. The device network tells it which device asked, so no request names its own origin.
- **Its own workspace and cap.** Each asking device's sessions work in `<capsule>/agents/remote-workspaces/<device>/<session>` (`CapsulePaths::agent_remote_workspaces_dir`), apart from that engine's own, under its own limits and cap. `RemoteRuns::forget` removes them when the asking device purges the sessions.
- **No chaining.** A run served for another device always runs there; it is never sent on to a third.
- **Both sides log.** The asking engine logs where it sent the run and how it ended; the engine that ran it logs it with the device it ran it for. Neither keeps the output.
- **A device out of reach** is a readable failure, `sandbox.remote_unreachable`, with the reason.
- **The tool says so.** With a placement rule, `run_command`'s description says a command may run on another of the person's devices.

The device network that carries a `RunRequest` and its result between the two engines is not built yet, so no engine has a placement rule today.

## In the engine

- **Off by default.** `ISONOMIC_AGENT_SANDBOX=on` (`EngineConfig::agent_sandbox`) turns it on. Only the exact value `on` counts. When it is on, the engine takes the linked library's backend (`sandbox_link::platform()`) and passes `agents::AgentCommands`, with the run log, to the agents host.
- **Only a sandbox that holds a command.** `AgentCommands::contained` refuses a backend unless `confines_signals()` and `holds_the_group()` are both true. With the flag off, no backend, or a backend that is refused, no session is offered any way to run anything, and the engine log says why.
- **Only a preset that lists it.** The host offers `run_command` to sessions whose preset allows the tool by name. The built-in chat preset does not, so chat sessions are not offered it until the harness's preset lists it; a preset an app stores with `run_command` in `[tools] allow` gets it.
- **The person approves every run.** `run_command` declares `ExecutesCode`, so the harness asks the person before every call. Nothing is spawned while the approval waits (`crates/agents/tests/run_command.rs`).
- **One workspace per session**, at `<capsule>/agents/workspaces/<session>`. It is the command's only write path, besides the null device. A session id that could name another path is refused.
  - **Capped** at 1 GiB on disk or 100,000 entries (`agents::WORKSPACE_CAP`). The workspace is measured before each command and every second while it runs (`WORKSPACE_CHECK`, on the injected timer); a command that grows it past the cap is stopped with the error `sandbox.workspace_full`, its output kept. One that starts in a workspace already past the cap may shrink it, never grow it. No single file may pass the cap's bytes either (the policy's file size limit).
  - **A workspace that cannot be measured counts as full.** The sandbox does not govern a folder's mode, so a command can close a folder, or its whole workspace, to itself and its owner. The measure opens each folder by a handle that asks no right on it and never follows a link (`O_PATH`, `O_NOFOLLOW`, `O_DIRECTORY`), gives the owner back full rights to a folder it finds closed through that handle, and lists it through the handle too, so a link put in its place cannot redirect the walk. (That is on Linux; elsewhere a closed folder is a failure.) An entry that went away since it was listed is passed over. Any other failure, before a command starts or while it runs, stops it (or keeps it from starting) with `sandbox.workspace_full` and a message that says the workspace could not be measured.
  - **The next command finds its workspace open.** The measure reopens what a command closed while it runs, and making the workspace before each command reopens the workspace and its `tmp` first.
  - **Removed with its session:** `sessions.purge` stops the purged sessions' sandboxes and removes their workspaces, and at start the engine removes any whose session is gone (a purge cut short).
- **Off the runtime.** Finding the backend, finding the program, making and measuring the workspace, the spawn, the removal and each run log write all run on blocking threads.
- **The command's surroundings:**
  - reads: the system's program, library and settings directories (`sandbox_link::system_reads`);
  - network: off;
  - environment: `ChildEnv::minimal()`, with `HOME` and `TMPDIR` in the workspace;
  - limits: 120 seconds of wall time (a timer the engine injects, `AgentCommands::with_timer`) and of CPU time, 4 GiB of memory per process, 4096 processes and threads, 1 GiB files, 1024 open files.
- **The result** is JSON: `stdout`, `stderr` (64 KiB each at most), `exit_code` or `signal`, `truncated`, `timed_out`.

## Tests

- The engine's side is tested without the library. `sandbox_link::testkit` (feature `testkit`, never linked into the engine) has `PlainProcess`, which runs a command as a plain process in its own group and isolates nothing, and `ScriptedHost`, whose sandboxes boot nothing and end when a test says.
- With `PlainProcess`, the `run_command` tests run the test binary itself as the command: it writes in its workspace, fills it past the cap, closes its folders, or holds until its deadline. Every deadline and measure interval is an injected timer, so no real time passes.
- The remote-run tests join two engines' command parts in one process, with a stand-in for the device network and stand-in sandboxes that run nothing.
- The supervisor tests drive a scripted host with a clock the test moves; each waits only for the next change.
- What the backends hold (the Landlock levels, the seccomp filter, namespaces, the Seatbelt profile) is tested in the library, where the backends live.
- `crates/sandbox-link/tests/linked.rs` runs the linked backend through the contract on the machine's own kernel: a command writes in its workspace and not outside it, and ends with its group at its deadline. On a machine whose backend does not hold a command it says so and runs nothing.

## Known limits

- Commands run only on Linux kernels that hold them (above). A Mac gets them once the library's VM tier is linked with its images, and nothing is supervised until then.
- The device network that would carry a run to another device is not built, so every run is local.
- Between two measures a command can write what the disk takes in a second, so a workspace can briefly pass its cap by that much.
- A command that keeps closing its folders while it runs is stopped once a measure cannot finish, and the engine reopens the folders it finds closed, so a command that relies on a folder staying closed sees it opened.
- The engine runs commands with the network off, so a command cannot connect to the engine's Unix sockets.
