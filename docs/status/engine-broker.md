# Broker: status

Newest first.

## 2026-12-09 · Broker: how much one socket serves at once

The engine socket now keeps to limits, all engine constants in `crates/broker/src/limits.rs` (and `blobs::APP_QUOTA`). A request over a limit is answered `too_large` with the limit in its message, and its connection goes on.

- **Connections:** at most 256 open at once; one past that is sent a single `too_large` frame and closed. At most 32 of them may act for any one app; the 33rd connection that sends the app's token is refused for that app (it still serves the shell and other apps).
- **Subscriptions:** at most 128 open on one connection (status feeds, event listeners, live queries, session and model streams, downloads together), of which at most 32 live queries. Checked before any work starts; ending one makes room.
- **Messages in:** a declared length past the frame limit is refused before anything is read, and a body's memory grows only as its bytes arrive. A connection may wait as long as it likes between messages, but once a message has started, all of it must arrive within 30 s, or the connection is closed.
- **Messages out:** a connection holds at most 8 frames' worth of bytes (about 8 MiB) of replies and events its peer has not read. Past that, its senders wait, so a slow reader slows only its own subscriptions. Frames are made when they are queued; a reply too large to frame still becomes an error for its request, and an event too large to frame still closes the connection.
- **Blobs:** at most 4 blob calls are worked on at once, across every connection; the rest wait their turn without holding a thread. Each app may store at most 2 GiB of blobs in all, counted at each blob's created size; a create or put past that is refused `too_large`, and deleting makes room. The shell has no quota.
- `broker::serve_limited` serves under chosen `Limits`; `serve` and `serve_until` use the defaults. The outbox is now `broker::Outbox`, which subscriptions in the gateway and the agents host send through.
- **Checked:** a flood of connections past the limit, and a freed place given back; one app's share of connections; a flood of subscriptions and live queries; frame headers with bad lengths; a message that stops arriving, on a paused clock, while an idle connection is still served; the outbox budget holding a sender until a frame is written; an app over its blob quota; many blob calls at once, only a few on the pool.

## 2026-12-09 · An app's functions run for nobody else unless it says so

- **`EXECUTE` is taken from `PUBLIC` on every function in an app's schemas** (`appdb::roles`), for the functions there when the app is set up and, through default privileges, for those it makes later. Another app can run one, for instance one that runs with its owner's rights, only when the owner grants it (to that app's role, or to everyone until the app is next set up). The owner runs its own functions as before. A view or row policy that calls an app's own function is readable by another app only once the owner grants `EXECUTE` on that function to the reader's role; views using only the database's own functions read as before. Tested against a real server (`appdb --test real_read_only`).

## 2026-12-09 · Reads that change nothing, a fresh session for every call

- **A read where an app may only read runs in a read-only transaction** (`appdb`): an app's `sql.query` in a schema it lists but does not own, and every run of every live query, the app's own schemas included. The database refuses any write there whatever the statement, on top of the role, which holds no right to change a listed schema (no `CREATE`, no row rights, no temporary tables, nothing through `PUBLIC`).
- **Each call starts with the session as it was**: settings an earlier call on the same connection made, what it listened for and the advisory locks it held are reset first.
- **Text holding a NUL character is refused** before it reaches the database, as statement or as value.
- **An app's database rights are set up again whenever its approval changes**, even when a call made under the earlier approval set them up in between.
- Tested against a real server (`appdb --test real_read_only`, ignored by default), PostgreSQL 15 or later.

## 2026-12-09 · Broker: live queries follow the app's current approval

- **Every run of a live query** (`sql.subscribe`) uses its app's approval as it stands then, not the one the query was opened under (`broker::sql`). A new approval also runs the query again at once.
- **When the new approval no longer lets the app read the query's schema,** the live query ends: nothing more is sent on it, and nothing runs as the app in that schema again. The wire has no event that says a subscription ended; the client sees no further results.
- **Tests:** `broker/src/sql_tests.rs`, over the stand-in database (which now records the approval each statement ran under): a live query ends when its app loses the schema, without waiting for a write; a run after a new approval uses it; a query opened just before an approval change follows the new one.

## 2026-12-06 · Engine: the way down

- **Signals.** SIGTERM and SIGINT are handled from the engine's first line, and the tier start runs beside the wait for a stop, so a stop during a slow start is heard at once.
- **Order:** no new connections (the open ones are still served, so a client hears how its work ended), the agents host, the model workers, the services by tier, the socket file. The single-engine lock is held to the end.
- **Nothing starts again on an open connection.**
  - Every agents call passes a gate that the shutdown closes. Closing waits for the calls in flight; then the host cancels its turns and writes them down; every later call is refused (`internal`, "the engine is stopping").
  - The gateway makes no worker once it is stopping. A call that already had its worker stops it again and is refused (`model_unavailable`).
- **Every step has a limit:** the agents host 10 s, the model workers 30 s, a start that is still running 30 s, the services 60 s.
  - A step still going at its limit is logged (`shutdown: … did not finish in N s; going on without it`) and the next one runs, so the socket file is always removed.
  - A start that has not settled at its limit is given up, and what it started is stopped. The ported supervisor is unchanged.
  - A child left behind by a step that ran out of time is ended by its guardian when the engine exits.
  - The process then exits within 5 s even if a step left a blocking call behind, such as a registry write that never returns.
- **Checked:**
  - a worker running, or still starting, at the gateway's shutdown is stopped, and no later stream starts one;
  - a stopped accept loop refuses new connections, keeps the lock and serves the open connections;
  - a call in flight holds the agents gate open, and one that arrives during the close is refused; prompts sent around a shutdown are refused or their turns are ended and written;
  - each stuck step, on a paused clock: the later steps run and the socket file goes;
  - a blocking call that never returns does not keep the process;
  - a stop signal during a slow start, on the real binary: the log's order, both services' processes gone, the socket file removed, the lock free.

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

## 2026-11-15 · Engine: stays headless as apps get their UI through the SDK

- Decision: apps reach Isonomic UI, and later the shared toolkits (an editor and a node-graph toolkit), through the SDK, compiled into the window once. The engine is unaffected: it serves the wire interfaces and knows nothing about windows (rule 9). Its `UI_REF` exists only so cargo can read the SDK workspace's manifests; nothing here builds the UI.

## 2026-11-15 · Broker and `appdb`: app databases (SDK request R5)

- The five `sql` methods. New crate `appdb`: the apps' database on the Capsule's own server, over its Unix socket, in one database (`apps`) created on first use.
- **The roles are the guard.** Each app gets a login role (`app_` and a digest of its id; no superuser, no role or database creation) that owns the schemas its manifest declares and has usage and select on the schemas it lists (current tables, and those their owner creates later). Its statements run on a connection logged in as that role, so no statement can step outside it (`set role` is refused). Nobody but owners reaches `public`. Only an app's schema can be listed for reading or declared as an app's own: the database's own (`pg_*`, `information_schema`, `public`) and any schema no app's role owns are refused, and read access to them is taken back. The shell's statements run as the role of the app that owns the schema they name, else as `shell`, a login role that owns nothing and is granted nothing; never as the engine's own role, which only sets things up and searches `pg_catalog` alone. `proto::auth::authorize_schema` picks the schema first.
- Setup is lazy: an app's role and schemas are made before its first statement, and again after each `apps.grant`. A listed schema that does not exist yet is granted once it does. A schema another app owns is refused.
- Each call is one transaction with the search path set for it alone. Placeholders use the extended protocol, so one call is one statement. A batch is one transaction. Values: null, boolean, integers, floats, text, bytes; uuid, json, jsonb, date and timestamps arrive as text; other types (numeric, intervals, arrays) answer `sql_error` asking for a cast. Columns report the database's own type names (`int8`, `text`, `timestamptz`).
- Live queries listen before their first run and run again after every committed write through the interface; the subscriber gets the whole new result only when it changed. A result larger than one frame answers `sql_error`.
- **Verified on a real server:** `appdb`'s `real_database` test and the conformance suite's opt-in run both start PostgreSQL 16 through the engine's own setup and supervisor (Linux, as a non-root user). The conformance suite passes **22 of 22** there. The hermetic CI run uses a stand-in database below the schema rules and also passes 22 of 22.
- Deviations (both closed since): a read-only schema removed from a manifest kept its grant; writes outside this interface did not wake live queries.

## 2026-11-15 · Broker: app events (SDK request R4)

- `events.publish`, `events.subscribe` and `events.unsubscribe`. One broadcast channel per scope (an app's id, or the shell's), shared by every connection, so an app's tabs and windows hear each other. The shell may name an app's scope; `proto::auth` keeps apps in their own.
- Live, at most once: nothing is stored; a subscriber more than 256 events behind misses events instead of slowing the publisher. `data` is passed through untouched and never logged. Bad topics answer `bad_request`. An event over 64 KiB as JSON (topic, data and sender) answers `too_large`; a scope keeps one copy of each event however many listen, so it holds at most 256 × 64 KiB for subscribers that fall behind.
- The `listening` reply goes out before the first event: the subscriber listens before the reply and forwards only after it.
- Every subscription (system ones too) remembers the token that opened it; only that caller may end it (`unknown_subscription` otherwise). A closed connection ends its subscriptions.
- Conformance: 21 of 22. Only `sql.schemas` (R5) remains.

## 2026-11-15 · Broker: blob storage (SDK request R3)

- The six `blobs` methods. Each blob is a file in `<capsule>/blobs` (user-only), named by a random handle, with a row in the registry database: owner, content type, size, bytes written.
- Persist, then answer: a write's bytes are synced to disk before the row counts them, and the row is committed before the reply, so a client that saw `written: n` resumes at `n` after a restart. Bytes past the count (a crash mid-write) are dropped at the next write.
- Limits: the manifest's `max_bytes` (through `proto::auth`), then the engine's own 64 MiB, then `CHUNK_BYTES` per call and the declared size per write. Another app's handle answers `unknown_blob`; the shell reaches every blob. Blob calls run off the async runtime.
- Conformance: 17 of 22. The blobs checks and `wire.unknown_fields` now pass; events (R4) and sql (R5) remain.

## 2026-11-15 · Broker: capability tokens and `apps.grant` (SDK request R1)

- `apps.grant` (shell only) validates the manifest (`invalid_manifest`), records the approval and the token in the registry, then answers `granted { app, token }`.
- A token is `tok-` and an HMAC-SHA256 of the app id and its approved capabilities, under a 32-byte secret in `secrets/token.key` (user-only, created once from the system's random source, never replaced). The same approval gives the same token after a restart; the registry stores only a SHA-256 digest of each token.
- Granting an app again replaces its manifest and keeps every earlier token valid, on the new manifest.
- Every request: no token is the shell; a token is looked up (`unknown_token` if never issued), then `proto::auth::authorize` runs before any work. Tokens appear in no log line or error message.
- Conformance (isonomic-sdk `crates/conformance`, run by `crates/broker/tests/conformance.rs` against a test engine in a temporary Capsule): 12 of 22 checks pass, every `wire.` and `tokens.` check except `wire.unknown_fields`, which probes with `blobs.info` and waits on R3. The blobs, events, subscriptions and sql checks wait on R3 to R5. The test fails if a listed check starts passing, so the list only shrinks.
- CI checks out isonomic-ui at `4c912f6` (`UI_REF`): the SDK workspace names it, so cargo needs it to read manifests. Nothing here builds it.

## 2026-11-15 · Broker: the SDK pin moves to isonomic-sdk main

- `SDK_REF` is `7c488c2` (isonomic-sdk #15, `system.retry`). The broker builds against it.
- Requests are read with `io::read_frame` and decoded leniently: a newer window's unknown method is answered `unknown_method` with its own id, not id 0; a frame that is not a request is answered with id 0. Errors are built with `WireError::new`.
- A request with a token is refused `unknown_token` (no app has been granted one yet; tokens arrive with R1). The message never repeats the token.
- Methods the engine does not serve yet (`system.retry`, `apps`, `models`, `blobs`, `events`, `sql`) are answered `unknown_method`.

## 2026-11-14 (later) · System interface built; local only, not yet on GitHub

**Built**

- `broker`: a Unix socket server speaking the v0 wire format. Version negotiation, then `system.status`, `system.subscribe`, `system.unsubscribe`, `system.logs`, `system.profile` and `system.shutdown`.
- One writer task per connection owns the write half, so frames never interleave. A subscription starts listening before it takes its snapshot, so no change falls between the two. A subscriber that falls behind is resent every service's current status.
- Single instance: an advisory lock on `engine.lock` beside the socket. The kernel drops it when its holder dies, so a crashed engine never blocks the next one and a live one always does. The socket file is user-only.
- `StackSystem`: the adapter that presents the supervisor's stack, the registry and the hardware profile in wire types. The status light is derived from the same readings as the service list.
- `bin/isonomic-capsule`: binds the socket first, logs where each bundled binary resolved and whether it is executable, runs PostgreSQL first-time setup, starts tier 1, logs the cold-start time, serves until `system.shutdown`, SIGTERM or SIGINT, then stops everything in reverse order and removes the socket. A failed start does not end the engine: it keeps serving status.

**Verified**

- Hermetic tests over a real Unix socket with a fake engine, plus one that drives the real supervisor with a stand-in service: a force-kill is seen by a subscriber as starting, then healthy with the restart counted. 58 tests in the engine workspace, 60 consecutive green runs.
- The real binary against a real PostgreSQL 16 on Linux, driven over the socket by a small script: welcome, subscribe during startup, healthy; force-kill of the server gave a `starting` event at once and `healthy` with one restart 6.0 s later; `system.shutdown` was acknowledged, the engine exited 0, no process was left and the socket was gone. A second engine on the same Capsule was refused.

**Deviations**

- The first single-instance check probed the socket by connecting to it. A test showed that is unreliable (a descriptor briefly copied by a starting child keeps a dead socket answering), so it was replaced by the lock before anything shipped.
- The rule for where bundled binaries live (`bundle/` beside the engine, or `ISONOMIC_BUNDLE_DIR`) sits in the binary for now. It moves to the `packaging` crate when that is ported.

**Deferred**

- Sessions and capability tokens: the app model, Milestone 4. Any local process running as the user can call `system` today. Still so in version 1: see the known limitations in `docs/status.md`.
- Recording calls for the Activity tab.
- The previous protocol version: there is only one so far.

## 2026-11-14 · Not started
