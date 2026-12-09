# Broker: status, 16 November to 6 December

Newest first. Later entries: [engine-broker-2026-12-09.md](engine-broker-2026-12-09.md) and [engine-broker.md](engine-broker.md). Earlier entries: [engine-broker-earlier.md](engine-broker-earlier.md).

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

