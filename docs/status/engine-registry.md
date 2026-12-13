# Registry: status

Newest first.

## 2026-12-09 · A registry stop is counted when the run folder cannot be written

- **A fallback count** (`failures::record`): when `run/registry-check.failures` cannot be written, the stop is counted in `<root>/registry-check.last-stop` by time alone, every stop as the same failure whatever its key, so the starts still wait longer and reports stay few. A start that gets past the check clears both.
- **A damaged count file** whose report total is negative counts as no reports yet (before: as the most, so none were written).
- Tests: `failures::tests` (the fallback, the negative total), `set_aside::tests::a_link_to_no_folder_at_unreadable_is_not_followed_and_nothing_moves`.

## 2026-12-09 · A registry stop is counted on what failed, not on its message

- **One key per failure** (`CheckError::key`, `crates/registry/src/check_error.rs`): the case (not begun, unfinished), the folder or copy, the error's kind and its text, with every set-aside stamp and copy number (`registry-<stamp>-<n>.db`, "set aside at <stamp>") taken out. `run/registry-check.failures` counts on that key; the message shown in the log and the report is unchanged and still names the files of the moment. Before, a set-aside that could not begin named a new copy each second, so every start counted as the first: no pacing, and a report each time. A count written by the earlier build starts again at 1.
- **At most 10 reports for one failure** (`failures::MOST_REPORTS`): on the 1st, 2nd, 4th, 8th, ... start of a run, and no more than 10 in all for the same key, even across runs split by an hour without starts, until a start gets past the check (which clears the count) or the failure changes.
- **A file where `unreadable/` goes** is named: "`<capsule>/unreadable` is not a folder" (or "is a link to no folder"), instead of an operating system error.
- **Tested** (`start.rs`, `failures.rs`, `check_error.rs`; manual clock): a mark that cannot be written, two and three starts a second apart, counts 2 and 3 with two reports; the same for an unfinished move named for its second, and a start past it clears the count; three weeks of starts write 10 reports; a file at `unreadable/` is named as not a folder and counted; keys of the same failure at other stamps are equal, of another step or kind differ.

## 2026-12-09 · Setting a damaged registry aside: only damage, only once the lock is held, and finished after a crash

- **The engine takes its lock first** (`bin/isonomic-capsule/src/main.rs`): the socket and `engine.lock` are bound before the Capsule's format check, the registry check and `Store::open`. A second engine started while one runs exits as "already running" without reading, judging or moving the first one's files, and without rewriting `capsule.json`.
- **Only damage counts** (`registry::check::inspect`): SQLite saying "corrupt" or "not a database", or a quick check other than `ok`. A registry that is busy past the busy timeout, or that cannot be opened at all, is `CheckError::NotChecked`: the engine logs it and carries on, and the file stays where it is. `damage` answers `None` for those.
- **An unfinished set-aside stops the start** (`CheckError::Unfinished`, `bin/isonomic-capsule/src/start.rs`): once its mark is on disk, a set-aside that fails leaves the mark, and the engine exits before the store opens anything, so it takes no data the next start's salvage would replace. A failure right after the mark is written counts as begun too. One before it is `CheckError::NotBegun`: the registry is known damaged, nothing moved, and the engine stops the same way rather than open or write into it (a full disk, `unreadable/` not writable, no free name). `NotChecked` (busy, unopenable) is logged and the start carries on.
  - **The message names the files** (each step's error says what it was moving, writing or syncing, from and to) and says what to do: check the permissions and free space of `<capsule>/unreadable`, or, for a set-aside already begun, move `registry-<stamp>.db*` out of the way. A full disk while copying (`StorageFull`) is unfinished too, with "free some space".
  - **It is a problem report** (`service_failed`, component: the service `registry`, with the count as its restarts) for the window, on the first such start and then on the 2nd, 4th, 8th, ...
  - **Restarts are paced** (`bin/isonomic-capsule/src/failures.rs`): identical failures in a row are counted in `run/registry-check.failures` by the injected clock (a new run after an hour); the first three exit at once, then each waits 30 s, doubling up to 10 min, before it exits with code 75. The socket is removed before the wait; a stop signal ends it and the engine exits with 0, a deliberate stop. A start that gets past the check clears the count. What the login item should set: [Packaging](packaging.md).
- **A second set-aside in the same second** takes `registry-<stamp>-1.db` (then `-2`, ...) and never touches the first copy. Marks left by crashes are finished by stamp, then by that number.
- **Crash safe and resumed** (`crates/registry/src/set_aside.rs`). A mark, `unreadable/registry-<stamp>.db.salvaging`, holding why the file failed, is written first; the `-wal`, `-shm` and `-journal` files move before the database, and both folders are synced; what can be read is copied into `registry.db.salvage`, renamed into place only once whole; the mark goes last. At start, before the check, any mark left behind is finished from where it stopped: moves completed, salvage done again from the set-aside copy. Copies set aside by earlier builds have no mark and are left alone, since the engine has since run on the registry made from them.
- **A salvage that fails says so** (`Salvage::failed`): the message says copying failed and why, not that nothing could be read; a new registry is started and the set-aside copy is kept. `salvage::salvage` returns that error instead of an empty result.
- **Rows after a long run of deleted ones come back** (`salvage.rs`): an absent rowid asks for the next rowid that is there and goes on from it. The 10 000-key limit now applies only to reads that fail, or where the next rowid cannot be found. The walk starts at the lowest rowid when that is below 1 and stops at the largest one there can be, never past it.
- **Tables without rowids are copied** (other than chats' events, read per chat as before): one row at a time in primary key order, forward from the first key and, past a failed read, back from the last one. Rows between two failed reads have no count, so the table is listed in `uncounted`. Used one-use approvals (`id_approvals_used`) used to come back empty, so they could have been accepted again until they expired.
- **Tested:** `registry/tests/kill_mid_set_aside.rs` kills a child with SIGKILL at each step (marked, each file moved, in the older journal mode and in WAL mode, both aside, mid-copy, copy whole, in place) and checks that the next start brings back every chat and approval, keeps the damaged files byte for byte and leaves nothing half-done; a fault after the move or once in place leaves the mark for the next start; a fault right after the mark is written is unfinished, not "not checked"; a full disk while copying waits for the next start; a blocked move names the path in the way; a set-aside under a `-1` name is resumed; a second set-aside in one second gets a name of its own; a copy without a mark is left alone. `isonomic-capsule/tests/unfinished_set_aside.rs`: an engine whose set-aside cannot finish exits with 75, names the blocked path and the folder to check, writes one problem report, removes its socket and leaves the registry unopened. `isonomic-capsule/tests/damaged_not_set_aside.rs`: a damaged registry with a file where `unreadable/` must go stops the engine with 75, names the folder, writes one report and leaves the registry unopened. `failures.rs`: counts, runs and waits on a manual clock; `start.rs`: a stop signal ends the wait (paused clock, no real waiting). `registry/tests/check_errors.rs`: a registry held in an exclusive transaction in the older journal mode is busy, not set aside; one that cannot be opened stays put; a failed salvage is reported as one. `registry/tests/salvage.rs`: 12 000 chats, the first 11 000 deleted, the index root spoiled: all 1 000 come back; chats at rowid `i64::MAX` and below 1 come back; used one-use approvals come back whole, and with one of their pages spoiled, both ends come back and the table is reported. `isonomic-capsule/tests/second_engine.rs`: a second engine leaves a registry it would judge damaged, its log and `capsule.json` untouched.

## 2026-12-06 · Schema step 2: linked folders, kit switches and their grants

- **Three more tables are the store's:** `id_folders`, `id_kit_switches` and `id_kit_grants`, what the person lets each app's sessions reach. They are step 2 of the schema list, in Capsule format 1: the step only adds tables. A registry from a build that made them itself is adopted with its rows.
- **The permissions service uses the store** (`identity::permissions::store`): one read when it opens, on a reader thread, and every write on the writer thread. It no longer holds a connection of its own, so no SQLite runs on the runtime's threads for it. Forgetting several grants is one transaction.
- **Verified:** the store's tests expect the three tables on a new and on an adopted registry; the permissions tests (`identity/tests/permissions*.rs`, `agents/tests/permissions.rs`) pass unchanged.

## 2026-12-06 · One storage layer: `registry::Store`

**Built**

- **One open.** `Store::open(path)` makes the file if needed, sets the connection up, and runs the schema steps. Opening the same file again in one process returns the same store, so the five crates that keep tables here share one writer. `ServiceRegistry::on`, `GrantStore::on` and `SqliteSessionStore::on` take a store; their `open(path)` still works.
- **Settings, on every open:**
  - `journal_mode=WAL`: a read never waits for the writer. If another process holds the file in the older mode past the busy timeout, this run stays in that mode and the engine logs it.
  - `synchronous=FULL`: a commit is on disk before its call returns. The review suggested `NORMAL`, which can lose the last commits in a power cut; that needs a decision and a timing on the Intel Mac first.
  - `foreign_keys=ON`: a token must belong to a recorded approval.
  - `busy_timeout` of 5 s on the writer and on each reader.
- **Schema steps** (`store/schema.rs`): an ordered, append-only list; `user_version` counts the steps applied, in one transaction that takes the write lock first. Step 1 is every table of format 1, made only where missing, so a registry from before the store is adopted with its rows. Each step names its Capsule format. A registry at a later step than this build knows is refused and left as it is.
- **Threads.** One `registry-writer` with the only connection that writes; two `registry-reader` threads with read-only connections. A store in memory (tests) has the writer only.
  - `write` and `read` await the answer. On a single-thread runtime (tests, some with a paused clock) they answer in place, so no clock moves while they wait.
  - `write_blocking` and `read_blocking` are for callers that cannot await: the supervisor's state writes, token lookups, the ID's resources, stored files' rows. On the engine's runtime they first hand the worker's other tasks to another thread.
  - A call that panics is an error to its caller; the thread and its connection carry on. This also removes the approvals lock that one panic could poison for every later token check.
  - A write is finished even if its caller stops waiting.
- **Fewer commits.** Each service record is one statement (it was two commits). A session read asks whether the session exists only when its page is empty. Listing sessions uses the index on `app` when an app is named. Statements are prepared once per connection.
- **The check and the salvage follow the journal.** The check opens the file read-write, as the engine does, so SQLite recovers first; it does not fold the write-ahead log away when it closes. A set-aside registry takes its `-journal` with it, and the salvage's working copy has it too. The new registry is made with every table the old one had and at the old one's schema step.

**Verified**

- `registry::store::tests`: the settings on both kinds of connection, the schema version, adoption of an older registry, refusal of a later one, one store per file, read after write, a panicking call, a nested call, eight threads writing at once, which thread SQLite runs on under a runtime.
- `registry::check::tests`: a crash copy taken mid-transaction in the older journal mode fails the old check when read alone, and now passes with its rows back to the last commit; a crash copy in WAL mode passes with its log untouched.
- The format 1 fixture (`agents/tests/older_capsule.rs`) and the salvage tests pass unchanged.

**Open**

- `synchronous=NORMAL`, after a timing on the Intel Mac.
- Outside readers of `registry.db`: none are supported. A reader must go through the engine, or open the file read-write as SQLite's write-ahead log needs.
- Stored files still take one lock per call across all apps (review rank 12).

## 2026-11-16 · Registry: a damaged registry gives back what it still can

- **Before the engine starts on a new registry,** what can still be read from the set-aside copy is copied into it (`registry::salvage`). Order:
  - the chats (`sessions` and their `session_events`);
  - the list of stored files (`blobs`);
  - the approvals (`grants` and `tokens`) and the ID's records;
  - indexes, which are made anew last, so a damaged index costs nothing.
  `services` is not copied: it is rebuilt at start.
- **The set-aside copy is never opened.** The work runs on a throwaway duplicate with its `-wal`, so the latest writes are read too, and the duplicate is removed afterwards.
- **Row by row, by key,** because a damaged page then costs only its own rows:
  - tables with rowids are read one rowid at a time;
  - a chat's events are read one sequence number at a time;
  - a row that fails to read is counted as lost, and a row that is not there was deleted;
  - probes are bounded, so a table whose root is damaged cannot hold up the start.
- **The start message says what came back,** for example "297 chats recovered, 3 could not be read. Approved apps keep their approvals." If nothing in the file could be read, it says so, and that apps must be approved again. In every case it says that data and files are kept, and that what was not recovered stays in the set-aside copy.
- **Checked, on a registry built with the engine's own table definitions:**
  - a damaged header gives back nothing, and says so;
  - one damaged page of the chats table costs only that page's chats, while every approval, every stored file and every recovered chat's history comes back;
  - a damaged page inside one chat's history: that chat comes back with the events on both sides of the page and is reported as missing part of its history, and every other chat is whole;
  - a damaged index costs nothing;
  - in each case the set-aside copy is unchanged byte for byte, no working copy is left, and the new registry passes the check.

## 2026-11-14 · Observed state ported; built locally, not yet on GitHub

**Built**

- The service table carried over: allocated port, lifecycle state, restart count, last-healthy time, and the aggregate status rule.
- New: a `socket` column and `record_socket`, for services that listen on a Unix socket.
- New: the last-healthy stamp comes from an injected clock, so its test no longer reads the wall clock.
- Persist-then-publish is kept where it was: the supervisor writes the registry row before it sends on the state channel. The ported test that caught the original race is included.

**Verified**

- 4 tests, part of the 51 that pass in the engine workspace.

**Deferred**

- Desired state, grants, schedules, app manifests and the audit index. The registry holds observed state only for now. Desired state arrives with the broker, the rest with their milestones.
- A schema version and migrations: needed before the first release that carries real user state. **Done since:** the Capsule format marker and its migration rule (#57, `docs/capsule-format.md`).
