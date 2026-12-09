# Broker: status, 9 December (earlier)

Newest first. Later entries: [engine-broker.md](engine-broker.md). Earlier entries: [engine-broker-2026-11.md](engine-broker-2026-11.md).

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
