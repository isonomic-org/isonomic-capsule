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

1. **First in line when memory runs out, then resource limits.**
   - The child sets its `oom_score_adj` to 1000, which everything it starts inherits. If the machine runs out of memory, the kernel kills the command before the engine or the person's programs. Landlock then closes `/proc` to writes, so the command cannot set it back.
   - `setrlimit`, soft and hard together, so the command cannot raise them again.
   - Memory is the data limit: what a process can write to privately (heap, anonymous maps). Address space that is only reserved does not count, so runtimes that reserve far more than they use still start.
   - Processes are counted by the kernel per user. Inside the user namespace of step 2 the count is the command's own, so the limit is exact. Without namespaces every process and thread of the person counts, so the limit caps the total.
2. **Namespaces, where usable.** User, IPC, and with the network off, network. The user namespace maps the person's own user and group to themselves, so files written in the workspace belong to them. The new network namespace has only a loopback device, and it is down. The probe tries this in a forked child, because many distributions forbid unprivileged user namespaces. When they are forbidden, the sandbox runs without them: they are a second wall, not the first.
3. **No new privileges, then Landlock.** The ruleset is built in the engine:
   - every file right up to ABI 5;
   - TCP bind and connect when the network is off (ABI 4);
   - the abstract Unix socket and signal scopes (ABI 6), so the command can neither signal the engine nor reach its abstract sockets.
   - Below ABI 6 there are no scopes. The backend still spawns, but `Sandbox::confines_signals()` returns false, so a caller that needs the guarantee can refuse.
   - `/proc` is not a read path: with no PID namespace it lists every process of the same user. `system_reads()` has only system-wide files (`cpuinfo`, `meminfo`, `stat`, `loadavg`, `uptime`, `version`, `filesystems`, `sys`). The child adds one rule of its own, before the limits: read access to its own `/proc/<pid>`, which `/proc/self` names after the fork and still names after exec. It keeps that `O_PATH` descriptor open through exec so the rule's inode stays the one the kernel looks up. Processes the command starts cannot read their own `/proc/<pid>`.
4. **seccomp**, last, so it also blocks undoing the steps before it:
   - A call from another ABI (32-bit, x32) kills the process.
   - These fail with `EPERM`: `setsid` and `setpgid` (so the command cannot leave the group that `kill` ends), `ptrace`, namespaces, mounts, modules, keyrings, BPF, performance counters, `userfaultfd`, and io_uring (seccomp never sees io_uring's requests).
   - `clone` with any namespace flag fails with `EPERM`, as `unshare` does. `clone3` takes its flags in memory the filter cannot read, so it fails with `ENOSYS`; the C library then falls back to `clone` for threads and processes.
   - With the network off, `socket` fails with `EACCES` for every family. That includes Unix sockets, because Landlock does not decide who may connect to a Unix socket by its path, and the engine's sockets have paths. `socketpair` still works.

A mount namespace is not used: Landlock already decides every path, and a private mount table would need setup that runs as root inside the namespace.

Tests (`crates/sandbox/tests/linux.rs`) run the test binary itself as the command, which acts and prints its result. They need no installed tool and no outside network: the network checks connect to a listener the test opens on loopback. No check waits on a timer: the deadline test's deadline is a FIFO the command writes once its output has been read. Each check runs with and without namespaces.

## Mac: Seatbelt

`macos::profile` turns the policy into a Seatbelt profile:

- `(deny default)`, a fixed base: run and fork, signal its own sandbox, read file metadata and system settings, the null and random devices, and three system services;
- one `subpath` or `literal` rule per path;
- the network rules only when the network is on.

Paths are never spliced into the profile. Each is a parameter (`-D R0=/usr`), so no path can change what the profile means. The profile is plain text, so it is built and unit-tested on every OS.

The spawn sets the limits and the process group in the child. It then runs the system launcher, `/usr/bin/sandbox-exec`, with the profile, and the launcher runs the command by the name it was given; the profile holds the canonical paths. The launcher is used instead of calling the sandbox library in the child, because only plain system calls are safe between fork and exec and the library allocates.

The launcher is deprecated but present on every Mac. If a future release removes it, `spawn` reports `Unavailable`.

**Not offered yet.** Seatbelt has no rule for `setsid` or `setpgid`, so a command could leave its process group and outlive the kill. `holds_the_group()` is false on a Mac, and the engine offers no commands there until that is closed. The backend has also never run on a Mac: a check on the 2020 Intel MacBook Pro is still to do, including whether the memory limit (the address-space limit there) lets the launcher start.

## Windows: not yet

`windows::WindowsSandbox` refuses every spawn, and `sandbox::platform()` reports no backend on Windows, so the engine offers no `run_command` there. The TODOs in `src/windows.rs` give the design:

- an AppContainer profile per workspace, its SID granted the policy's paths;
- no capabilities with the network off, `internetClient` with it on;
- a Job Object with kill-on-close and the limits, assigned before the first thread resumes.

## In the engine

- **Off by default.** `ISONOMIC_AGENT_SANDBOX=on` (`EngineConfig::agent_sandbox`) turns it on. Only the exact value `on` counts. When it is on, the engine takes this OS's backend (`sandbox::platform()`) and passes `agents::AgentCommands` to the agents host.
- **Only a sandbox that holds a command.** `AgentCommands::contained` refuses a backend unless `confines_signals()` and `holds_the_group()` are both true. Today that is Linux with Landlock ABI 6 or later (kernel 6.12). On an older kernel a command could signal the engine and every process of the person; on a Mac it could leave its group. With the flag off, no backend, or a backend that is refused, no session is offered any way to run anything, and the engine log says why.
- **Only a preset that lists it.** The host offers `run_command` to sessions whose preset allows the tool by name. The built-in chat preset does not, so chat sessions are not offered it until the harness's preset lists it; a preset an app stores with `run_command` in `[tools] allow` gets it.
- **The person approves every run.** `run_command` declares `ExecutesCode`, so the harness asks the person before every call. Nothing is spawned while the approval waits (`crates/agents/tests/run_command.rs`).
- **One workspace per session**, at `<capsule>/agents/workspaces/<session>`. It is the command's only write path, besides the null device. A session id that could name another path is refused.
- **The command's surroundings:**
  - reads: the system's program, library and settings directories (`sandbox::system_reads`);
  - network: off;
  - environment: `ChildEnv::minimal()`, with `HOME` and `TMPDIR` in the workspace;
  - limits: 120 seconds of wall and CPU time, 4 GiB of memory per process, 4096 processes and threads, 1 GiB files, 1024 open files.
- **The result** is JSON: `stdout`, `stderr` (64 KiB each at most), `exit_code` or `signal`, `truncated`, `timed_out`.

## Known limits

- With the network on, a command can connect to the engine's Unix sockets. Every call on them needs a token, which the command is not given.
- Below Landlock ABI 6 there is no signal scope, and no PID namespace is used, so a command can signal any process of the same user, the engine included. `confines_signals()` is false there, and the engine offers no commands.
- On a Mac a command can leave its process group. `holds_the_group()` is false there, and the engine offers no commands.
- The memory limit is per process and the process limit is a count, so together they do not cap a command's total memory. No control group is used: an unprivileged engine cannot count on one. On Linux the command is what the kernel kills first when memory runs out.
- Without a user namespace the process limit counts everything the person runs. A person who already runs more than 4096 processes and threads gets commands that cannot start another.
- A process the command starts cannot read its own `/proc/<pid>`; only the command's own is allowed.
