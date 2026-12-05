# Engine status: earlier entries

Newest first. Entries moved here from [docs/status.md](../status.md) to keep that file under the size limit, unchanged.

## 2026-11-16 · Identity: approving the same app again signs nothing

- **The fault the Mac found** (build 0.9.0-143, the self-check's link run). On a scratch Capsule's second start, the window approved Chat again, as every launch does, and the engine answered `identity_unavailable`: "Your computer's key store didn't let Isonomic make your ID (no such key)". So the window had no token for Chat, and Chat never mounted.
- **Why:** the engine's grant step opened the person's signing key before it checked whether the app already held the same grants. A scratch Capsule's in-memory keys are gone after its first run, so that open failed although nothing needed signing.
- **The fix:** the grant step reads the person's ID from the Capsule, and opens the signing key only when grants must be signed: a new app, or changed capabilities. Approving the same app again, on any Capsule, no longer touches the key store at all. On a real Mac with an unsigned build, this also spares a keychain access at every launch.
- **When signing is needed and the key is not there,** the engine now says so plainly instead of the misleading "didn't let Isonomic make your ID": "Your computer's key store doesn't have the key that signs for your Isonomic ID (…), so Isonomic can't approve a new app with it. Nothing was changed." The wire code is unchanged.
- **Checked** (the engine on an empty in-memory store, as a restart leaves it):
  - the same ID is read from the Capsule;
  - the same approval succeeds;
  - Chat's data calls pass the check;
  - a new app's approval is refused with the plain message.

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

## 2026-11-16 · Engine core and broker: a damaged registry is set aside; the socket under hostile input

- **A damaged `registry.db` no longer stops the engine.** Before anything opens it, the engine runs SQLite's `quick_check` (`registry::check`). The check opens the file read-only and immutable, so it writes nothing and leaves `-wal` and `-shm` as they were.
- **When the file fails the check,** it is moved whole, never deleted, into the Capsule's `unreadable/` folder, as `registry-<UTC stamp>.db` with its `-wal` and `-shm` beside it. The engine then starts with an empty registry and logs plainly what that means:
  - apps must be approved again;
  - their data in the database and their files are kept;
  - the chats from before stay in the set-aside copy and are not shown.
  Re-approval gives an app the same token, since tokens are derived from `token.key`.
- **The socket under hostile input** (`crates/agents/tests/wire_fuzz.rs`). The test engine is sent:
  - random bytes before any greeting;
  - lengths of 0, 1, just over the limit and `u32::MAX`;
  - a frame cut short and held open, and a connection that never greets;
  - JSON nested 100,000 deep;
  - 400 client requests from the SDK's frozen fixtures, mutated on four connections at once (flipped bytes, cut short, spliced junk, huge values).
  The engine never panicked, answered at least nine in ten of the mutated requests (every frame with an intact length is answered), and a well-behaved client kept getting answers throughout. It is seeded, so every run sends the same input.
- **Checked:**
  - a healthy or missing registry is left alone, and the check touches nothing;
  - a damaged one is moved aside byte for byte with its `-wal`;
  - a path with spaces, `#` and `%` is checked where it is;
  - stamps read as UTC;
  - the fuzz run above.

## 2026-11-16 · Engine core and reports: the engine's own log rotates; a run of identical panics is one report

- **`logs/engine.log` is written by the engine now**, through `capsule_core::log`. It is rotated past 1 MiB, keeping one previous file (`engine.log.1`), like the services' logs. Lines also go to the terminal when the engine runs in one.
  - Lines from before the Capsule is accepted still go to standard error, so a refused Capsule gets no log written into it.
  - Until now the login agent sent standard error straight into `engine.log` and nothing rotated it.
  - The window's plist should point `StandardErrorPath` at `logs/engine.stderr`, which then holds only what comes before the log opens and a panic's own output. I asked isonomic-desktop for this through the orchestrator.
- **A run of identical panics is one report.** A panic with the same message and component as a pending panic report from the last 10 minutes updates that report rather than writing another:
  - `repeats` counts the panics after the first;
  - `when.last_unix_secs` says when the latest was;
  - the report keeps its `id`.
  An engine that panics at every start is relaunched by the login agent each time, so this replaces up to 20 identical reports with one. Other kinds are never merged.
- **Checked:**
  - the log rotates, keeping one previous file, and reopening appends;
  - five panics two minutes apart make one report with `repeats` 4, while a different panic, or the same one after 10 minutes, is its own report;
  - a refused Capsule gets neither a report nor an `engine.log`.
