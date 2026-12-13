# Engine core and supervisor: status

Newest first. Every deviation and deferral is recorded here.

## 2026-12-09 · Supervisor and engine core: state changes run to their end, stale pid files, a shared run folder others can only read

- **A service's state change runs to its end:** its registry row is written and then its state published in a task of its own, in the order the changes were asked for, so a caller that stops waiting mid-write no longer leaves the row written and the state untold (`supervisor/src/state.rs`).
- **A pid file dated after now is stale:** when the clock was set back, a left-behind pid file is not taken as this engine's services' (`orphan::started_by`).
- **A new durable file counts as saved once it is linked in place:** removing its part file or syncing its folder after that is logged when it fails, never returned, so a retry cannot save it twice (`durable::create_new`).
- **A shared run folder others can only read or enter** (0755, 0711) is set to 0700 through the handle already open; one others can write to, or with special mode bits, is still refused and left as it is, and the message names which (`private::require_user_only_dir`).
- **Behaviour changes in modules brought over earlier:** the shared run folder above (tightened rather than refused when others can only read it); a dated-ahead pid file is not stopped as a leftover.
- **Tested:** `state_tests.rs` (a change whose caller is dropped mid-write is published before the next is written), `orphan.rs`, `durable.rs`, `private.rs`, `paths.rs` (now inside its own temporary folder).


## 2026-12-09 · Supervisor and engine core: the vector database's port on macOS, the short run folder, user-only files

- **On macOS too, the vector database counts as ready only once it holds its port itself.** The child's open files are listed and each socket described by the system (`proc_pidinfo`, `proc_pidfdinfo`; `crates/supervisor/src/listener_mac.rs`); one must be a TCP listener on the port. The system's socket description is declared with the layout of the system headers, checked when the crate is built on every platform. A child whose files cannot be looked at is no longer taken as ready on Linux or macOS. The readiness probe carries no key, and nothing else is sent to the port before the check passes.
- **The short run folder in the shared temporary folder** (used when the Capsule's path is too deep for a socket path) is looked at without following a link, and one found there already must be a real folder of this user's with mode 0700; otherwise the engine refuses to start and leaves it as it is (`CapsulePaths::create_dirs`, `private::require_user_only_dir`). The run folder inside the Capsule is still made user-only, as before.
- **The registry, logs and reports are the user's only:** `registry.db` is created with mode 0600 before it is first opened, so its journal files take the same mode; the engine's and each service's log files are created 0600 and their folders 0700; files written with `durable::write` and `durable::create_new` (reports, the Capsule marker, saved sign-ins) are 0600, with any folder they make 0700 (`capsule_core::private`). Files from older installs keep their modes: only new files are owner-only.
- **Behaviour changes in modules brought over earlier:** an open or linked short run folder is refused rather than tightened; new log, registry and durable files and folders are user-only; on macOS the listener check above.
- **Tested:** `private.rs` (new folders and files are user-only, an open folder or a link is refused and left as it is), `paths.rs` (the short run folder: made user-only, then refused when opened up or replaced by a link), `log.rs`, `durable.rs`, `store_tests.rs` (the registry and its journal are 0600), `listener_mac.rs` (only a TCP listener names its port), `listener.rs` (its holder check now also runs on macOS).

## 2026-12-09 · Supervisor and engine core: leftovers, stops, logs and the RAM ledger

- **A leftover service is stopped only if it is ours.** A pid file outlives a crash or a power loss, so after the computer restarts its pid may name the person's own server of the same name. A process now counts only if it also started no later than its pid file was last written (`orphan.rs`; start time from `/proc/<pid>/stat` and the boot time, or `proc_pidinfo` on a Mac). The same rule covers the database's own `postmaster.pid`.
- **A deliberate stop kills the helpers a leader left behind:** once the group leader has exited, one `SIGKILL` goes to its process group if anything is still in it, without waiting out the grace (`terminate_group`).
- **A line of a service's output is cut at 16 KiB** (`spawn::LINE_CAP`) and marked `[line cut]`; the rest of it is dropped, so output without newlines cannot grow the engine's memory.
- **A service starts in its own data folder**, never the engine's working directory, so files a service writes where it starts stay inside the Capsule.
- **State changes write the registry row on a blocking thread:** `set_state` is async and awaits the write before it publishes, still under the control lock, so the order (registry, then watch) is unchanged and no runtime thread waits on the disk. The restart window's lock recovers from a poisoned lock instead of panicking.
- **The engine log reopens itself:** a rotation whose reopen failed (no file handles, a full disk) no longer stops the log for the run; the next line tries again.
- **RAM ledger:** a reservation's limit is kept to the nanosecond (one under a second no longer ends at the next read) and is measured on a monotonic clock, `Clock::monotonic` (a new method of the clock seam; `ManualClock` answers the seconds it was set to), so setting the wall clock forward drops no reservation. The `starting` probes are asked outside the ledger's lock, so a probe may read the ledger; a probe already being asked counts as still starting.
- **Behaviour changes in modules brought over earlier:** the pid-file rule, the group kill after the leader exits, the line cap, the working directory, the log's reopen and the ledger's timing, all above.
- **Tested:** `recovery_tests.rs` (a helper that ignores the stop signal is gone after a stop with an hour's grace; a service reports its working directory as its data folder), `pump_tests.rs` (a line three times the cap is cut, one just under it is whole), `service_tests.rs` (a reused pid of the same program whose start is after its pid file's time is left running), `orphan.rs` (this process's start time), `log.rs` (a failed open is tried again at the next line), `ram_ledger_tests.rs` (half a second still holds until a second has passed; a wall clock a day ahead drops nothing; a probe that reads the ledger answers).

## 2026-12-09 · Engine core: `capsule.json` is written durably, and killed writes leave no part files

- **`capsule.json` is written with `capsule_core::durable::write`**: the part file and the folder are synced, so a power cut on a new Capsule cannot lose the marker and with it the Capsule ID. The part file an earlier build left (`capsule.json.part`) is removed after the write.
- **A durable write sweeps the target's old part files first**: those named for a process that is no longer running, so a write killed mid-way leaves nothing behind for ever. A part file of this process or of a running one is not touched. `durable::sync_folder` is the folder sync, for callers that rename or link on their own.
- **Tested:** `durable.rs` (a dead writer's part file goes; a running one's, this process's and another target's stay) and `format.rs` (a killed write's part files, new and old names, are gone after open, and the Capsule ID is kept).

## 2026-12-09 · Supervisor: a lazy start holds its memory while it starts

- **A gated tier-2 service reserves its memory in the RAM ledger for as long as it starts** (`Stack::ensure_started`, `crates/supervisor/src/stack.rs`). It used to ask the ledger only as a plain gate: checked against what is free less what is reserved, but reserving nothing itself, so two lazy starts, or one beside a model load, could each pass and together ask for more memory than the machine has. Admission and reservation are now one step, under the ledger's lock, as a model worker's start already was.
- **`Stack::with_ledger(Arc<RamLedger>)`** takes the engine's one ledger, the one the model gateway reserves through, so lazy starts and model loads are counted against each other; the engine's stack is made with it (`bin/isonomic-capsule/src/memory.rs`). `Stack::with_gate` still works and makes a ledger of the stack's own over the gate.
- **The reservation follows the service's state, not its caller.** It stands while the service is Starting and ends when the state moves on: Healthy (the system's own reading shows the memory from then on), Stopped or Degraded (the start failed or was stopped), or at the start's time limit plus 30 seconds. A caller that stops waiting ends neither the start, which runs on in its own task, nor the reservation. A start refused at once, without its state moving, gives its reservation up when it answers.
- **One probe for both reservations:** `capsule_core::while_starting(watch, starting)` answers "still starting" from a state watch's moves since the reservation; the model gateway's worker gate now uses it in place of its own copy, unchanged in behaviour.
- **Unchanged:** `ServiceSupervisor` (it already had `subscribe`), the monitor's restarts, tier 3, and the vector database, which declares no memory footprint and is not asked.
- **Tested** (`crates/supervisor/src/reserve_tests.rs`, manual clock, fixed machine, a readiness probe the test holds): two gated services that each fit alone, where the second is refused with the numbers while the first starts; a gated start and a model reservation refusing each other; the reservation ending on Healthy, on a failed start and at the time limit; a start whose caller gave up keeping its reservation until it is healthy; a start refused before it begins ending its reservation at once. In the engine (`memory.rs` tests), a service still starting is counted against a model, as a model still starting already was against a service. The ledger's stress test now checks two reserving starts at once, exactly one admitted.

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
- *Which first starts are retried?* Only an exit or a timeout, and only on the core tiers. A spawn that fails (a missing binary, a config file that cannot be written) is not retried, as a respawn that fails is not. A lazy service is never retried unasked: its next caller asks again, and the RAM ledger is consulted first.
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

Older entries (14 to 16 Nov 2026): [engine-supervisor-earlier.md](engine-supervisor-earlier.md).
