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
- [Sandbox](status/sandbox.md): local agent sandboxes and `run_command`.
- [Problem reports](status/reports.md): the engine's own reports, the log ring, the shared crate.
- [Vault and later modules](status/engine-later.md): the secret store, and the reserved crates.
- [9 Dec, earlier](status/earlier-2026-12-09.md), [7 and 8 Dec](status/earlier-2026-12-08.md) and [earlier entries](status/earlier.md): older entries, moved out of this file.

## 2026-12-13 · Local agent sandboxes (off by default)

A new crate, `sandbox`, and an agent tool, `run_command`, behind `ISONOMIC_AGENT_SANDBOX=on`. Design: [sandbox.md](sandbox.md). Detail and history: [Sandbox](status/sandbox.md).

- **One policy, a backend per OS.** A backend that cannot enforce the policy refuses to spawn.
- **Linux:** Landlock, seccomp, and user, PID, network and IPC namespaces where the kernel allows them. Tested on the real kernel.
- **Offered only where a command is held:** it cannot signal the engine or leave the group its kill ends. That is Linux with namespaces or Landlock ABI 6. The Mac backend is written but refused (never run on a Mac, and it cannot hold the group); Windows has none.
- **The person approves every run.** Each session works in `<capsule>/agents/workspaces/<session>`, network off. A workspace is capped at 1 GiB or 100,000 entries (a command that grows it past that is stopped) and is removed when its session is purged.
- **The kernel level is explicit:** below Landlock ABI 6 (kernels before 6.12) commands are offered only with namespaces, and the engine log says what holds a command on this machine.
- **Not yet:** the built-in chat preset does not list `run_command`, so chat sessions are not offered it. That needs the tool in the harness's chat preset.

## 2026-12-09 · Remote models: the usage book at shutdown, and set-aside books kept apart

- **Gateway:** the engine's shutdown writes the remote usage book last, so a count whose write was still queued is not lost; a second unparsable book moved aside in the same second gets a name of its own (`-2`, `-3`, ...) instead of replacing the first. No wire change. See [Remote model providers](status/providers.md).

## 2026-12-09 · Remote models: what they used, per app and project

- **Gateway:** a remote reply's token usage, as its provider reports it, is kept in a usage book per app, project and model (`remote-usage.json`), reaches the last chunk of `models.stream`, and a session step's own usage. A reply the remote switch ends counts what was reported up to then. The per-app and per-session meters now count a remote model's real input and output tokens, not chunks. Nothing on the wire names a project yet. See [Remote model providers](status/providers.md).

## 2026-12-09 · Remote model providers: keys by handle, a provider test, orphaned keys deleted again

- **Gateway:** the providers file keeps each provider's key handle (`provider:<id>`, the name the key was always kept under) and the key is read by it for every request; a key the vault will not delete is kept as an orphaned handle and deleted again later; `Providers::test` lists a provider's models with its handle's key; a refused change names the field and the rule only. No wire change. See [Remote model providers](status/providers.md).

## 2026-12-09 · Identity: finishing a stopped restore handles more of what it finds

- A restored log that is not text or not a plain file now puts this Mac's ID back instead of refusing at every start; a stop just after the restored ID is written still leaves its log in the directory; two set-asides in the same second each get a folder of their own. Details in [Identity](status/identity.md).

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

## Known limitations of version 1

- **Same-user trust on the engine's socket.** The socket is user-only (0600, in a user-only folder), and a caller with no token is the shell. So any program running as the same user can do what the window can: read every app's data and sessions, grant apps, stop the engine. Other users on the Mac cannot. Most desktop apps share this limit. Tokens for the shell itself are planned for Milestone 4.
- **A full disk is refused as `too_large`**, with a plain message giving the space needed and free. A code of its own waits until after version 1.
- **Until the person has an Isonomic ID, apps are held by their manifests alone.** The person's grants are checked on every data call once the ID exists (first run makes it before any app opens). Off the Mac, where no ID can be made, the manifests are all there is.
- **The Isonomic ID's recovery key is on the same Mac** until the recovery kit exists (isonomic-id issue 14). Its seed waits in the login keychain for the kit to show it to the person, so for now it does not help if the Mac is lost. The ID never has to be made again for it.

New entries go at the top of this file, naming the area; older ones move to their area's file when this one nears 20 KB. The spec stays in `isonomic-desktop/docs/architecture/`.
