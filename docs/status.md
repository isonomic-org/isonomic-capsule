# Engine status

Newest first. This file is the engine's status from now on. The history of each area, moved here from `isonomic-desktop/docs/architecture/<area>/status.md` at that repo's commit `eb30c136`, is in `docs/status/`:

- [Broker](status/engine-broker.md): the socket server and the wire interfaces (tokens, blobs, events, sql).
- [Agents](status/agents.md): agent sessions over the harness host.
- [Gateway](status/gateway.md): local models, the catalogue, downloads and the chat workers.
- [Remote model providers](status/providers.md): providers connected with the person's own key.
- [Registry](status/engine-registry.md): observed state, grants.
- [Engine core and supervisor](status/engine-supervisor.md): profiles, the lazy tier, the RAM gate.
- [Services](status/engine-services.md): the database, the cache, the vector database.
- [Packaging](status/packaging.md): bundled services and the app bundle.
- [Connections](status/connections.md): the person's tool servers, their sign-ins and tools.
- [Identity](status/identity.md): the person's Isonomic ID, apps' IDs and grants, the check on every call.
- [Problem reports](status/reports.md): the engine's own reports, the log ring, the shared crate.
- [Later modules](status/engine-later.md): reserved crates.

## 2026-12-08 · Review and QA: stress and integration tests, findings listed

- **Findings** of a review of every crate are in [qa/2026-12-08-review.md](qa/2026-12-08-review.md), each with where, how to reproduce and a suggested fix. Nothing is fixed in this change.
- **New stress tests** (hermetic, the heavy ones ignored): a flood of connections and hostile frames on the broker's socket, many apps' blobs at once, the engine killed with SIGKILL in the middle of blob writes, app SQL under contention and cancellation, many agent sessions with streams stopped and started again, the RAM ledger under concurrent reservations, the registry killed mid-write, a full disk, and restart storms in the supervisor.
- **New opt-in integration tests** against the real bundled programs: many apps' SQL, blobs, events and a live query at once over the socket on a real database server (`broker --test real_database`), and the vector database written to, killed and started again with its data (`supervisor --test vector_real`).
- **The SDK conformance suite** passes in full, on the stand-in and on a real database server.
- **Moved out of this file:** the tests on the new chat preset (4 Dec) to [Agents](status/agents.md).

## 2026-12-07 · Remote model providers: the rule at every turn, and what the wire tests hold

- **A session's remote model is checked at every turn** (`agents::turn_model`). `sessions.send` and `sessions.continue` look at the manifest of the app that owns the session as it stands then, so an app whose manifest loses `remote` gets no further turn on a remote model on the sessions it already has, from the app or from the window (`unknown_model`). Its sessions on local models go on, and so do the person's own.
- **The turn check refuses when it cannot decide.** A session that cannot be opened, a preset that cannot be read, and an app's session reached from the window when the app's manifest cannot be looked up are all refused. A model name of a provider model's shape (`<provider>/<id>`) that no local model has counts as remote whether or not a provider lists it at that moment, so a provider that is disconnected and connected again, or lists its models again, opens no gap.
- **A grant recorded as revoked allows nothing at once,** also when its row could not be removed from `registry.db`. It used to answer Allow until the next start. It stays listed, so revoking it again removes it.
- **A key the provider quotes in its model list is never saved or shown:** a model whose id holds the key is left out, and the key is cut out of names.
- **Tested against a scripted provider** (`test-support`): redirects are never followed, a reply cut before its finish reason is an error, a quiet provider ends the reply, an `http` provider is not called through a proxy; and sessions on a remote model at the agents level (limits, a whole turn, tool calls). See [Remote model providers](status/providers.md).
- **Moved out of this file:** the provider entries of 6 Dec and 29 Nov to [Remote model providers](status/providers.md); linked folders (29 Nov) and the recovery kit on the wire (25 Nov) to [Identity](status/identity.md); connected apps and tool server connections (27 Nov) to [Connections](status/connections.md).

## 2026-12-06 · Memory reservations for starting models, pooled app SQL, token lookups from memory

- **Gateway and engine core: a RAM reservation ledger.** The gate read free memory and kept no state, so two cold model starts at once both passed. `capsule_core::RamLedger` admits a load and reserves its running estimate (file + 20 % + 0.5 GiB, the figure `fit` shows) in one step. Each model worker's gate reserves at the moment the inference supervisor launches it, restarts included. The reservation ends when the worker next leaves Starting (ready, or failed), and never outlives the start's time limit by more than 30 s. A load must now fit the larger of model + headroom (as before) and its running estimate, so the gate is never looser than it was. The refusal says another model is still starting.
  - **Memory a starting load has already taken is not counted twice.** The free-memory reading falls as a model loads. The ledger keeps the reading it expects once every standing start has loaded, and holds back only what the reading still has to fall to get there, never more than is reserved. A second start that fits (embeddings beside chat) is admitted halfway through the first one's load. A fall is taken for the loads'; if something else took the memory, the gate's own reading and headroom still apply.
  - **The binary makes the gate, the ledger, the service stack and the gateway in one place** (`memory.rs`), so the stack's gated starts and the gateway's models ask the same ledger.
- **App databases: one app's slow statement no longer blocks every app's SQL.** The map of connections was locked while waiting for a role's connection. Connections are now pooled by role, two each, and the pools are locked only to take or give back a connection. App setup stays one at a time.
  - **At most 40 connections are open over all apps** (`appdb::MAX_OPEN`). At the limit, the connection idle longest is closed for the role that needs one; a call waits only when all 40 are out. A connection unused for five minutes is closed by the next call of any app. The server is now started with `max_connections=100` stated (it was the server's default), so the engine's limit is held to a known figure.
  - **Statements prepared on a connection are kept** (64 per connection, by schema and text; past that the connection starts over) and run again without a parse. A call is run again, once and from its start, only when a statement kept from an earlier call is itself refused as stale while it runs. An error in a statement prepared in the same call (a syntax error, a missing table) is the caller's answer and reruns nothing.
  - **Whether a statement wrote** is still asked every time, since any method may run a write. The question travels with the statement as a plain query and costs no round trip. Nothing is prepared for it, so an app that discards its connection's prepared statements cannot make it fail.
- **Broker: a token resolves from memory.** `Apps::manifest` keeps each token's manifest (`Arc<Manifest>`) after the first lookup and drops everything kept on each approval, under the lock the approval is recorded under. Unknown tokens are not kept.
- **Identity: a call no grant covers is remembered.** Once an app's grants have been issued and a call is still not covered, the same call is refused from memory; it no longer re-issues grants and rewrites resources on a blocking thread each time. Every miss is forgotten on an approval, on the catch-up of earlier approvals, on a change of the person's ID, and when the catch-up inside one app's check records a resource that was not there, since another app may have asked for that very name.
- **Tests:** all hermetic.
  - The ledger with a reading the test moves during a start, and two starts overlapping mid-load.
  - The binary's wiring: a reservation made through the gateway's ledger refuses a gated service on the stack.
  - The pooled database client against a fake server that speaks the real wire protocol (`crates/appdb/tests/support`): the connection limit over 48 apps, the 64-statement limit, a batch rerun whole after a stale statement, a syntax error and a missing table that rerun nothing, an app that discards its prepared statements.
  - Identity: one app's remembered miss is checked again after another app's catch-up records the schema.
  - Not run here: the real-database tests (`--ignored`, need the server binaries).

## 2026-12-06 · Supervisor: the ported lifecycle, fixed

A change to ported code (rule 10). Omar approved it, and explicitly the behaviour that goes beyond a straight port: the retries of a core service's first start, a second `start` that joins a restart under way, and the new `ServiceError::Stopped`. Details in [Engine core and supervisor](status/engine-supervisor.md).

- A failed spawn returns to Stopped. The log pump reads past bytes that are not UTF-8, and past a read error. The backoff starts over after a run that stayed healthy for 10 minutes.
- A start that fails cleans up after itself. A start timeout and a hang kill the whole process group. A crashed child's pid is forgotten at once.
- **A stop never waits behind a start:** it ends the readiness wait, a probe in flight included, and the monitor's backoff, and leaves a newer start alone.
- **A core service (tiers 0 and 1) whose first start fails is retried** under the breaker, and the engine's cold start waits for the retries. Lazy services are not retried.
- **A start that is given up cuts nothing off half way.** Quit gives up a core start that has not settled in 30 s: the launches under way stay whole and are stopped in order, and tier 1 is not started after it.
- This closes the two supervisor items left open on 2026-12-04.
- Older identity entries (17 and 16 Nov) moved to [Identity](status/identity.md).

## 2026-12-06 · The vector database ships

Omar's decision of 6 Dec. It replaces the deferral of 15 Nov, which held the vector database back until its first user in wave 3.

- **Registered on the lazy tier.** The engine registers `vector` beside the database and the cache, as a tier-2 service (`supervisor::vector::register`): nothing runs until `Stack::ensure_started("vector")`, and until then it is left out of `system.status`. Its directory and key are made at engine start; its log is `logs/vector.log` and its pid file `vector.pid`. See [Services](status/engine-services.md).
- **One left running is stopped at engine start,** not at its first use, which on this tier may never come. The engine does it once it holds its socket.
- **A fault is not fatal.** If its directory or key cannot be made, the engine logs it and starts without the vector database; every use is refused until the next start.
- **Bundled.** Its entry in `sidecars.json` (1.20.1, both Macs and Linux) is no longer deferred, so `fetch-sidecars` installs it and the app's bundle step ships it. Its release archive holds the program alone, so its licence text is a pinned download of its own (`licenseUrl`, `licenseSha256`); a changed licence pin installs it again. See [Packaging](status/packaging.md).
- **Tested** hermetically. The service (`crates/supervisor/tests/vector_service.rs`, through the engine's own registration call): first use, readiness, a wrong key refused, back after a crash, started again after a stop and under the next engine, a clean stop. The engine binary (`bin/isonomic-capsule/tests/vector_engine.rs`): one left running is stopped at start, and a directory that cannot be made does not stop the engine.
- **Not yet:** nothing in the engine calls it. No interface reaches it, and no part starts it, until its first user (Chat projects or the memory index) lands.
- **For the orchestrator:**
  - The spec and status in isonomic-desktop still say deferred, and the app grows by the program's size (75 MB arm64, 84 MB x86_64 unpacked).
  - A run of the real program under the engine on the Intel Mac is still owed; see Services.
  - **A ruling on rule 7 is needed.** The program's own name is in `sidecars.json` (the entry's name and its download addresses, now the licence's address too) and in two constants in `supervisor::vector` that locate it in the bundle. Both were on main before this work. The other bundled programs are named in the same places. This work names it nowhere else: tests and docs go through the constants. Either these places are allowed to name a bundled program, or the entry and its folder are renamed, which the window's bundle step must follow.

## 2026-12-06 · One storage layer for the registry; SQLite off the runtime

Ranks 1 and 2 of the [ranked changes](architecture-changes.md) to the [architecture](architecture.md). Detail in [Registry](status/engine-registry.md).

- **`registry::Store` is the one way into `registry.db`.** It owns every table's definition, the schema version (`PRAGMA user_version`) and the settings: write-ahead logging, `synchronous=FULL`, foreign keys on, a five second busy timeout on every connection. The service table had no busy timeout before.
- **SQLite runs on the store's own threads:** one writer, two readers. Sessions, approvals, service state, stored files' rows and the ID's resources all go through it. Session calls await the answer; calls that cannot await hand their worker's other tasks on before they wait.
- **The start-up check finishes what a crash interrupted** before it judges the file: a commit cut short is rolled back, and commits in the write-ahead log are read. It used to read the main file alone, which could set a recoverable registry aside.
- **`connections.json` survives a power cut:** part file, sync, rename, folder sync (`capsule_core::durable`). It was renamed without a sync and could come back empty.
- **Not a format change.** A Capsule from 0.9.0 is adopted as it is, and still opens in 0.9.0 afterwards.

## 2026-12-06 · Broker, model stream and lifecycle fixes

- **Broker.** A reply too large to frame is answered with an error for the same request (`too_large`); it used to end the writer and leave the client waiting on an open socket. An event too large to frame closes the connection, so its subscriber sees it. `system.subscribe` listens before its snapshot and forwards only after its reply is queued. Subscriptions that ended are forgotten at the next request.
- **Model streams.** A stream that ends with no finish reason is a transient error (`model.ended`), never a complete reply, and a failure part way is transient too, so the host tries the step again. `models.stream` ends such a reply with `stop: error`. Token counts are still chunk counts: the inference provider reports no usage.
- **Lifecycle.** SIGTERM and SIGINT are handled from the engine's first line. Shutdown order: no new connections, the agents host, the model workers, the services by tier, the socket file. Nothing starts again on a connection that is still open, and every step has a time limit, so the socket file is always removed. Detail in [Broker](status/engine-broker.md).
- **Tests:** one regression test per fix, and a scripted model server in `test-support`.

## 2026-12-04 · Robustness pass

- **The token key is linked into place whole.** It was written in place, so a crash mid-write left a short `secrets/token.key` that stopped every later start. Each create writes its own part file, so two at once agree on the one key on disk. The Capsule marker is now synced before its rename.
- **A recovery restore can be retried** after one that failed having stored its seed: it takes the next key generation with no kept seed. A fork kept before a restart is no longer overwritten by the next one.
- **Connections:** a tool server's or sign-in server's answer is refused as soon as it passes the cap, not after it is all read. Only the return carrying the sign-in's own `state` can end a sign-in, and a silent client no longer holds the page. A sign-in finishing after its connection was removed no longer keeps its credential. Tested.
- **Flaky tests:** stand-in programs are written by a child process, so a fork elsewhere cannot make them "text file busy". The connected-apps test waits for the first turn's title before scripting the next turn.
- **Review fixes:** the sign-in page reads each connection on its own, at most 16 at once, so silent clients hold neither the page nor the engine's descriptors; its tests run on the real clock with no wait to pass. A sign-in's credential is written on a blocking thread with no lock held, then deleted again if the connection was removed meanwhile. `Connections::sign_ins_done` waits for background sign-ins, and the connection tests wait on change events, not sleeps. `write_executable` lives in the new `test-support` crate.
- **Open, ported supervisor (needs approval):** a failed spawn leaves a service at Starting; the log pump stops at the first line that is not UTF-8.

## 2026-11-27 · The model setup, and tools on local models

- **Pins:** `SDK_REF` 91c8d2a (connections, `models.catalogue`, `models.remove`), `UI_REF` 6e0c4a5, `INFERENCE_REF` 1e9c5c3 (tool calls on the local provider, and the 36-model catalogue with `publisher`, `about` and `min_ram_gb`), the harness at 077909e, as the SDK pins it.
- **`models.catalogue`** lists every chat and embedding model of the manifest, installed or not, with its state, a publisher and a Recommended or Not recommended label for this machine (`fits`, `fit_reason`). See [Gateway](status/gateway.md).
- **`models.remove`** deletes an installed model's file, unloading its worker first.
- **Tools reach local models**, through `models.stream` and agent sessions alike. See [Agents](status/agents.md).
- **The broker's connections seam:** `Services.connections` (`broker::Connections`) answers `connections.*`, and its changes go to the shell's status subscription as `connection` events, beside `service_status`. The engine passes `NoConnections` (every call `unsupported`) until the tool server connections land in the next pull request. The conformance run uses an in-memory stand-in (`agents/tests/conformance_support`), which reaches no server, for the SDK's connection checks.
- **`NoModels`** answers `models.catalogue` with an empty list and `models.remove` with `unknown_model`.

## Known limitations of version 1

- **Same-user trust on the engine's socket.** The socket is user-only (0600, in a user-only folder), and a caller with no token is the shell. So any program running as the same user can do what the window can: read every app's data and sessions, grant apps, stop the engine. Other users on the Mac cannot. Most desktop apps share this limit. Tokens for the shell itself are planned for Milestone 4.
- **A full disk is refused as `too_large`**, with a plain message giving the space needed and free. A code of its own waits until after version 1.
- **Attachments are kept in memory** by the agents host and would not survive a restart. Chat's attach button is off in version 1.
- **Until the person has an Isonomic ID, apps are held by their manifests alone.** The person's grants are checked on every data call once the ID exists (first run makes it before any app opens). Off the Mac, where no ID can be made, the manifests are all there is.
- **The Isonomic ID's recovery key is on the same Mac** until the recovery kit exists (isonomic-id issue 14). Its seed waits in the login keychain for the kit to show it to the person, so for now it does not help if the Mac is lost. The ID never has to be made again for it.

New entries go at the top of this file, naming the area; older ones move to their area's file when this one nears 20 KB. The spec stays in `isonomic-desktop/docs/architecture/`.
