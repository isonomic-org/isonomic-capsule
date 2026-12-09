# Local agent sandboxes

Agents run tools and commands on the person's machine, in a sandbox. The crate is `crates/sandbox`; the tool that uses it is `agents::RunCommand` (`run_command`).

## One policy, one trait

```rust
pub trait Sandbox: Send + Sync {
    fn name(&self) -> &'static str;
    fn spawn(&self, command: &Command, policy: &Policy) -> Result<Sandboxed, SandboxError>;
    fn confines_signals(&self) -> bool { false }
    fn holds_the_group(&self) -> bool { false }
}
```

The last two are not part of the policy. They say what the backend guarantees on this machine, and a caller that needs a guarantee checks first:

- `confines_signals`: the command cannot signal a process outside its sandbox, the engine among them.
- `holds_the_group`: the command cannot leave the process group that `kill` ends, so nothing it starts outlives the kill.

A `Policy` holds:

- `read`: paths the command may read and execute;
- `write`: paths it may read, write, create in and delete from;
- `network`: `Off` or `On`;
- `env`: the whole environment, a `ChildEnv` (rule 2);
- `limits`: CPU seconds, memory per process, file size, open files, and processes and threads at once. A limit above the engine's own hard limit is lowered to it.

`Command` is an absolute program, its arguments, and a working directory that must sit inside a write path. `Policy::resolve` canonicalises every path first, so a symlink cannot widen the policy and every backend sees the same paths. Read paths missing on this machine are dropped. A missing write path is an error. The canonical program is what runs. The command still sees the name it was given as its own (`argv[0]`), so a program that acts by the name it is called by (one binary behind many links, a shell asked for by its plain name) behaves as asked.

`Sandboxed` is the running command. It leads its own process group; `kill` signals the whole group, and dropping the handle kills it too. `output(cap, deadline)` (or `output_until(cap, future)`, whose deadline is any future) keeps at most `cap` bytes of stdout and of stderr. When the command exits, `output` and `wait` kill what is left of its group, so a background process cannot hold the pipes open until the deadline. Neither signals that group id again after that. When the deadline passes, `output` kills the group.

**Fail closed.** A backend that cannot enforce the file and network rules refuses to spawn (`SandboxError::Unavailable`). Nothing runs unsandboxed because a kernel feature is missing.

## Linux: Landlock, seccomp, namespaces

The engine probes the kernel once, at start (`LinuxSandbox::probe`). Without Landlock there is no sandbox. In the child, between fork and exec, the steps run in this order. The child makes system calls only; everything they need is built before the fork.

1. **First in line when memory runs out.** The child sets its `oom_score_adj` to 1000, which everything it starts inherits. If the machine runs out of memory, the kernel kills the command before the engine or the person's programs. Landlock then closes `/proc` to writes, so the command cannot set it back.
2. **Namespaces, where usable.** User, PID, IPC, and with the network off, network.
   - The user namespace maps the person's own user and group to themselves, so files written in the workspace belong to them.
   - The PID namespace takes effect for the next process, so the child starts one more, which becomes the command: the first process of its namespace. It can name, and so signal, only what it started, and when it ends the kernel kills whatever it left behind. The child itself stays outside. It closes every descriptor it holds, waits, and ends as the command ended, by the same exit code or the same signal, so the engine still sees one child.
   - The new network namespace has only a loopback device, and it is down.
   - The probe tries all of this in a forked child, because many distributions forbid unprivileged user namespaces. When they are forbidden, the sandbox runs without them.
3. **Resource limits**, after the namespaces.
   - `setrlimit`, soft and hard together, so the command cannot raise them again.
   - Memory is the data limit: what a process can write to privately (heap, anonymous maps). Address space that is only reserved does not count, so runtimes that reserve far more than they use still start.
   - Processes are counted by the kernel per user, and apart for each user namespace. The limit is set inside the command's namespace, so it counts the command's own processes and threads and the number is exact. (Set before the namespace, the kernel would check it against everything the person runs.) The process that waits outside is counted too, so the backend adds one. Without namespaces every process and thread of the person counts, so the limit caps the total.
4. **No new privileges, then Landlock.** The ruleset is built in the engine:
   - every file right up to ABI 5;
   - TCP bind and connect when the network is off (ABI 4);
   - the abstract Unix socket and signal scopes (ABI 6), so the command can neither signal the engine nor reach its abstract sockets.
   - `/proc` is not a read path: the mounted `/proc` lists every process of the same user. `system_reads()` has only system-wide files (`cpuinfo`, `meminfo`, `stat`, `loadavg`, `uptime`, `version`, `filesystems`, `sys`). The command's process adds one rule of its own, before the limits: read access to its own `/proc/<pid>`, which `/proc/self` names and still names after exec. It keeps that `O_PATH` descriptor open through exec so the rule's inode stays the one the kernel looks up. Processes the command starts cannot read their own `/proc/<pid>`.
5. **seccomp**, last, so it also blocks undoing the steps before it:
   - A call from another ABI (32-bit, x32) kills the process.
   - These fail with `EPERM`: `setsid` and `setpgid` (so the command cannot leave the group that `kill` ends), `ptrace`, namespaces, mounts, modules, keyrings, BPF, performance counters, `userfaultfd`, and io_uring (seccomp never sees io_uring's requests).
   - System V shared memory, semaphores and message queues, and POSIX message queues, fail with `EPERM` too. The kernel keeps them per user, with no path for Landlock to refuse, so without an IPC namespace a command could read and overwrite the person's.
   - Calls that reach another process of the same user by its id work on the caller alone: `prlimit64`, `setpriority`, `ioprio_set`, `sched_setscheduler`, `sched_setparam`, `sched_setattr` and `sched_setaffinity` fail with `EPERM` unless the id is 0 (and, for the two priorities, unless they name one process). A lowered CPU limit would kill the engine as a signal would.
   - `clone` with any namespace flag fails with `EPERM`, as `unshare` does. `clone3` takes its flags in memory the filter cannot read, so it fails with `ENOSYS`; the C library then falls back to `clone` for threads and processes.
   - With the network off, `socket` fails with `EACCES` for every family. That includes Unix sockets, because Landlock does not decide who may connect to a Unix socket by its path, and the engine's sockets have paths. `socketpair` still works.

**Signals.** `confines_signals()` is true with namespaces (the PID namespace) or from Landlock ABI 6 (the signal scope). With neither, the backend still spawns, but a command could signal any process of the same user, so a caller that needs the guarantee refuses.

**First process of a PID namespace.** The kernel treats it as it treats `init`: a signal it has no handler for is dropped when it comes from itself or its children. A fault, the engine's kill and the CPU limit still end it. So a command that goes over the file size limit gets `EFBIG` from the write instead of dying, and children it never waits for stay as entries until it ends.

A mount namespace is not used: Landlock already decides every path, and a private mount table would need setup that runs as root inside the namespace.

**Tests.**

- `crates/sandbox/tests/linux.rs` runs the test binary itself as the command, which acts and prints its result. Each check runs without namespaces, and with them where the kernel allows. They need no installed tool, no network and no timer: sockets are only opened, or connected to a Unix socket in the workspace; commands run to their end, and the one deadline is a FIFO the command writes once its output has been read.
- They need a kernel with Landlock, and fail without one. They never pass by doing nothing.
- What needs no kernel is unit-tested beside the code and runs everywhere: the seccomp program is run instruction by instruction as the kernel runs it, for every refused call and each argument rule.

## Mac: Seatbelt

`macos::profile` turns the policy into a Seatbelt profile:

- `(deny default)`, a fixed base: run and fork, signal its own sandbox, read file metadata and system settings, the null and random devices, and three system services;
- one `subpath` or `literal` rule per path;
- the network rules only when the network is on.

Paths are never spliced into the profile. Each is a parameter (`-D R0=/usr`), so no path can change what the profile means. The profile is plain text, so it is built and unit-tested on every OS.

The spawn sets the limits and the process group in the child. It then runs the system launcher, `/usr/bin/sandbox-exec`, with the profile, and the launcher runs the command by the name it was given; the profile holds the canonical paths. The launcher is used instead of calling the sandbox library in the child, because only plain system calls are safe between fork and exec and the library allocates.

The launcher is deprecated but present on every Mac. If a future release removes it, `spawn` reports `Unavailable`.

**Not offered yet.** Seatbelt has no rule for `setsid` or `setpgid`, so a command could leave its process group and outlive the kill. `holds_the_group()` is false on a Mac, and the engine offers no commands there until that is closed. The backend has also never run on a Mac: a check on a Mac is still to do, including whether the memory limit (the address-space limit there) lets the launcher start.

## Windows: not yet

`windows::WindowsSandbox` refuses every spawn, and `sandbox::platform()` reports no backend on Windows, so the engine offers no `run_command` there. The TODOs in `src/windows.rs` give the design:

- an AppContainer profile per workspace, its SID granted the policy's paths;
- no capabilities with the network off, `internetClient` with it on;
- a Job Object with kill-on-close and the limits, assigned before the first thread resumes.

## In the engine

- **Off by default.** `ISONOMIC_AGENT_SANDBOX=on` (`EngineConfig::agent_sandbox`) turns it on. Only the exact value `on` counts. When it is on, the engine takes this OS's backend (`sandbox::platform()`) and passes `agents::AgentCommands` to the agents host.
- **Only a sandbox that holds a command.** `AgentCommands::contained` refuses a backend unless `confines_signals()` and `holds_the_group()` are both true. Today that is Linux with namespaces, or with Landlock ABI 6 or later (kernel 6.12). With neither, a command could signal the engine and every process of the person; on a Mac it could leave its group. With the flag off, no backend, or a backend that is refused, no session is offered any way to run anything, and the engine log says why.
- **Only a preset that lists it.** The host offers `run_command` to sessions whose preset allows the tool by name. The built-in chat preset does not, so chat sessions are not offered it until the harness's preset lists it; a preset an app stores with `run_command` in `[tools] allow` gets it.
- **The person approves every run.** `run_command` declares `ExecutesCode`, so the harness asks the person before every call. Nothing is spawned while the approval waits (`crates/agents/tests/run_command.rs`).
- **One workspace per session**, at `<capsule>/agents/workspaces/<session>`. It is the command's only write path, besides the null device. A session id that could name another path is refused.
  - **Capped** at 1 GiB on disk or 100,000 entries (`agents::WORKSPACE_CAP`). The workspace is measured before each command and every second while it runs (`WORKSPACE_CHECK`, on the injected timer); a command that grows it past the cap is stopped with the error `sandbox.workspace_full`, its output kept. One that starts in a workspace already past the cap may shrink it, never grow it. No single file may pass the cap's bytes either.
  - **A workspace that cannot be measured counts as full.** The sandbox does not govern a folder's mode, so a command can close a folder, or its whole workspace, to itself and its owner. The measure does not depend on those rights: it opens each folder by a handle that asks no right on it and never follows a link (`O_PATH`, `O_NOFOLLOW`, `O_DIRECTORY`), gives the owner back full rights to a folder it finds closed through that handle, and lists it through the handle too, so a link put in its place cannot redirect the walk. (That is on Linux; elsewhere the engine runs no command, and a closed folder is a failure.) An entry that went away since it was listed is passed over. Any other failure, before a command starts or while it runs, stops it (or keeps it from starting) with `sandbox.workspace_full` and a message that says the workspace could not be measured.
  - **The next command finds its workspace open.** The measure reopens what a command closed while it runs, and making the workspace before each command reopens the workspace and its `tmp` first. A filesystem quota was not used: an unprivileged engine cannot count on one.
  - **Removed with its session:** `sessions.purge` removes the purged sessions' workspaces, and at start the engine removes any whose session is gone (a purge cut short).
- **Off the runtime.** Finding the sandbox (which forks to try the namespaces), finding the program, making and measuring the workspace, the spawn and the removal all run on blocking threads.
- **What the kernel holds is logged.** The engine's log names the Landlock ABI and what holds signals and abstract sockets on this machine (`Sandbox::summary`); a refusal says which protection is missing.
- **The command's surroundings:**
  - reads: the system's program, library and settings directories (`sandbox::system_reads`);
  - network: off;
  - environment: `ChildEnv::minimal()`, with `HOME` and `TMPDIR` in the workspace;
  - limits: 120 seconds of wall time (a timer the engine injects, `AgentCommands::with_timer`) and of CPU time, 4 GiB of memory per process, 4096 processes and threads, 1 GiB files, 1024 open files.
- **The result** is JSON: `stdout`, `stderr` (64 KiB each at most), `exit_code` or `signal`, `truncated`, `timed_out`.

## Known limits

- With the network on, a command can connect to the engine's Unix sockets. Every call on them needs a token, which the command is not given.
- Without namespaces and below Landlock ABI 6, a command can signal any process of the same user, the engine included. `confines_signals()` is false there, and the engine offers no commands.
- Below ABI 6 (kernels before 6.12) the ruleset asks for no scope, so the kernel never refuses it; signals are then held by the PID namespace alone, abstract sockets by the network namespace and the socket filter. Each ABI from 1 to 7, with and without namespaces, is checked in unit tests by naming the ABI (`LinuxSandbox::detected`), so no test depends on the kernel it runs on. The ABI 6 scopes themselves have not run on a 6.12 kernel yet.
- Between two measures a command can write what the disk takes in a second, so a workspace can briefly pass its cap by that much.
- A command that keeps closing its folders while it runs is stopped once a measure cannot finish, and the engine reopens the folders it finds closed, so a command that relies on a folder staying closed sees it opened.
- With the network on and below Landlock ABI 6, a command can connect to the person's abstract Unix sockets: the network namespace is new only with the network off. The engine runs commands with the network off.
- A command can set limits, priority, scheduling and CPU affinity only on the calling thread, by id 0. A program that pins its other threads by their ids gets `EPERM`.
- On a Mac a command can leave its process group. `holds_the_group()` is false there, and the engine offers no commands.
- The memory limit is per process and the process limit is a count, so together they do not cap a command's total memory. No control group is used: an unprivileged engine cannot count on one. On Linux the command is what the kernel kills first when memory runs out.
- Without a user namespace the process limit counts everything the person runs. A person who already runs more than 4096 processes and threads gets commands that cannot start another.
- A process the command starts cannot read its own `/proc/<pid>`; only the command's own is allowed.
