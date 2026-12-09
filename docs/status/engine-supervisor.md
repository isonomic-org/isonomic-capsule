# Engine core and supervisor: status

Newest first. Every deviation and deferral is recorded here.

## 2026-12-09 · Supervisor: socket folders, pid files and the vector database's port

A change to ported code under rule 10; what changes is only what follows, and the ported tests are unchanged.

- **One helper for user-only folders and files** (`capsule_core::private`): a folder is made with mode 0700, opened without following a link, checked to be a directory of this user's, and set to 0700 through that handle; a file is opened without following a link and must be a plain file of this user's. The run directory already worked this way and now uses it.
- **The cache's and the database's socket folders (`run/<name>`) and the vector database's data folder** use it: a link, a file or another user's folder in their place is refused and left as it is, where its mode used to be changed through the link. That service then does not start; the refusal is in its error.
- **Pid files are written and read without following a link** (`vector.pid`, and the database's own `postmaster.pid` when it is read). A link in place of one is not written through and names no pid. A pid file is now user-only (0600).
- **The vector database counts as ready only once it holds its port itself.** It has no Unix-socket listener, so the engine picks a loopback port just before each start. An answer on that port now counts only when the child is seen listening on it (`ServiceConfig::port_held_by_child`, `crates/supervisor/src/listener.rs`); until then the start keeps waiting, says so once in the service's log, and ends on its usual timeout, exit or stop. No other service changes. **Where it stops:** the check uses the system's socket table and is made on Linux. On macOS there is no such lookup through the interfaces the engine uses, so an answer is taken as before; there, a program of another local user could still take the port in the moment between the pick and the start. Passing a bound socket to the service, or a Unix socket, would close it and needs the service to support one.
- **Tested:** a link in place of `run/cache`, `run/postgres` and a pid file refused with what it points at untouched; a service whose port another program answers on stays Starting and stops cleanly, while one that does not ask takes the answer (`tests/held_port.rs`); the vector database through a real start, restart and stop with the check on (`tests/vector_service.rs`).

## 2026-12-06 · Supervisor: seven fixes to the ported lifecycle

A change to ported code, approved by Omar under rule 10 as one change. **His approval explicitly covers the behaviour that goes beyond a straight port:** the retries of a failed first start, a second `start` that joins a restart under way, and the new `ServiceError::Stopped`. The ported tests are kept unchanged; the new ones are beside them in `crates/supervisor/src/`.

- **A failed spawn returns to Stopped.** It left the service at Starting for good.
- **The log pump is lossy, not fatal.** Output is read by bytes and bytes that are not UTF-8 are replaced. The pump used to stop at the first such line and close the pipe, so the child's next write could end it with SIGPIPE. After a read error it still says so, then keeps draining.
- **The backoff starts over after a healthy run.** The step counter never reset, so a service that crashed once a week ended up waiting 60 s every time. A run that stayed healthy for `ServiceConfig::backoff_reset_after` resets it.
- **A start that fails cleans up.** The child is reaped, its guardian stood down and its pid note removed, whether it exited, timed out or was stopped.
- **A timeout and a hang kill the whole process group.** Both killed the leader only, leaving its children holding the port and the data.
- **A stop never waits behind a start.** The control lock was held through reaping an earlier engine's service, spawning and the whole readiness wait (up to the start timeout), so Quit waited. It is now held only for the moments that read or change the pid, the generation and the state. A separate lock keeps starts one at a time. The readiness wait ends when the child exits or a stop comes, without waiting for the probe in flight to answer or time out (2 s by default). The stop then waits only for the child to exit, which it checks every 50 ms. A start that is stopped answers the new `ServiceError::Stopped`.
- **A failed first start is retried** when `ServiceConfig::retry_first_start` is set, which `Stack` does for tiers 0 and 1. `start` still returns the first failure at once; the monitor then treats it as a crash: counted in the breaker window, backed off, retried, Degraded after more than five in ten minutes.

**Open choices (the safer one each time)**

- *How long is a healthy run?* The breaker window, 10 minutes. The backoff forgets a crash when the breaker does, and a service that crashes every few minutes keeps its long waits.
- *Which first starts are retried?* Only an exit or a timeout, and only on the core tiers. A spawn that fails (a missing binary, a config file that cannot be written) is not retried, as a respawn that fails is not. A lazy service is never retried unasked: its next caller asks again, and the RAM gate is consulted first.
- *A start while the monitor is restarting the service* now waits for that restart and takes its outcome. It used to launch a second child beside the monitor's. With retries this would have become common, so it is closed here.
- *A stop that overlaps a newer start* no longer overwrites that start's state or pid note.

**Added since, to the same change**

- **A crashed child's pid and group number are forgotten as soon as it is reaped,** before the backoff. They stayed set through it, so a stop, a drop or the hang probe could signal a number the system had given to something else.
- **A stop ends the monitor's backoff at once.** The monitor used to sleep the backoff out (up to 60 s) before it noticed. The restart the stop cut short is still counted, as before.
- **The stack waits for a core service through its retries.** `Stack::start_tier_0_1` took the first failure as its answer, so the engine logged "core services did not start" and recorded no cold start even when the retry came up. It now answers with the retries' outcome: started, in the time it took, or Degraded. `ServiceSupervisor::start` itself still returns the first failure at once.
- **Quit during the core start.** The engine starts the core tiers beside its wait for a stop. A start that has not settled 30 s after the stop is given up, and the services are then stopped by tier.
- **A start that is given up cuts nothing off half way.** A first start runs in a task of its own. When its caller stops waiting, the launch goes on to its end, the next `start` waits for it and launches nothing, and a stop ends it like any other. Before, the child was killed with its pid, guardian and state left behind. `Stack::start_tier_0_1` runs tier 1 inside its own wait, so giving it up starts nothing more.
- **The hang probe ends with its service.** It used to sleep on until its next interval (30 s) after a stop.
- **No timer decides a new test.** The fake protocol server is switched by the test (answer, refuse, hold a probe), and a probe has an hour to time out. A service that is not ready yet has its probe held and answered when the test opens the gate. The hang probe runs when the test asks, not on an interval. A helper process's death is the end of a fifo it holds. A wait is for the thing itself, giving way to other tasks meanwhile. The limits left on those waits only end a test that has already failed. The ported tests in `service_tests.rs` and `stack_tests.rs` keep their short intervals, unchanged.
- **New tests,** by file:
  - `recovery_tests.rs`: a failed spawn, a start that exits (also with its probe held), a start timeout and a hang with a helper in the group, a stop during a start whose probe is held, both backoff cases.
  - `retry_tests.rs`: a retried first start, a start that joins a restart (seen joining, with the launch count checked before the service is ready), the breaker, the stack's wait on a retry that succeeds and on retries that all fail.
  - `overlap_tests.rs`: a stop during the backoff, during the monitor's re-probe, and still waiting for its child when a newer start is up.
  - `cancel_tests.rs`: a core start given up in tier 0's readiness wait (tier 1 is never started), tier-1 starts given up and run into the shutdown, a shutdown while tier 1 is still starting, a start after one that was given up.
  - `pump_tests.rs`: output that is not UTF-8 (unit and through a real child), a read error that is logged with the rest drained, a second error that ends the drain.

**Not changed:** the breaker's numbers, the backoff schedule, the stop signal and grace, and a child that exits leaving others in its group (they are left, as before; the group's number may no longer be its own).

## 2026-11-16 · Supervisor: nothing a service runs outlives the engine

- **A guardian beside every supervised service** (the database, the cache, and the lazy tier's services), an approved change to ported behaviour (rule 10).
  - It is a small shell reading a pipe that only the engine holds. The kernel closes the pipe when the engine dies, however it dies. The guardian then stops the service as a deliberate stop would: the service's own stop signal first (SIGINT for the database, its fast shutdown with a clean checkpoint), and a hard kill once the stop grace has passed.
  - A deliberate stop never wakes it. The monitor disarms a child's guardian once it reaps that child, and disarming kills the shell before the pipe closes. So a guardian never signals a process group whose number may be reused.
  - This is the same design as the model server's guardian in isonomic-inference.
- **Measured on a real PostgreSQL** with the first engine a child killed by SIGKILL: its database stopped 1.2 s later, cleanly (no `postmaster.pid` left, so no crash recovery on the next start), and the next engine started its own.
- **Reaping stays as the backstop** for a guardian that died too. Both reaping tests now kill the guardian first, found by the process group in its arguments, never by name.
- Tests: three for the guardian (stopped with the stop signal, killed after the grace when the signal is ignored, disarming leaves the service alone), and the three real-database cases in `crates/supervisor/tests/orphan_database.rs` (opt-in).

## 2026-11-16 · Engine core: a Capsule made by one build opens in the next

- **The marker.** `capsule.json` names the data format (1), who made the Capsule and who last opened it. The engine checks it before it opens anything else (`capsule_core::format::open`):
  - no marker: format 1 is written (every Capsule from before markers is format 1);
  - an older format: migrated (none yet);
  - a newer one: refused in plain words, with nothing changed.
- **The database.** The bundled database's data directory must be this build's major version (18, from its own `PG_VERSION`), else it is refused the same way.
- **What is versioned**, and what a change to it requires, is in [docs/capsule-format.md](capsule-format.md): the registry's tables, the harness's per-event schema revision, the token key (never changes), the models folder (by the manifest's file names) and the database's major version.
- **Tested** with a format 1 Capsule kept as text (`crates/agents/tests/fixtures/capsule-format-1/`) and opened by this engine (`older_capsule.rs`). Chat's old token works without a new grant, and its session is listed with its title. Its log reads back, and the session takes a new message.
- [docs/uninstall.md](uninstall.md) says in plain words what Isonomic puts where on a Mac and how to remove it, keeping the data or not.
- The engine's version moves from 0.0.1 to 0.9.0, the app's numbering for test builds, so the marker names the same version the app does.
- Pins: isonomic-sdk `439a069` (only its `UI_REF` moved), `UI_REF` `2e3116b`, the components that passed QA. The harness stays at `ae4f1a7`.

## 2026-11-15 · Engine core: the memory gate reads macOS as macOS counts memory

- Found on the 16 GB Intel Mac in ordinary use: the gate refused Qwen3.5 2B and even the 0.5 GB model, twice in four runs. It read 1.0 to 1.6 GB available while the Mac had about 160 MB free but 5.5 GB of inactive pages, which macOS hands out on demand, and its pressure was normal. On top of that it added a fixed 2 GB headroom, more than the models themselves.
- **Reading (`capsule_core::memory`):** on macOS, available is now free plus inactive plus speculative pages from the kernel's own VM statistics (`host_statistics64`). Purgeable pages are not added, because they already sit in the active or inactive queues. The system's pressure level is read too (`kern.memorystatus_vm_pressure_level`). Other systems keep their own "available" figure.
- **Gate (ported; changed with approval):**
  - Headroom grows with the model: half its size, and never under 512 MiB.
  - Critical pressure refuses whatever the counts say; a warning alone does not.
  - The refusals say in plain words what to do: close some apps or browser tabs and try again, or choose a smaller model. The amounts are given in GB. The remote provider is no longer suggested (V1 is local only).
- **Tests:** the Mac's exact page counts now admit both models; the earlier figures still refuse the 2B model in plain words; the pressure cases; the headroom rule. The ported tests are kept and adapted. Cross-checked for both Mac targets with clippy.
- To see what the gate sees on a machine: `cargo run -q -p capsule-core --example memory_check`.

## 2026-11-15 (later) · A second engine, quoted paths, left-behind services (isonomic-capsule PRs #21 to #23)

- A second engine for the same Capsule exits 0 instead of failing (#21), so the login agent doesn't restart a duplicate in a loop.
- Services left running by a killed engine are stopped before the next engine starts its own (#23). `ServiceConfig::pid_file` (opt-in; ported behaviour unchanged): every spawn notes the pid, a deliberate stop removes it, and start stops whatever it names, if alive and running a program of the same name, with the service's stop signal and grace. PostgreSQL and the cache have pid files in the run directory. This closes the "still-running orphan" deferral below.
- Measured on the Intel Mac through the login agent: `kill -9` on the engine to both services healthy, 5.1 s.


## 2026-11-15 · Profiles applied, the lazy tier and the RAM gate (isonomic-capsule PRs #17, #19, #20)

**Built**

- Profiles drive configuration (#17): the engine picks one at start (detected from total memory, or `ISONOMIC_PROFILE`; an unreadable override is logged and a fresh probe used) and renders it into each service's config: database buffers and cache memory per the table. The log line says which profile and why.
- The lazy tier (#19): `Stack::ensure_started` starts a tier-2 service on first use. Concurrent callers share one start; a failed start reaches every caller that waited on it, and the next call tries again. A tier-2 service that hasn't started is left out of `system.status`, so it doesn't hold the light off green.
- The RAM gate (#20), carried over from the earlier build with its tests: the profile ceiling first (4 GiB Low, 10 GiB Standard, none on High), then free memory plus 2 GiB headroom. The refusal has the SDK's `memory` error fields and points to a smaller model or a remote one. A tier-2 service registered with a footprint is checked before every start; a refusal starts nothing. A gated service with no gate is refused, not started unchecked.

**Decision: one gate.** The inference workspace declares the same seam and ships only a fixed-budget gate for tests, leaving the hardware-aware gate to the engine. So the engine's gate is the only real one; the model gateway adapts it to the inference trait when it takes that dependency.

**Deviations**

- `Stack::aggregate_state` keeps its ported behaviour (an idle tier-2 service counts as stopped). The broker filters idle lazy services out of the status instead.
- The stack tests count launches from the supervisor's log, not from the stand-in script: on the Intel Mac a freshly written script can miss a whole two-second start (the first-run hold noted below).

**Deferred**

- Model workers behind the gate, and a refusal on the wire (`insufficient_memory`): the model gateway, with the SDK's R2. **Done since:** #28.
- The other profile rows (model idle unload, apps kept loaded) have values but no consumer yet.
- Pausing dependents and the consumer-reported probe trigger, unchanged from below.

## 2026-11-14 (later) · Startup probe ramp; Mac results (isonomic-capsule PRs #1 to #3)

**Changed, with Omar's approval** (PR #3)

- While a service starts, readiness probes begin 50 ms apart and double up to the configured interval (5 s), instead of waiting the full interval after the first miss. This applies to the first start and to restarts. The spec's health line is updated to match.

| Measured on the Intel test Mac, real PostgreSQL 18.4 | Before | After |
| --- | --- | --- |
| Cold start | 5.0 s | about 0.2 s |
| Force-kill to healthy | 6.1 s | 1.8 to 2.7 s |

Recovery is now mostly the 1 s restart backoff plus PostgreSQL's own crash recovery.

**Found on the Mac and fixed**

- macOS holds the first run of a brand-new script for 9 to 15 s on the test machine. A ported test that waited a fixed 300 ms failed there; it now waits for the log line itself, up to 90 s.
- The log pump stopped without a trace on a read error. It now writes the error into the service's log.

**Verified**

- 75 tests on Linux and on the Intel Mac; CI green on Linux and macOS for PRs #1 and #2.
- One unexplained failure in one Mac run after the ramp change; it did not reproduce in six further runs.

**Deferred**, unchanged from below.

## 2026-11-14 · Ported and extended

**Built**

- `capsule-core`: service states and tiers, the Capsule directory layout, engine config, an injectable clock, the hardware trait and profiles.
- `supervisor`: service lifecycle, crash monitor, hang probe, circuit breaker, log sink and startup stack, carried over with behaviour unchanged and their tests ported.
- New: every child's environment is built from an allow-list (`ChildEnv`). The environment is cleared at spawn and only declared variables are set. The baseline is a fixed `PATH`, the C locale and UTC. A test proves database, loader and home variables set on the engine never reach a child.
- New: a service can listen on a Unix socket (`Endpoint::Unix`). Templates gained `{socket}` and `{socket_dir}`. Every probe runs over either kind of endpoint.
- The Capsule layout keeps socket paths under the OS limit: sockets live in `<root>/run`, or in a short per-user directory under `/tmp` when the root is too deep. The run directory is user-only and one owned by another user is refused.

**Deviations**

- `service.rs` is split into `service.rs`, `spawn.rs` and `monitor.rs` to keep every file under 20 KB. No behaviour change.
- Hardware profiles live in `capsule-core::hardware`, not under `supervisor` as section 4.1 lists. The hardware trait lives in `capsule-core`, and the two belong together.
- `ServiceSupervisor::addr()` is now `endpoint()`, and `start()` returns an `Endpoint` instead of a socket address.
- Not ported: the service definitions for the cache, object storage and proxy, the model supervisor, the model downloader, the RAM gate and the routing module. They are out of scope for Milestone 0 or dropped by the design.

**Deferred**

- Pausing dependents when a service degrades: tier 3 does not exist yet.
- The probe trigger "immediately when a consumer reports an error": needs the broker to accept such reports.
- The RAM gate: lands with the model gateway. **Done since:** #28, and reading macOS memory in #52.
