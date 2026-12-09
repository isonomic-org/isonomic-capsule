# Broker: status

Newest first.

## 2026-12-09 · Broker: approvals never hold up calls; each unsubscribe ends only its own kind

- **An approval no longer holds up every app's calls** (`Apps::grant`): what tokens resolve to is dropped just before the grant is written and again just after it, and the write no longer runs under the lock every call's token lookup takes. Approvals still go one at a time (their own lock), so two cannot both take one schema. No call answers from an earlier manifest once `apps.grant` has answered.
- **An unreadable grants store is an error, not "no apps"** (`Apps::manifests` returns a `Result`): it is logged, an approval is refused with `internal` rather than skipping its schema check, the grants catch-up at start fails with the reason instead of doing nothing, and a permissions call for an app answers the error.
- **Each unsubscribe ends only its own kind of subscription** (`conn::subscriptions::Kind`): `system.unsubscribe`, `events.unsubscribe`, `sql.unsubscribe` and `sessions.unsubscribe` each end what their own interface opened and answer `unknown_subscription` for anything else. A model stream ends only by `models.cancel`, with its one `stop` chunk, or on its own; a download being followed is ended by no call, as before for every client.
- **Tests:** a token lookup answers while an approval waits on its write (`apps_tests`), an unreadable store is an error to both `manifests` and `grant` (`apps_tests`), every unsubscribe naming a model stream is refused and `models.cancel` still ends it with `stop: cancelled` (`tests/unsubscribe_kinds.rs`).

## 2026-12-09 · App databases: the time limit's words

- The 60 s statement and idle limits are defaults: an app may change `statement_timeout` within a call. The words now say so: "The statement ran past its time limit (60 s unless the call set its own) and was stopped." (`appdb::STATEMENT_STOPPED`), and the same for `appdb::IDLE_ENDED`. On a real server a transaction ended by the idle limit may reach the app as a closed connection instead.

## 2026-12-09 · App databases: batches stay all or nothing; calls given up free their connection

- **Transaction control is refused** (`appdb::control`): a statement that would begin, end or change the call's transaction (`BEGIN`, `START TRANSACTION`, `COMMIT`, `END`, `ROLLBACK`, `ABORT`, `SAVEPOINT`, `RELEASE`, `PREPARE TRANSACTION`, `COMMIT`/`ROLLBACK PREPARED`, `SET [LOCAL|SESSION] TRANSACTION`, `SET SESSION CHARACTERISTICS`, setting or resetting the `transaction_*` settings) is refused with `sql_error` and the plain reason, in any case and after comments or empty commands, before anything of the call reaches the database. Every call is one transaction already, so a `sql.batch` stays all or nothing and every statement runs in the call's search path.
- **Time limits on every connection but the engine's own** (`appdb::pg`): a statement is stopped after 60 s, and so is a transaction left open and idle for as long (`statement_timeout`, `idle_in_transaction_session_timeout`, set when the connection opens; `RESET ALL` at each call brings them back, where `statement_timeout` came back as `0` before). The app is told plainly, with `sql_error`: "The statement ran past its time limit (60 s unless the call set its own) and was stopped." (`appdb::STATEMENT_STOPPED`), or that the transaction was left idle too long and ended (`appdb::IDLE_ENDED`). A statement cancelled from elsewhere keeps the database's own words. **A behaviour change of a ported module (`appdb::pg`).**
- **A call given up part way** (its client gone, its task dropped) no longer hands its connection to the next call while the server still runs its statement: the connection is closed instead, and the server is asked to cancel the statement (`appdb::link`, `Conn::busy`). The role's next call opens a fresh connection and answers at once.
- **The pool counts a connection until it has closed on the server** (`pool::Slot`): at the limit, a role that closes an idle connection to make room waits for that close before it opens its own, so the server never sees more than `MAX_OPEN` (40) from the pools. 4 of the 40 (`RESERVED`) are kept for the engine's own role and the window's: apps whose statements hold every connection they may have never keep app setup or the window out, and apps alone now reach at most 36. **A behaviour change of a ported module (`appdb::pool`)**, as is closing and cancelling a call given up part way.
- **Tests:** the refusal's every spelling (unit tests); a batch with a `COMMIT` refused before it runs (`tests/pooled.rs`), a call stopped by a time limit told so plainly (`tests/pooled.rs`), and on a real server with nothing kept (`tests/real_database.rs`); the pool waiting for a close and keeping the engine's places (unit tests); `tests/stress.rs`'s two tests that were ignored now run: sixty apps never past the limit, and a call abandoned mid-statement not holding up the next, with the fake server now taking cancel requests as the real one does. On a real server, an abandoned `pg_sleep` stops at once (`tests/real_read_only.rs`, ignored by default, run with `ISONOMIC_TEST_POSTGRES_BIN` set to the bundled PostgreSQL 18).

## 2026-12-09 · Blobs: a row without the file; files with no row swept

- **`Blobs::whole_row`** gives what `whole` gives without reading the file: the owner and row of a whole blob an app owns.
- **`Blobs::sweep_unlisted`** deletes the blob files that have no row, under the store's lock: only regular files named as blob files (`blob-` and 32 lowercase hex digits); anything else in the folder stays. The agents host runs it at start.

## 2026-12-09 · Broker: the token key's folder is synced

- **The token key, linked into place on first start, has its folder synced after the link** (`TokenKey::load_or_create`, `crates/broker/src/apps.rs`), so a power cut cannot undo it and make every token issued under it unknown. The existing key tests cover the file left; a folder sync cannot be seen from a test.

## 2026-12-09 · Broker: replies answered in place are logged, ended streams are forgotten

- **A reply too large for a frame**, already answered `too_large` with its request's id, is now logged once too, with its kind, request id and size, never its content, like an event left out.
- **A model stream the outbox ended** with a chunk too large is forgotten once its subscription has ended on the connection, so a long-lived connection keeps no entry per stream it ever ran. A `models.cancel` on such a stream keeps it listed until its task stops, so no chunk follows its last one.
- `broker::Outbox` is split: frame-limit decisions in `outbox/limit.rs`, tests in `outbox/tests.rs`.
- **Checked:** a reply too large is answered `too_large` and its log line names the request and size without the content; a finished stream's entry goes and a running one's stays; another subscription's chunks still go after one is forgotten.

## 2026-12-09 · Broker: no single event stops a connection

What does not fit in one frame is never written, and the frames after it still go (`broker::Outbox`). Replies were already answered `too_large`; events now follow the same rule instead of closing the connection:

- **A durable session event** too large for a frame is left out. The next event's seq jumps past it, which the client shows as `SessionUpdate::Gap { after, next }`, then that event; the stream, the session's later events and the connection go on. A stream opened again from before it meets the same gap.
- **A live delta** that large is dropped; the `assistant` event replaces it.
- **A model chunk** that large is replaced by a last chunk, `stop: error` with `too_large`; the stream's later chunks are refused to its sender, which stops the model.
- **Any other event** (`app_event`, `rows_changed`, `service_status`, `connection`, `download_progress`) that large is dropped; what it would have changed waits for the next one that fits. App events and live query results are already held below a frame when they are made.
- Each event left out is logged once, with its kind, subscription and size, never its content.
- **Checked:** over a real socket with the client apps use, a session event too large is a gap and the events after it arrive, a delta too large is dropped and the next one arrives, a model chunk too large ends its stream with `too_large`, a status change too large is dropped, and the connection answers calls after each; in the outbox, an app event too large is dropped and the log line names the subscription and size without the content.

## 2026-12-09 · Broker: how much one socket serves at once

The engine socket now keeps to limits, all engine constants in `crates/broker/src/limits.rs` (and `blobs::APP_QUOTA`). A request over a limit is answered `too_large` with the limit in its message, and its connection goes on.

- **Connections:** at most 256 open at once, plus 4 places kept for the shell: a connection that finds the 256 taken may stay only if its first request is the shell's (no token), so the window can always connect again; if its first request carries an app's token it is answered `too_large` and closed. One past all of them is sent a single `too_large` frame and closed. At most 32 connections may act for any one app; the 33rd connection that sends the app's token is refused for that app (it still serves the shell and other apps).
- **Subscriptions:** each caller on a connection may hold at most 128 open (status feeds, event listeners, live queries, session and model streams, downloads together), of which at most 32 live queries. Callers count apart: the shell, and each app by the token it calls with. Apps share the window's connection, so an app at its limit leaves the shell and every other app on it their own room. Checked before any work starts; ending one makes room.
- **Messages in:** a declared length past the frame limit is refused before anything is read, and a body's memory grows only as its bytes arrive. A connection may wait as long as it likes between messages, but once a message has started, all of it must arrive within 30 s, or the connection is closed.
- **Messages out:** a connection holds at most 8 frames' worth of bytes (about 8 MiB) of replies and events its peer has not read, each frame counted with a little for the queue itself. Replies have a quarter of that to themselves; the events of every caller on the connection share the rest and wait for it in the order they came. Past that, senders wait, so a slow reader slows only its own subscriptions, and however busy an app's subscriptions are, a reply (the shell's or any app's) waits only for the frames already ahead of it. Frames are made when they are queued; a reply too large to frame still becomes an error for its request. (An event too large to frame closed the connection then; since the entry above it is left out and the connection goes on.)
- **Blobs:** at most 4 blob calls are worked on at once, across every connection and caller (shared, in the order they came); the rest wait their turn without holding a thread. Each app may store at most 2 GiB of blobs in all, counted at each blob's created size; a create or put past that is refused `too_large`, and deleting makes room. The shell has no quota.
- `broker::serve_limited` serves under chosen `Limits`; `serve` and `serve_until` use the defaults. The outbox is now `broker::Outbox`, which subscriptions in the gateway and the agents host send through.
- **Checked:** a flood of connections past the limit, and a freed place given back; the shell's places, which an app's first request cannot keep; one app's share of connections; a flood of subscriptions and live queries; one app at its subscription limit while the shell and another app on the same connection still subscribe; events filling their part while a reply still goes in; frame headers with bad lengths; a message that stops arriving, on a paused clock, while an idle connection is still served; the outbox budget holding a sender until a frame is written; an app over its blob quota; many blob calls at once, only a few on the pool.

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

Earlier entries (15 November and before): [engine-broker-earlier.md](engine-broker-earlier.md).
