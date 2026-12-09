# Engine status

Newest first. This file is the engine's status from now on. The history of each area, moved here from `isonomic-desktop/docs/architecture/<area>/status.md` at that repo's commit `eb30c136`, is in `docs/status/`:

- [Broker](status/engine-broker.md): the socket server and the wire interfaces (tokens, blobs, events, sql); older entries in [earlier 9 December](status/engine-broker-2026-12-09.md), [16 November to 6 December](status/engine-broker-2026-11.md) and [its earliest file](status/engine-broker-earlier.md).
- [Agents](status/agents.md): agent sessions over the harness host.
- [Gateway](status/gateway.md): local models, the catalogue, downloads and the chat workers; older entries in [its earlier file](status/gateway-earlier.md).
- [Remote model providers](status/providers.md): providers connected with the person's own key.
- [Registry](status/engine-registry.md): observed state, grants.
- [Engine core and supervisor](status/engine-supervisor.md): profiles, the lazy tier, the RAM gate.
- [Services](status/engine-services.md): the database, the cache, the vector database.
- [Packaging](status/packaging.md): bundled services, the app bundle and its notice; older entries in [its earlier file](status/packaging-earlier.md).
- [Connections](status/connections.md): the person's tool servers, their sign-ins and tools; older entries in [its earlier file](status/connections-earlier.md).
- [Identity](status/identity.md): the person's Isonomic ID, apps' IDs and grants, the check on every call.
- [Identity, earlier 9 Dec](status/identity-2026-12-09.md), [17 to 29 Nov](status/identity-2026-11.md) and [16 Nov and earlier](status/identity-earlier.md): its older entries.
- [Problem reports](status/reports.md): the engine's own reports, the log ring, the shared crate.
- [Vault and later modules](status/engine-later.md): the secret store, and the reserved crates.
- [9 Dec, earlier](status/earlier-2026-12-09.md), [7 and 8 Dec](status/earlier-2026-12-08.md) and [earlier entries](status/earlier.md): older entries, moved out of this file.

## 2026-12-09 · Tests: the time since a stop read from a clock the test moves

- **Gateway:** whether a reply follows a recent stop (the 3 s window before it asks for the stopped reply's slot) is read from an injectable clock, the system's monotonic clock by default, so the engine behaves as before; the stop test moves a manual clock and also shows a reply past the window does not wait ([Gateway](status/gateway.md)). **Supervisor:** the stand-in in the test of a stop that overlaps a newer start notes when it ignores the stop signal, and the test stops it only after that. No wire change.

## 2026-12-09 · Identity: a recovery kit restore stopped part-way is finished at the next start

- A restore marks its set-aside of this Mac's unused ID, and the next start finishes a stopped one: the restored ID stays if it was written whole, otherwise this Mac's own ID comes back. A read of the ID waits for a restore in progress instead of making one in its gap. A restore whose kit status cannot be written still gives the new kit and says so. Details in [Identity](status/identity.md) (#210).

## 2026-12-09 · App databases: what a write reaches follows readers granted access at run time

- **App databases:** each write now works out which apps it reaches through any right granted at run time on a schema or on anything in it, as well as through manifest read lists, transitively, asked in the write's own transaction; a right everyone holds or a role no placed app has, a large object written, or a change to the catalogue's schemas, tables, columns, functions or default rights (a revoke, a drop) makes it reach everything, and so does removing an app's data. Scoped live-query reruns stay off: every write still runs every live query again, as before. A measurement of what reruns cost, run by hand on a real server, is added (part of #215; [Broker](status/engine-broker.md)). **Supervisor:** two doc comments fixed. No wire change.

## 2026-12-09 · Tests across the engine: every open-ended wait has an upper limit

- **Tests:** outside the supervisor too, the tests' waits for a channel, a notify, a joined task or thread, a stand-in's connection or a child's file are bounded by one shared limit in `test-support` (`bound::within` and its siblings for polls, threads and blocking work), so a hang fails its test instead of holding the run. The limit is a safety net only: no outcome depends on it. Polls that slept between looks now yield instead, or wait on the change itself. No engine code changed.

## 2026-12-09 · Supervisor: a lazy start given up before it launches frees its memory at once

- **Supervisor:** a gated lazy start whose caller stops waiting while nothing is starting the service (it waited its turn, the control lock, or its data folder) started nothing; its RAM reservation now ends at once. Before, the service's state never moved, so the reservation stood until its time limit and could refuse other starts. A caller that leaves while a launch is in flight (counted from before its task is spawned until the task ends) or while the service is Starting keeps the reservation, which ends as that start settles. The launch task moves to `launch.rs`.

## 2026-12-09 · Supervisor tests: every wait has an upper limit

- **Tests:** every wait in the supervisor's tests for a start, a shutdown, a caller or a held protocol answer is bounded by one shared limit, so a hang fails its test instead of holding the run. The limit is a safety net only: no outcome depends on it. The poll for a stand-in's signal handler no longer sleeps.

## 2026-12-09 · Vault v0: one store for the engine's secrets

- **Vault:** a new `vault` crate holds the engine's small secrets by name: connections' tokens and sign-ins, remote model providers' keys and the ID's recovery seed, through one trait (`get`, `set`, `delete`, `put_once`). The Mac keychain back end moved over unchanged, with the same service and account names, so an existing install reads what it kept; a test pins them. Elsewhere secrets stay in memory and do not survive a restart, as before. A typed helper keeps remote host keys under the Capsule's id and refuses a missing one in plain words; nothing calls it yet. No change for apps or the window. See [Vault and later modules](status/engine-later.md), which now also lists which reserved crates exist.

## 2026-12-09 · App databases: where each schema lives, scoped reruns built (off), removing an app's data

- **App databases:** each schema is placed in the database it lives in with the role that owns it, the window's statements find their owner without a lookup once it is set up, running an app's live queries again only for writes they may see is built but off (every write still runs every live query), and an engine-internal function removes an app's data, refusing while other apps' objects depend on it (nothing calls it yet) ([Broker](status/engine-broker.md)). No wire change.

## 2026-12-09 · Recovery kit: words compared in constant time and cleared after use; a failed restore puts the ID back

- **Identity:** what the recovery words derive is compared in constant time, and the seed, the words and their working buffers are cleared from memory after use; the words on the wire wait for the SDK (`docs/requests.md`, S1). A restore that fails after setting this Mac's unused ID aside puts it back and says so (closes #81, #147; [Identity](status/identity.md)).

## 2026-12-09 · Supervisor: a start whose caller stops waiting always launches

- **Supervisor:** a start's move to Starting now happens in the start's own task, with the launch. Before, a caller that stopped waiting just after Starting was told, and before the launch began, left the service Starting with nothing running: a gated service's RAM reservation then stood until its time limit, and the lazy start never settled. Now the launch always follows, settles, and ends the reservation.
- **Tests:** the RAM reservation tests bound their waits, so a start that never settles fails the test instead of holding the run.

## 2026-12-09 · Built on SDK adfdc03 and harness 25a19d8: an undo the person confirmed may overwrite

- **Pins:** `SDK_REF` `adfdc03`, the harness crates at `25a19d8` (the SDK's). No wire change.
- **Files, an undo told to overwrite** (harness #160, `undo_with`): once the person confirms after `files.undo_conflict`, what is in the way goes to the Trash, never away, a removed folder above is made again, and the change is put back; the undo is noted with what it moved (`EngineFiles::overwritten`). A folder above that is now a file, a protected place, a later change and the permission checks still refuse it, changing nothing ([Agents](status/agents.md), `docs/kits-deviations-files.md`).
- **Files, moved folders:** an undo no longer wrongly answers `files.undo_conflict` after the engine's own changes when a folder an undo made was removed after the moved folder was noted, or when the engine moved the folder, or one above it, again.
- **Docs:** the file service's changing deviations moved to `docs/kits-deviations-files.md`.

## 2026-12-09 · Agents: client tools follow an app's own session streams; title replies tested

- An app counts as connected for client tool calls while it holds a live session stream, not while a connection it called on is open: an app on a shared connection that goes mid-call now leaves the call to end `client.gone` at its deadline. Title replies from a small model (turn header and thinking, cut off, empty) are tested end to end. See [agents](status/agents.md).

## 2026-12-09 · Built on SDK 263987f and harness ffbc903: changes over the kept limit, undo conflicts

- **Pins:** `SDK_REF` `263987f`, the harness crates at `ffbc903` (the SDK's). No wire change.
- **Files, a change over the kept limit** (closes #89's last item): each change is now told its call's own `reversible_at` answer (`write_with`, `rename_with`, `trash_with`). Told it cannot be undone, a write to a file over 16 MiB is made with nothing kept, an append copying the old file into the temporary one as it reads it; its undo, and the undo of an earlier change on the same place, answer that it cannot be undone. Told it can, a file grown past the limit since is refused with `files.too_large` and left as it is ([Agents](status/agents.md), `docs/kits-deviations.md`).
- **Files, undo conflicts:** an undo whose places were changed some other way since, or a folder above one is gone or no longer a folder, now answers `files.undo_conflict` (was `files.changed_since`, which stays for a later change still to be undone), changing nothing. A moved folder's contents count too, noted again only after the engine's own changes inside it. A write renames over the old file only if it is untouched since it was read.
- **Conformance:** the SDK's 11 new checks pass. The test engine now serves `models` through the engine's gateway, with a stand-in worker, a loopback model server for a default embeddings model, and no remote providers.

## 2026-12-09 · Identity, supervisor, engine core and connections: small fixes

- **Identity:** an export reads the ID inside the recovery kit's lock; an unreadable registry refuses a restore with a message of its own ([Identity](status/identity.md)).
- **Supervisor and engine core:** a state change is published even when its caller stops waiting; a pid file dated after now is stale; a new durable file counts as saved once linked; a shared run folder others can only read is made user-only ([Engine core and supervisor](status/engine-supervisor.md)).
- **Connections:** closing a local tool server tells its writes to give up first ([Connections](status/connections.md)).

## 2026-12-09 · Agents and connections: no waits on a reader that stopped

- **Agents:** a model step cancelled while the host holds its stream full and unread ends at once and frees its place on the model server ([Agents](status/agents.md)).
- **Connections:** closing a local tool server returns promptly even while a write to its full input is stuck ([Connections](status/connections.md)).

## 2026-12-09 · Supervisor, engine core, packaging and reports: safer stops and writes

- **Supervisor:** a leftover service is stopped only if it started before its pid file was written; a stop kills helpers left in the group; output lines are cut at 16 KiB; services start in their data folder; registry writes for state changes leave the runtime thread ([Engine core and supervisor](status/engine-supervisor.md)).
- **Engine core:** the log reopens after a failed open; the RAM ledger times reservations on a monotonic clock and asks its probes outside its lock (same file).
- **Packaging:** files that only share the universal magic are not binaries; a program that is not a Mac executable fails an Apple target ([Packaging](status/packaging.md)).
- **Reports** are synced and never share a name; a killed save's part file is swept ([Problem reports](status/reports.md)).

## 2026-12-09 · Restores take turns, safe writes at once, and smaller fixes

- Identity: one recovery kit restore at a time; a registry that cannot be read counts as in use; the kit's status, identity files and the resources cache are safe with calls at once ([identity](status/identity.md)). Connections: a connection that could not be saved leaves no token ([connections](status/connections.md)). App databases: the time limit's words name 60 s as a default ([broker](status/engine-broker.md)). Registry: a stop is counted even when the run folder cannot be written ([registry](status/engine-registry.md)). Files and blobs: tests and notes ([agents](status/agents.md), [gateway](status/gateway.md)).

## 2026-12-09 · Built on SDK 73d0aae and harness 2a3109c

- **Pins:** `SDK_REF` `73d0aae`, the harness crates at `2a3109c` (the SDK's). No wire change. The agents crate's tests also use `harness-tools` at the same commit, to call the files tools directly.
- **Files:** the files tools ask `FileSystem::reversible_at` for each place a change touches; the service answers no for a file over the 16 MiB kept for an undo, so the approval says `reversible: false`. Such a change is still refused with `files.too_large` ([Agents](status/agents.md), `docs/kits-deviations.md`).
- **Saving skills:** the harness's in-memory scopes can now withhold `skill_save` per app (`MemoryScopes::allow_skill_save`). The engine's own resolver keeps the default for `may_save_skills` until skills are on the wire.

## 2026-12-09 · Built on SDK 44afb93 and harness 9de6d7e

- **Pins:** `SDK_REF` `44afb93`, the harness crates at `9de6d7e` (the SDK's). No wire change.
- **Reports** are written with `Report::document`, whose field order is fixed in every build ([Problem reports](status/reports.md)).
- **Attachments:** the host checks an attachment's owner from the blob's row alone, reading no bytes; at start the agents host forgets sends a crash left unanswered and deletes blob files with no row; a refused send whose cleanup fails still answers the host's refusal ([Agents](status/agents.md), [Broker](status/engine-broker.md)).
- **Saving skills:** the host now asks the engine whether an app may save skills (`ScopeResolver::may_save_skills`). The manifest has no such permission yet and the engine serves no skills, so the engine keeps the host's default (every app, as its preset says); it will answer from the manifest once skills are on the wire.
- **Input bounds:** a message, a worded decision or a client tool's error over 8 MiB as JSON answers `bad_request`, a client tool list over it `invalid_tools`, preset text over it `invalid_preset`, as the interface gives; nothing in the engine answers first with another code. Over an app's connection such input is already over the frame limit (1 MiB) and answered `too_large` by the frame rule.
- **Files:** the contract's reading rows also run against the service with no blob store, which only reads; `files_read.rs` keeps only what the contract does not check.
- **Models that always reason:** the interface's new section describes what the engine already does (`crates/gateway/src/reasons.rs`); nothing changed.

## 2026-12-09 · The engine binary in a test of the whole engine

- **The commands stay as they are:** `cargo run --bin isonomic-capsule` and `cargo xtask fetch-sidecars` are unchanged. New beside them: `cargo xtask model-server-standin <dir> [--reply=<file>]` makes a bundle folder with a stand-in model server in place of the bundled one, and every service already fetched into `sidecars/` linked in beside it (`sidecars/` itself is not touched). Start the engine with `ISONOMIC_BUNDLE_DIR=<dir>`.
- **Two variables for such a test** (details in [Gateway](status/gateway.md)): `ISONOMIC_MODEL_MANIFEST=<absolute path>`, a model catalogue read in place of the built-in one, whose models may come from a plain address on this computer; and `ISONOMIC_MODEL_MEMORY_FLOOR=<bytes>`, a lower memory floor, read only together with a test catalogue.
- **What a test may leave out:** nothing has to be on Linux any more: the database, the cache, the vector database and the model server all fetch for x86_64 and arm64 Linux. The vector database starts on first use only. A test that gives the database and the cache stand-ins that exit sees `core services did not start` in the log, by design: the engine serves on, and models, downloads and agent sessions (kept in the registry) work without them; only `sql` calls need the database. The database refuses to run as root.
- **Tested:** `bin/isonomic-capsule/tests/model_turn.rs` starts the engine binary on a scratch Capsule with a test catalogue served by the test, a floor of zero and the stand-in server, then over the SDK's client: `models.recommended`, `models.download`, a turn stopped after its first word and continued to `done`, the continued request ending with the reply kept, and shutdown. It needs nothing fetched.

## Known limitations of version 1

- **Same-user trust on the engine's socket.** The socket is user-only (0600, in a user-only folder), and a caller with no token is the shell. So any program running as the same user can do what the window can: read every app's data and sessions, grant apps, stop the engine. Other users on the Mac cannot. Most desktop apps share this limit. Tokens for the shell itself are planned for Milestone 4.
- **A full disk is refused as `too_large`**, with a plain message giving the space needed and free. A code of its own waits until after version 1.
- **Until the person has an Isonomic ID, apps are held by their manifests alone.** The person's grants are checked on every data call once the ID exists (first run makes it before any app opens). Off the Mac, where no ID can be made, the manifests are all there is.
- **The Isonomic ID's recovery key is on the same Mac** until the recovery kit exists (isonomic-id issue 14). Its seed waits in the login keychain for the kit to show it to the person, so for now it does not help if the Mac is lost. The ID never has to be made again for it.

New entries go at the top of this file, naming the area; older ones move to their area's file when this one nears 20 KB. The spec stays in `isonomic-desktop/docs/architecture/`.
