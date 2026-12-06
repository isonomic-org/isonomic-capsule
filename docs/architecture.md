# Capsule engine: architecture review

Status: approved by Omar on 2026-12-06; implementation tracked in PRs #105-#108.

Area: the headless engine (`isonomic-capsule`) and the person's data it keeps, the Capsule. Reviewed at capsule `2b992bc`, with `SDK_REF` acacbbb, `INFERENCE_REF` 6f71866, `ID_REF` d39a507 and the harness at d7d8ab6 (the workspace pin). Read-only; nothing is built. "Probable": read in code, not reproduced.

## 1. Current state

### Crates and boundaries

| Crate | Owns |
|---|---|
| `capsule-core` | Paths, config, clock, data format marker, hardware probe, profiles, memory reading, the RAM gate, the engine log. |
| `registry` | `registry.db`: service state, grants and tokens; the start-up check and salvage. |
| `supervisor` | Child processes (`ChildEnv`), tiers, readiness probes, restarts, guardians, orphans, the database and cache services. Ported: by project rule a behaviour change needs the owner's approval. |
| `broker` | The Unix-socket server and wire dispatch; traits `System`, `Agents`, `Models`, `Identity`, `Connections`; concrete `Apps`, `Blobs`, `Events`, `Sql`; and `StackSystem`. |
| `agents` | The harness host's adapters: SQLite `SessionStore`, scopes, the model client over the gateway. |
| `gateway` | Local models: catalogue, fit, downloads, chat workers, slot settle. |
| `identity` | The person's ID, apps' IDs and grants, the check on every call, the recovery kit. |
| `connections` | Tool-server connections, sign-ins, their secrets, `connections.json`. |
| `appdb` | App databases over the bundled database's socket (`sql` interface). |
| `reports`, `packaging` | Problem reports and the log ring; bundled services and the app bundle. |

No dependency cycles: `agents → gateway → broker`; `identity`, `connections`, `gateway` and `agents` depend on `broker` to implement its traits. Leaks:
- The broker carries storage (`Apps`, `Blobs` on SQLite) and supervision (`StackSystem` → `supervisor`, `registry`).
- `BoxFuture` and `Starter` live in `broker/src/agents.rs` but every seam uses them.
- `identity` and `agents` use the concrete `broker::Apps`, not a trait.
- `ChildEnv` lives in `supervisor`, yet `connections` needs it too; it is handed across through the binary.
- Duplicated: two log rings (`capsule-core/src/log.rs`, `supervisor/src/logsink.rs`); six "part file then rename" writers, two of which sync.

### Data model and storage layout

Layout and versioning: `docs/capsule-format.md`. In short: `capsule.json` (format 1), `registry.db`, `secrets/token.key`, `models/`, `blobs/`, `identity/…` (logs, grants, revocations, kit), `connections.json`, `services/postgres/`, `services/cache/`, `reports/pending/`, `unreadable/`, `logs/`, `run/`.

`registry.db` is one file opened by **five long-lived connections**, each behind its own `std::sync::Mutex`. Each one creates its own tables with `CREATE TABLE IF NOT EXISTS`:

| Opened by | Tables | `busy_timeout` |
|---|---|---|
| `registry::ServiceRegistry` | `services` | **none** |
| `registry::GrantStore` | `grants`, `tokens` | 5 s |
| `agents::SqliteSessionStore` | `session_events` (PK session, seq; WITHOUT ROWID), `sessions` + `sessions_by_app` | 5 s |
| `broker::Blobs` | `blobs` | 5 s |
| `identity::Resources` (lazy) | `id_resources` + UNIQUE(kind, app, name) | 5 s |

No PRAGMA is set (only `quick_check` at start-up). So the journal is the default rollback journal (not WAL), `synchronous` is FULL, and foreign keys are off, which means `tokens → grants` is never enforced. Yet `registry::check` and `salvage` assume WAL (`-wal`, `-shm`, "the main file as of its last checkpoint"). Nothing records a schema version (`user_version`), and `format::open` has no migrations yet.

### Write paths

- **Session events.** The harness host persists first, then publishes. `flush` in harness-host `host.rs` appends one batch in one transaction (a `MAX(seq)` gap check plus one INSERT per event), then rewrites the session's whole `meta` JSON, and only then calls `hub.event`. Deltas (tokens) are never stored. Sound.
- **Grants.** Grant and token in one transaction, before the reply.
- **Blobs.**
  - `create`: the file is made and synced, then the row is inserted.
  - `write`: truncate to the offset, write, `sync_data`, then update `written`. This is crash-safe.
  - `delete`: the row goes first, then the file.
  - A crash between the steps of `create` or `delete` leaves an orphan file, and nothing sweeps `blobs/`.
  - Every call holds one global mutex across file I/O and `fsync`, for all apps.
- **Identity files.** `identity/src/files.rs::write_whole`: a part file, `sync_all`, rename. The parent directory is not synced.
- **`connections.json`.** `std::fs::write` to a fixed `.json.tmp`, then rename, with **no sync**. After a power cut the file can be empty, and the engine then runs with "connections unavailable".
- **Service state.** Written on every state change from the supervisor (registry first, then the watch). A failed write is only logged. With no busy timeout, a concurrent write elsewhere gives an immediate `SQLITE_BUSY` and a stale row.

### Read paths

- **Sessions are resident.** At start, `recover()` loads every session's whole log into memory (pages of 1024), and slots are never evicted. Memory and start time grow with all history ever kept.
  - Finding one session uses `list_meta(None)` and a linear search (harness `sessions.rs`, `host.rs` fork resolution, `admin.rs`). That makes recovery O(sessions²) in metadata decoding.
  - `list_meta` uses `WHERE ?1 IS NULL OR app = ?1`, which defeats `sessions_by_app`.
- **`has_call`** (`agents/src/service.rs`) pages through and decodes the whole log on every `tools.result`. `read_now` runs an extra existence query before every page and does not use `prepare_cached`.
- **Every app call resolves its token** (`Apps::manifest` → `GrantStore::find`: a mutex, a join, a manifest JSON parse), uncached, then runs `identity.check`.
  - The warm identity check is cached and costs about 1.5 µs.
  - Resource misses are not remembered. A missing resource answers `NeedsGrants`, which re-runs `granted` on a blocking thread, writes, and clears the identity caches on every such call.
- **Each model step copies the full history about five times**, from request build to HTTP body.

### Concurrency

- **Runtime.** One multi-thread tokio runtime. Per connection: a read loop plus a writer task behind a bounded outbox (256). Broadcasts are bounded (256 or 64). There are no unbounded channels.
- **Requests run one at a time per connection.** A slow `models.stream` start, `sessions.send`, keychain call or SQL query holds up `models.cancel` and unsubscribes behind it. Finished subscriptions stay in the connection's maps until disconnect.
- **Blocking work on runtime threads:**
  - every `SessionStore` call (`ready(...)` around synchronous SQLite with full syncs; up to a 5 s busy wait);
  - grant lookups and writes;
  - service-registry writes and reads (`StackSystem::describe` reads one row per service per status);
  - cold identity reads (`held` mutex held during file reads);
  - keychain reads in `connections::bearer`.
  - Only blobs, identity's `granted`, `fill_in` and kit calls, and the connections sign-in save use `spawn_blocking`.
- **App databases.** `appdb::PgDatabase::client` holds the global `clients` map lock while it awaits a role's connection lock, so one slow query blocks every app's SQL. Each statement is BEGIN, SET LOCAL, prepare, run, a txid query, COMMIT. Live queries rerun on every committed write anywhere (one global `written` broadcast).
- **Models.**
  - Two server slots per chat worker (`-np 2 -c 16384`): the conversation takes one, the title the other.
  - There is no admission queue across sessions, so two live sessions plus a title compete for two slots and evict each other's prompt cache.
  - Settle after a stop is global: `last_stop` and `wait_idle` cover every slot.
- **RAM gate** (`capsule-core/src/ram_gate.rs`). The profile ceiling first, then critical pressure, then size plus `max(size/2, 512 MiB)` headroom against available memory.
  - It is stateless and reserves nothing, so two cold model starts at once both pass.
  - The gateway gates on the file size, not on the running estimate (file + 20 % + 0.5 GiB) that `fit` uses.
  - The status doc (#20) still says a flat 2 GiB headroom.

### Failure modes found

| # | Failure | Where | State |
|---|---|---|---|
| F1 | A reply too large to frame ends the writer task, but the read loop goes on. The client then gets no reply and no error, on an open socket. Only SQL replies are size-checked first. | `broker/src/conn.rs` `write_loop` | Confirmed in code |
| F2 | `system.subscribe` starts its forwarder before the `subscribed` reply is queued, so an event can arrive before its reply. The other subscriptions start after it. | `conn.rs` | Confirmed in code |
| F3 | A model stream that ends with no finish reason and no error is recorded as a complete reply (`Done`), so the host's transient-retry path never runs. A mid-stream error is `model_unavailable` and not transient, so the turn fails with no retry. | `agents/src/model.rs` | Confirmed |
| F4 | The engine never calls the harness host's `shutdown()` ("cancel in-flight turns and flush"), though `docs/plans/agents.md` requires it. On SIGTERM mid-turn, queued events are dropped and the next `recover()` seals the turn. | `bin/isonomic-capsule/src/main.rs` | Confirmed |
| F5 | The start-up check opens with `immutable=1` and moves `""`, `-wal` and `-shm`, never `-journal`. After a crash mid-commit, the main file is checked without its hot journal. A recoverable database can then be set aside and salvaged from torn pages, with a stale journal left behind. | `registry/src/check.rs` | Probable, untested |
| F6 | Signal handlers are installed only after `start_tier_0_1`. A SIGTERM during a slow start (up to 300 s after an unclean shutdown) kills the engine outright, and only the guardians stop the services. | `main.rs` | Confirmed |
| F7 | Supervisor, ported:<br>• a failed spawn leaves Starting;<br>• the log pump stops at non-UTF-8, and the child may then get SIGPIPE;<br>• the backoff counter never resets after a healthy run (60 s waits after a few crashes);<br>• the guardian is not stood down on start failure;<br>• timeout and hang kill the leader only;<br>• the control lock is held through the readiness loop, so Quit waits;<br>• a failed first start is never retried. | `supervisor/src/service.rs`, `monitor.rs`, `spawn.rs` | Confirmed; changes need approval |
| F8 | A poisoned grants mutex (`expect("grants lock")`) turns one panic into a panic on every later token check. | `registry/src/grants.rs` | Confirmed |
| F9 | Blob orphans; `connections.json` not synced; renames without a directory sync. | See write paths | Confirmed |
| F10 | Attachments live in memory (`MemoryBlobs`), lost on restart; Chat's attach button is off in version 1. | `agents/src/start.rs` | Known |

### API surface

- **To the SDK.** Every method in `Call::METHODS` is routed except **`system.retry`**, which is documented in the SDK's `interfaces/system.md`. The supervisor can already reset a breaker, but `System` has no `retry`. Frames are length-prefixed JSON with a 1 MiB cap, written with one `write_all` and flush per message and no buffering. SQL results are serialised twice, once only to measure them. Blobs travel as base64, 512 KiB per call.
- **To the harness** (git rev d7d8ab6, which must equal the SDK's pin or two copies of `harness-core` build):
  - `Host` and its methods, `Subscription`, `SessionStore`, `ModelClient`/`ModelCaps`, `ModelRequest`;
  - `history::TITLE_PROMPT`: titles are recognised by this exact text.
- **To inference** (path dependency at `INFERENCE_REF`):
  - the worker supervisor, local provider, worker config, `GatewayError` and `RamGate`;
  - settle depends on the model server's `/slots` `is_processing` shape.
- **Pins.** Nothing checks `SDK_REF`, `INFERENCE_REF` or `ID_REF` at build time; only CI's checkout does.

### Spec and docs vs code

- The area spec (in the desktop app's repo, `isonomic-desktop/docs/architecture/`) was not available here, so this part is partial; the in-repo status docs and plans stood in for it.
- `docs/plans/agents.md` is out of date:
  - it says "the model client waits on the gateway", but that is done;
  - `BlobStore` is `MemoryBlobs`, not the content store;
  - `ClientToolChannel` is `NoClientTools`, not the broker;
  - the Clock is the wall clock, not injected;
  - it requires `shutdown()`, which is not called (F4).
- `docs/status.md` names the harness at ef14f17, but the pin is d7d8ab6.
- Open by design:
  - R7 steps 5 and 6 (grant budgets; "ask first" is refused);
  - `identity.forks` on the wire;
  - tier 2 and 3 services (nothing calls `add_gated` or `ensure_started`; the vector database is not registered);
  - `max_concurrent_apps` has no consumer;
  - remote model providers;
  - the reserved later crates.

## 2. Target architecture

1. **One storage layer for `registry.db`.**
   - A `store` module (or crate) owns every table's DDL, one `open()` with the PRAGMAs (WAL, `synchronous=NORMAL`, `foreign_keys=ON`, a busy timeout), `PRAGMA user_version`, and ordered migrations tied to `CAPSULE_FORMAT`.
   - All access runs on one dedicated writer thread fed by a channel. With WAL, readers get a small read-only connection pool.
   - Nothing touches SQLite on a runtime thread.
   - `check` and `salvage` match the journal mode actually used.
2. **One durable-write helper.** A unique part name, `sync_all`, rename, and a sync of the parent directory. Every file writer uses it: format, identity, connections, reports, downloads.
3. **A thin broker.** The broker speaks the protocol only. A `broker-api` crate holds the traits, `BoxFuture` and an `Apps`/`TokenResolver` trait. `StackSystem` moves to the binary or to `supervisor`. Blob and grant storage sit behind the storage layer.
4. **Concurrent requests per connection.** A bounded set of in-flight handlers (for example 16). Replies keep request ids, and every subscription starts only after its reply has been sent. If encoding fails, the client gets an error for that id; the connection never dies silently.
5. **Admission for memory and slots.**
   - A process-wide RAM reservation ledger: admit reserves the running estimate; it is released on Ready or on failure.
   - Per worker, a slot semaphore with the foreground turn ahead of titles, and settle per slot.
6. **A bounded session working set.** Sessions load on first use and idle ones are evicted. The store gets a `get_meta(id)` and a tool-call index. This changes the harness (`SessionStore`, `recover`), so it lands upstream, then the pins move in the SDK and the capsule together.
7. **An orderly lifecycle.** Signals are handled from the first line. Shutdown runs: stop accepting → host `shutdown()` (cancel and flush) → gateway workers → services, by tier → remove the socket.

## 3. Ranked optimizations

Impact H/M/L. Effort S (under a day), M (days), L (more). Risk: chance of a regression.

| Rank | Change | Impact | Effort | Risk | Notes |
|---|---|---|---|---|---|
| 1 | One `open()` for `registry.db`: WAL, `synchronous=NORMAL`, a busy timeout on every connection (`ServiceRegistry` has none), `foreign_keys=ON`. Align `check` and `salvage` with it: drop `immutable=1` or move `-journal` too (F5). | H | S-M | M | About half the syncs per commit, and readers stop blocking on writers. NORMAL in WAL can lose the last commits on power loss but stays consistent. Run the salvage and format-1 fixture tests. |
| 2 | Take SQLite off the runtime: a writer thread (or `spawn_blocking`) for `SessionStore`, `GrantStore`, `ServiceRegistry`; `prepare_cached`; drop the existence query per page. | H | M | L | Removes stalls of up to 5 s on worker threads during turns. |
| 3 | Broker fixes: an error reply on encode failure (F1); start `system.subscribe` after its reply (F2); drop finished subscriptions; poison-tolerant grants lock (F8). | H | S | L | Each is a few lines, with a hermetic test. |
| 4 | Model stream integrity: an end without a finish reason becomes an error; a worker error is transient (F3); report real token counts, not chunk counts. | H | S | L | Ends silent truncation; lets the host retry. |
| 5 | Lifecycle: signals before the tier start (F6); call `Host::shutdown()` (F4); the shutdown order of target item 7. | M-H | S | L | Matches `docs/plans/agents.md`. |
| 6 | A RAM reservation ledger, gating on the running estimate, made atomic with the worker start. | H | M | L | Stops two cold starts at once from overcommitting a small machine. |
| 7 | appdb: release the `clients` map lock before awaiting a role; a small pool per role; skip the txid query on reads; cache prepared statements. | H under load | S-M | L | One slow app no longer blocks all SQL. |
| 8 | Supervisor fixes (F7): reset backoff after Healthy, reset state on a failed spawn, a lossy log pump, stand the guardian down, kill the whole group, do not hold the lock through readiness, retry a failed first start. | H | S | M | **Ported code: needs approval first.** |
| 9 | Gateway admission: a slot semaphore per worker, the foreground ahead of titles, settle per slot. | H with more than one session | M | M | Measure re-read time on the Intel Mac before and after. |
| 10 | A token → `Arc<Manifest>` cache in `Apps`, cleared on grant or revoke. Identity: remember resource misses per version and stop re-granting on every `NeedsGrants`. | M | S | L-M | Invalidation must follow revocation exactly. |
| 11 | `has_call` against the host's memory or a `(session, call)` index. Split `list_meta` so its index is used. | M | S | L | An index table is a new table, not a format change. |
| 12 | Blobs: a lock per handle, no lock during reads, an orphan sweep at start, file deleted before row (or a tombstone). | M | M | L-M | Blob calls across apps stop running one at a time. |
| 13 | The durable-write helper (target item 2), starting with `connections.json`. Merge the two log rings. | M | S | L | Durability after power loss. |
| 14 | Harness, upstream: lazy load and eviction, `get_meta`, skip an unchanged `put_meta`. | H at scale | M-L | M | Cross-repo; moves the harness pin in the SDK and the capsule. |
| 15 | Live queries ticked by schema or table instead of by any write. | M | M | M | Fewer reruns with many apps. |
| 16 | Serve `system.retry` (add `retry` to `System`). | M | S | L | Closes the one SDK gap. |
| 17 | Crate boundaries (target item 3). | L-M | M | L | No behaviour change. |
| 18 | Framing: a buffered writer, the prefix without a copy, SQL rows serialised once; keep the hash state across a download resume. | L-M | S-M | L | Streaming and resume cost. |
| 19 | Docs: refresh `plans/agents.md`, the harness pin in `status.md`, the RAM-gate headroom in `status/engine-supervisor.md`. | L | S | L | |

Order: 3, 4, 5 first; then 1 with 2; then 6, 7, 10, asking approval for 8 meanwhile; then 9, 11, 12; 14 to 17 later.

## 4. Open questions

1. **Durability.** Is losing the last commit on power loss acceptable for session events, in exchange for WAL with `synchronous=NORMAL`? Or keep FULL with WAL? This needs a timing on the Intel Mac.
2. **WAL and read-only openers.** The kit code opens `registry.db` read-only. A WAL database needs a writable `-shm`, or `immutable`. Which outside readers, if any, must keep working (the window, support tools)?
3. **Request concurrency.** Does the SDK promise in-order replies per connection? If it does, concurrent handlers need a reorder buffer.
4. **Session retention.** What is the expected count and size of sessions after a year? That decides whether lazy loading (rank 14) is a version 1 or a later concern.
5. **Slots.** Should a title share the conversation's worker, or run on the smallest model in its own worker under the ledger?
6. **The supervisor's ported behaviour (F7).** Approve the fixes as one change, or item by item?
7. **Schema ownership.** Should the storage layer own the identity and session tables, or should each crate register its migrations with it?
8. **The area spec.** `isonomic-desktop/docs/architecture/` should be checked against the target above. Where should this file's target live once it is accepted?
