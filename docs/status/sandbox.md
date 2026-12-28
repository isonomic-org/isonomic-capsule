# Sandbox status

The engine's side of agent sandboxes (`crates/sandbox-link`) and the `run_command` tool (`agents::RunCommand`). Newest first. Design: [sandbox.md](../sandbox.md). The entries before 13 Dec describe the backends as they were built in this repository, before they moved to the sandbox library.

## 2026-12-28 · The library is linked

- **Every build links the sandbox library's process tier** (`sandbox-process` from `isonomic-cells`, pinned to c000de4). The feature `sandbox-host` is gone: there is no build without the library. The engine's copy of the policy and its resolution is gone too; `sandbox-link` re-exports the library's, which also lets a command with the network on read the name server settings behind a link.
- **Commands run again** with `ISONOMIC_AGENT_SANDBOX=on`, on Linux kernels where the backend holds a command (Landlock ABI 3, plus namespaces or ABI 6). A Mac and Windows are still refused, with the reason in the log.
- **Checked on Linux (kernel 6.18):** the linked backend runs a command in its workspace, keeps it from writing outside it, and ends it with its group at its deadline (`crates/sandbox-link/tests/linked.rs`). The whole workspace: 1,707 tests passed, 51 ignored.
- **Not yet:** long-lived sandboxes (the library's VM tier needs images), a Mac (its Seatbelt backend cannot hold the group; the VM tier would carry it), the built-in chat preset listing `run_command`.

## 2026-12-13 · The engine decides when and why; the sandbox library decides how

- **The backends left this repository.** The Linux, Mac and Windows backends move to the sandbox library (`isonomic-sandbox`), which the engine is to link as a crate pinned to a commit, not as a service. What stays here is the engine's side: sessions, approvals, grants, each session's workspace and its cap, where commands run, the supervisor and the run log.
- **One contract, `crates/sandbox-link`:** `Sandbox` (spawn one command under a `Policy`, and say what it holds), `Running` (its bounded output and its end), `SandboxHost` (start, watch and stop long-lived sandboxes), and `platform()`, which gives the linked library's backend and host or why there are none. The policy and its resolution moved over unchanged, with their tests. A command's end is now `Exit` (a code or a signal) instead of the OS's status, so a result can come from another device; the tool's JSON is the same.
- **Not linked yet** (linked on 28 Dec, above). `platform()` said why, and no build could run a command.
- **A supervisor for long-lived sandboxes** (issue #131, the engine's part): one sandbox per owner, restarted on the engine's service backoff, `degraded` after more than five failures in ten minutes, stopped with its session. Every change is in the run log before it is noted for `state()` or told; one the log cannot keep is neither. A start that takes longer than two minutes leaves the owner `degraded` at once, so a host that hangs is not asked again and again; a stop during a start does not wait for it, and the start, seen through on its own, has what it made stopped at once. An owner stays listed until its stop has seen it end, and is not started again while a start of its is still being seen through, so it never has two sandboxes. `settled(owner)` waits for such a start: a purge does not wait, but leaves that session's workspace until the start is through (or the engine's next start), so none is deleted while the host may be mounting it; `stop_all` waits for the starts under way, at most ten seconds. Tested against a scripted host with a clock the test moves and waits the test ends: a stop during a start that succeeds or fails, a start past its limit, starting again once that start is through, a change the log cannot keep. A stop through the host still has no limit of its own.
- **A run log**, `<capsule>/agents/runs.jsonl`: each command's session, call, program, argument count, where it ran and how it ended, and each supervised sandbox's changes. No output. Each line is on disk before anyone hears of it.
- **Commands on another device.** A session's commands may be placed on another of the person's devices: this engine asks that device's engine (`agents::PeerCapsule`), which admits the asking device or refuses it, gives its sessions workspaces of their own and runs the command in its own sandbox (`agents::RemoteRuns`), never sending it on. The person approves here, once. No device network carries it yet, so nothing is placed elsewhere.
- **Tests:** the `run_command` tests that ran the real Linux backend run the same command through a plain-process stand-in (`sandbox_link::testkit::PlainProcess`), so they test the engine's side (workspace, cap, measure, deadline). The tests of the kernel levels went with the backends.

## 2026-12-13 · Built on the current engine

- **Merged with the engine as it is now:** the agents host's blobs, files kit, session order and approvals, the newer harness and SDK. `run_command` is offered beside them, and a purge removes the sessions' workspaces after the host's own purge. No change to the sandbox itself.
- **Checked on Linux (kernel 6.1, 64-bit ARM), with and without namespaces.** Still not run on a real kernel: the Landlock signal and abstract-socket scope (ABI 6, kernels from 6.12), which the unit tests cover by level only. The Mac backend has never run on a Mac and stays refused.
- **Next:** the harness now has a seam of its own for a host command backend; serving it over this sandbox is tracked in issue #91.

## 2026-12-09 · Workspaces capped and removed, the kernel level explicit, off the runtime

- **Workspaces are capped** at 1 GiB or 100,000 entries. A command that grows its workspace past the cap is stopped with `sandbox.workspace_full`, its output kept; one that starts past it may only shrink it. Measured every second on the injected timer, so the test needs no real time.
- **A workspace that cannot be measured counts as full.** A command that closed a folder (or its workspace) to hide what it writes used to stop the measure for good; now the measure reopens closed folders through a handle that never follows a link, and any failure but an entry gone mid-walk stops the command with `sandbox.workspace_full`. The next command finds its workspace open. Tested with a stand-in command that fills a folder it closed, one that closes its workspace, and a failing measure before and during a run.
- **Workspaces go with their sessions.** `sessions.purge` removes the purged sessions' workspaces, including folders a command made unwritable; at start the engine removes any left by a purge cut short. When the sessions to purge cannot be read, the purge is refused (`internal`), so none is purged with its workspace left behind. Tested at the host level through the shell's purge.
- **The Landlock level is explicit.** `LinuxSandbox::detected` takes the ABI and the namespace answer, so every level from 1 to 7 is tested without the real kernel: below ABI 6 no scope is asked for, and commands are offered only with namespaces. The engine log names the ABI and what holds signals and abstract sockets (`Sandbox::summary`); a refusal says what is missing.
- **Off the runtime:** the probe, finding the program, the workspace and the spawn run on blocking threads.
- **Hermetic:** the host-level `run_command` test waits only for the next event; it had a ten second timeout.

## 2026-12-06 · A PID namespace, shared memory closed, an exact process limit

- **Shared memory and queues.** The seccomp filter refuses System V shared memory, semaphores and message queues, and POSIX message queues, to every command. Without an IPC namespace a command could read and overwrite the person's segments; the namespace was the only barrier.
- **A PID namespace**, with the user, network and IPC ones. The command is the first process of its own namespace: it can name, and so signal, only what it started, and the kernel kills what it leaves behind when it ends. One process of the backend waits outside the namespace and ends as the command ended, by exit code or by signal.
- **`confines_signals()`** is true with namespaces or with Landlock ABI 6. So the engine now offers commands on a kernel older than 6.12 when it allows unprivileged namespaces, and that path is tested on such a kernel.
- **The process limit is exact with namespaces.** Limits are now set inside the user namespace. Set before it, the kernel checked the limit against everything the person runs. The test holds more threads outside the command than the limit, and the command still fills its own count to the limit exactly.
- **Limits, priority and scheduling of another process** are refused (`prlimit64`, `setpriority`, `ioprio_set`, `sched_setscheduler`, `sched_setparam`, `sched_setattr`, `sched_setaffinity` work on the caller alone). The kernel lets a process do these to any other of the same user, and a lowered CPU limit kills like a signal.
- **Tests:**
  - The seccomp program is run in the unit tests as the kernel runs it, so its decisions are checked on every machine.
  - The kernel tests fail on a kernel without Landlock; they used to pass by doing nothing.
  - No kernel test uses a timer or a TCP listener. `run_command`'s deadline is an injected timer (`AgentCommands::with_timer`).
- **Changed for a command in a PID namespace:** as the namespace's first process, it is not killed by a signal it or its children send it while it has no handler for it, and a file over the size limit fails the write with `EFBIG`.

## 2026-12-04 · First version

- **A new crate, `sandbox`:** one `Sandbox` trait and one `Policy` (read paths, write paths, network on or off, a `ChildEnv`, resource limits; `kill` ends the command's process group). A backend that cannot enforce the policy refuses to spawn. Design: [sandbox.md](sandbox.md).
- **Linux:** Landlock (files, TCP, and from ABI 6 the signal and abstract-socket scopes), seccomp (no sockets with the network off, no namespace, group, mount, trace, module, BPF or io_uring calls), and user, network and IPC namespaces when the kernel allows them unprivileged. Tested against the real kernel, with and without namespaces.
- **Mac:** a Seatbelt profile generated from the policy, with paths passed as parameters, run through the system's sandbox launcher. It compiles for `aarch64-apple-darwin` and the profile is unit-tested. It has not run on a Mac yet.
- **Then:** seccomp refuses `clone` with namespace flags and `clone3` (`ENOSYS`); `output` and `wait` end the group once the command exits, so nothing left behind holds the pipes open, and never signal that id again; `truncated` survives a timeout. Each is tested. Then: a timed-out `output` never signals a group it already reaped, `platform()` offers no Windows backend, and the deadline test needs no timer.
- **Then:** no `setsid` or `setpgid`; of `/proc`, only system-wide files and the command's own `/proc/<pid>`; `confines_signals()` false below ABI 6 (since changed, above). Tested.
- **Then:**
  - The engine offers `run_command` only when the backend confines signals and holds the command in its process group (`AgentCommands::contained`). That was Linux with Landlock ABI 6 or later (since widened, above). The Mac backend is refused, and the log says why.
  - A command keeps the name it was given as `argv[0]`; the canonical path is what runs.
  - Each process of a command may hold 4 GiB (the data limit on Linux, so reserved address space does not count), and a command may have 4096 processes and threads. On Linux a command is what the kernel kills first when memory runs out. A limit above the engine's own hard limit is lowered to it.
  - A host-level test: a session whose preset allows `run_command` is offered it, the call waits for the person, and nothing spawns until they allow it. It also showed that the built-in chat preset does not list the tool, so chat sessions are not offered it yet. That needs `run_command` in the harness's chat preset.
  - The `run_command` test runs the test binary itself, not installed programs.
- **Windows:** a stub that refuses every spawn; the AppContainer and Job Object design is in its TODOs.
- **`run_command`**, an agent tool behind `ISONOMIC_AGENT_SANDBOX=on`. It declares `ExecutesCode`, so the person approves each run. Each session works in `<capsule>/agents/workspaces/<session>`, with the network off. Off, or without a backend that holds a command, sessions are offered nothing that runs commands.
