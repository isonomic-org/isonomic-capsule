# Engine status

Newest first. This file is the engine's status from now on. The history of each area, moved here from `isonomic-desktop/docs/architecture/<area>/status.md` at that repo's commit `eb30c136`, is in `docs/status/`:

- [Broker](status/engine-broker.md): the socket server and the wire interfaces (tokens, blobs, events, sql).
- [Agents](status/agents.md): agent sessions over the harness host.
- [Gateway](status/gateway.md): local models, the catalogue, downloads and the chat workers.
- [Registry](status/engine-registry.md): observed state, grants.
- [Engine core and supervisor](status/engine-supervisor.md): profiles, the lazy tier, the RAM gate.
- [Services](status/engine-services.md): the database, the cache, the vector database.
- [Packaging](status/packaging.md): bundled services and the app bundle.
- [Connections](status/connections.md): the person's tool servers, their sign-ins and tools.
- [Identity](status/identity.md): the person's Isonomic ID, apps' IDs and grants, the check on every call.
- [Problem reports](status/reports.md): the engine's own reports, the log ring, the shared crate.
- [Later modules](status/engine-later.md): reserved crates.

## 2026-12-06 · Remote model providers: on the SDK's merge commit, with main's storage layer

- **`SDK_REF` is cf626b7,** the commit that merged the SDK's provider calls. The wire is the same as at the pin before it (06f8b88); the SDK's client also gained a Windows transport, which the engine does not use. The harness stays at d9511fb, as that SDK pins it, and `UI_REF` at cf92803.
- **The whole conformance run passes,** the three `permissions.` checks and `models.provider_unknown` among them: the permissions calls below serve them.
- **Providers sit on the same storage and lifecycle as everything else.** The agents host's sessions use the registry's one store, and a local model's stream is refused while the engine stops, with providers connected or not.
- **Linked folders, kit switches and their grants are in the registry's store.** Their three tables (`id_folders`, `id_kit_switches`, `id_kit_grants`) are schema step 2 of `registry.db`, and the permissions service reads and writes them on the store's threads; it used to open a connection of its own. A Capsule that already has the tables is adopted as it is. See [Registry](status/engine-registry.md).
- **Checked:** `cargo fmt`, `cargo clippy` with warnings denied, and `cargo test --workspace` against the SDK at cf626b7: everything passes.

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

## 2026-12-04 · Tests on the new chat preset

- **The chat preset at the harness pin (version 8) offers display widgets** whenever the model calls tools, so a local chat session's request now carries tools even with `engine_tools` off. The inference testkit's fake model server answers any request with tools by calling tools, so the plain-reply tests (`gateway_turn`, `session_model`, `crash_recovery`, `older_capsule`, `title_yields`) ran each turn to its steps budget. Their model is now wrapped as one that calls no tools (`PlainReplies` in the agents test support); the engine itself is unchanged.

## 2026-11-29 · Linked folders, grants and the permissions calls (#88)

- **The `permissions` interface is served** (`identity::permissions`): `grant`, `list` and `revoke` for the window, `list` for an app's own. A linked folder is a folder resource the person owns plus signed grants to the app (read; write marked "ask first"); web access is two grants; other kits are a switch (not asked, on, off). `permissions.request` is refused for everyone until a token for it can be minted (SDK open points).
- **Never linkable:** the Capsule directory, key stores, other apps' data, system folders, the home folder and what holds it answer `not_linkable` and write nothing.
- **The agents host checks these grants** (`agents::EngineGrants`): the identity check function over grants held in memory, so a warm check reads nothing from disk. Session approvals live in memory and go on purge. No kit tool is offered yet: the file service is #89.
- **Conformance passes with the permissions group on.** Deviations: `docs/kits-deviations.md`. The check's cost: `cargo test --release -p identity --test permissions_warm -- --ignored --nocapture`.

## 2026-11-29 · Remote model providers with the person's own key

- **Pins:** `SDK_REF` 06f8b88 (the head of the SDK's provider pull request at the time; now its merge commit, see the top entry), the harness at d9511fb, as that SDK pins it, `UI_REF` cf92803. `INFERENCE_REF` stays 6f71866.
- **`models.providers`, `provider_add` and `provider_remove`** (shell only): the person connects a remote model provider with their own key. The key is checked by listing the provider's models, kept in the computer's key store and nowhere else, and the models are listed as remote under `<provider id>/<model id>`. `models.stream` and agent sessions run on them for callers whose manifest allows remote models. See [Gateway](status/gateway.md).
- **The harness move is compile-only.** The agents adapter passes no folder grants, no files kit and no skill store, and hands `remember` on `approvals.decide` to the host.
- **Hardening:** a plain `http` (loopback) provider is never called through a proxy; a provider that goes quiet for 120 seconds ends the reply; a chat reply that gave its finish reason is whole without the closing frame; records in `providers.json` are checked against the address rule at start and left out if they fail; an app without remote models is answered `unknown_model` for a remote id; `local:` never names a remote model. A second provider under one long name gets an id cut so that its number fits, so it is still there after a restart.
- **Was blocked** on three `permissions.` conformance checks that came with this SDK; the permissions calls above serve them now.

## 2026-11-27 · Connected apps in chat sessions

- **Pins:** `SDK_REF` da00077, `INFERENCE_REF` 6f71866, the harness at ef14f17, as the SDK pins it (d7d8ab6 since; see [Connections](status/connections.md)). `UI_REF` stays 6e0c4a5.
- **Chat sessions get the connected-app tools** (`connections`, `connection_read`, `connection_act`, from `harness_toolkit::connected`) over the engine's connections. `connection_act` waits for the person's approval. See [Connections](status/connections.md).
- **`Connections::operations`** lists a connection's tools with their input schema and `reads_only` from the server's `readOnlyHint` (false when it says nothing).

## 2026-11-27 · Tool server connections

- **A new crate, `connections`,** keeps the person's tool servers and answers `connections.list`, `add`, `sign_in`, `remove` and `tools` for the shell (`connections::wire::Wire` behind `broker::Connections`). Each change of state is a `connection` event on the shell's status subscription. See [Connections](status/connections.md).
- **The conformance run** now uses the real connections in place of the in-memory stand-in.
- **Not yet:** the connected-app tools in chat sessions. They need the harness at ef14f17 (`harness_toolkit::connected`, `Connections::operations`), which comes with the SDK's repin. The code is ready for that change.

## 2026-11-27 · The model setup, and tools on local models

- **Pins:** `SDK_REF` 91c8d2a (connections, `models.catalogue`, `models.remove`), `UI_REF` 6e0c4a5, `INFERENCE_REF` 1e9c5c3 (tool calls on the local provider, and the 36-model catalogue with `publisher`, `about` and `min_ram_gb`), the harness at 077909e, as the SDK pins it.
- **`models.catalogue`** lists every chat and embedding model of the manifest, installed or not, with its state, a publisher and a Recommended or Not recommended label for this machine (`fits`, `fit_reason`). See [Gateway](status/gateway.md).
- **`models.remove`** deletes an installed model's file, unloading its worker first.
- **Tools reach local models**, through `models.stream` and agent sessions alike. See [Agents](status/agents.md).
- **The broker's connections seam:** `Services.connections` (`broker::Connections`) answers `connections.*`, and its changes go to the shell's status subscription as `connection` events, beside `service_status`. The engine passes `NoConnections` (every call `unsupported`) until the tool server connections land in the next pull request. The conformance run uses an in-memory stand-in (`agents/tests/conformance_support`), which reaches no server, for the SDK's connection checks.
- **`NoModels`** answers `models.catalogue` with an empty list and `models.remove` with `unknown_model`.

## 2026-11-25 · SDK_REF at the SDK's recovery kit merge

- **`SDK_REF`** moves from the recovery kit pull request's head (`1b7f2a5`) to its merge commit on the SDK's main (`ca0e4d8`). The SDK code is the same; only its CI files changed.

## 2026-11-25 · Identity: the recovery kit on the wire

- **The four calls** the SDK added (`identity.kit_export`, `kit_restore`, `kit_saved`, `kit_status`) are answered by the broker, for the shell only. `broker::Identity` has them, refused by default; `IdentityService` does the work off the runtime (`identity::kit_calls`).
- **Errors:** every refusal is `recovery_refused`, with the identity crate's fixed sentences. A word is named by its position, never by what was typed, and the kit is never quoted. A key store or disk failure is `identity_unavailable`. Nothing in the broker logs a call or a reply.
- **`kit_saved` before any export** is refused, as the interface says.
- **Through the whole engine** (`agents/tests/recovery_kit.rs`): export on one Capsule, a fresh Capsule with its own key store, wrong words, a mistyped word and a planted file refused, restore to the same ID with a new kit, and a new app approval working with grants from the restored ID.
- **A title no longer misses a prompt sent right after its reply** (`agents::model`). The title began listening for the person's next turn only once it started, so a prompt sent between the reply's end and the title's start went unseen, and the title held it for the whole quiet period. The title now also yields at once when a turn began after the reply it names. Found by `title_yields` failing on CI; a delayed title start reproduces it.
- **`SDK_REF`** points at the head of the SDK's recovery kit pull request (`1b7f2a5`) until it merges; it moves to the merge commit then. `UI_REF` follows that SDK commit's.

## Known limitations of version 1

- **Same-user trust on the engine's socket.** The socket is user-only (0600, in a user-only folder), and a caller with no token is the shell. So any program running as the same user can do what the window can: read every app's data and sessions, grant apps, stop the engine. Other users on the Mac cannot. Most desktop apps share this limit. Tokens for the shell itself are planned for Milestone 4.
- **A full disk is refused as `too_large`**, with a plain message giving the space needed and free. A code of its own waits until after version 1.
- **Attachments are kept in memory** by the agents host and would not survive a restart. Chat's attach button is off in version 1.
- **Until the person has an Isonomic ID, apps are held by their manifests alone.** The person's grants are checked on every data call once the ID exists (first run makes it before any app opens). Off the Mac, where no ID can be made, the manifests are all there is.
- **The Isonomic ID's recovery key is on the same Mac** until the recovery kit exists (isonomic-id issue 14). Its seed waits in the login keychain for the kit to show it to the person, so for now it does not help if the Mac is lost. The ID never has to be made again for it.

New entries go at the top of this file, naming the area; older ones move to their area's file when this one nears 20 KB. The spec stays in `isonomic-desktop/docs/architecture/`.
