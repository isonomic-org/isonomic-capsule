# Engine status

Newest first. This file is the engine's status from now on. The history of each area, moved here from `isonomic-desktop/docs/architecture/<area>/status.md` at that repo's commit `eb30c136`, is in `docs/status/`:

- [Broker](status/engine-broker.md): the socket server and the wire interfaces (tokens, blobs, events, sql); older entries in [its earlier file](status/engine-broker-earlier.md).
- [Agents](status/agents.md): agent sessions over the harness host.
- [Gateway](status/gateway.md): local models, the catalogue, downloads and the chat workers; older entries in [its earlier file](status/gateway-earlier.md).
- [Remote model providers](status/providers.md): providers connected with the person's own key.
- [Registry](status/engine-registry.md): observed state, grants.
- [Engine core and supervisor](status/engine-supervisor.md): profiles, the lazy tier, the RAM gate.
- [Services](status/engine-services.md): the database, the cache, the vector database.
- [Packaging](status/packaging.md): bundled services, the app bundle and its notice; older entries in [its earlier file](status/packaging-earlier.md).
- [Connections](status/connections.md): the person's tool servers, their sign-ins and tools; older entries in [its earlier file](status/connections-earlier.md).
- [Identity](status/identity.md): the person's Isonomic ID, apps' IDs and grants, the check on every call.
- [Identity, 16 Nov and earlier](status/identity-earlier.md): its older entries.
- [Problem reports](status/reports.md): the engine's own reports, the log ring, the shared crate.
- [Later modules](status/engine-later.md): reserved crates.
- [7 and 8 Dec](status/earlier-2026-12-08.md) and [earlier entries](status/earlier.md): entries of 8 Dec and before, moved out of this file.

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

## 2026-12-09 · Built on SDK 19046b1 and harness 78b8f36

- **Pins:** `SDK_REF` `19046b1`, the harness crates at `78b8f36` (the SDK's). The host now lets only the shell or the app that owns a session answer its questions (`not_allowed_to_decide` otherwise, nothing written); an "allow for this session" answer covers the same tool on the same folder or site only, and never comes back once its grant is revoked; the host reads standing grants with an empty session id, which the engine's grants answer from standing grants alone (the harness's grants contract passes).

## 2026-12-09 · Built on SDK e49e3d5, harness 5418771 and inference feafa26

- **Pins:** `SDK_REF` `e49e3d5`, the harness at `5418771` (the SDK's), `INFERENCE_REF` `feafa26`. The host now writes a session's row before its events reach a subscriber, and cleans titles of thinking.
- **A model server's error reaches the person.** When the local model server ends a reply with an error, or the reply ends before the server marks it complete, the model client now says so; the turn fails with that reason (transient, so the host may try again) instead of only "the stream ended early".
- **A title asks for no thinking**, whatever its step's parameters say, so a small model gives the title straight away.
- **A model worker on its way out counts as stopped**; the next request starts it again.
- **A crashed model server's report names how it ended again** (`INFERENCE_REF` `6ad9678`): its log line carries the exit status once more, in the standard library's wording (`exit status: 1`, `signal: 9 (SIGKILL)`), which the engine's reports read as `exit code 1` and `signal 9`, as for every other service.

## 2026-12-09 · Continue after a stop in the reasoning

- **A reply stopped before its first words is asked for afresh on Continue** (`agents::model_request`). When only the model's reasoning had come, the reply left to continue is empty. A local model server asked to continue an empty reply starts inside the model's reasoning: some models then put the rest of the reasoning and its closing tag into the answer, and some refuse the request mid-stream, which ended the turn as "The model stream ended early". The request now leaves the empty reply out, so the model answers in full, its reasoning and text apart; a reply that had words is still continued from them. Closes #116 and #120.

## 2026-12-09 · Built on SDK 5cc7f6b and harness 91b1c17

- **`SDK_REF` moves to `5cc7f6b` and the harness crates to `91b1c17`**, the commit that SDK pins, so one harness is built. The engine follows the host's new contracts: an invalid input from the host answers `bad_request`; the engine's grants pass the new revoking contract (`identity::Permissions::revoke_on`): revoking a grant clears every session approval it covered, also where another grant still covers that scope, so the person is asked again there; the web and shell kits are not served yet (`web` default, `exec` none), and neither the files kit nor skills are, so the skill store and files contracts do not apply yet. Client tool calls now time out after the host's client timeout even while the app is connected.

## 2026-12-09 · A model's title is cleaned before it is used

- **A title the model writes is made fit to show before the harness takes it** (`agents::title_text`). A small model asked for a title can answer with its chat template's turn header, a thinking block, quotes, markdown or several lines; the engine keeps one short line (at most 80 characters) and drops a thinking block, closed or not. A reply with nothing left, such as one still thinking when its 64 tokens ran out, sends no text, so the chat gets its quick title from the first prompt as before. The title step's reasoning is never shown. Part of #119; that the session's summary carries the title by the time its `title` event arrives belongs to the harness host.

## 2026-12-09 · `system.retry`

- **The shell can retry a degraded service** (`system.retry`, `supervisor::Stack::retry`). The engine clears the service's restart window and starts it again in the background, a lazy one through the RAM gate, and answers `retrying {}`; the outcome (`starting`, then `healthy` or `degraded`) arrives as `service_status` events. A retry already under way answers `retrying` and starts no second one. Clearing the window stops the service first, so subscribers see `stopped` before `starting`. A name the engine does not run answers `unknown_service`, a service that is not degraded `not_degraded`. Closes #112.
- The `system` calls that need nothing of their connection (status, logs, profile, retry) are answered in `broker::system_calls`.

## 2026-12-09 · A preset's models: the manifest's rule first, for all of them

- **An app's own preset is checked against the manifest for every model it names before the gateway is asked about any** (`agents::service::check_preset_model`). A reply model the manifest allows but the gateway does not know no longer hides a title model outside the manifest: the app gets `capability_denied`, not `unknown_model`, whatever else the preset names. Closes #114.

## 2026-12-09 · Model downloads: the disk check on a new Capsule, files larger than the catalogue

- **The free-space check runs on a Capsule that has never held a model** (`gateway::disk::SystemDisk`). It read the `models` folder, which does not exist before the first download, and an unreadable volume was not refused; it now reads the nearest folder that exists. A first download that cannot fit is refused with `too_large` and how much to free, instead of filling the disk. Closes #113.
- **A file larger than the catalogue says is never kept** (`gateway::fetch`). A server that announces a different size is refused before anything is written; one that sends more than the model's size is cut off as soon as it does, and its part file is removed, as one that fails its checksum is. Only a short part is kept for the next try. Closes #121.

## 2026-12-09 · Built on SDK 890dea8: one owner per schema, exact numbers

- **`SDK_REF` moves to `890dea8`** and `UI_REF` to `07898bc`, the commit that SDK builds on.
- **`apps.grant` refuses a manifest that declares a schema another app declared** (`Manifest::check_owners` against every app ever approved, revoked ones too, checked under the same lock as the write, so two approvals cannot both take one). Schema names are checked by the SDK's `validate`: lowercase, at most 63 bytes, none of the names the engine keeps for itself. The database's own roles still refuse a schema another app owns.
- **A float the wire cannot carry arrives as text.** NaN and infinities read from the apps' database are answered as `"NaN"`, `"Infinity"` and `"-Infinity"` (the database's own spelling); the wire refuses them as numbers. Integers come only from integer columns of at most 64 bits; `numeric` still asks for a cast.

## 2026-12-09 · An app's quick answer to a client tool call is kept

- **A `tools.result` that arrives before the host starts waiting for it is held, not dropped** (`agents::ConnectedApps::handed`). The host writes a client tool call to the session's log a moment before it hands the call over; an app that read the call and answered at once could land in between, and the host dropped the answer as late, so the turn never ended. The answer now waits for the handover, at most 5 s. It goes straight on when the session's log shows the host holding the call for an app that was away (the host never hands those over), or the call closed already.

## 2026-12-09 · Events have a size limit

- **`events.publish` refuses an event over 64 KiB as JSON** (topic, data and sender) with `too_large`; larger content belongs in a blob or the app's database, with the event naming it. A scope keeps one shared copy of each event for all its subscribers, so what it holds for subscribers that fall behind is bounded (256 events × 64 KiB).

## 2026-12-09 · The socket folder must be the user's own

- **The run directory is checked through a handle that does not follow symlinks** (`capsule_core::CapsulePaths::create_dirs`). A symlink or a file in its place, or a directory that belongs to another user, is refused; a directory of the user's own is set back to user-only. This matters most for the short form under the shared temporary folder, used when the Capsule's path is too deep for a socket path.
- **The Capsule root, `logs` and `services` are created user-only** when the engine creates them; existing ones keep their permissions.

## 2026-12-09 · Built on SDK c40e613

- **`SDK_REF` moves to `c40e613`**, and the harness crates come from its public HTTPS address at the same commit (`d9511fb`), as the SDK's do, so one harness is built, not two. Purging sessions is the shell's alone now: an app's `sessions.purge` answers `capability_denied` (checked by `proto::auth`); the tests and the one-turn example purge from the shell, naming the app.

## Known limitations of version 1

- **Same-user trust on the engine's socket.** The socket is user-only (0600, in a user-only folder), and a caller with no token is the shell. So any program running as the same user can do what the window can: read every app's data and sessions, grant apps, stop the engine. Other users on the Mac cannot. Most desktop apps share this limit. Tokens for the shell itself are planned for Milestone 4.
- **A full disk is refused as `too_large`**, with a plain message giving the space needed and free. A code of its own waits until after version 1.
- **Until the person has an Isonomic ID, apps are held by their manifests alone.** The person's grants are checked on every data call once the ID exists (first run makes it before any app opens). Off the Mac, where no ID can be made, the manifests are all there is.
- **The Isonomic ID's recovery key is on the same Mac** until the recovery kit exists (isonomic-id issue 14). Its seed waits in the login keychain for the kit to show it to the person, so for now it does not help if the Mac is lost. The ID never has to be made again for it.

New entries go at the top of this file, naming the area; older ones move to their area's file when this one nears 20 KB. The spec stays in `isonomic-desktop/docs/architecture/`.
