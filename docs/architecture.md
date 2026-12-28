# Capsule engine: architecture

The headless engine (`isonomic-capsule`) and the person's data it keeps, the Capsule: how it is built, where it falls short, and the architecture it is moving to. The changes that get it there, ranked, and the open questions are in [architecture-changes.md](architecture-changes.md).

Section 1 describes the engine at commit `2b992bc`, with `SDK_REF` acacbbb, `INFERENCE_REF` 6f71866, `ID_REF` d39a507 and the harness at d7d8ab6 (the workspace pin). "Probable" means read in code, not reproduced.

**Changed since that commit:**
- **Storage (#107).** `registry::Store` is the one way into `registry.db`: write-ahead logging, `synchronous=FULL`, foreign keys on, a 5 s busy timeout on every connection, a schema version, and SQLite on the store's own threads (one writer, two readers). What section 1 says about the five connections, the missing PRAGMAs and SQLite on runtime threads no longer holds. The start-up check finishes what a crash interrupted (F5), a poisoned lock no longer spreads (F8), and `connections.json` is synced (part of F9).
- **Broker, model streams, lifecycle (#106).** F1 to F4 and F6 are fixed.
- **The vector database** is registered on tier 2; nothing starts it yet.
- **Device network and compute mesh (first pieces).** New crates `devices` (the access list and settings for the person's other devices, in `registry.db`) and `mesh-plan` (pure whole-model placement); the broker also serves any byte stream through `DeviceDoor`, never as the shell. See [status/devices.md](status/devices.md).

## 1. Current state

### Crates and boundaries

| Crate | Owns |
|---|---|
| `capsule-core` | Paths, config, clock, data format marker, hardware probe, profiles, memory reading, the RAM gate, the engine log. |
| `registry` | `registry.db`: service state, grants and tokens; the start-up check and salvage. |
| `supervisor` | Child processes (`ChildEnv`), tiers, readiness probes, restarts, guardians, orphans, the database and cache services. Ported: by project rule a behaviour change needs the owner's approval. |
| `broker` | The Unix-socket server and wire dispatch; traits `System`, `Agents`, `Models`, `Identity`, `Connections`, `Account`; concrete `Apps`, `Blobs`, `Events`, `Sql`; and `StackSystem`. |
| `agents` | The harness host's adapters: SQLite `SessionStore`, scopes, the model client over the gateway. |
| `gateway` | Local models: catalogue, fit, downloads, chat workers, slot settle. |
| `identity` | The person's ID, apps' IDs and grants, the check on every call, the recovery kit. |
| `connections` | Tool-server connections, sign-ins, their secrets, `connections.json`. |
| `vault` | Small secrets by name (connections' secrets, provider keys, the recovery seed, remote host keys): the login keychain on a Mac, memory elsewhere. |
| `devices` | The person's other devices at this engine: the access list (roles, app scope, suspension) and the device network settings. |
| `mesh-plan` | Pure placement of a whole model on one of the person's devices: filter, fit, score, pins. |
| `appdb` | App databases over the bundled database's socket (`sql` interface). |
| `memory` | The memory store in `registry.db`, with the calls and rules of the harness's memory store, and the engine's side of the memory interface (who reaches which memory, the change feed). |
| `automations` | Local automations: schedules and their ledger in `registry.db`, the look at each schedule, and the one step type, an agent run made through the `Agents` seam as the automation's app. |
| `settings` | What the window and each app keep by key, in `registry.db`: the limits, and each scope's live changes. |
| `account` | Signing in to an Isonomic Account with an email code (`account.*`, against the service a build is given when built, or a test service in builds with `test-sign-in`), or through the person's browser: the page's address, the return on the loopback page and the wallet linked through `identity`. Keeps the account in the Capsule. |
| `wallet` | The person's account shown as a wallet: its address, whether it is on the chain and its balance, read over JSON-RPC; and the check (Touch ID or the Mac's password) before a signature that moves money or changes keys. Off the chain: nothing is built, signed or sent yet. |
| `senses` | The dictation helper's three jobs: the key that works in every app, the microphone, and typing into the app in front. The rules know nothing of the system; `mac` joins them to macOS. A library, not used by the engine yet. |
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

- **Runtime.** One multi-thread tokio runtime. Per connection: a read loop plus a writer task behind an outbox held to a byte budget (`broker::limits::OUTBOX_BYTES`, a quarter of it kept for replies). Broadcasts are bounded (256 or 64). The outbox's queue is the one channel without a count limit: every frame on it holds its share of the byte budget, so it is bounded by bytes instead.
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

### Failure modes found

| # | Failure | Where | Finding |
|---|---|---|---|
| F1 | A reply too large to frame ends the writer task, but the read loop goes on. The client then gets no reply and no error, on an open socket. Only SQL replies are size-checked first. | `broker/src/conn.rs` `write_loop` | Confirmed in code; fixed |
| F2 | `system.subscribe` starts its forwarder before the `subscribed` reply is queued, so an event can arrive before its reply. The other subscriptions start after it. | `conn.rs` | Confirmed in code; fixed |
| F3 | A model stream that ends with no finish reason and no error is recorded as a complete reply (`Done`), so the host's transient-retry path never runs. A mid-stream error is `model_unavailable` and not transient, so the turn fails with no retry. | `agents/src/model.rs` | Confirmed; fixed |
| F4 | The engine never calls the harness host's `shutdown()` ("cancel in-flight turns and flush"), though `docs/plans/agents.md` requires it. On SIGTERM mid-turn, queued events are dropped and the next `recover()` seals the turn. | `bin/isonomic-capsule/src/main.rs` | Confirmed; fixed |
| F5 | The start-up check opens with `immutable=1` and moves `""`, `-wal` and `-shm`, never `-journal`. After a crash mid-commit, the main file is checked without its hot journal. A recoverable database can then be set aside and salvaged from torn pages, with a stale journal left behind. | `registry/src/check.rs` | Probable; fixed, with a test |
| F6 | Signal handlers are installed only after `start_tier_0_1`. A SIGTERM during a slow start (up to 300 s after an unclean shutdown) kills the engine outright, and only the guardians stop the services. | `main.rs` | Confirmed; fixed |
| F7 | Supervisor, ported:<br>• a failed spawn leaves Starting;<br>• the log pump stops at non-UTF-8, and the child may then get SIGPIPE;<br>• the backoff counter never resets after a healthy run (60 s waits after a few crashes);<br>• the guardian is not stood down on start failure;<br>• timeout and hang kill the leader only;<br>• the control lock is held through the readiness loop, so Quit waits;<br>• a failed first start is never retried. | `supervisor/src/service.rs`, `monitor.rs`, `spawn.rs` | Confirmed; fixed with the owner's approval ([Supervisor](status/engine-supervisor.md)) |
| F8 | A poisoned grants mutex (`expect("grants lock")`) turns one panic into a panic on every later token check. | `registry/src/grants.rs` | Confirmed; fixed |
| F9 | Blob orphans; `connections.json` not synced; renames without a directory sync. | See write paths | Confirmed; `connections.json` fixed |
| F10 | Attachments lived in memory (`MemoryBlobs`), lost on restart. | `agents/src/start.rs` | Fixed: the app's own blobs, linked to the session ([Agents](status/agents.md)) |

### API surface

- **To the SDK.** Every method in `Call::METHODS` is routed except **`system.retry`**, which is documented in the SDK's `interfaces/system.md`. The supervisor can already reset a breaker, but `System` has no `retry`. Frames are length-prefixed JSON with a 1 MiB cap, written with one `write_all` and flush per message and no buffering. SQL results are serialised twice, once only to measure them. Blobs travel as base64, 512 KiB per call.
- **To the harness** (git rev d7d8ab6, which must equal the SDK's pin or two copies of `harness-core` build):
  - `Host` and its methods, `Subscription`, `SessionStore`, `ModelClient`/`ModelCaps`, `ModelRequest`;
  - `history::TITLE_PROMPT`: titles are recognised by this exact text.
- **To inference** (path dependency at `INFERENCE_REF`):
  - the worker supervisor, local provider, worker config, `GatewayError` and `RamGate`;
  - settle depends on the model server's `/slots` `is_processing` shape.
- **Pins.** Nothing checks `SDK_REF`, `INFERENCE_REF` or `ID_REF` at build time; only CI's checkout does.

### Docs vs code

- `docs/plans/agents.md` is out of date:
  - it says "the model client waits on the gateway", but that is done;
  - `ClientToolChannel` is `NoClientTools`, not the broker;
  - the Clock is the wall clock, not injected;
  - it requires `shutdown()`, which was not called (F4).
- Open by design:
  - R7 steps 5 and 6 (grant budgets; "ask first" is refused);
  - `identity.forks` on the wire;
  - tier 2 and 3 services: the stack starts both on first use (`Stack::ensure_started`), a tier-3 one after the services it declares, but nothing in the engine asks for one yet;
  - `max_concurrent_apps` has no consumer;
  - remote model providers;
  - the reserved later crates.

## 2. Target architecture

Item 1 is in place. Of item 2 the helper exists (`capsule_core::durable`) and `connections.json` uses it. Of item 7 the signal handling and the shutdown order are in place.

1. **One storage layer for `registry.db`.** In place as `registry::Store`.
   - It owns every table's definition, the schema version (`PRAGMA user_version`) with ordered steps, and one set of settings: WAL, `synchronous=FULL`, `foreign_keys=ON`, a 5 s busy timeout on every connection.
   - `synchronous=FULL` is kept on purpose: a commit is on disk before the call returns, so a power cut loses nothing that was acknowledged. WAL already takes readers off the writer's lock.
   - Writes run one at a time on one writer thread, which holds the only connection that writes. Reads run on two reader threads, each with a read-only connection.
   - Nothing touches SQLite on a runtime thread.
   - `check` and `salvage` handle both journal modes: the write-ahead log, and the rollback journal of a registry from an older build.
2. **One durable-write helper.** A unique part name, `sync_all`, rename, and a sync of the parent directory. Every file writer uses it: format, identity, connections, reports, downloads.
3. **A thin broker.** The broker speaks the protocol only. A `broker-api` crate holds the traits, `BoxFuture` and an `Apps`/`TokenResolver` trait. `StackSystem` moves to the binary or to `supervisor`. Blob and grant storage sit behind the storage layer.
4. **Concurrent requests per connection.** A bounded set of in-flight handlers (for example 16). Replies keep request ids, and every subscription starts only after its reply has been sent. If encoding fails, the client gets an error for that id; the connection never dies silently.
5. **Admission for memory and slots.**
   - A process-wide RAM reservation ledger: admit reserves the running estimate; it is released on Ready or on failure.
   - Per worker, a slot semaphore with the foreground turn ahead of titles, and settle per slot.
6. **A bounded session working set.** Sessions load on first use and idle ones are evicted. The store gets a `get_meta(id)` and a tool-call index. This changes the harness (`SessionStore`, `recover`), so it lands upstream, then the pins move in the SDK and the capsule together.
7. **An orderly lifecycle.** Signals are handled from the first line. Shutdown runs: stop accepting → host `shutdown()` (cancel and flush) → gateway workers → services, by tier → remove the socket.
